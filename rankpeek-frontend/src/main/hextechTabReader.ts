/**
 * 游戏内 TAB 只读检测 —— **进程内轮询**。
 *
 * 【为什么必须管理员权限】LoL 由 LeagueClientUx（管理员）拉起，游戏进程是**高完整性**的。
 * 实测（2026-10-14，同一台机器）：
 *   普通权限 GetAsyncKeyState → 游戏前台**读不到 TAB**
 *   高权限探针               → 读得到按下与持续按住
 * 这不是"钩子被拦"，是 Windows 不允许低完整性进程读取高完整性前台窗口的按键状态。
 *
 * 【为什么不在运行中提权 —— 这是发版阻断级的设计约束】
 * 运行中提权只能靠 \`Start-Process -Verb RunAs\`，那会**弹 UAC**；
 * 而它能触发的时机只有"进对局那一刻"，弹框会把游戏切出前台 ——
 * 比"功能缺失"严重得多（开发机 ConsentPromptBehaviorAdmin=0 是静默提权，
 * 所以这个坑在本机永远看不到，玩家会看到）。
 *
 * 所以这里**只检测、不提权**：不是管理员就静默降级 ——
 *   面板照常按识别结果出现（detected）
 *   面板照常能点（悬停唤醒，与权限无关）
 *   只是少了"按 TAB 主动唤出"这一个入口
 *
 * 【合规】只读查询按键状态：不挂钩子、不模拟输入、不注入进程、不注册全局快捷键。
 * TAB 照常送到游戏，记分板不受影响。
 */
import { stepHextechTab } from '../shared/hextechTab.ts'

/**
 * 轮询间隔。GetAsyncKeyState 是**瞬时状态、不 latch**：按下的时间短于一个轮询周期
 * 就整个漏掉（实测 50ms 时 3 次 20ms 轻点只读到 1 次）。10ms 足够，
 * 成本是每秒 100 次极便宜的 native 调用（微秒级）。
 */
const TAB_POLL_MS = 10

/**
 * 非游戏内的轮询间隔。
 *
 * 【2026-10-18 性能修复】原来是固定 10ms（100Hz）一直跑 —— 在大厅、桌面、甚至游戏
 * 已经退出之后都还在每秒读 100 次键。但**只有游戏内那几十秒才需要这个频率**
 * （原因见上面的 latch 说明）。所以改成自适应：
 *   - 游戏内（面板可见且有内容）：10ms，行为与改动前完全一致
 *   - 其它时候：200ms —— 只为发现"又回到游戏内了"，成本降到 1/20
 * 判据由调用方通过 options.isActive 提供；**不给就按"一直活跃"处理**（行为不变）。
 */
const TAB_POLL_IDLE_MS = 200

/** \`GetAsyncKeyState\` 只对左右专用修饰键（VK_LCONTROL 等）不可靠；TAB 没有这个问题。 */
const VK_TAB = 0x09

export type TabAvailabilityReason = 'ok' | 'not-elevated' | 'probe-failed'

export interface TabKeyWatcher {
  /** 功能是否可用；不可用时 stop 是空函数。 */
  available: boolean
  reason: TabAvailabilityReason
  stop: () => void
}

let elevatedCache: boolean | null = null

/**
 * 当前进程是不是以管理员身份运行。
 *
 * 用 \`shell32.IsUserAnAdmin()\`（koffi 已经在 \`leagueWindow.ts\` 里用了同一套加载方式）。
 * 它返回 true 当且仅当**进程令牌已提权** —— 正好是我们要判的东西：
 * 非提权的管理员账号（UAC 未确认）也会返回 false，而那正是"读不到键"的情形。
 *
 * 判不出来时**按非管理员处理**（保守）：宁可少一个入口，也不要在玩家进对局时弹 UAC。
 */
export function isProcessElevated(): boolean {
  if (elevatedCache !== null) {
    return elevatedCache
  }
  try {
    const koffi = require('koffi')
    const shell32 = koffi.load('shell32.dll')
    const isUserAnAdmin = shell32.func('bool __stdcall IsUserAnAdmin()')
    elevatedCache = Boolean(isUserAnAdmin())
  } catch (error) {
    console.warn('[tab] 判断管理员权限失败，按非管理员处理：' + String(error))
    elevatedCache = false
  }
  return elevatedCache
}

/** 只给测试用：清掉权限判定缓存。 */
export function resetElevationCacheForTest(): void {
  elevatedCache = null
}

let getAsyncKeyState: ((vk: number) => number) | null = null
let probeTried = false

function ensureProbe(): boolean {
  if (probeTried) {
    return getAsyncKeyState !== null
  }
  probeTried = true
  try {
    const koffi = require('koffi')
    const user32 = koffi.load('user32.dll')
    getAsyncKeyState = user32.func('short __stdcall GetAsyncKeyState(int vKey)')
  } catch (error) {
    getAsyncKeyState = null
    console.warn('[tab] 读键接口不可用：' + String(error))
  }
  return getAsyncKeyState !== null
}

/**
 * 启动 TAB 检测。**非管理员时直接返回不可用，不做任何提权尝试。**
 *
 * onState 只在按下/松开的**边沿**被调用（按住期间不重复上报）。
 */
export interface TabKeyWatcherOptions {
  /**
   * 现在是不是"需要 10ms 高频"的时候（游戏内）。
   *
   * 省略时按一直活跃处理 —— 老的调用方/测试行为不变。
   */
  isActive?: () => boolean
}

export function startTabKeyWatcher(onState: (held: boolean) => void, options: TabKeyWatcherOptions = {}): TabKeyWatcher {
  if (!isProcessElevated()) {
    console.log('[tab] 非管理员运行：TAB 唤出关闭（面板仍会按识别结果出现、照常可点）')
    return { available: false, reason: 'not-elevated', stop: () => {} }
  }
  if (!ensureProbe() || !getAsyncKeyState) {
    return { available: false, reason: 'probe-failed', stop: () => {} }
  }
  console.log('[tab] 已提权，进程内只读轮询 TAB（不挂钩子、不注册热键，记分板不受影响）')
  const probe = getAsyncKeyState
  const isActive = options.isActive ?? (() => true)
  let held = false
  let timer: ReturnType<typeof setTimeout> | null = null

  const tick = () => {
    timer = null
    let down = false
    try {
      down = (probe(VK_TAB) & 0x8000) !== 0
    } catch {
      down = false
    }
    const step = stepHextechTab(held, down)
    if (step.changed) {
      held = step.held
      onState(held)
    }
    // 自调度：按当前是否需要高频决定下一拍（见 TAB_POLL_IDLE_MS 的说明）
    let active = true
    try {
      active = isActive()
    } catch {
      active = true
    }
    timer = setTimeout(tick, active ? TAB_POLL_MS : TAB_POLL_IDLE_MS)
  }

  timer = setTimeout(tick, TAB_POLL_MS)
  return {
    available: true,
    reason: 'ok',
    stop: () => {
      if (timer) {
        clearTimeout(timer)
        timer = null
      }
    }
  }
}
