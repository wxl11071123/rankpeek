import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createLocalDatabase } from '../index.ts'
import { createDbHostDispatcher } from './dispatcher.ts'
import { createDatabaseHostClient } from './hostClient.ts'
import { isDbHostCallMessage, isDbHostShutdownMessage } from './protocol.ts'
import { createRemoteLocalDatabase } from './remoteDatabase.ts'
import type { DatabaseHostChildProcess } from './hostClient.ts'
import type { LocalDatabase } from '../types.ts'

const silentLogger = {
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined
}

/**
 * 把"主进程 ↔ 宿主进程"的 MessagePort 换成同进程回环：
 * 主进程侧发出去的消息直接喂给宿主侧 dispatcher，响应再发回来。
 * 除了 Electron 的传输层，链路上每一环都是真的（含真实 better-sqlite3）。
 */
function createLoopbackHost() {
  const paths: string[] = []
  let database: LocalDatabase | null = null

  const dispatcher = createDbHostDispatcher({
    logger: silentLogger,
    openDatabase(databasePath) {
      database = createLocalDatabase({ databasePath, logger: silentLogger })

      return database
    },
    closeDatabase() {
      database?.close()
      database = null
    }
  })

  function fork(): DatabaseHostChildProcess {
    const emitter = new EventEmitter()

    const child = {
      postMessage(message: unknown) {
        setImmediate(() => {
          if (isDbHostShutdownMessage(message)) {
            dispatcher.dispose()
            emitter.emit('exit', 0)
            return
          }

          if (isDbHostCallMessage(message)) {
            paths.push(message.path)
          }

          const response = dispatcher.handle(message)

          if (response) {
            emitter.emit('message', response)
          }
        })
      },
      kill() {
        emitter.emit('exit', 0)
        return true
      },
      on(event: string, listener: (...args: unknown[]) => void) {
        emitter.on(event, listener)
        return child
      }
    } as unknown as DatabaseHostChildProcess

    return child
  }

  return { fork, paths }
}

test('remote mode forwards calls through the host and runs real sqlite in the host only', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'rankpeek-db-host-'))
  const databasePath = join(directory, 'rankpeek.db')
  const loopback = createLoopbackHost()

  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath,
    logger: silentLogger,
    fork: loopback.fork,
    shutdownGraceMs: 1
  })

  const database = createRemoteLocalDatabase(
    { call: (path, args) => client.call(path, args) },
    { databasePath, close: () => client.close() }
  )

  try {
    const account = await database.accounts.upsertAccount({
      region: 'HN1',
      puuid: 'test-puuid',
      displayName: 'RankPeek#0001'
    })
    assert.equal(account.puuid, 'test-puuid')
    assert.equal(account.region, 'HN1')

    const written = await database.matches.upsertMatchRecords([
      {
        region: 'HN1',
        matchId: 'HN1_host_1',
        accountPuuid: 'test-puuid',
        queueId: 420,
        gameCreation: 200,
        rawSummaryJson: { matchId: 'HN1_host_1' }
      }
    ])
    assert.equal(written.length, 1)
    assert.equal(written[0]?.matchId, 'HN1_host_1')

    const listed = await database.matches.listMatchRecordsByAccount('test-puuid', { limit: 10 })
    assert.deepEqual(listed.map(record => record.matchId), ['HN1_host_1'])

    const saved = await database.aiAnalyses.saveAnalysisResult({
      accountPuuid: 'test-puuid',
      matchId: 'HN1_host_1',
      analysisType: 'match_summary',
      inputHash: 'host-hash-1',
      outputJson: { summary: 'Keep farming.' }
    })
    assert.equal(saved.inputHash, 'host-hash-1')

    const page = await database.aiAnalyses.listAnalysisResultsPage('test-puuid', null, 200)
    assert.deepEqual(page.records.map(record => record.inputHash), ['host-hash-1'])
    assert.equal(page.nextCursor, null)

    const stats = await database.aiAnalyses.getMemoryStats('test-puuid')
    assert.equal(stats.totalCount, 1)

    const retention = await database.runStorageRetention()
    assert.equal(retention.matchRecordsRetained, 1)

    const health = await database.getStorageHealthStats()
    assert.equal(health.databasePath, databasePath)
    assert.equal(health.accountCount, 1)
    assert.equal(health.matchRecordCount, 1)

    // 每一次调用都真的过了一遍宿主进程
    assert.deepEqual(loopback.paths, [
      'accounts.upsertAccount',
      'matches.upsertMatchRecords',
      'matches.listMatchRecordsByAccount',
      'aiAnalyses.saveAnalysisResult',
      'aiAnalyses.listAnalysisResultsPage',
      'aiAnalyses.getMemoryStats',
      'runStorageRetention',
      'getStorageHealthStats'
    ])

    // 主进程侧没有本地连接：拿到句柄会明确报错，而不是给一个假对象
    assert.throws(() => database.connection, /connection/)
  } finally {
    database.close()
    await new Promise((resolve) => setTimeout(resolve, 20))
    rmSync(directory, { recursive: true, force: true })
  }
})
