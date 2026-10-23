import test from 'node:test'
import assert from 'node:assert/strict'

import { createServer } from 'node:net'

import {
  BACKEND_PORT_FROM,
  BACKEND_PORT_TO,
  BackendIdentityMismatchError,
  findFreeBackendPort,
  setBackendPort,
  waitForBackend
} from './backendStartup.ts'

function jsonResponse(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      'content-type': 'application/json'
    }
  })
}

test('packaged waitForBackend rejects an existing backend with a different identity', async () => {
  const requestedUrls: string[] = []
  const fetchImpl = async (url: string) => {
    requestedUrls.push(url)
    if (url.endsWith('/actuator/health')) {
      return jsonResponse({ status: 'UP' })
    }
    if (url.endsWith('/api/v1/system/identity')) {
      return jsonResponse({
        data: {
          instanceId: 'external-backend'
        }
      })
    }
    throw new Error(`unexpected url: ${url}`)
  }

  await assert.rejects(
    () => waitForBackend({
      expectedInstanceId: 'spawned-backend',
      fetchImpl,
      maxRetries: 1,
      retryIntervalMs: 0,
      sleep: async () => {}
    }),
    (error) => {
      assert.ok(error instanceof BackendIdentityMismatchError)
      assert.match(error.message, /another RankPeek backend is already running/i)
      return true
    }
  )

  assert.deepEqual(requestedUrls, [
    'http://127.0.0.1:8080/actuator/health',
    'http://127.0.0.1:8080/api/v1/system/identity'
  ])
})

test('packaged waitForBackend accepts the backend spawned for this app launch', async () => {
  const fetchImpl = async (url: string) => {
    if (url.endsWith('/actuator/health')) {
      return jsonResponse({ status: 'UP' })
    }
    if (url.endsWith('/api/v1/system/identity')) {
      return jsonResponse({
        data: {
          instanceId: 'spawned-backend'
        }
      })
    }
    throw new Error(`unexpected url: ${url}`)
  }

  await waitForBackend({
    expectedInstanceId: 'spawned-backend',
    fetchImpl,
    maxRetries: 1,
    retryIntervalMs: 0,
    sleep: async () => {}
  })
})

test('findFreeBackendPort 在 8080~8120 里挑一个能绑的端口', async () => {
  const port = await findFreeBackendPort()
  assert.ok(
    port >= BACKEND_PORT_FROM && port <= BACKEND_PORT_TO,
    `挑出来的端口 ${port} 不在 ${BACKEND_PORT_FROM}~${BACKEND_PORT_TO} 里`
  )
})

test('端口被占用时 findFreeBackendPort 往后挪，不返回被占的那个', async () => {
  // 真占一个端口，然后确认挑端口会跳过它。
  // 用 18080 这种高位端口，避免和开发机上的 8080 抢。
  const blocker = createServer()
  const occupied = 18080
  await new Promise<void>((resolve, reject) => {
    blocker.once('error', reject)
    blocker.listen(occupied, '127.0.0.1', () => resolve())
  })
  try {
    const port = await findFreeBackendPort(occupied, occupied + 2)
    assert.notEqual(port, occupied, '被占用的端口不该被选中')
    assert.ok(port > occupied && port <= occupied + 2)
  } finally {
    await new Promise<void>((resolve) => blocker.close(() => resolve()))
  }
})

test('区间全被占用时 findFreeBackendPort 抛错', async () => {
  const blockers: ReturnType<typeof createServer>[] = []
  const from = 18090
  for (let port = from; port <= from + 1; port += 1) {
    const server = createServer()
    await new Promise<void>((resolve, reject) => {
      server.once('error', reject)
      server.listen(port, '127.0.0.1', () => resolve())
    })
    blockers.push(server)
  }
  try {
    await assert.rejects(() => findFreeBackendPort(from, from + 1), /全部被占用/)
  } finally {
    await Promise.all(
      blockers.map((server) => new Promise<void>((resolve) => server.close(() => resolve())))
    )
  }
})

test('setBackendPort 之后 waitForBackend 用的是新端口', async () => {
  setBackendPort(8099)
  try {
    const requestedUrls: string[] = []
    await waitForBackend({
      fetchImpl: async (url: string) => {
        requestedUrls.push(url)
        return jsonResponse({ status: 'UP' })
      },
      maxRetries: 1,
      retryIntervalMs: 0,
      sleep: async () => {}
    })
    assert.deepEqual(requestedUrls, ['http://127.0.0.1:8099/actuator/health'])
  } finally {
    // 复位，别污染同一进程里的其他用例
    setBackendPort(BACKEND_PORT_FROM)
  }
})
