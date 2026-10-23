import { errorMessage, isDbHostCallMessage, isDbHostInitMessage, isSupportedDatabaseMethodPath, splitDatabaseMethodPath } from './protocol.ts'
import type { DbHostCallMessage, DbHostInitMessage, DbHostResponse } from './protocol.ts'
import type { LocalDatabase, LocalDatabaseLogger } from '../types.ts'

export interface DbHostDispatcherOptions {
  logger: LocalDatabaseLogger
  /** 打开（并迁移）真实数据库。宿主进程里传 initLocalDatabase(..., { mode: 'in-process' })。 */
  openDatabase(databasePath: string, runSmokeTest: boolean): LocalDatabase
  /** 关闭数据库连接（进程退出/收到 shutdown 时）。 */
  closeDatabase(): void
}

export interface DbHostDispatcher {
  isInitialized(): boolean
  /** 处理一条来自主进程的消息；返回要回给主进程的响应（shutdown 返回 null，由调用方退出进程）。 */
  handle(message: unknown): DbHostResponse | null
  dispose(): void
}

/**
 * 宿主进程侧的请求分发：把 { id, path, args } 翻译成对真实 LocalDatabase 的调用。
 *
 * 这里保持"纯"：不 import electron、不直接碰 better-sqlite3，
 * openDatabase/closeDatabase 由入口注入，于是 node --test 可以拿一个假数据库验证协议。
 */
export function createDbHostDispatcher(options: DbHostDispatcherOptions): DbHostDispatcher {
  let database: LocalDatabase | null = null

  function resolveMethod(path: string): ((...args: unknown[]) => unknown) | null {
    const current = database

    if (!current || !isSupportedDatabaseMethodPath(path)) {
      return null
    }

    const { namespace, method } = splitDatabaseMethodPath(path)

    if (!namespace) {
      const root = current as unknown as Record<string, unknown>
      const rootMethod = root[method]

      return typeof rootMethod === 'function'
        ? (rootMethod as (...args: unknown[]) => unknown).bind(current)
        : null
    }

    const target = (current as unknown as Record<string, unknown>)[namespace]

    if (!target || typeof target !== 'object') {
      return null
    }

    const namespaceMethod = (target as Record<string, unknown>)[method]

    return typeof namespaceMethod === 'function'
      ? (namespaceMethod as (...args: unknown[]) => unknown).bind(target)
      : null
  }

  function handleInit(message: DbHostInitMessage): DbHostResponse {
    try {
      database = options.openDatabase(message.databasePath, message.runSmokeTest === true)
      options.logger.info(`[db-host] local database ready: ${message.databasePath}`)

      return { type: 'ready' }
    } catch (error) {
      const message_ = errorMessage(error)
      options.logger.error(`[db-host] local database init failed: ${message_}`)

      return { type: 'init-failed', error: message_ }
    }
  }

  function handleCall(message: DbHostCallMessage): DbHostResponse {
    if (!database) {
      return {
        type: 'result',
        id: message.id,
        ok: false,
        error: `Database host received a call before init: ${message.path}`
      }
    }

    const method = resolveMethod(message.path)

    if (!method) {
      return {
        type: 'result',
        id: message.id,
        ok: false,
        error: `Unsupported database method: ${message.path}`
      }
    }

    try {
      return { type: 'result', id: message.id, ok: true, result: method(...message.args) }
    } catch (error) {
      return { type: 'result', id: message.id, ok: false, error: errorMessage(error) }
    }
  }

  return {
    isInitialized() {
      return database !== null
    },

    handle(message) {
      if (isDbHostInitMessage(message)) {
        return handleInit(message)
      }

      if (isDbHostCallMessage(message)) {
        return handleCall(message)
      }

      return null
    },

    dispose() {
      if (!database) {
        return
      }

      database = null

      try {
        options.closeDatabase()
      } catch (error) {
        options.logger.warn(`[db-host] closing the local database failed: ${errorMessage(error)}`)
      }
    }
  }
}
