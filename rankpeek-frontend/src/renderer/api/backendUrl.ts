/**
 * 后端基地址 —— **运行时**取，不写死端口。
 *
 * 为什么：8080 在用户机器上容易被占（Docker / Jenkins / 上次没退干净的 RankPeek 自己），
 * 主进程会挑一个能用的（8080~8120，**8080 优先**）并通过 additionalArguments 传给
 * preload，preload 暴露成 `window.electronAPI.backendPort`。
 *
 * 取不到就退回 8080：开发和"主进程还没挑端口"这两种情况都是它，行为跟以前一致。
 */
export function getBackendPort(): number {
  // **必须判 `typeof window`**：这个模块被纯 Node 的单元测试直接引用（没有 window），
  // 直接写 window.electronAPI 会抛 ReferenceError（实测踩过）。
  if (typeof window === 'undefined') {
    return 8080
  }
  const port = (window as unknown as { electronAPI?: { backendPort?: number } }).electronAPI
    ?.backendPort
  return typeof port === 'number' && Number.isInteger(port) && port > 0 ? port : 8080
}

/** 后端根地址，例如 `http://127.0.0.1:8080`。 */
export function backendBaseUrl(): string {
  return `http://127.0.0.1:${getBackendPort()}`
}

/** 后端 API 前缀，例如 `http://127.0.0.1:8080/api/v1`。 */
export function apiBaseUrl(): string {
  return backendBaseUrl() + '/api/v1'
}
