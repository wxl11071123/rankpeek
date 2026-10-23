import type {
  AiAnalysisCursor,
  AiAnalysisResult,
  AiMemoryExportPayload,
  AiMemoryExportResult,
  AiAnalysisDeleteOptions,
  AiAnalysisListOptions,
  AiAnalysisResultInput,
  DatabaseIpcResult,
  LocalDatabase,
  LocalDatabaseLogger,
  MatchDetailInput,
  MatchRecordInput,
  MatchRecordListOptions,
  SummonerAccountInput
} from './types.ts'
import { AI_MEMORY_EXPORT_BATCH_SIZE } from './repositories/aiAnalysisRepository.ts'

type IpcHandler = (_event: unknown, payload?: unknown) => unknown | Promise<unknown>

export interface DatabaseIpcHandlerOptions {
  exportAiMemory?: (request: {
    accountPuuid: string
    payload: AiMemoryExportPayload
  }) => Promise<AiMemoryExportResult> | AiMemoryExportResult
  onStorageMutation?: () => void
}

export interface IpcMainLike {
  handle(channel: string, handler: IpcHandler): void
}

export function registerDatabaseIpcHandlers(
  ipcMain: IpcMainLike,
  getDatabase: () => LocalDatabase,
  logger: LocalDatabaseLogger,
  options: DatabaseIpcHandlerOptions = {}
) {
  ipcMain.handle('db:account:upsert', (_event, payload) => {
    if (!isAccountInput(payload)) {
      return failure('Invalid account payload')
    }

    return runDatabaseHandler('db:account:upsert', logger, () => (
      getDatabase().accounts.upsertAccount(payload)
    ))
  })

  ipcMain.handle('db:account:list', () => (
    runDatabaseHandler('db:account:list', logger, () => getDatabase().accounts.listAccounts())
  ))

  ipcMain.handle('db:account:getLastSelected', () => (
    runDatabaseHandler('db:account:getLastSelected', logger, () => getDatabase().accounts.getLastSelectedAccount())
  ))

  ipcMain.handle('db:account:setLastSelected', (_event, payload) => {
    if (!isRegionPuuidPayload(payload)) {
      return failure('Invalid account selection payload')
    }

    return runDatabaseHandler('db:account:setLastSelected', logger, () => (
      getDatabase().accounts.setLastSelectedAccount(payload.region, payload.puuid)
    ))
  })

  ipcMain.handle('db:match:upsertRecords', (_event, payload) => {
    if (!Array.isArray(payload) || !payload.every(isMatchRecordInput)) {
      return failure('Invalid match records payload')
    }

    return runDatabaseHandler('db:match:upsertRecords', logger, () => {
      const records = getDatabase().matches.upsertMatchRecords(payload)
      options.onStorageMutation?.()
      return records
    })
  })

  ipcMain.handle('db:match:listByAccount', (_event, payload) => {
    if (!isMatchListPayload(payload)) {
      return failure('Invalid match list payload')
    }

    return runDatabaseHandler('db:match:listByAccount', logger, () => (
      getDatabase().matches.listMatchRecordsByAccount(payload.accountPuuid, payload.options)
    ))
  })

  ipcMain.handle('db:match:getDetail', (_event, payload) => {
    if (!isRegionMatchPayload(payload)) {
      return failure('Invalid match detail lookup payload')
    }

    return runDatabaseHandler('db:match:getDetail', logger, () => (
      getDatabase().matches.getMatchDetail(payload.region, payload.matchId)
    ))
  })

  ipcMain.handle('db:match:upsertDetail', (_event, payload) => {
    if (!isMatchDetailInput(payload)) {
      return failure('Invalid match detail payload')
    }

    return runDatabaseHandler('db:match:upsertDetail', logger, () => {
      const detail = getDatabase().matches.upsertMatchDetail(payload)
      options.onStorageMutation?.()
      return detail
    })
  })

  ipcMain.handle('db:ai:saveResult', (_event, payload) => {
    if (!isAiAnalysisResultInput(payload)) {
      return failure('Invalid AI analysis payload')
    }

    return runDatabaseHandler('db:ai:saveResult', logger, () => {
      const result = getDatabase().aiAnalyses.saveAnalysisResult(payload)
      options.onStorageMutation?.()
      return result
    })
  })

  ipcMain.handle('db:ai:listByAccount', (_event, payload) => {
    if (!isAiListPayload(payload)) {
      return failure('Invalid AI analysis list payload')
    }

    return runDatabaseHandler('db:ai:listByAccount', logger, () => (
      getDatabase().aiAnalyses.listAnalysisResultsByAccount(payload.accountPuuid, payload.options)
    ))
  })

  ipcMain.handle('db:ai:getById', (_event, payload) => {
    if (!isPositiveInteger(payload)) {
      return failure('Invalid AI analysis id')
    }

    return runDatabaseHandler('db:ai:getById', logger, () => (
      getDatabase().aiAnalyses.getAnalysisResultById(payload)
    ))
  })

  ipcMain.handle('db:ai:findByInputHash', (_event, payload) => {
    if (!isNonEmptyString(payload)) {
      return failure('Invalid AI analysis input hash')
    }

    return runDatabaseHandler('db:ai:findByInputHash', logger, () => (
      getDatabase().aiAnalyses.findAnalysisByInputHash(payload)
    ))
  })

  ipcMain.handle('db:ai:deleteByAccount', (_event, payload) => {
    if (!isAiDeletePayload(payload)) {
      return failure('Invalid AI analysis delete payload')
    }

    return runDatabaseHandler('db:ai:deleteByAccount', logger, () => {
      const result = getDatabase().aiAnalyses.deleteAnalysisResultsByAccount(payload.accountPuuid, payload.options)
      options.onStorageMutation?.()
      return result
    })
  })

  ipcMain.handle('db:ai:getMemoryStats', (_event, payload) => {
    if (!isNonEmptyString(payload)) {
      return failure('Invalid AI memory account puuid')
    }

    return runDatabaseHandler('db:ai:getMemoryStats', logger, () => (
      getDatabase().aiAnalyses.getMemoryStats(payload)
    ))
  })

  ipcMain.handle('db:ai:exportMemory', async (_event, payload) => {
    if (!isNonEmptyString(payload)) {
      return failure('Invalid AI memory account puuid')
    }
    if (!options.exportAiMemory) {
      return failure('AI memory export is unavailable')
    }

    return runDatabaseHandler('db:ai:exportMemory', logger, async () => {
      // 导出可能包含上千条 AI 记录（每条都带 output_json 大文本）：
      // 以前是一次 .all() 同步扫全表再写文件，整段都堵在主线程上。
      // 现在按批读取 + 每批之间 setImmediate 让出事件循环，悬浮窗/鼠标不会被卡住；
      // 返回的数据内容和顺序（created_at DESC, id DESC）保持不变。
      const exportPayload = await collectAiMemoryExportPayload(getDatabase(), payload)
      return options.exportAiMemory?.({
        accountPuuid: payload,
        payload: exportPayload
      }) as Promise<AiMemoryExportResult> | AiMemoryExportResult
    })
  })

  ipcMain.handle('db:storage:runRetention', () => (
    runDatabaseHandler('db:storage:runRetention', logger, () => getDatabase().runStorageRetention())
  ))

  ipcMain.handle('db:storage:getHealthStats', () => (
    runDatabaseHandler('db:storage:getHealthStats', logger, () => getDatabase().getStorageHealthStats())
  ))
}

/**
 * 统一的 handler 包装。
 *
 * 必须是 async：远程（宿主进程）模式下 getDatabase() 是 Proxy，每个调用返回 Promise。
 * 如果这里同步返回 { success: true, data: Promise }，Electron 序列化这个信封时会直接抛
 * "An object could not be cloned"，所以这里一律 await 之后再装信封。
 * 进程内模式下 await 一个普通值同样是原语义，行为不变。
 */
async function runDatabaseHandler<T>(
  channel: string,
  logger: LocalDatabaseLogger,
  operation: () => T | Promise<T>
): Promise<DatabaseIpcResult<T>> {
  try {
    return {
      success: true,
      data: await operation()
    }
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error)
    logger.error(`Database IPC handler failed (${channel}): ${message}`)
    return failure(message)
  }
}

/**
 * 分批组装 AI 记忆导出数据。
 *
 * - 用仓库的键集游标分页逐批读取（每批最多 AI_MEMORY_EXPORT_BATCH_SIZE 行），
 *   不会一次性把整张表的 output_json 全读进内存；
 * - 每批之间 await 一个 setImmediate，把主线程还给窗口/IPC/鼠标事件，
 *   单次同步执行时间从「整表导出」降到「一批」；
 * - 用 listAnalysisResultsPage 而不是原来的 Generator：远程（宿主进程）模式下
 *   生成器没法跨进程传递，分页调用才能在两种模式下走同一条代码路径。
 * - exportedAt / stats / records 的顺序和含义与原来 db.aiAnalyses.exportMemory() 完全一致。
 */
async function collectAiMemoryExportPayload(
  database: LocalDatabase,
  accountPuuid: string
): Promise<AiMemoryExportPayload> {
  const exportedAt = new Date().toISOString()
  const stats = await database.aiAnalyses.getMemoryStats(accountPuuid)
  const records: AiAnalysisResult[] = []
  let cursor: AiAnalysisCursor | null = null

  while (true) {
    const page = await database.aiAnalyses.listAnalysisResultsPage(accountPuuid, cursor, AI_MEMORY_EXPORT_BATCH_SIZE)
    records.push(...page.records)

    if (!page.nextCursor) {
      break
    }

    cursor = page.nextCursor
    await yieldToEventLoop()
  }

  return {
    accountPuuid,
    exportedAt,
    stats,
    records
  }
}

/** 让出一轮事件循环：批与批之间把主线程留给窗口/IPC/鼠标事件。 */
function yieldToEventLoop(): Promise<void> {
  return new Promise((resolve) => {
    setImmediate(resolve)
  })
}

function failure(error: string): DatabaseIpcResult<never> {
  return {
    success: false,
    error
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasOwn(value: Record<string, unknown>, key: string) {
  return Object.prototype.hasOwnProperty.call(value, key)
}

function isNonEmptyString(value: unknown): value is string {
  return typeof value === 'string' && value.trim().length > 0
}

function isOptionalString(value: unknown): value is string | null | undefined {
  return value === undefined || value === null || typeof value === 'string'
}

function isOptionalStringArray(value: unknown): value is string[] | undefined {
  return value === undefined || (Array.isArray(value) && value.every(item => typeof item === 'string'))
}

function isOptionalNumber(value: unknown): value is number | null | undefined {
  return value === undefined || value === null || (typeof value === 'number' && Number.isFinite(value))
}

function isOptionalBooleanOrNumber(value: unknown): value is boolean | number | null | undefined {
  return value === undefined
    || value === null
    || typeof value === 'boolean'
    || (typeof value === 'number' && Number.isFinite(value))
}

function isPositiveInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value > 0
}

function isAccountInput(value: unknown): value is SummonerAccountInput {
  return isRecord(value)
    && isNonEmptyString(value.region)
    && isNonEmptyString(value.puuid)
    && isOptionalString(value.gameName)
    && isOptionalString(value.tagLine)
    && isOptionalString(value.summonerName)
    && isOptionalString(value.displayName)
    && isOptionalNumber(value.profileIconId)
    && isOptionalNumber(value.summonerLevel)
    && isOptionalBooleanOrNumber(value.lastSelected)
}

function isRegionPuuidPayload(value: unknown): value is { region: string; puuid: string } {
  return isRecord(value) && isNonEmptyString(value.region) && isNonEmptyString(value.puuid)
}

function isRegionMatchPayload(value: unknown): value is { region: string; matchId: string } {
  return isRecord(value) && isNonEmptyString(value.region) && isNonEmptyString(value.matchId)
}

function isMatchRecordInput(value: unknown): value is MatchRecordInput {
  return isRecord(value)
    && isNonEmptyString(value.region)
    && isNonEmptyString(value.matchId)
    && isNonEmptyString(value.accountPuuid)
    && hasOwn(value, 'rawSummaryJson')
    && isOptionalNumber(value.queueId)
    && isOptionalString(value.queueName)
    && isOptionalString(value.gameMode)
    && isOptionalString(value.gameVersion)
    && isOptionalNumber(value.gameCreation)
    && isOptionalNumber(value.gameDuration)
    && isOptionalNumber(value.championId)
    && isOptionalNumber(value.spell1Id)
    && isOptionalNumber(value.spell2Id)
    && isOptionalBooleanOrNumber(value.win)
    && isOptionalNumber(value.kills)
    && isOptionalNumber(value.deaths)
    && isOptionalNumber(value.assists)
    && isOptionalNumber(value.goldEarned)
    && isOptionalNumber(value.totalDamageDealtToChampions)
    && isOptionalNumber(value.doubleKills)
    && isOptionalNumber(value.tripleKills)
    && isOptionalNumber(value.quadraKills)
    && isOptionalNumber(value.pentaKills)
    && isOptionalNumber(value.largestKillingSpree)
    && isOptionalNumber(value.legendaryCount)
    && isOptionalNumber(value.perk0)
    && isOptionalNumber(value.playerAugment1)
    && isOptionalNumber(value.playerAugment2)
    && isOptionalNumber(value.playerAugment3)
    && isOptionalNumber(value.playerAugment4)
    && isOptionalString(value.lane)
    && isOptionalString(value.role)
    && isOptionalString(value.fetchedAt)
    && isOptionalString(value.updatedAt)
}

function isMatchRecordListOptions(value: unknown): value is MatchRecordListOptions {
  return value === undefined || (
    isRecord(value)
    && isOptionalNumber(value.limit)
    && isOptionalNumber(value.offset)
    && isOptionalNumber(value.queueId)
    && isOptionalNumber(value.championId)
  )
}

function isMatchListPayload(
  value: unknown
): value is { accountPuuid: string; options?: MatchRecordListOptions } {
  return isRecord(value)
    && isNonEmptyString(value.accountPuuid)
    && isMatchRecordListOptions(value.options)
}

function isMatchDetailInput(value: unknown): value is MatchDetailInput {
  return isRecord(value)
    && isNonEmptyString(value.region)
    && isNonEmptyString(value.matchId)
    && hasOwn(value, 'rawDetailJson')
    && (value.normalizedDetailJson === undefined || hasOwn(value, 'normalizedDetailJson'))
    && isOptionalString(value.source)
    && isOptionalNumber(value.schemaVersion)
    && isOptionalString(value.fetchedAt)
    && isOptionalString(value.updatedAt)
}

function isAiAnalysisResultInput(value: unknown): value is AiAnalysisResultInput {
  return isRecord(value)
    && isNonEmptyString(value.accountPuuid)
    && isOptionalString(value.matchId)
    && isNonEmptyString(value.analysisType)
    && isOptionalString(value.subjectKey)
    && isOptionalString(value.gameVersion)
    && isOptionalString(value.modelName)
    && isOptionalString(value.promptVersion)
    && isOptionalString(value.inputHash)
    && hasOwn(value, 'outputJson')
}

function isAiAnalysisListOptions(value: unknown): value is AiAnalysisListOptions {
  return value === undefined || (
    isRecord(value)
    && isOptionalNumber(value.limit)
    && isOptionalNumber(value.offset)
    && isOptionalString(value.analysisType)
    && isOptionalStringArray(value.analysisTypes)
    && isOptionalString(value.matchId)
    && isOptionalStringArray(value.matchIds)
  )
}

function isAiAnalysisDeleteOptions(value: unknown): value is AiAnalysisDeleteOptions {
  return value === undefined || (
    isRecord(value)
    && isOptionalStringArray(value.analysisTypes)
  )
}

function isAiListPayload(value: unknown): value is { accountPuuid: string; options?: AiAnalysisListOptions } {
  return isRecord(value)
    && isNonEmptyString(value.accountPuuid)
    && isAiAnalysisListOptions(value.options)
}

function isAiDeletePayload(value: unknown): value is { accountPuuid: string; options?: AiAnalysisDeleteOptions } {
  return isRecord(value)
    && isNonEmptyString(value.accountPuuid)
    && isAiAnalysisDeleteOptions(value.options)
}
