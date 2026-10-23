import { existsSync } from 'fs'
import { join } from 'path'
import {
  DB_HOST_SERVICE_NAME,
  errorMessage,
  isDbHostInitFailedMessage,
  isDbHostLogMessage,
  isDbHostReadyMessage,
  isDbHostResultMessage
} from './protocol.ts'
import type { DbHostCallMessage, DbHostInitMessage, DbHostShutdownMessage } from './protocol.ts'
import type { LocalDatabaseLogger } from '../types.ts'

/** 主进程侧看到的宿主子进程（Electron UtilityProcess 的最小子集，方便测试注入假进程）。 */
export interface DatabaseHostChildProcess {
  postMessage(message: unknown): void
  kill(): boolean
  on(event: 'message', listener: (message: unknown) => void): unknown
  on(event: 'exit', listener: (code: number) => void): unknown
  on(event: 'spawn', listener: () => void): unknown
}

export type DatabaseHostFork = (entryPath: string) => DatabaseHostChildProcess

export interface DatabaseHostClientOptions {
  /** dbHost.js 的绝对路径（打包后会自动切到 app.asar.unpacked）。 */
  entryPath: string
  databasePath: string
  logger: LocalDatabaseLogger
  runSmokeTest?: boolean
  /** 测试注入用；默认走 Electron 的 utilityProcess.fork。 */
  fork?: DatabaseHostFork
  /** 单次调用超时；超时视为宿主卡死并重启（默认 120s）。 */
  requestTimeoutMs?: number
  maxRestarts?: number
  shutdownGraceMs?: number
}

export interface DatabaseHostClient {
  call(path: string, args: unknown[]): Promise<unknown>
  close(): void
  isClosed(): boolean
  getRestartCount(): number
  getUnavailableReason(): string | null
}

export class DatabaseHostUnavailableError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'DatabaseHostUnavailableError'
  }
}

export const DEFAULT_REQUEST_TIMEOUT_MS = 120_000
export const DEFAULT_MAX_RESTARTS = 3
const DEFAULT_SHUTDOWN_GRACE_MS = 200

/**
 * dbHost.js 的绝对路径。
 *
 * ⚠️ **不能只拼 __dirname**（2026-10-18 真机踩到的坑）：
 * vite 多入口构建会把两个入口共享的代码拆进 `dist/main/chunks/`，于是本模块被编到
 * `chunks/index-*.js` 里，`__dirname` 就变成了 `dist/main/chunks` —— 拼出来的
 * `dist/main/chunks/dbHost.js` **根本不存在**，utilityProcess.fork 直接 exit 1，
 * 重试 3 次后整个数据库不可用（所有 db:* IPC 全报错）。
 *
 * 所以这里按候选顺序找第一个**真实存在**的文件：
 *   1. 同目录（本模块被内联进 main.js 时的正常情况）
 *   2. 上一级（本模块在 chunks/ 里、入口在 dist/main/ 的情况）
 *   3. app.getAppPath()/dist/main（打包后，asar 根目录）
 * 找不到就退回第一个候选，让上层报出明确的"入口不存在"而不是静默失败。
 */
export function defaultDatabaseHostEntryPath(): string {
  const directory = typeof __dirname === 'string' && __dirname.length > 0 ? __dirname : process.cwd()
  const candidates: string[] = [join(directory, 'dbHost.js'), join(directory, '..', 'dbHost.js')]

  try {
    // 懒加载 electron：纯 Node 测试里 require('electron') 会炸，所以包在 try 里。
    const { app } = require('electron') as typeof import('electron')
    if (app && typeof app.getAppPath === 'function') {
      candidates.push(join(app.getAppPath(), 'dist', 'main', 'dbHost.js'))
    }
  } catch {
    // 非 Electron 环境（单测）忽略
  }

  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return candidate
    }
  }

  return candidates[0]
}

/**
 * asar 里 fork 子进程不可靠（Electron 对 utilityProcess 的入口脚本不做 asar 重定向），
 * 所以 package.json 的 build.asarUnpack 把 dist/main/** 解到 app.asar.unpacked，
 * 这里把入口路径切过去；解包目录不存在就保持原样（开发态本来就无关）。
 */
export function resolveDatabaseHostEntryPath(entryPath: string): string {
  if (!/[\\/]app\.asar[\\/]/.test(entryPath)) {
    return entryPath
  }

  const unpacked = entryPath.replace(/([\\/])app\.asar([\\/])/, '$1app.asar.unpacked$2')

  return existsSync(unpacked) ? unpacked : entryPath
}

/**
 * 默认 fork 实现。
 * 用 require 而不是静态 import：这个模块会被纯 Node 的 node --test 直接引用，
 * 静态 import electron 在那边会炸（跟 hextech/recognizer.ts 是同一个处理）。
 */
function forkWithElectron(entryPath: string): DatabaseHostChildProcess {
  let electron: typeof import('electron') | null = null

  try {
    electron = require('electron') as typeof import('electron')
  } catch {
    electron = null
  }

  const utilityProcess = electron?.utilityProcess

  if (!utilityProcess || typeof utilityProcess.fork !== 'function') {
    throw new DatabaseHostUnavailableError('Electron utilityProcess 不可用（当前进程不是 Electron 主进程）')
  }

  return utilityProcess.fork(entryPath, [], { serviceName: DB_HOST_SERVICE_NAME }) as unknown as DatabaseHostChildProcess
}

/**
 * 进程退出兜底：主进程如果没等到 close() 的 grace 到期就退出了（app.quit），
 * 也要把还活着的宿主子进程带走，别留孤儿进程占着数据库文件。
 * 模块级只注册一次，避免每个 client 往 process 上挂一个监听。
 */
const liveHostChildren = new Set<DatabaseHostChildProcess>()
let hostExitHookInstalled = false

function trackHostChild(child: DatabaseHostChildProcess) {
  liveHostChildren.add(child)

  if (hostExitHookInstalled) {
    return
  }

  hostExitHookInstalled = true
  process.once('exit', () => {
    for (const tracked of liveHostChildren) {
      try {
        tracked.kill()
      } catch {
        // 已经死了就算了
      }
    }
  })
}

function untrackHostChild(child: DatabaseHostChildProcess) {
  liveHostChildren.delete(child)
}

interface WaitingCall {
  message: DbHostCallMessage
  resolve: (value: unknown) => void
  reject: (error: Error) => void
}

interface PendingCall {
  resolve: (value: unknown) => void
  reject: (error: Error) => void
  timer: ReturnType<typeof setTimeout>
}

/**
 * 主进程侧的宿主客户端：fork / 排队 / 按 id 对账 / 超时 / 崩溃重启 / 关闭。
 *
 * 降级策略（不变量：主进程永远不会因为宿主出问题而卡死）：
 * - 子进程还没 ready：调用先排队，ready 后按序发出；
 * - 子进程异常退出：所有在途/排队调用立刻以明确错误 reject，然后自动重启（最多 maxRestarts 次）；
 * - 超过 maxRestarts：进入 unavailable 状态，后续调用直接 reject 一个带原因的错，不再排队等死；
 * - 单次调用超时：视为宿主卡死，reject 该调用并重启宿主；
 * - init 失败（比如数据库文件损坏）：标记 unavailable，不重启（重启也修不好），错误原样给调用方。
 */
export function createDatabaseHostClient(options: DatabaseHostClientOptions): DatabaseHostClient {
  const logger = options.logger
  const fork = options.fork ?? forkWithElectron
  const entryPath = resolveDatabaseHostEntryPath(options.entryPath)
  const requestTimeoutMs = options.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS
  const maxRestarts = options.maxRestarts ?? DEFAULT_MAX_RESTARTS
  const shutdownGraceMs = options.shutdownGraceMs ?? DEFAULT_SHUTDOWN_GRACE_MS

  let child: DatabaseHostChildProcess | null = null
  let ready = false
  let closed = false
  let unavailableReason: string | null = null
  let restartCount = 0
  let nextRequestId = 1
  const waiting: WaitingCall[] = []
  const pending = new Map<number, PendingCall>()

  function rejectEverything(reason: string) {
    while (waiting.length > 0) {
      waiting.shift()?.reject(new Error(reason))
    }

    for (const [id, entry] of pending) {
      clearTimeout(entry.timer)
      pending.delete(id)
      entry.reject(new Error(reason))
    }
  }

  function flushWaiting() {
    while (waiting.length > 0) {
      const next = waiting.shift()

      if (!next) {
        return
      }

      dispatch(next.message, next.resolve, next.reject)
    }
  }

  function dispatch(message: DbHostCallMessage, resolve: (value: unknown) => void, reject: (error: Error) => void) {
    const target = child

    if (!target) {
      reject(new Error('数据库宿主进程不存在'))
      return
    }

    const timer = setTimeout(() => {
      pending.delete(message.id)
      reject(new Error(`数据库调用超时（${requestTimeoutMs}ms）：${message.path}`))
      logger.error(`[db-host] 调用超时，重启宿主进程：${message.path}`)
      restartAfterTimeout()
    }, requestTimeoutMs)

    timer.unref?.()
    pending.set(message.id, { resolve, reject, timer })

    try {
      target.postMessage(message)
    } catch (error) {
      clearTimeout(timer)
      pending.delete(message.id)
      reject(new Error(errorMessage(error)))
    }
  }

  function handleMessageFrom(source: DatabaseHostChildProcess, message: unknown) {
    if (child !== source) {
      // 迟到的旧进程消息（已经被重启替换掉），丢掉。
      return
    }

    if (isDbHostReadyMessage(message)) {
      ready = true
      logger.info('[db-host] 数据库宿主进程就绪')
      flushWaiting()
      return
    }

    if (isDbHostInitFailedMessage(message)) {
      unavailableReason = `数据库宿主进程初始化失败：${message.error}`
      logger.error(`[db-host] ${unavailableReason}`)
      rejectEverything(unavailableReason)
      return
    }

    if (isDbHostLogMessage(message)) {
      logger[message.level](`[db-host] ${message.message}`)
      return
    }

    if (isDbHostResultMessage(message)) {
      const entry = pending.get(message.id)

      if (!entry) {
        return
      }

      pending.delete(message.id)
      clearTimeout(entry.timer)

      if (message.ok) {
        entry.resolve(message.result)
      } else {
        entry.reject(new Error(message.error))
      }
    }
  }

  function handleExitFrom(source: DatabaseHostChildProcess, code: number) {
    untrackHostChild(source)

    if (child !== source) {
      return
    }

    child = null
    ready = false

    const reason = `数据库宿主进程退出（exit code ${code}）`
    rejectEverything(reason)

    if (closed || unavailableReason) {
      return
    }

    if (restartCount < maxRestarts) {
      restartCount += 1
      logger.warn(`[db-host] ${reason}，正在重启（第 ${restartCount}/${maxRestarts} 次）`)

      if (!startHostSafely(`restart-${restartCount}`)) {
        return
      }

      return
    }

    unavailableReason = `${reason}，且已达最大重启次数 ${maxRestarts}`
    logger.error(`[db-host] ${unavailableReason}`)
  }

  function restartAfterTimeout() {
    if (closed) {
      return
    }

    const target = child
    child = null
    ready = false

    if (target) {
      untrackHostChild(target)

      try {
        target.kill()
      } catch {
        // 已经死了就算了
      }
    }

    if (restartCount < maxRestarts) {
      restartCount += 1
      logger.warn(`[db-host] 宿主无响应，正在重启（第 ${restartCount}/${maxRestarts} 次）`)
      startHostSafely(`timeout-restart-${restartCount}`)
      return
    }

    unavailableReason = `数据库宿主进程无响应，且已达最大重启次数 ${maxRestarts}`
    logger.error(`[db-host] ${unavailableReason}`)
    rejectEverything(unavailableReason)
  }

  function startHost(reason: string) {
    const forked = fork(entryPath)
    child = forked
    ready = false
    trackHostChild(forked)

    forked.on('message', (message: unknown) => handleMessageFrom(forked, message))
    forked.on('exit', (code: number) => handleExitFrom(forked, code))

    logger.info(`[db-host] 启动数据库宿主进程（${reason}）：${entryPath}`)

    const init = {
      type: 'init',
      databasePath: options.databasePath,
      runSmokeTest: options.runSmokeTest === true
    } satisfies DbHostInitMessage

    forked.postMessage(init)
  }

  function startHostSafely(reason: string): boolean {
    try {
      startHost(reason)
      return true
    } catch (error) {
      unavailableReason = errorMessage(error)
      logger.error(`[db-host] 无法启动数据库宿主进程：${unavailableReason}`)
      rejectEverything(unavailableReason)
      return false
    }
  }

  if (!startHostSafely('initial')) {
    throw new DatabaseHostUnavailableError(unavailableReason ?? '数据库宿主进程启动失败')
  }

  return {
    call(path, args) {
      if (closed) {
        return Promise.reject(new Error('数据库宿主客户端已关闭'))
      }

      if (unavailableReason) {
        return Promise.reject(new Error(`数据库宿主不可用：${unavailableReason}`))
      }

      const message: DbHostCallMessage = { type: 'call', id: nextRequestId, path, args }
      nextRequestId += 1

      return new Promise<unknown>((resolve, reject) => {
        if (!ready || !child) {
          waiting.push({ message, resolve, reject })
          return
        }

        dispatch(message, resolve, reject)
      })
    },

    close() {
      if (closed) {
        return
      }

      closed = true
      ready = false
      rejectEverything('数据库宿主客户端已关闭')

      const target = child
      child = null

      if (!target) {
        return
      }

      untrackHostChild(target)

      try {
        target.postMessage({ type: 'shutdown' } satisfies DbHostShutdownMessage)
      } catch {
        // 端口已经断了，直接 kill
      }

      // 先让子进程自己 close()（WAL checkpoint），再无条件 kill；unref 不拖住主进程退出。
      // （主进程提前退出时由 trackHostChild 的 process exit 钩子兜底）
      const timer = setTimeout(() => {
        try {
          target.kill()
        } catch {
          // 已经死了就算了
        }
      }, shutdownGraceMs)

      timer.unref?.()
    },

    isClosed() {
      return closed
    },

    getRestartCount() {
      return restartCount
    },

    getUnavailableReason() {
      return unavailableReason
    }
  }
}
