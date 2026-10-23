import {
  DB_HOST_IN_PROCESS_ONLY_MEMBERS,
  DB_HOST_NAMESPACE_METHODS,
  DB_HOST_ROOT_METHODS
} from './protocol.ts'
import type { LocalDatabase } from '../types.ts'

/** 远程模式下的调用通道（由 hostClient 提供；测试里换成假宿主）。 */
export interface RemoteDatabaseHost {
  call(path: string, args: unknown[]): Promise<unknown>
}

export interface RemoteLocalDatabaseOptions {
  /** 主进程本来就知道库文件在哪（子进程用它初始化），直接返回给调用方。 */
  databasePath: string
  /** db.close() 时调用（关掉宿主进程）。 */
  close?: () => void
}

export class RemoteDatabaseUnsupportedError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'RemoteDatabaseUnsupportedError'
  }
}

/** 这些属性不能返回函数，否则 Proxy 会被当成 thenable / 被 util.inspect 玩坏。 */
const PASSTHROUGH_PROPERTIES = new Set(['then', 'catch', 'finally', 'toJSON', 'inspect'])

/**
 * 远程模式的 LocalDatabase 代理层。
 *
 * 目标：ipcHandlers.ts 里那 29 处 `db.accounts.upsertAccount(...)` / `db.runStorageRetention()`
 * 一行都不用改 —— Proxy 把属性访问翻译成 callHost('accounts.upsertAccount', args)。
 *
 * 两种形状都要支持：
 *   db.accounts.upsertAccount(input)   → call('accounts.upsertAccount', [input])
 *   db.runStorageRetention()           → call('runStorageRetention', [])
 *
 * 白名单来自 protocol.ts：没列进去的成员直接抛错，避免"拼错方法名 → 静默 undefined → 运行期才炸"。
 */
export function createRemoteLocalDatabase(
  host: RemoteDatabaseHost,
  options: RemoteLocalDatabaseOptions
): LocalDatabase {
  const namespaceCache = new Map<string, unknown>()

  function createNamespaceProxy(namespace: string): unknown {
    const methods = (DB_HOST_NAMESPACE_METHODS as Record<string, readonly string[] | undefined>)[namespace] ?? []

    return new Proxy({}, {
      get(_target, property) {
        if (typeof property === 'symbol' || PASSTHROUGH_PROPERTIES.has(property)) {
          return undefined
        }

        const inProcessOnly = DB_HOST_IN_PROCESS_ONLY_MEMBERS[`${namespace}.${property}`]

        if (inProcessOnly) {
          throw new RemoteDatabaseUnsupportedError(`${namespace}.${property} 不可用于远程模式：${inProcessOnly}`)
        }

        if (!methods.includes(property)) {
          throw new RemoteDatabaseUnsupportedError(`未知的数据库方法：${namespace}.${property}`)
        }

        return (...args: unknown[]) => host.call(`${namespace}.${property}`, args)
      }
    })
  }

  return new Proxy({}, {
    get(_target, property) {
      if (typeof property === 'symbol' || PASSTHROUGH_PROPERTIES.has(property)) {
        return undefined
      }

      if (property === 'databasePath') {
        return options.databasePath
      }

      const inProcessOnly = DB_HOST_IN_PROCESS_ONLY_MEMBERS[property]

      if (inProcessOnly) {
        throw new RemoteDatabaseUnsupportedError(`${property} 不可用于远程模式：${inProcessOnly}`)
      }

      if (property === 'close') {
        return () => {
          options.close?.()
        }
      }

      if ((DB_HOST_ROOT_METHODS as readonly string[]).includes(property)) {
        return (...args: unknown[]) => host.call(property, args)
      }

      const methods = (DB_HOST_NAMESPACE_METHODS as Record<string, readonly string[] | undefined>)[property]

      if (methods) {
        const cached = namespaceCache.get(property)

        if (cached) {
          return cached
        }

        const created = createNamespaceProxy(property)
        namespaceCache.set(property, created)

        return created
      }

      throw new RemoteDatabaseUnsupportedError(`未知的数据库成员：${property}`)
    }
  }) as unknown as LocalDatabase
}
