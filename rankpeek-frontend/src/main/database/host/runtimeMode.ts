/**
 * 数据库运行模式。
 *
 * - host-process：默认。Electron 主进程里把 better-sqlite3 放进 utilityProcess 宿主进程，
 *   主进程只做转发（见 remoteDatabase.ts 的 Proxy）。
 * - in-process：原来的实现。**测试/无 Electron 环境必须走这条**（node --test 下没有
 *   utilityProcess），出问题时也可以用它一键回退。
 *
 * 显式开关（优先级从高到低）：
 *   1. initLocalDatabase({ mode })          —— 代码里显式指定
 *   2. RANKPEEK_DB_MODE=in-process|host-process
 *   3. RANKPEEK_DB_INPROCESS=1              —— 一键回退开关
 *   4. 默认：Electron 主进程 → host-process；纯 Node（测试/脚本）→ in-process
 */
export type DatabaseRuntimeMode = 'in-process' | 'host-process'

export function resolveDatabaseRuntimeMode(explicit?: DatabaseRuntimeMode): DatabaseRuntimeMode {
  if (explicit === 'in-process' || explicit === 'host-process') {
    return explicit
  }

  const fromEnv = process.env.RANKPEEK_DB_MODE?.trim().toLowerCase()

  if (fromEnv === 'in-process' || fromEnv === 'host-process') {
    return fromEnv
  }

  if (process.env.RANKPEEK_DB_INPROCESS === '1') {
    return 'in-process'
  }

  return isElectronMainProcess() ? 'host-process' : 'in-process'
}

/**
 * 是否是 Electron 主进程。
 * 同时要求 require 存在：node --test 下 process.versions.electron 不存在，
 * 但即使有人手工塞了它，ESM 里没有 require 也起不了 utilityProcess，照样退回进程内。
 */
export function isElectronMainProcess(): boolean {
  return typeof process.versions?.electron === 'string' && typeof require === 'function'
}
