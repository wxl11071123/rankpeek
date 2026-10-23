/**
 * 渲染进程的低频轮询工具。
 *
 * 背景：渲染层以前用 setInterval 每 4~5 秒轮询一次后端（连接状态/对局会话/悬浮窗状态），
 * 和后端自己的 5 秒 LCU 轮询叠加后，同一批数据被反复请求。这里统一成：
 *
 * 1. 窗口不可见（document.hidden：最小化/收起到托盘）时不再发包；
 * 2. 重新可见时立即补一次，随后按 intervalMs 继续；
 * 3. 每个数据源只保留一个定时器 —— 重复 start() 是幂等的，不会叠出第二个轮询。
 *
 * 轮询只是「事件推送 + 手动刷新」之外的兜底，所以间隔可以放宽到 15~30 秒；
 * 页面上显示的数据含义不变，只是兜底刷新变慢（事件到达仍会立刻更新）。
 */

export interface PollingEnvironment {
  isHidden(): boolean
  addVisibilityChangeListener(listener: () => void): void
  removeVisibilityChangeListener(listener: () => void): void
  setInterval(callback: () => void, delayMs: number): ReturnType<typeof setInterval>
  clearInterval(handle: ReturnType<typeof setInterval>): void
}

export interface VisibilityAwarePolling {
  start(): void
  stop(): void
  /** 立即执行一次（窗口可见时），用于事件兜底/手动刷新。 */
  poke(): void
}

const browserPollingEnvironment: PollingEnvironment = {
  isHidden: () => typeof document !== 'undefined' && document.hidden === true,
  addVisibilityChangeListener: (listener) => {
    document.addEventListener('visibilitychange', listener)
  },
  removeVisibilityChangeListener: (listener) => {
    document.removeEventListener('visibilitychange', listener)
  },
  setInterval: (callback, delayMs) => setInterval(callback, delayMs),
  clearInterval: (handle) => clearInterval(handle)
}

export function createVisibilityAwarePolling(
  task: () => void,
  intervalMs: number,
  environment: PollingEnvironment = browserPollingEnvironment
): VisibilityAwarePolling {
  let timer: ReturnType<typeof setInterval> | null = null
  let removeVisibilityListener: (() => void) | null = null

  const runIfVisible = () => {
    if (environment.isHidden()) {
      return
    }
    task()
  }

  const handleVisibilityChange = () => {
    if (environment.isHidden()) {
      return
    }
    // 回到前台先补一次，不用等下一个 interval。
    runIfVisible()
  }

  return {
    start() {
      if (timer !== null) {
        return
      }

      timer = environment.setInterval(runIfVisible, intervalMs)

      if (!removeVisibilityListener) {
        environment.addVisibilityChangeListener(handleVisibilityChange)
        removeVisibilityListener = () => {
          environment.removeVisibilityChangeListener(handleVisibilityChange)
        }
      }
    },

    stop() {
      if (timer !== null) {
        environment.clearInterval(timer)
        timer = null
      }

      removeVisibilityListener?.()
      removeVisibilityListener = null
    },

    poke() {
      runIfVisible()
    }
  }
}
