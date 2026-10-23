import { randomUUID } from 'crypto'
import { createServer } from 'net'

const DEFAULT_MAX_RETRIES = 30
const DEFAULT_RETRY_INTERVAL_MS = 500

/** 后端端口区间。**8080 优先** —— 没冲突时行为和以前完全一样。 */
export const BACKEND_PORT_FROM = 8080
export const BACKEND_PORT_TO = 8120

let backendPort = BACKEND_PORT_FROM

export function setBackendPort(port: number): void {
  backendPort = port
}

export function getBackendPort(): number {
  return backendPort
}

/** 后端根地址，例如 `http://127.0.0.1:8080`。 */
export function backendBaseUrl(): string {
  return `http://127.0.0.1:${backendPort}`
}

const backendHealthUrl = () => backendBaseUrl() + '/actuator/health'
const backendIdentityUrl = () => backendBaseUrl() + '/api/v1/system/identity'

/** 这个端口现在能不能绑上（绑一下立刻放开，只做探测）。 */
function isPortFree(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const server = createServer()
    server.once('error', () => resolve(false))
    server.once('listening', () => server.close(() => resolve(true)))
    server.listen(port, '127.0.0.1')
  })
}

/**
 * 挑一个能用的后端端口。
 *
 * 为什么需要：8080 在用户机器上太容易撞车 —— Docker / Jenkins / 代理工具，
 * 或者**上一次没退干净的 RankPeek 自己**。实测有用户就是这么卡在启动界面的
 * （日志里是 `java.net.BindException: Address already in use`，但界面上只显示
 * "后端启动超时"，用户完全无从下手）。
 *
 * **8080 优先**：没冲突时和以前的行为一模一样，只有真撞上了才往后挪。
 */
export async function findFreeBackendPort(
  from = BACKEND_PORT_FROM,
  to = BACKEND_PORT_TO
): Promise<number> {
  for (let port = from; port <= to; port += 1) {
    if (await isPortFree(port)) {
      return port
    }
  }
  throw new Error(`后端端口 ${from}-${to} 全部被占用`)
}

type FetchLike = (url: string) => Promise<Response>

interface BackendWaitOptions {
  expectedInstanceId?: string | null
  fetchImpl?: FetchLike
  maxRetries?: number
  retryIntervalMs?: number
  sleep?: (milliseconds: number) => Promise<void>
  log?: (message: string) => void
}

export class BackendIdentityMismatchError extends Error {
  constructor(expectedInstanceId: string, actualInstanceId: string | null) {
    super(
      actualInstanceId
        ? `another RankPeek backend is already running on port ${backendPort} (instanceId=${actualInstanceId})`
        : `another RankPeek backend is already running on port ${backendPort}`
    )
    this.name = 'BackendIdentityMismatchError'
    Object.setPrototypeOf(this, BackendIdentityMismatchError.prototype)
    this.expectedInstanceId = expectedInstanceId
    this.actualInstanceId = actualInstanceId
  }

  readonly expectedInstanceId: string
  readonly actualInstanceId: string | null
}

export function createBackendInstanceId() {
  return randomUUID()
}

export async function waitForBackend(options: BackendWaitOptions = {}): Promise<void> {
  const maxRetries = options.maxRetries ?? DEFAULT_MAX_RETRIES
  const retryIntervalMs = options.retryIntervalMs ?? DEFAULT_RETRY_INTERVAL_MS
  const fetchImpl = options.fetchImpl ?? fetch
  const sleep = options.sleep ?? defaultSleep
  const expectedInstanceId = options.expectedInstanceId?.trim() || null

  for (let index = 0; index < maxRetries; index += 1) {
    try {
      const response = await fetchImpl(backendHealthUrl())
      if (response.ok) {
        if (!expectedInstanceId) {
          options.log?.('Backend is ready')
          return
        }

        const identity = await fetchBackendIdentity(fetchImpl)
        if (identity.instanceId === expectedInstanceId) {
          options.log?.('Backend is ready')
          return
        }

        throw new BackendIdentityMismatchError(expectedInstanceId, identity.instanceId)
      }
    } catch (error) {
      if (error instanceof BackendIdentityMismatchError) {
        throw error
      }
      // Keep waiting until the backend answers.
    }

    await sleep(retryIntervalMs)
  }

  throw new Error('Backend failed to start within timeout')
}

export async function fetchBackendIdentity(fetchImpl: FetchLike = fetch) {
  const response = await fetchImpl(backendIdentityUrl())
  if (!response.ok) {
    return { instanceId: null }
  }

  try {
    return {
      instanceId: readInstanceId(await response.json())
    }
  } catch {
    return { instanceId: null }
  }
}

function readInstanceId(payload: unknown): string | null {
  const identity = unwrapApiResponse(payload)
  if (!isRecord(identity) || typeof identity.instanceId !== 'string') {
    return null
  }

  const instanceId = identity.instanceId.trim()
  return instanceId.length > 0 ? instanceId : null
}

function unwrapApiResponse(payload: unknown): unknown {
  if (!isRecord(payload) || !('data' in payload)) {
    return payload
  }

  return payload.data
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null
}

function defaultSleep(milliseconds: number) {
  return new Promise<void>((resolve) => setTimeout(resolve, milliseconds))
}
