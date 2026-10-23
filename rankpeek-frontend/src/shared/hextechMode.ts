/**
 * 「当前是不是海斗对局」的唯一判定。
 *
 * 放在 shared/ 是因为主进程（hextechGameWatcher 决定起不起贴片）和渲染进程
 * （OverlayView 决定跑不跑 OCR）都要用同一套口径 —— 两边各写一份迟早会漂。
 *
 * 为什么以 gameMode 为准而不是 queueId：**自定义海斗的 queueId 是 0**，
 * 只认 2400 会漏掉自定义房；gameMode 才是稳定的那个。queueId 只在 gameMode 拿不到时兜底。
 */

/** 海斗的 gameMode（LCU 与 Live Client API 用的是同一个值）。 */
export const HEXTECH_GAME_MODE = 'KIWI'

/** 海斗的匹配队列 id（自定义房另算，所以只能当兜底）。 */
export const HEXTECH_QUEUE_ID = 2400

/**
 * 国服**自定义海斗**的队列 id。
 *
 * 实测（用户实机日志 2026-10-14 23:53，国服自定义海斗）：
 * - `gameData.gameMode` **不下发**（后端拿到的是 null，不是空串）
 * - `gameData.queue.id` = **3270**（不是匹配的 2400）
 *
 * 两个判据同时落空，于是**每一道模式门控都判"这不是海斗"**：贴片窗口起不来、
 * 选人侧边栏不弹、整局一条 `[ocr]` 都没有。日志里的原话：
 * `模式门控否掉：phase=InProgress queueId=3270 gameMode=-`。
 *
 * 旧注释写"自定义海斗的 queueId 是 0"—— 那是国际服的口径，国服不成立。
 */
export const HEXTECH_QUEUE_ID_CUSTOM_CN = 3270

/** 认得出是海斗的队列 id。 */
const HEXTECH_QUEUE_IDS: number[] = [HEXTECH_QUEUE_ID, HEXTECH_QUEUE_ID_CUSTOM_CN]

export interface HextechModeInfo {
  queueId?: number | null
  gameMode?: string | null
}

function normalizeMode(gameMode: unknown): string {
  return String(gameMode ?? '').trim().toUpperCase()
}

function normalizeQueueId(queueId: unknown): number | null {
  if (queueId === null || queueId === undefined || queueId === '') {
    return null
  }
  const id = Number(queueId)
  return Number.isFinite(id) && id > 0 ? id : null
}

/**
 * 模式信息到底拿没拿到。
 *
 * 用来区分两种情况：**确认不是海斗**，和**压根不知道**（后端字段缺失 / LCU 没连上）。
 * 两者 {@link isHextechMode} 都返回 false，但调用方对它们的处理应该不同。
 */
export function hasHextechModeInfo(info: HextechModeInfo | null | undefined): boolean {
  if (!info) {
    return false
  }
  return normalizeMode(info.gameMode) !== '' || normalizeQueueId(info.queueId) !== null
}

/** 严格判定：只有确认是海斗才返回 true。 */
export function isHextechMode(info: HextechModeInfo | null | undefined): boolean {
  if (!info) {
    return false
  }
  const mode = normalizeMode(info.gameMode)
  if (mode) {
    return mode === HEXTECH_GAME_MODE
  }
  const queueId = normalizeQueueId(info.queueId)
  return queueId !== null && HEXTECH_QUEUE_IDS.includes(queueId)
}

/**
 * 门控的最终口径：**这一局该不该跑海斗 OCR**。
 *
 * 拿不到模式信息时**保守放行**（fail-open）—— 否则后端字段一旦缺失，整个功能就
 * 静默失效了，那比多烧点 CPU 更糟。调用方要把这种情况记进日志，
 * 好确认 `gameData.gameMode` 到底有没有下发。
 */
export function shouldRunHextechOcr(info: HextechModeInfo | null | undefined): boolean {
  if (!hasHextechModeInfo(info)) {
    return true
  }
  return isHextechMode(info)
}
