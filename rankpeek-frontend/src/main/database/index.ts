import { join } from 'path'
import { createDatabaseConnection } from './connection.ts'
import { DatabaseHostUnavailableError, createDatabaseHostClient, defaultDatabaseHostEntryPath } from './host/hostClient.ts'
import { createDbHostDispatcher } from './host/dispatcher.ts'
import { errorMessage } from './host/protocol.ts'
import { createRemoteLocalDatabase } from './host/remoteDatabase.ts'
import { resolveDatabaseRuntimeMode } from './host/runtimeMode.ts'
import { registerDatabaseIpcHandlers } from './ipcHandlers.ts'
import { runMigrations } from './migrations.ts'
import { createAccountRepository } from './repositories/accountRepository.ts'
import { createAiAnalysisRepository } from './repositories/aiAnalysisRepository.ts'
import { createMatchRepository } from './repositories/matchRepository.ts'
import { createStorageMaintenanceRepository } from './repositories/storageMaintenanceRepository.ts'
import type { DbHostDispatcher } from './host/dispatcher.ts'
import type { DatabaseHostFork } from './host/hostClient.ts'
import type { DatabaseRuntimeMode } from './host/runtimeMode.ts'
import type { CreateLocalDatabaseOptions, InitLocalDatabaseOptions, LocalDatabase } from './types.ts'

let localDatabase: LocalDatabase | null = null

export { registerDatabaseIpcHandlers }
export { createRemoteLocalDatabase } from './host/remoteDatabase.ts'
export { resolveDatabaseRuntimeMode } from './host/runtimeMode.ts'
export type { DatabaseHostFork } from './host/hostClient.ts'
export type { DatabaseRuntimeMode } from './host/runtimeMode.ts'
export type * from './types.ts'

/**
 * initLocalDatabase 的运行时选项：在原来的基础上多了"库跑在哪"的开关。
 *
 * 默认行为：Electron 主进程 → host-process（utilityProcess 宿主）；
 * 纯 Node（node --test / 脚本）→ in-process。测试不受影响。
 */
export interface InitLocalDatabaseRuntimeOptions extends InitLocalDatabaseOptions {
  /** 显式指定运行模式，优先级最高。 */
  mode?: DatabaseRuntimeMode
  /** dbHost.js 路径；默认 dist/main/dbHost.js（打包后自动切到 app.asar.unpacked）。 */
  hostEntryPath?: string
  /** 测试注入用：替换 utilityProcess.fork。 */
  hostFork?: DatabaseHostFork
}

export function createLocalDatabase({ databasePath, logger }: CreateLocalDatabaseOptions): LocalDatabase {
  const connection = createDatabaseConnection(databasePath, logger)

  try {
    runMigrations(connection, logger)
  } catch (error) {
    connection.close()
    throw error
  }

  // 维护类查询（retention / health stats）的 SQL 只预编译一次，随连接生命周期复用。
  const storageMaintenance = createStorageMaintenanceRepository(connection)

  return {
    databasePath,
    connection,
    accounts: createAccountRepository(connection),
    matches: createMatchRepository(connection),
    aiAnalyses: createAiAnalysisRepository(connection),
    runStorageRetention() {
      return storageMaintenance.runStorageRetention()
    },
    getStorageHealthStats() {
      return storageMaintenance.getStorageHealthStats(databasePath)
    },
    close() {
      connection.close()
    }
  }
}

export function initLocalDatabase(options: InitLocalDatabaseRuntimeOptions): LocalDatabase {
  const databasePath = join(options.userDataPath, 'rankpeek.db')

  if (resolveDatabaseRuntimeMode(options.mode) === 'host-process') {
    const remoteDatabase = createHostProcessDatabase(databasePath, options)

    if (remoteDatabase) {
      localDatabase = remoteDatabase

      return localDatabase
    }

    // 宿主起不来（比如不是 Electron、或者入口文件缺失）时退回进程内：
    // 功能不受影响，只是大查询又会占住主进程 —— 总好过整个应用打不开库。
    options.logger.warn('本地数据库宿主进程不可用，已降级为进程内模式（大查询会重新占住主进程）')
  }

  localDatabase = createLocalDatabase({
    databasePath,
    logger: options.logger
  })

  if (options.runSmokeTest) {
    runLocalDatabaseSmokeTest(localDatabase, options.logger)
  }

  try {
    const result = localDatabase.runStorageRetention()
    if (result.matchRecordsDeleted > 0 || result.matchDetailsDeleted > 0) {
      options.logger.info(
        `Local database retention applied at startup: matchRecordsDeleted=${result.matchRecordsDeleted}, `
          + `matchDetailsDeleted=${result.matchDetailsDeleted}`
      )
    }
  } catch (error) {
    options.logger.warn(`Local database startup retention failed: ${String(error)}`)
  }

  return localDatabase
}

/**
 * 起一个 utilityProcess 宿主进程跑 better-sqlite3，主进程拿到的是一层 Proxy。
 *
 * 主进程完全不知道 SQL 细节：每个方法调用被翻译成 { id, path, args } 发给宿主，
 * 宿主调真实 LocalDatabase 再把结果回传（见 host/ 目录）。
 * 起不来就返回 null，由调用方降级到进程内实现。
 */
function createHostProcessDatabase(
  databasePath: string,
  options: InitLocalDatabaseRuntimeOptions
): LocalDatabase | null {
  const entryPath = options.hostEntryPath
    ?? process.env.RANKPEEK_DB_HOST_ENTRY?.trim()
    ?? defaultDatabaseHostEntryPath()

  try {
    const hostClient = createDatabaseHostClient({
      entryPath,
      databasePath,
      logger: options.logger,
      runSmokeTest: options.runSmokeTest === true,
      fork: options.hostFork
    })

    options.logger.info(`本地数据库运行在宿主进程（utilityProcess）：entry=${entryPath}`)

    /*
     * **动态降级到进程内**（2026-10-18 真机验证后补的）。
     *
     * 原来只有"fork 同步抛错"才降级，但入口文件缺失/损坏时 fork **不会**抛错 ——
     * 子进程稍后 exit 1，重试 3 次后宿主被标记不可用，**所有 db:* IPC 直接失败**，
     * 整个应用没有数据库（真机实测：入口路径拼错时 4 个 handler 全挂）。
     * 打包后一旦 asar 解包路径不对，就是这个后果，用户端完全没法用。
     *
     * 现在：宿主一旦不可用，就把调用改路由到**进程内实现**（复用宿主那张方法白名单，
     * 行为与宿主完全一致），只打一条 warn。功能不受影响，代价是大查询重新占住主进程 ——
     * 这比"整个数据库用不了"好得多。
     */
    let inProcessDispatcher: DbHostDispatcher | null = null
    let degraded = false
    /**
     * 宿主有没有**成功服务过**任何一次调用。
     *
     * 判据：宿主一次都没成功过就失败 = 它根本没起来（入口缺失/插件加载失败），
     * 这时立刻降级；已经服务过再失败 = 多半只是重启中的瞬时抖动（实测重启约 200ms），
     * 交给上层重试，别把好好的宿主模式永久丢掉。
     */
    let servedOnce = false

    // 降级后真正持有的连接：close() 时必须关掉，否则 Windows 上文件一直被锁着
    //（测试里表现为 rmSync 报 EPERM —— 这个 bug 就是被那条降级测试抓出来的）。
    let inProcessDatabase: LocalDatabase | null = null

    const ensureInProcess = (reason: string): DbHostDispatcher => {
      if (!inProcessDispatcher) {
        options.logger.warn(
          `数据库宿主不可用（${reason}），已自动降级为进程内模式：功能不受影响，大查询会重新占住主进程`
        )
        inProcessDispatcher = createDbHostDispatcher({
          logger: options.logger,
          openDatabase: (path) => {
            inProcessDatabase = createLocalDatabase({ databasePath: path, logger: options.logger })

            return inProcessDatabase
          },
          closeDatabase: () => {
            inProcessDatabase?.close()
            inProcessDatabase = null
          }
        })
        inProcessDispatcher.handle({
          type: 'init',
          databasePath,
          runSmokeTest: options.runSmokeTest === true
        })
      }

      return inProcessDispatcher
    }

    const callInProcess = (dispatcher: DbHostDispatcher, path: string, args: unknown[]): unknown => {
      const response = dispatcher.handle({ type: 'call', id: 0, path, args })

      if (!response || response.type !== 'result') {
        throw new Error(`进程内降级调用没有得到结果：${path}`)
      }

      if (!response.ok) {
        throw new Error(response.error)
      }

      return response.result
    }

    return createRemoteLocalDatabase(
      {
        call: async (path, args) => {
          if (degraded) {
            return callInProcess(ensureInProcess('已降级为进程内'), path, args)
          }

          try {
            const result = await hostClient.call(path, args)
            servedOnce = true

            return result
          } catch (error) {
            const reason = hostClient.getUnavailableReason()

            // 三种情况降级：宿主已被标记不可用 / 抛的是"不可用"错 / 它一次都没成功过
            if (reason || !servedOnce || error instanceof DatabaseHostUnavailableError) {
              degraded = true

              return callInProcess(ensureInProcess(reason ?? errorMessage(error)), path, args)
            }

            throw error
          }
        }
      },
      {
        databasePath,
        close: () => {
          // dispose() 内部会调 closeDatabase() → 关掉降级出来的那个连接
          inProcessDispatcher?.dispose()
          inProcessDispatcher = null
          hostClient.close()
        }
      }
    )
  } catch (error) {
    options.logger.warn(`启动本地数据库宿主进程失败：${errorMessage(error)}`)

    return null
  }
}

export function getLocalDatabase(): LocalDatabase {
  if (!localDatabase) {
    throw new Error('Local database has not been initialized')
  }

  return localDatabase
}

export function closeLocalDatabase() {
  if (!localDatabase) {
    return
  }

  localDatabase.close()
  localDatabase = null
}

export function runLocalDatabaseSmokeTest(database: LocalDatabase, logger: InitLocalDatabaseOptions['logger']) {
  logger.info('Starting local database smoke test')
  const account = database.accounts.upsertAccount({
    region: 'HN1',
    puuid: 'test-puuid',
    gameName: 'RankPeekTest',
    tagLine: '0001',
    displayName: 'RankPeekTest#0001'
  })
  database.accounts.setLastSelectedAccount(account.region, account.puuid)
  database.matches.upsertMatchRecord({
    region: account.region,
    matchId: 'HN1_RANKPEEK_SMOKE',
    accountPuuid: account.puuid,
    queueId: 420,
    queueName: 'Ranked Solo',
    gameCreation: Date.now(),
    rawSummaryJson: {
      smoke: true,
      source: 'rankpeek-local-database'
    }
  })
  database.aiAnalyses.saveAnalysisResult({
    accountPuuid: account.puuid,
    matchId: 'HN1_RANKPEEK_SMOKE',
    analysisType: 'smoke_test',
    inputHash: 'rankpeek-local-database-smoke',
    outputJson: {
      ok: true
    }
  })

  const accounts = database.accounts.listAccounts()
  const matches = database.matches.listMatchRecordsByAccount(account.puuid, { limit: 1 })
  const analysis = database.aiAnalyses.findAnalysisByInputHash('rankpeek-local-database-smoke')

  if (!accounts.some((candidate) => candidate.puuid === account.puuid) || matches.length === 0 || !analysis) {
    throw new Error('Local database smoke test failed')
  }

  logger.info('Finished local database smoke test')
}
