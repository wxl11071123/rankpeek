import test from 'node:test'
import assert from 'node:assert/strict'
import { createDbHostDispatcher } from './dispatcher.ts'
import type { LocalDatabase } from '../types.ts'

const silentLogger = {
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined
}

function createFakeDatabase(failOn?: string) {
  const calls: Array<{ path: string; args: unknown[] }> = []
  let closed = 0

  const maybeFail = (path: string) => {
    if (failOn === path) {
      throw new Error('SQLITE_FULL: database or disk is full')
    }
  }

  const database = {
    databasePath: 'C:/tmp/rankpeek.db',
    connection: {},
    accounts: {
      upsertAccount(input: unknown) {
        calls.push({ path: 'accounts.upsertAccount', args: [input] })
        return { id: 1, puuid: 'test-puuid' }
      },
      getAccountByPuuid: () => null,
      listAccounts: () => [{ puuid: 'test-puuid' }],
      setLastSelectedAccount: () => null,
      getLastSelectedAccount: () => null
    },
    matches: {
      upsertMatchRecord: () => null,
      upsertMatchRecords: (records: unknown[]) => {
        calls.push({ path: 'matches.upsertMatchRecords', args: [records] })
        maybeFail('matches.upsertMatchRecords')
        return records
      },
      listMatchRecordsByAccount: (puuid: string, options: unknown) => {
        calls.push({ path: 'matches.listMatchRecordsByAccount', args: [puuid, options] })
        return [{ matchId: 'HN1_1' }]
      },
      getMatchDetail: () => null,
      upsertMatchDetail: () => null
    },
    aiAnalyses: {
      saveAnalysisResult: () => null,
      listAnalysisResultsByAccount: () => [],
      getAnalysisResultById: () => null,
      findAnalysisByInputHash: () => null,
      deleteAnalysisResultsByAccount: () => ({ deletedCount: 0 }),
      getMemoryStats: () => ({ accountPuuid: 'test-puuid', totalCount: 0 }),
      exportMemory: () => null,
      listAnalysisResultsPage: (puuid: string, cursor: unknown, limit: unknown) => {
        calls.push({ path: 'aiAnalyses.listAnalysisResultsPage', args: [puuid, cursor, limit] })
        return { records: [], nextCursor: null }
      },
      iterateAnalysisResultsByAccount: () => {
        throw new Error('generator 不该跨进程调用')
      }
    },
    runStorageRetention() {
      calls.push({ path: 'runStorageRetention', args: [] })
      return { matchRecordsDeleted: 1, matchDetailsDeleted: 0, aiAnalysisDeleted: 0, matchRecordsRetained: 200 }
    },
    getStorageHealthStats() {
      calls.push({ path: 'getStorageHealthStats', args: [] })
      return { databasePath: 'C:/tmp/rankpeek.db' }
    },
    close() {
      closed += 1
    }
  } as unknown as LocalDatabase

  return {
    database,
    calls,
    getClosedCount: () => closed
  }
}

function createDispatcher(fake = createFakeDatabase()) {
  return {
    fake,
    dispatcher: createDbHostDispatcher({
      logger: silentLogger,
      openDatabase: () => fake.database,
      closeDatabase: () => fake.database.close()
    })
  }
}

test('host dispatcher opens the database on init and runs { id, path, args } calls', () => {
  const { fake, dispatcher } = createDispatcher()

  assert.equal(dispatcher.isInitialized(), false)
  assert.deepEqual(dispatcher.handle({ type: 'init', databasePath: 'C:/tmp/rankpeek.db', runSmokeTest: false }), {
    type: 'ready'
  })
  assert.equal(dispatcher.isInitialized(), true)

  assert.deepEqual(dispatcher.handle({ id: 1, path: 'accounts.upsertAccount', args: [{ puuid: 'test-puuid' }] }), {
    type: 'result',
    id: 1,
    ok: true,
    result: { id: 1, puuid: 'test-puuid' }
  })

  assert.deepEqual(dispatcher.handle({ id: 2, path: 'matches.listMatchRecordsByAccount', args: ['test-puuid', { limit: 5 }] }), {
    type: 'result',
    id: 2,
    ok: true,
    result: [{ matchId: 'HN1_1' }]
  })

  assert.deepEqual(dispatcher.handle({ id: 3, path: 'aiAnalyses.listAnalysisResultsPage', args: ['test-puuid', null, 200] }), {
    type: 'result',
    id: 3,
    ok: true,
    result: { records: [], nextCursor: null }
  })

  assert.deepEqual(dispatcher.handle({ id: 4, path: 'runStorageRetention', args: [] }), {
    type: 'result',
    id: 4,
    ok: true,
    result: { matchRecordsDeleted: 1, matchDetailsDeleted: 0, aiAnalysisDeleted: 0, matchRecordsRetained: 200 }
  })

  assert.deepEqual(fake.calls.map(call => call.path), [
    'accounts.upsertAccount',
    'matches.listMatchRecordsByAccount',
    'aiAnalyses.listAnalysisResultsPage',
    'runStorageRetention'
  ])
})

test('host dispatcher reports calls before init, unknown methods, and method errors without dying', () => {
  const { dispatcher } = createDispatcher()

  assert.deepEqual(dispatcher.handle({ id: 1, path: 'accounts.listAccounts', args: [] }), {
    type: 'result',
    id: 1,
    ok: false,
    error: 'Database host received a call before init: accounts.listAccounts'
  })

  dispatcher.handle({ type: 'init', databasePath: 'C:/tmp/rankpeek.db', runSmokeTest: false })

  assert.deepEqual(dispatcher.handle({ id: 2, path: 'accounts.notARealMethod', args: [] }), {
    type: 'result',
    id: 2,
    ok: false,
    error: 'Unsupported database method: accounts.notARealMethod'
  })

  assert.deepEqual(dispatcher.handle({ id: 3, path: 'nope', args: [] }), {
    type: 'result',
    id: 3,
    ok: false,
    error: 'Unsupported database method: nope'
  })

  // Generator 不在白名单里：远程模式下必须明确拒绝，不能把生成器当数组传回去
  assert.deepEqual(dispatcher.handle({ id: 4, path: 'aiAnalyses.iterateAnalysisResultsByAccount', args: [] }), {
    type: 'result',
    id: 4,
    ok: false,
    error: 'Unsupported database method: aiAnalyses.iterateAnalysisResultsByAccount'
  })

  assert.equal(dispatcher.isInitialized(), true)
  assert.deepEqual(dispatcher.handle({ id: 5, path: 'accounts.listAccounts', args: [] }), {
    type: 'result',
    id: 5,
    ok: true,
    result: [{ puuid: 'test-puuid' }]
  })
})

test('host dispatcher turns a throwing method into an error result and keeps serving', () => {
  const fake = createFakeDatabase('matches.upsertMatchRecords')
  const dispatcher = createDbHostDispatcher({
    logger: silentLogger,
    openDatabase: () => fake.database,
    closeDatabase: () => fake.database.close()
  })

  dispatcher.handle({ type: 'init', databasePath: 'C:/tmp/rankpeek.db', runSmokeTest: false })

  assert.deepEqual(dispatcher.handle({ id: 1, path: 'matches.upsertMatchRecords', args: [[{ matchId: 'HN1_1' }]] }), {
    type: 'result',
    id: 1,
    ok: false,
    error: 'SQLITE_FULL: database or disk is full'
  })

  // 出错的是那一次调用，宿主没死
  assert.deepEqual(dispatcher.handle({ id: 2, path: 'accounts.listAccounts', args: [] }), {
    type: 'result',
    id: 2,
    ok: true,
    result: [{ puuid: 'test-puuid' }]
  })
})

test('host dispatcher reports init failures and closes the database exactly once', () => {
  const fake = createFakeDatabase()
  let initAttempts = 0
  const dispatcher = createDbHostDispatcher({
    logger: silentLogger,
    openDatabase: () => {
      initAttempts += 1
      throw new Error('SqliteError: unable to open database file')
    },
    closeDatabase: () => fake.database.close()
  })

  assert.deepEqual(dispatcher.handle({ type: 'init', databasePath: 'C:/tmp/broken/rankpeek.db', runSmokeTest: false }), {
    type: 'init-failed',
    error: 'SqliteError: unable to open database file'
  })
  assert.equal(initAttempts, 1)
  assert.equal(dispatcher.isInitialized(), false)

  dispatcher.dispose()
  dispatcher.dispose()
  assert.equal(fake.getClosedCount(), 0)
})
