/**
 * 主进程 ↔ 数据库宿主进程（Electron utilityProcess）的消息协议。
 *
 * 为什么用 utilityProcess 而不是 worker_threads：
 * - better-sqlite3 是同步 C++ 插件，跑在 worker_threads 里同样会占住**主进程**的
 *   同一个事件循环（worker 的 JS 是独立 isolate，但 native 调用回主线程的调度、
 *   以及 V8 isolate 共享的进程内存/GC 都会互相影响，实测卡顿依然存在）；
 * - utilityProcess 是独立的操作系统进程 + 独立的事件循环 + 独立的 V8 堆：
 *   大查询（listMatchRecordsByAccount / exportMemory / getMemoryStats / runStorageRetention）
 *   再慢也只是让宿主进程忙，主进程继续跑窗口/IPC/鼠标事件；
 * - 崩溃隔离：SQLite 或插件把子进程搞挂，主进程只收到一个 exit 事件，按需重启即可；
 * - 官方 API（Electron 22+，本项目 Electron 28），MessagePort 结构化克隆，不需要额外依赖。
 *
 * 本文件只有类型、常量与纯函数：不 import electron、不碰 better-sqlite3，
 * 因此 node --test（无 Electron 环境）可以直接引用它做转发测试。
 */

export const DB_HOST_SERVICE_NAME = 'RankPeek Local Database'

/** 命名空间方法白名单（db.accounts.xxx / db.matches.xxx / db.aiAnalyses.xxx）。 */
export const DB_HOST_NAMESPACE_METHODS = {
  accounts: [
    'upsertAccount',
    'getAccountByPuuid',
    'listAccounts',
    'setLastSelectedAccount',
    'getLastSelectedAccount'
  ],
  matches: [
    'upsertMatchRecord',
    'upsertMatchRecords',
    'listMatchRecordsByAccount',
    'getMatchDetail',
    'upsertMatchDetail'
  ],
  aiAnalyses: [
    'saveAnalysisResult',
    'listAnalysisResultsByAccount',
    'getAnalysisResultById',
    'findAnalysisByInputHash',
    'deleteAnalysisResultsByAccount',
    'getMemoryStats',
    'exportMemory',
    'listAnalysisResultsPage'
  ]
} as const

/** 顶层方法白名单（db.runStorageRetention() / db.getStorageHealthStats()）。 */
export const DB_HOST_ROOT_METHODS = ['runStorageRetention', 'getStorageHealthStats'] as const

/**
 * 只在进程内模式成立、远程模式下必须明确报错的成员。
 * 宁可在 Proxy 上抛一个看得懂的错，也不要静默返回错的东西。
 */
export const DB_HOST_IN_PROCESS_ONLY_MEMBERS: Record<string, string> = {
  connection: 'connection（原始 better-sqlite3 句柄）只在进程内模式可用；远程模式下查询跑在宿主进程里，主进程没有句柄',
  'aiAnalyses.iterateAnalysisResultsByAccount': 'Generator 无法跨进程传递；远程模式请改用 aiAnalyses.listAnalysisResultsPage(accountPuuid, cursor, batchSize)'
}

export type DbHostLogLevel = 'info' | 'warn' | 'error'

/** 主进程 → 宿主进程 */
export interface DbHostInitMessage {
  type: 'init'
  databasePath: string
  runSmokeTest: boolean
}

export interface DbHostCallMessage {
  type: 'call'
  id: number
  path: string
  args: unknown[]
}

export interface DbHostShutdownMessage {
  type: 'shutdown'
}

export type DbHostRequest = DbHostInitMessage | DbHostCallMessage | DbHostShutdownMessage

/** 宿主进程 → 主进程 */
export interface DbHostReadyMessage {
  type: 'ready'
}

export interface DbHostInitFailedMessage {
  type: 'init-failed'
  error: string
}

export type DbHostResultMessage = {
  type: 'result'
  id: number
  ok: true
  result: unknown
} | {
  type: 'result'
  id: number
  ok: false
  error: string
}

export interface DbHostLogMessage {
  type: 'log'
  level: DbHostLogLevel
  message: string
}

export type DbHostResponse = DbHostReadyMessage | DbHostInitFailedMessage | DbHostResultMessage | DbHostLogMessage

/** 子进程侧 process.parentPort 的最小结构（只声明我们用到的部分，避免依赖 electron 类型）。 */
export interface DbHostParentPort {
  postMessage(message: unknown): void
  on(event: 'message', listener: (event: { data: unknown }) => void): unknown
  on(event: 'close', listener: () => void): unknown
}

export function splitDatabaseMethodPath(path: string): { namespace: string | null; method: string } {
  const separatorIndex = path.indexOf('.')

  if (separatorIndex < 0) {
    return { namespace: null, method: path }
  }

  return {
    namespace: path.slice(0, separatorIndex),
    method: path.slice(separatorIndex + 1)
  }
}

export function isSupportedDatabaseMethodPath(path: string): boolean {
  const { namespace, method } = splitDatabaseMethodPath(path)

  if (!namespace) {
    return (DB_HOST_ROOT_METHODS as readonly string[]).includes(method)
  }

  const methods = (DB_HOST_NAMESPACE_METHODS as Record<string, readonly string[] | undefined>)[namespace]

  return Array.isArray(methods) && methods.includes(method)
}

export function listDatabaseMethodPaths(): string[] {
  const rootPaths = DB_HOST_ROOT_METHODS.map(method => method as string)
  const namespacePaths = Object.entries(DB_HOST_NAMESPACE_METHODS).flatMap(([namespace, methods]) => (
    (methods as readonly string[]).map(method => `${namespace}.${method}`)
  ))

  return [...rootPaths, ...namespacePaths]
}

export function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/**
 * 任何带数字 id + 字符串 path + args 数组的消息都当成一次方法调用
 * （与设计约定一致：{ id, path, args }）。
 */
export function isDbHostCallMessage(value: unknown): value is DbHostCallMessage {
  return isRecord(value)
    && typeof value.id === 'number'
    && Number.isInteger(value.id)
    && typeof value.path === 'string'
    && Array.isArray(value.args)
}

export function isDbHostInitMessage(value: unknown): value is DbHostInitMessage {
  return isRecord(value) && value.type === 'init' && typeof value.databasePath === 'string'
}

export function isDbHostShutdownMessage(value: unknown): value is DbHostShutdownMessage {
  return isRecord(value) && value.type === 'shutdown'
}

export function isDbHostReadyMessage(value: unknown): value is DbHostReadyMessage {
  return isRecord(value) && value.type === 'ready'
}

export function isDbHostInitFailedMessage(value: unknown): value is DbHostInitFailedMessage {
  return isRecord(value) && value.type === 'init-failed' && typeof value.error === 'string'
}

export function isDbHostResultMessage(value: unknown): value is DbHostResultMessage {
  return isRecord(value)
    && value.type === 'result'
    && typeof value.id === 'number'
    && (value.ok === true || (value.ok === false && typeof value.error === 'string'))
}

export function isDbHostLogMessage(value: unknown): value is DbHostLogMessage {
  return isRecord(value)
    && value.type === 'log'
    && typeof value.message === 'string'
    && (value.level === 'info' || value.level === 'warn' || value.level === 'error')
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}
