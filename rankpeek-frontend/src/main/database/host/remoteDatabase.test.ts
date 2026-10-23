import test from 'node:test'
import assert from 'node:assert/strict'
import { createRemoteLocalDatabase, RemoteDatabaseUnsupportedError } from './remoteDatabase.ts'
import type { RemoteDatabaseHost } from './remoteDatabase.ts'

interface RecordedCall {
  path: string
  args: unknown[]
}

function createFakeHost(responses: Record<string, unknown> = {}) {
  const calls: RecordedCall[] = []

  const host: RemoteDatabaseHost = {
    call(path, args) {
      calls.push({ path, args })

      if (Object.prototype.hasOwnProperty.call(responses, path)) {
        return Promise.resolve(responses[path])
      }

      return Promise.resolve(`result:${path}`)
    }
  }

  return { host, calls }
}

test('remote database forwards namespace and root calls to the host process', async () => {
  const { host, calls } = createFakeHost({
    'accounts.upsertAccount': { id: 7, puuid: 'test-puuid' },
    'accounts.getLastSelectedAccount': null,
    'matches.listMatchRecordsByAccount': [{ matchId: 'HN1_1' }],
    'aiAnalyses.listAnalysisResultsPage': { records: [], nextCursor: null },
    runStorageRetention: { matchRecordsDeleted: 3, matchDetailsDeleted: 1, aiAnalysisDeleted: 0, matchRecordsRetained: 200 },
    getStorageHealthStats: { databasePath: 'C:/tmp/rankpeek.db', accountCount: 1 }
  })

  const database = createRemoteLocalDatabase(host, { databasePath: 'C:/tmp/rankpeek.db' })
  const accountInput = { region: 'HN1', puuid: 'test-puuid', displayName: 'RankPeek#0001' }

  assert.deepEqual(await database.accounts.upsertAccount(accountInput), { id: 7, puuid: 'test-puuid' })
  assert.equal(await database.accounts.getLastSelectedAccount(), null)
  assert.deepEqual(await database.matches.listMatchRecordsByAccount('test-puuid', { limit: 5 }), [{ matchId: 'HN1_1' }])
  assert.deepEqual(await database.aiAnalyses.listAnalysisResultsPage('test-puuid', null, 200), { records: [], nextCursor: null })
  assert.deepEqual(await database.runStorageRetention(), {
    matchRecordsDeleted: 3,
    matchDetailsDeleted: 1,
    aiAnalysisDeleted: 0,
    matchRecordsRetained: 200
  })
  assert.deepEqual(await database.getStorageHealthStats(), { databasePath: 'C:/tmp/rankpeek.db', accountCount: 1 })

  assert.deepEqual(calls.map(call => call.path), [
    'accounts.upsertAccount',
    'accounts.getLastSelectedAccount',
    'matches.listMatchRecordsByAccount',
    'aiAnalyses.listAnalysisResultsPage',
    'runStorageRetention',
    'getStorageHealthStats'
  ])

  // 参数必须原样过去（不做任何加工/丢字段）
  assert.deepEqual(calls[0]?.args, [accountInput])
  assert.deepEqual(calls[2]?.args, ['test-puuid', { limit: 5 }])
  assert.deepEqual(calls[3]?.args, ['test-puuid', null, 200])
  assert.deepEqual(calls[4]?.args, [])
})

test('remote database exposes databasePath locally and routes close() to the host client', () => {
  const { host, calls } = createFakeHost()
  let closed = 0
  const database = createRemoteLocalDatabase(host, {
    databasePath: 'C:/tmp/rankpeek.db',
    close: () => {
      closed += 1
    }
  })

  assert.equal(database.databasePath, 'C:/tmp/rankpeek.db')
  assert.equal(calls.length, 0)

  database.close()
  assert.equal(closed, 1)
  assert.equal(calls.length, 0)
})

test('remote database rejects in-process-only members instead of returning wrong values', () => {
  const { host } = createFakeHost()
  const database = createRemoteLocalDatabase(host, { databasePath: 'C:/tmp/rankpeek.db' })

  assert.throws(() => database.connection, (error: unknown) => {
    assert.ok(error instanceof RemoteDatabaseUnsupportedError)
    assert.match(error.message, /connection/)
    return true
  })

  assert.throws(() => database.aiAnalyses.iterateAnalysisResultsByAccount, (error: unknown) => {
    assert.ok(error instanceof RemoteDatabaseUnsupportedError)
    assert.match(error.message, /listAnalysisResultsPage/)
    return true
  })

  assert.throws(() => (database.accounts as unknown as Record<string, unknown>).nope, (error: unknown) => {
    assert.ok(error instanceof RemoteDatabaseUnsupportedError)
    assert.match(error.message, /accounts\.nope/)
    return true
  })

  assert.throws(() => (database as unknown as Record<string, unknown>).nope, (error: unknown) => {
    assert.ok(error instanceof RemoteDatabaseUnsupportedError)
    return true
  })
})

test('remote database is not a thenable and propagates host rejections', async () => {
  const calls: string[] = []
  const host: RemoteDatabaseHost = {
    call(path) {
      calls.push(path)
      return Promise.reject(new Error('数据库宿主不可用：boom'))
    }
  }
  const database = createRemoteLocalDatabase(host, { databasePath: 'C:/tmp/rankpeek.db' })

  // 不能有 then/catch/finally，否则 await db / Promise.resolve(db) 会去执行它
  assert.equal((database as unknown as Record<string, unknown>).then, undefined)
  assert.equal((database as unknown as Record<string, unknown>).catch, undefined)

  // 注意：LocalDatabase 的类型是同步签名，Proxy 实际返回 Promise，
  // 所以这里用 async 箭头包一层（运行期拿到的就是那个被 reject 的 Promise）。
  await assert.rejects(
    async () => {
      await database.accounts.listAccounts()
    },
    /数据库宿主不可用：boom/
  )
  assert.deepEqual(calls, ['accounts.listAccounts'])
})
