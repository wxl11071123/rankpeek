import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { createDatabaseHostClient, resolveDatabaseHostEntryPath } from './hostClient.ts'
import type { DatabaseHostChildProcess } from './hostClient.ts'

const silentLogger = {
  info: () => undefined,
  warn: () => undefined,
  error: () => undefined
}

interface FakeCallMessage {
  id: number
  path: string
  args: unknown[]
}

interface FakeHostBehaviour {
  /** 收到 init 后是否自动回 ready（false 时由测试手动 emitReady）。 */
  autoReady?: boolean
  /** 收到调用后怎么回；返回 null 表示"不回"（用来测崩溃/超时）。 */
  respond?: (message: FakeCallMessage) => unknown
}

interface FakeHostHandle {
  child: DatabaseHostChildProcess
  /** 主进程发给这个子进程的原始消息（含 init / call / shutdown）。 */
  received: unknown[]
  emitReady(): void
  emitInitFailed(error: string): void
  emitExit(code: number): void
}

function createFakeFork(behaviour: FakeHostBehaviour = {}) {
  const handles: FakeHostHandle[] = []
  const autoReady = behaviour.autoReady !== false

  function fork(): DatabaseHostChildProcess {
    const emitter = new EventEmitter()
    const received: unknown[] = []
    const emit = (message: unknown) => {
      emitter.emit('message', message)
    }

    const child = {
      postMessage(message: unknown) {
        received.push(message)
        // 异步回包，跟真实 MessagePort 一样
        setImmediate(() => {
          const candidate = message as { type?: string; id?: number; path?: string; args?: unknown[] }

          if (candidate.type === 'init') {
            if (autoReady) {
              emit({ type: 'ready' })
            }
            return
          }

          if (candidate.type === 'shutdown') {
            emitter.emit('exit', 0)
            return
          }

          if (typeof candidate.id !== 'number' || typeof candidate.path !== 'string') {
            return
          }

          const response = behaviour.respond
            ? behaviour.respond({ id: candidate.id, path: candidate.path, args: candidate.args ?? [] })
            : { type: 'result', id: candidate.id, ok: true, result: `host:${candidate.path}` }

          if (response !== null && response !== undefined) {
            emit(response)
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

    handles.push({
      child,
      received,
      emitReady: () => emit({ type: 'ready' }),
      emitInitFailed: (error: string) => emit({ type: 'init-failed', error }),
      emitExit: (code: number) => emitter.emit('exit', code)
    })

    return child
  }

  return { fork, handles }
}

test('host client sends init on fork and forwards queued calls once the host is ready', async () => {
  const { fork, handles } = createFakeFork({ autoReady: false })
  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork
  })

  const first = client.call('accounts.listAccounts', [])
  const second = client.call('matches.listMatchRecordsByAccount', ['test-puuid', { limit: 5 }])

  const handle = handles[0]
  assert.ok(handle)
  assert.deepEqual(handle.received[0], {
    type: 'init',
    databasePath: 'C:/tmp/rankpeek.db',
    runSmokeTest: false
  })

  // 宿主还没 ready：调用先排队，一条都不能发出去
  await Promise.resolve()
  assert.equal(handle.received.length, 1)

  handle.emitReady()
  const results = await Promise.all([first, second])

  assert.deepEqual(results, ['host:accounts.listAccounts', 'host:matches.listMatchRecordsByAccount'])
  assert.deepEqual(handle.received[1], {
    type: 'call',
    id: 1,
    path: 'accounts.listAccounts',
    args: []
  })
  assert.deepEqual(handle.received[2], {
    type: 'call',
    id: 2,
    path: 'matches.listMatchRecordsByAccount',
    args: ['test-puuid', { limit: 5 }]
  })

  client.close()
})

test('host client routes results by id and rejects failed calls with the host error', async () => {
  const { fork } = createFakeFork({
    respond: ({ id, path }) => (
      path === 'accounts.listAccounts'
        ? { type: 'result', id, ok: true, result: [{ puuid: 'test-puuid' }] }
        : { type: 'result', id, ok: false, error: 'SQLITE_BUSY: database is locked' }
    )
  })

  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork
  })

  assert.deepEqual(await client.call('accounts.listAccounts', []), [{ puuid: 'test-puuid' }])
  await assert.rejects(() => client.call('matches.listMatchRecordsByAccount', ['x']), /SQLITE_BUSY/)

  client.close()
})

test('host client rejects in-flight calls and restarts the host after a crash', async () => {
  let crashFirst = true
  const { fork, handles } = createFakeFork({
    respond: ({ id, path }) => {
      if (path === 'matches.listMatchRecordsByAccount' && crashFirst) {
        return null
      }

      return { type: 'result', id, ok: true, result: 'ok' }
    }
  })

  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork
  })

  const inFlight = client.call('matches.listMatchRecordsByAccount', ['test-puuid'])
  crashFirst = false
  handles[0]?.emitExit(3221225477)

  await assert.rejects(() => inFlight, /数据库宿主进程退出（exit code 3221225477）/)
  assert.equal(client.getRestartCount(), 1)
  assert.equal(handles.length, 2)

  // 重启后的新宿主继续服务，且调用方拿到的是明确结果而不是永久卡死
  assert.equal(await client.call('accounts.listAccounts', []), 'ok')
  assert.equal(client.getUnavailableReason(), null)

  client.close()
})

test('host client gives up after maxRestarts and reports the reason', async () => {
  const { fork, handles } = createFakeFork()
  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork,
    maxRestarts: 1
  })

  handles[0]?.emitExit(1)
  assert.equal(handles.length, 2)

  handles[1]?.emitExit(1)
  assert.equal(handles.length, 2)
  assert.match(client.getUnavailableReason() ?? '', /最大重启次数 1/)

  await assert.rejects(() => client.call('accounts.listAccounts', []), /数据库宿主不可用/)
  client.close()
})

test('host client treats an init failure as unavailable without restarting', async () => {
  const { fork, handles } = createFakeFork({ autoReady: false })
  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork
  })

  const inFlight = client.call('accounts.listAccounts', [])
  handles[0]?.emitInitFailed('SqliteError: file is not a database')

  await assert.rejects(() => inFlight, /初始化失败：SqliteError: file is not a database/)
  assert.equal(handles.length, 1)
  assert.equal(client.getRestartCount(), 0)
  assert.match(client.getUnavailableReason() ?? '', /file is not a database/)

  await assert.rejects(() => client.call('accounts.listAccounts', []), /数据库宿主不可用/)
  client.close()
})

test('host client times out a silent host, rejects the call and restarts it', async () => {
  const { fork, handles } = createFakeFork({ respond: () => null })
  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork,
    requestTimeoutMs: 20,
    shutdownGraceMs: 1
  })

  await assert.rejects(() => client.call('accounts.listAccounts', []), /数据库调用超时/)
  assert.equal(client.getRestartCount(), 1)
  assert.equal(handles.length, 2)

  client.close()
})

test('host client close() rejects waiting calls, sends shutdown and never restarts', async () => {
  const { fork, handles } = createFakeFork({ respond: () => null })
  const client = createDatabaseHostClient({
    entryPath: 'dbHost.js',
    databasePath: 'C:/tmp/rankpeek.db',
    logger: silentLogger,
    fork,
    shutdownGraceMs: 1
  })

  const inFlight = client.call('accounts.listAccounts', [])
  client.close()

  await assert.rejects(() => inFlight, /已关闭/)
  assert.equal(client.isClosed(), true)

  handles[0]?.emitExit(0)
  assert.equal(handles.length, 1)
  assert.equal(client.getRestartCount(), 0)
})

test('database host entry path is only rewritten when the unpacked file exists', () => {
  assert.equal(resolveDatabaseHostEntryPath('D:/app/dist/main/dbHost.js'), 'D:/app/dist/main/dbHost.js')
  assert.equal(
    resolveDatabaseHostEntryPath('D:/app/resources/app.asar/dist/main/dbHost.js'),
    'D:/app/resources/app.asar/dist/main/dbHost.js'
  )
})
