import { BrowserWindow, screen, type Rectangle } from 'electron'
import { existsSync, promises as fsPromises, readFileSync } from 'node:fs'
import { computeDockBounds, findLeagueClientBounds } from './leagueWindow'
import { isProcessElevated, startTabKeyWatcher, type TabKeyWatcher } from './hextechTabReader'
import { stepHextechTab } from '../shared/hextechTab.ts'

/**
 * 海斗助手窗口：两种形态，各自一个窗口。
 *
 * - **选人助手**（champ-select）：**跟 OP.GG 窗口一样的普通窗口** ——
 *   `frame: false` + `transparent: false` + `thickFrame: true`，所以有原生的
 *   边框拖拽调整大小；位置和大小记在 `hextech-overlay-bounds.json` 里，
 *   下次打开还在原地。不置顶（选人时玩家要看客户端）。
 * - **局内贴片**（in-game）：透明置顶的窄窗口，三块面板贴在三张强化卡正上方，
 *   尺寸固定（要对齐卡片），不参与拖拽调整。
 *
 * 注意（Windows）：LOL 若运行在「全屏」独占模式，置顶窗口可能被盖住；
 * 建议玩家在游戏设置里使用「无边框窗口」模式。
 */
export const HEXTECH_OVERLAY_HASH = '/overlay'

export type HextechOverlayMode = 'champ-select' | 'in-game'

const ASSISTANT_WIDTH = 580
const ASSISTANT_HEIGHT = 480
const ASSISTANT_MIN_WIDTH = 240
const ASSISTANT_MIN_HEIGHT = 260
/** 贴客户端旁边的默认宽度（WeGame 侧栏那种窄条，用户说这个宽度最合适）。 */
const DOCK_WIDTH = 265
/** 贴边时和客户端留的缝。 */
const DOCK_GAP = 0
const OVERLAY_MARGIN = 24

/**
 * 局内面板的位置：**右侧、垂直居中、窄、限高**。
 *
 * 为什么不做成压在卡片上方那条横杠：面板要放"四个阶段槽位 + 组合推荐 + 装备推荐"
 * 三块内容，横条塞不下；而且横条压在卡片上会挡到强化卡的说明文字。
 *
 * 三条硬约束：
 * - 宽度固定 272px（表格要能对齐，不能跟着分辨率缩）
 * - 右边距 12px
 * - **不能盖住小地图**：右下角那块留出 20% 屏高，面板底边只能到那里
 */
/**
 * 小地图预留：**屏幕高度的一个比例**，面板底边不许越过这条线。
 *
 * 为什么是 0.26 而不是更小：小地图是**游戏内可调大小**的设置（默认大约 0.21~0.24 屏高），
 * 我们没有可靠的读数来源 —— 手头也没有一张真实对局的全屏截图可以量。
 * 所以这里取一个覆盖到"偏大"那一档的界，宁可面板上移一点，也不压到小地图。
 * 如果玩家把地图调到特别大仍然被压到，这里是唯一要改的数。
 */
const MINIMAP_RESERVE = 0.26
/**
 * 顶部横条窗口的几何（相对屏幕，原 IN_GAME_STRIP 的值）。
 * 位置对齐游戏里那三张强化卡的正上方 —— 这是它唯一的用处。
 */
const IN_GAME_STRIP = { x: 0.227, y: 0.026, width: 0.546, height: 0.138 }
/** 上次回报的面板内容高度（只在明显变化时打日志，别刷屏）。 */
let lastReportedContentHeight = -1

/**
 * 面板宽度 272 = 原来的 320 × 0.85。
 *
 * 实机反馈：320 会**稍微压到计分板**（按住 TAB 时游戏自己的记分板会铺满屏幕中部）。
 * 窄 15% 之后让开了那一条。
 *
 * **改这个数必须同步改 OverlayView.vue 里 `.ingame-panel` 的 `width`** ——
 * 主进程这里决定窗口并集（横条 ∪ 面板），CSS 那里决定面板画多宽；
 * 两边不一致就会出现"窗口比面板宽一截"或者"面板被窗口裁掉"。
 */
const IN_GAME_PANEL = { width: 272, right: 12, maxHeight: 640, topMargin: 8, minimapReserve: MINIMAP_RESERVE }

/**
 * 局内面板的窗口矩形（主显示器坐标系）。
 *
 * @param contentHeight 渲染层量出来的内容高度。**给了就自适应**（窗口贴着内容），
 *        不给就用上限（窗口刚创建、还没量过时）。用户反馈"总限制高度很奇怪"，
 *        所以不再用固定 640 —— 唯一的上限是"小地图以上那块空间"。
 */
function inGamePanelBounds(size: { width: number; height: number }, contentHeight?: number): Rectangle {
  const width = Math.min(IN_GAME_PANEL.width, Math.max(200, size.width - 24))
  const available =
    Math.round(size.height * (1 - IN_GAME_PANEL.minimapReserve)) - IN_GAME_PANEL.topMargin * 2
  const height =
    contentHeight && contentHeight > 0
      ? Math.max(120, Math.min(available, Math.round(contentHeight)))
      : Math.max(240, Math.min(IN_GAME_PANEL.maxHeight, available))
  const x = Math.max(0, size.width - width - IN_GAME_PANEL.right)
  const bottomLimit = Math.round(size.height * (1 - IN_GAME_PANEL.minimapReserve))
  // **垂直居中**（用户要求），再夹到"底边不进小地图"里
  const centered = Math.round((size.height - height) / 2)
  const y = Math.max(IN_GAME_PANEL.topMargin, Math.min(centered, bottomLimit - height))
  return { x, y, width, height }
}

/**
 * 局内窗口几何：**横条 + 面板的并集**。
 *
 * 为什么合成一个窗口：横条单独开窗口时，实测在游戏里"渲染着、isVisible=true、置顶、",
 * 但就是不出现在屏幕上（诊断 B 证明与位置无关，配置又和旧版逐行一致）。
 * 而面板那个窗口是能正常显示的 —— 所以让一个窗口同时覆盖两块区域，
 * 横条变成窗口内的一块绝对定位区域，绕开这个问题。
 *
 * 抓屏不受影响：BitBlt 用的是 SRCCOPY（不含 CAPTUREBLT），**不会抓到分层窗口**。
 */
function inGameUnionBounds(size: { width: number; height: number }): Rectangle {
  const stripLeft = Math.round(size.width * IN_GAME_STRIP.x)
  const stripTop = Math.round(size.height * IN_GAME_STRIP.y)
  const stripRight = stripLeft + Math.round(size.width * IN_GAME_STRIP.width)
  const panel = inGamePanelBounds(size)
  const left = Math.min(stripLeft, panel.x)
  const top = Math.min(stripTop, panel.y)
  const right = Math.max(stripRight, panel.x + panel.width)
  // 底边取小地图上限：面板的底边就在那里，窗口必须盖住它
  const bottom = Math.max(stripTop + Math.round(size.height * IN_GAME_STRIP.height), Math.round(size.height * (1 - MINIMAP_RESERVE)))
  return { x: left, y: top, width: right - left, height: bottom - top }
}

export interface HextechOverlayOptions {
  isDev: boolean
  devUrl: string
  rendererFile: string
  preloadPath: string
  iconPath?: string
  /** 窗口大小记忆文件（跟 OP.GG 一样存在 userData 下）。 */
  boundsFile?: string
}

let assistantWindow: BrowserWindow | null = null
let inGameWindow: BrowserWindow | null = null
/** 局内贴片弹出前，助手窗口是不是开着的（打完一局再放回来）。 */
let assistantWasVisible = false
/** 要不要保持置顶：游戏窗口自己也可能是 topmost，被顶下去就再也上不来。 */
let topmostKeepAlive = false
/** 侧栏贴靠：跟着客户端走，客户端一动就重新贴。 */
let dockFollower: ReturnType<typeof setInterval> | null = null
let lastDockTarget = ''
/** 用户拉过宽度就记住（位置仍然跟着客户端）。 */
let preferredDockWidth: number | null = null
/** 用户自己挪过位置就不再贴了（直到下次打开）。 */
let userDetachedAssistant = false
/** 正在执行贴靠 setBounds：这期间触发的 move/resize 不算用户操作。 */
let applyingDockBounds = false

/**
 * 把贴片重新顶到最前（约每秒一次）。
 *
 * 只调用一次 setAlwaysOnTop 是不够的：LOL 切进对局后会激活自己的窗口，
 * 如果它也是 topmost，Z 序就轮到它在上面，贴片明明"显示着"却看不见。
 * 代价只是每秒一次 SetWindowPos，不抢焦点（moveTop 不激活窗口）。
 *
 * 【2026-10-18 性能修复：不再单独开一个 1 秒定时器】
 * 它和光标轮询（startCursorWatcher）本来就只在"有内容或 TAB 生效"期间同时运行，
 * 两套定时器一起叫醒主进程没有意义。现在这里只留一个开关，由光标轮询按约 1 秒节流
 * 真正顶一次（见 cursorTick / reassertInGameTopmost）—— 主进程少一个常驻定时器。
 */
function startTopmostKeeper(): void {
  if (topmostKeepAlive) {
    return
  }
  // 打一行：这是"面板到底有没有在抢 Z 序"的唯一可观测点。
  // 用户报"按 TAB 面板不出来"时，如果这里没有这行，就说明是窗口被压在游戏下面，
  // 而不是没渲染 —— 光看渲染层的日志永远分不出这两种情况。
  topmostKeepAlive = true
  console.log('[topmost] 开始保持置顶（有内容或 TAB 生效）')
}

function stopTopmostKeeper(): void {
  if (!topmostKeepAlive) {
    return
  }
  topmostKeepAlive = false
  console.log('[topmost] 停止保持置顶（没内容也没按 TAB）')
}

/** 真正顶一次 Z 序；**只在窗口可见时执行**（隐藏窗口没有 Z 序可言）。 */
function reassertInGameTopmost(): void {
  const win = hextechOverlayWindow('in-game')
  if (!win || win.isDestroyed() || !win.isVisible()) {
    return
  }
  win.setAlwaysOnTop(true, 'screen-saver')
  win.moveTop()
}

/**
 * 把选人侧栏贴到客户端旁边（WeGame 那种窄条）。
 *
 * 客户端在左边就贴左边、没地方就贴右边；高度跟客户端对齐，宽度用记忆值或默认窄条。
 * 只在目标位置变了才 setBounds —— 否则用户手动拉过的大小每秒都会被抢回去。
 */
export function dockAssistantWindow(): void {
  const assistant = hextechOverlayWindow('champ-select')
  if (!assistant || assistant.isDestroyed() || userDetachedAssistant) {
    return
  }
  const client = findLeagueClientBounds()
  if (!client) {
    return
  }
  const workArea = screen.getPrimaryDisplay().workArea
  // 用户自己拉过的宽度优先（不再夹到 DOCK_MAX_WIDTH，免得跟他抢）
  const width = Math.round(
    Math.min(Math.max(preferredDockWidth ?? DOCK_WIDTH, ASSISTANT_MIN_WIDTH), workArea.width)
  )
  const target = computeDockBounds(client, workArea, width, DOCK_GAP)
  const key = [target.x, target.y, target.width, target.height].join(',')
  if (key === lastDockTarget) {
    return
  }
  lastDockTarget = key
  applyingDockBounds = true
  assistant.setBounds(target)
  // setBounds 触发的 move/resize 是异步派发的，过一拍再解除标记
  setTimeout(() => {
    applyingDockBounds = false
  }, 400)
}

function startDockFollower(): void {
  if (dockFollower) {
    return
  }
  dockFollower = setInterval(() => {
    const assistant = hextechOverlayWindow('champ-select')
    if (!assistant || !assistant.isVisible()) {
      return
    }
    dockAssistantWindow()
  }, 1000)
}

function stopDockFollower(): void {
  if (dockFollower) {
    clearInterval(dockFollower)
    dockFollower = null
  }
}

export function hextechOverlayWindow(mode: HextechOverlayMode = 'champ-select'): BrowserWindow | null {
  const target = mode === 'in-game' ? inGameWindow : assistantWindow
  return target && !target.isDestroyed() ? target : null
}

/** 任意一个形态**显示着**，就算悬浮窗开着（窗口建过但藏起来不算）。 */
export function isHextechOverlayOpen(): boolean {
  return Boolean(hextechOverlayWindow('champ-select')?.isVisible() || isInGameOverlayOpen())
}

export function isInGameOverlayOpen(): boolean {
  return Boolean(hextechOverlayWindow('in-game')?.isVisible())
}

/**
 * 局内贴片有没有内容。
 *
 * 没识别到强化时整块透明 + 鼠标穿透，玩家点不到、也看不见；
 * 识别到三选一之后再变成可交互，选完卡片再收回去 —— 跟参考项目的行为一致。
 */
/** 面板当前有没有内容（没内容时无论鼠标在哪都必须穿透）。 */
let inGameHasContent = false
/** 渲染进程报上来的"鼠标正压在可点区域上"。 */
let inGameHoverArmed = false
/** 上次打过的穿透状态，避免每帧刷屏。 */
let lastLoggedIgnore: boolean | null = null
/**
 * 渲染层报上来的可点区域（**窗口内坐标**，[left, top, right, bottom]）。
 *
 * 为什么要让渲染层把矩形报上来，而不是主进程去问 DOM：
 * 见下面 startCursorWatcher 的说明 —— 我们改成主进程自己轮询光标位置做命中判断，
 * 这样整条链路完全不依赖 `forward: true` 的事件转发。
 */
let hitRects: Array<[number, number, number, number]> = []
/** 光标轮询定时器（自调度 setTimeout，间隔自适应）。 */
let cursorWatcher: ReturnType<typeof setTimeout> | null = null
/** 面板可见且有内容时的轮询间隔：25Hz。够跟手，成本是每拍两次很便宜的 native 调用。 */
const CURSOR_POLL_MS = 40
/** 面板没内容/不可见时的间隔：只为"发现面板又可见了"，成本降到 1/6。 */
const CURSOR_POLL_IDLE_MS = 250
/** Z 序重申的节流间隔（原来是一个独立的 1 秒定时器，见 startTopmostKeeper）。 */
const TOPMOST_REASSERT_MS = 1000
let lastTopmostReassertAt = 0

/** 渲染层报命中区域。 */
export function setInGameHitRects(rects: unknown): void {
  if (!Array.isArray(rects)) {
    return
  }
  hitRects = rects
    .filter((row): row is number[] => Array.isArray(row) && row.length === 4)
    .map((row) => [Number(row[0]), Number(row[1]), Number(row[2]), Number(row[3])])
  refreshCursorHit()
}

/** 鼠标命中的唯一判据：系统屏幕坐标与最新 DOM 矩形，不接受另一套 hover 布尔值覆盖。 */
function refreshCursorHit(): void {
  const strip = hextechOverlayWindow('in-game')
  let hit = false
  if (strip && strip.isVisible() && inGameContentEffective()) {
    const bounds = strip.getBounds()
    const point = screen.getCursorScreenPoint()
    const x = point.x - bounds.x
    const y = point.y - bounds.y
    hit = x >= 0 && y >= 0 && x < bounds.width && y < bounds.height &&
      hitRects.some((r) => x >= r[0] && x < r[2] && y >= r[1] && y < r[3])
  }
  if (hit !== inGameHoverArmed) {
    inGameHoverArmed = hit
    applyInGameMousePolicy()
  }
}

/**
 * 主进程轮询光标位置来决定穿透 —— **不依赖 `forward: true` 的转发**。
 *
 * 为什么要有这条备用链路：实测本机上，同样配置、同一屏幕位置的独立 Electron 窗口
 * 能收到转发的 mousemove，但 RP 自己的局内窗口一个都收不到（换了 8 种假设都不成立，
 * 根因未定）。既然"转发"是唯一没被证明可靠的环节，就别把功能架在它上面：
 * 主进程每 40ms 读一次光标位置，落在窗口内就拿渲染层报上来的矩形做命中判断，
 * 命中就关掉穿透、离开就恢复。
 *
 * 成本：每拍两次很便宜的调用（getCursorScreenPoint + getBounds），
 * 且只在"面板有内容"时才跑；状态没变化就不会调 setIgnoreMouseEvents。
 */
/**
 * 光标轮询的一拍。
 *
 * 【2026-10-18 性能修复】原来是固定 25Hz 的 setInterval —— 面板没内容、窗口不可见时
 * 也照样叫醒主进程 25 次/秒。现在改成**自适应自调度**：
 *   - 面板可见且有内容：40ms（跟手不变）
 *   - 其它情况：250ms（只为发现"面板又可见了"）
 * 并把原来独立的 1 秒 topmost 定时器合并进来（约 1 秒节流顶一次 Z 序）。
 */
function cursorTick(): void {
  cursorWatcher = null
  refreshCursorHit()
  const strip = hextechOverlayWindow('in-game')
  const active = Boolean(strip && !strip.isDestroyed() && strip.isVisible() && inGameContentEffective())
  if (active && topmostKeepAlive) {
    const now = Date.now()
    if (now - lastTopmostReassertAt >= TOPMOST_REASSERT_MS) {
      lastTopmostReassertAt = now
      reassertInGameTopmost()
    }
  }
  scheduleCursorTick(active ? CURSOR_POLL_MS : CURSOR_POLL_IDLE_MS)
}

function scheduleCursorTick(delay: number): void {
  if (cursorWatcher) {
    return
  }
  cursorWatcher = setTimeout(cursorTick, delay)
}

function startCursorWatcher(): void {
  scheduleCursorTick(CURSOR_POLL_MS)
}

function stopCursorWatcher(): void {
  if (cursorWatcher) {
    clearTimeout(cursorWatcher)
    cursorWatcher = null
  }
  // 面板收起时把攒着的窗口位置写掉（拖动期间是合并延后的，见 saveBounds）
  flushOverlayBounds()
}

/* ------------------------------------------------------------------ *
 * TAB 态：只读轮询 TAB 的按下状态
 * ------------------------------------------------------------------ */

/** 按住就显示，松开立即隐藏。 */
let tabHeld = false
/** TAB 检测器；null = 还没启动。 */
let tabWatcher: TabKeyWatcher | null = null
/**
 * TAB 功能是否可用（**非管理员时为 false**）。
 * 要推给渲染层，让面板写一行提示 —— 否则玩家只会觉得"按 TAB 没反应"。
 */
let tabAvailable = true

/** TAB 是不是按着 —— 面板该不该被它撑着，就看这一个值。 */
export function isInGameTabActive(): boolean {
  return tabHeld
}

/**
 * TAB 唤出功能当前是否可用（非管理员时为 false）。
 *
 * **局内窗口建过就用实际探测结果，没建过就按权限现算。**
 *
 * 为什么不能直接返回 `tabAvailable`：那个值只在 `startTabWatcher()` 里设，
 * 而它挂在"创建局内窗口"上 —— 海斗页（主窗口）问这句话的时候，玩家可能还没进过对局，
 * 局内窗口压根没建过，`tabAvailable` 还是默认的 true → **提示永远不显示**（实测踩到）。
 */
export function isInGameTabAvailable(): boolean {
  if (tabWatcher) {
    return tabAvailable
  }
  return isProcessElevated()
}

/** 面板是否该被当成"有内容"：渲染层说有，或者 TAB 正撑着它。 */
function inGameContentEffective(): boolean {
  return inGameHasContent || isInGameTabActive()
}

/**
 * 把 TAB 状态推给渲染层（面板据此出现/消失）。
 *
 * 一起推 available：非管理员时面板要写一行"以管理员身份运行才能用 TAB 唤出"，
 * 否则玩家只会觉得"按 TAB 没反应"，而我们这边没有任何解释。
 */
function notifyTabState(held: boolean): void {
  const strip = hextechOverlayWindow('in-game')
  if (!strip || strip.isDestroyed()) {
    return
  }
  try {
    strip.webContents.send('hextech-overlay:tab', { held, available: tabAvailable })
  } catch {
    // 窗口正在关：忽略
  }
}

/**
 * 重新算一遍"内容 + 鼠标策略 + 光标轮询"。
 *
 * 两个来源（渲染层的识别结果、主进程的 TAB 状态）都会影响这件事，
 * 统一走这一个出口，免得两边各自 start/stop 打架。
 */
function refreshInGameInteraction(): void {
  applyInGameMousePolicy()
  const strip = hextechOverlayWindow('in-game')
  if (inGameContentEffective()) {
    // **TAB 撑起面板时也必须把窗口顶到最前。**
    //
    // 这是用户实测出来的一个真 bug：原来只有"识别到牌"那一支会 setAlwaysOnTop + moveTop，
    // 没识别到牌时走的是 stopTopmostKeeper()（本意是"没内容时别一直抢 Z 序，
    // 免得独占全屏的游戏被反复顶下去闪"）。结果是：**游戏在前台、没识别到牌时按住 TAB，
    // 面板渲染出来了却被压在游戏下面看不见**；切到别的应用反而能看见。
    // 用户的原话就是"游戏内按 TAB 不出来，但是在其他应用上按 TAB 能出来"。
    if (strip && !strip.isDestroyed()) {
      if (!strip.isVisible()) {
        strip.showInactive()
        // show 之后再下一遍：创建时窗口还是隐藏的，别让穿透状态停在"隐藏窗口"那一版
        applyInGameMousePolicy()
      }
      strip.setAlwaysOnTop(true, 'screen-saver')
      strip.moveTop()
    }
    startTopmostKeeper()
    startCursorWatcher()
  } else {
    // 真的没内容（也没按 TAB）时才放手：独占全屏的游戏被反复顶下去会闪
    stopTopmostKeeper()
    stopCursorWatcher()
  }
}

/** 按下的边沿统一走这一个出口（渲染层推送、鼠标策略、Z 序都跟着它走）。 */
function applyTabKeyState(down: boolean): void {
  const step = stepHextechTab(tabHeld, down)
  if (!step.changed) return
  tabHeld = step.held
  console.log(step.held ? '[tab] TAB 按下 → 面板出现' : '[tab] TAB 松开 → 面板消失')
  notifyTabState(step.held)
  refreshInGameInteraction()
}

/**
 * 启动 TAB 检测。
 *
 * **不做任何提权尝试** —— 非管理员时 startTabKeyWatcher 直接返回不可用，
 * 这里只把 available=false 记下来推给渲染层。运行中提权会弹 UAC，
 * 而它只能发生在"进对局那一刻"，会把游戏切出前台（见 hextechTabReader.ts 的说明）。
 */
function startTabWatcher(): void {
  if (tabWatcher) return
  // 游戏内（面板有内容且可见）保持 10ms 高频；大厅/桌面降到 200ms —— 见 hextechTabReader 的说明。
  tabWatcher = startTabKeyWatcher(applyTabKeyState, {
    isActive: () => Boolean(hextechOverlayWindow('in-game')?.isVisible()) && inGameContentEffective()
  })
  tabAvailable = tabWatcher.available
  // 立刻推一次：面板要在**第一次按 TAB 之前**就知道该不该写那行提示。
  notifyTabState(tabHeld)
}

function stopTabWatcher(): void {
  const watcher = tabWatcher
  tabWatcher = null
  watcher?.stop()
  applyTabKeyState(false)
}

/**
 * 鼠标策略：**默认整窗穿透，鼠标压到可点区域上才变可点**。
 *
 * 为什么不能一直可点：面板盖在游戏右侧，一直可点就会把那一块的游戏点击全吃掉
 * （点不到地图、点不到技能）。
 *
 * **穿透判定走主进程 40ms 光标轮询**（startCursorWatcher / refreshCursorHit，
 * 见 :305-316），那条链路不依赖事件转发。
 *
 * 【2026-10-18 性能修复：不传 forward】
 * 这里原来传的是 `{ forward: true }`。那会让 **Electron 在主进程 UI 线程装一个
 * WH_MOUSE_LL 全局低级鼠标钩子**（上游实现：SetIgnoreMouseEvents → SetForwardMouseMessages
 * → SetWindowsHookEx），钩子回调就跑在主进程上。主进程被 OCR 推理（24~45ms、2~4 次/秒）
 * 堵住的时候，系统派发的每个鼠标事件都要排队 —— **表现就是全系统鼠标不跟手**。
 *
 * 而这条转发本身从没被证明可靠（:305-316 的注释：实测 RP 自己的局内窗口一个都收不到，
 * 换了 8 种假设都不成立）。既然穿透判定早就改成主进程轮询了，转发就是纯粹的负担：
 * 拆掉它没有任何功能损失，只是把钩子彻底去掉。
 */
function applyInGameMousePolicy(): void {
  const strip = hextechOverlayWindow('in-game')
  if (!strip) {
    return
  }
  const ignore = !(inGameContentEffective() && inGameHoverArmed)
  // **forward: false** —— 见上面 applyInGameMousePolicy 的说明：不装全局鼠标钩子。
  strip.setIgnoreMouseEvents(ignore, { forward: false })
  // 只在"有效状态变了"时打一行。进游戏后看这一行就能直接回答
  // "转发到底有没有生效"：鼠标压到面板上应该看到 ignore=false，移开回到 true。
  // 一直看不到 false = 渲染层根本没收到转发的 mousemove（穿透是死的，点不动）。
  if (ignore !== lastLoggedIgnore) {
    lastLoggedIgnore = ignore
    console.log(
      '[mouse-policy] ignore=' + ignore + ' content=' + inGameHasContent + ' hover=' + inGameHoverArmed
    )
  }
}

/**
 * 页面鼠标移动请求立即刷新。忽略页面传来的布尔值，统一用系统光标与矩形计算。
 * 转发 mousemove 和系统光标不能各自写状态，否则会在按下/松开之间反复切穿透。
 */
export function setInGameHoverArmed(_armed: boolean): void {
  refreshCursorHit()
}

export function setInGameStripActive(active: boolean): void {
  const strip = hextechOverlayWindow('in-game')
  if (!strip) {
    return
  }
  inGameHasContent = active
  // TAB 还按着的时候不能清 hover：那一刻面板是 TAB 撑出来的，光标本来就在面板上
  if (!active && !isInGameTabActive()) {
    inGameHoverArmed = false
  }
  // 顶 Z 序 / 光标轮询 / 鼠标策略统一走这一个出口，条件都是"有内容或 TAB 生效"
  // （原来这里另有一套 active 判断，两边不一致才漏出了"TAB 面板被压在游戏下面"那个 bug）
  refreshInGameInteraction()
}

/** 关掉当前显示的形态（助手窗口的 × 用它）。 */
export function closeHextechOverlay(): void {
  const target = hextechOverlayWindow('champ-select') ?? hextechOverlayWindow('in-game')
  target?.close()
  assistantWindow = null
  inGameWindow = null
}

function loadBounds(file?: string): Rectangle | null {
  if (!file) {
    return null
  }
  try {
    if (!existsSync(file)) {
      return null
    }
    const parsed = JSON.parse(readFileSync(file, 'utf-8'))
    const bounds = parsed?.bounds ?? parsed
    if (!bounds || !['x', 'y', 'width', 'height'].every((key) => typeof bounds[key] === 'number')) {
      return null
    }
    return {
      x: Math.round(bounds.x),
      y: Math.round(bounds.y),
      width: Math.max(ASSISTANT_MIN_WIDTH, Math.round(bounds.width)),
      height: Math.max(ASSISTANT_MIN_HEIGHT, Math.round(bounds.height))
    }
  } catch {
    return null
  }
}

/** 待落盘的窗口位置（文件 → 矩形）。拖动期间合并成一次异步写，见 saveBounds。 */
const pendingBounds = new Map<string, Rectangle>()
let boundsFlushTimer: ReturnType<typeof setTimeout> | null = null

/** 把攒着的位置立刻写掉（面板收起、应用退出前调一次，避免丢掉最后 300ms 的移动）。 */
export function flushOverlayBounds(): void {
  if (boundsFlushTimer) {
    clearTimeout(boundsFlushTimer)
    boundsFlushTimer = null
  }
  if (pendingBounds.size === 0) {
    return
  }
  for (const [file, bounds] of pendingBounds) {
    void fsPromises.writeFile(file, JSON.stringify({ bounds })).catch(() => {
      // 记不住就算了，不影响这次会话
    })
  }
  pendingBounds.clear()
}

/**
 * 存窗口位置 —— **合并成一次异步写**。
 *
 * 拖动/缩放时 move/resize 每秒几十次，原来每次都 writeFileSync：
 * 主进程同步等磁盘，拖动本身就是一顿一顿的。这里 300ms 合并 + 异步落盘，
 * 位置照旧记得住，拖动不再写盘。
 */
function saveBounds(file: string | undefined, bounds: Rectangle): void {
  if (!file) {
    return
  }
  pendingBounds.set(file, bounds)
  if (boundsFlushTimer) {
    return
  }
  boundsFlushTimer = setTimeout(flushOverlayBounds, 300)
}

function defaultAssistantBounds(): Rectangle {
  const { workArea } = screen.getPrimaryDisplay()
  return {
    x: Math.round(workArea.x + workArea.width - ASSISTANT_WIDTH - OVERLAY_MARGIN),
    y: Math.round(workArea.y + 96),
    width: ASSISTANT_WIDTH,
    height: ASSISTANT_HEIGHT
  }
}

function loadOverlayPage(target: BrowserWindow, options: HextechOverlayOptions, mode: HextechOverlayMode): void {
  const hash = `#${HEXTECH_OVERLAY_HASH}?mode=${mode}`
  if (options.isDev) {
    void target.loadURL(options.devUrl + '/' + hash)
  } else {
    void target.loadFile(options.rendererFile, { hash: `${HEXTECH_OVERLAY_HASH}?mode=${mode}` })
  }
}

/** 选人助手：普通窗口，原生边框调整大小 + 记住位置（跟 OP.GG 窗口一致）。 */
function createAssistantWindow(options: HextechOverlayOptions): BrowserWindow {
  const existing = hextechOverlayWindow('champ-select')
  if (existing) {
    return existing
  }
  const stored = loadBounds(options.boundsFile)
  const bounds = stored ?? defaultAssistantBounds()
  // 用户拉过的宽度优先沿用（位置还是贴客户端）
  if (stored) {
    preferredDockWidth = stored.width
  }
  const created = new BrowserWindow({
    width: bounds.width,
    height: bounds.height,
    x: bounds.x,
    y: bounds.y,
    minWidth: ASSISTANT_MIN_WIDTH,
    minHeight: ASSISTANT_MIN_HEIGHT,
    show: false,
    frame: false,
    transparent: false,
    backgroundColor: '#0f1218',
    hasShadow: true,
    resizable: true,
    movable: true,
    skipTaskbar: false,
    alwaysOnTop: false,
    fullscreenable: false,
    titleBarStyle: 'hidden',
    thickFrame: true,
    webPreferences: {
      nodeIntegration: false,
      contextIsolation: true,
      preload: options.preloadPath,
      webSecurity: true,
      spellcheck: false
    },
    icon: options.iconPath,
    title: 'RankPeek 海斗助手'
  })

  created.removeMenu()
  created.setAlwaysOnTop(false)
  created.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true })
  created.on('closed', () => {
    stopDockFollower()
    if (assistantWindow === created) {
      assistantWindow = null
    }
  })
  created.on('hide', () => {
    stopDockFollower()
  })
  // 玩家自己拖过/拉过之后，下次打开沿用（跟 OP.GG 窗口一样）
  const remember = () => {
    if (!created.isDestroyed()) {
      saveBounds(options.boundsFile, created.getBounds())
    }
  }
  created.on('resize', () => {
    // 拉宽度：记住宽度，位置继续跟着客户端（不算"挪位置"）
    if (!applyingDockBounds && !created.isDestroyed()) {
      preferredDockWidth = created.getBounds().width
    }
    remember()
  })
  // 玩家自己挪了位置：这次会话就不再贴了，别跟他抢
  created.on('move', () => {
    if (applyingDockBounds) {
      return
    }
    userDetachedAssistant = true
    stopDockFollower()
  })
  created.on('move', remember)
  created.once('ready-to-show', () => {
    created.show()
  })
  loadOverlayPage(created, options, 'champ-select')
  assistantWindow = created
  return created
}


/**
 * 按内容高度调整面板窗口。
 *
 * **底边固定**（往上缩）：面板是"底边距屏幕底部 26%"定位的，缩的时候底边不能动，
 * 否则每变一次高度位置都会漂。
 *
 * 上下限：至少 120px（不然只剩标题栏），最多还是 inGamePanelBounds 算出来的上限
 * （那一条已经把小地图让开了）。
 */
export function resizeInGamePanelToContent(contentHeight: number): void {
  const win = hextechOverlayWindow('in-game')
  if (!win || win.isDestroyed() || !win.isVisible()) {
    return
  }
  // 窗口几何是并集，**不随面板内容变化**（面板在窗口内自适应）。
  // 这里只记一行内容高度，方便实机排查"面板是不是太长/太短"。
  const bounds = win.getBounds()
  if (Math.abs(lastReportedContentHeight - contentHeight) < 4) {
    return
  }
  lastReportedContentHeight = contentHeight
  console.log('[in-game-panel] 内容高=' + Math.round(contentHeight) + ' 窗口=' + JSON.stringify(bounds))
}

/**
 * 局内窗口：透明置顶，**几何是"横条 + 面板"的并集**（见 inGameUnionBounds）。
 *
 * 同一个窗口内放顶部横条与右侧面板，保持原来的几何。
 */
function createInGameWindow(options: HextechOverlayOptions): BrowserWindow {
  const existing = hextechOverlayWindow('in-game')
  if (existing) {
    return existing
  }
  const { width: screenWidth, height: screenHeight } = screen.getPrimaryDisplay().size
  const bounds = inGameUnionBounds({ width: screenWidth, height: screenHeight })
  const created = new BrowserWindow({
    width: bounds.width,
    height: bounds.height,
    x: bounds.x,
    y: bounds.y,
    show: false,
    frame: false,
    transparent: true,
    backgroundColor: '#00000000',
    hasShadow: false,
    resizable: false,
    movable: false,
    // 沿用加 TAB 前可点击的窗口配置；助手同时认可这个浮窗的前台身份。
    focusable: true,
    skipTaskbar: true,
    alwaysOnTop: true,
    fullscreenable: false,
    webPreferences: {
      nodeIntegration: false,
      contextIsolation: true,
      preload: options.preloadPath,
      webSecurity: true,
      spellcheck: false,
      // 被游戏窗口盖住时也别把定时器降频，否则 OCR 轮询会卡成 1 分钟一次
      backgroundThrottling: false
    },
    icon: options.iconPath,
    title: 'RankPeek 海斗贴片'
  })

  created.setAlwaysOnTop(true, 'screen-saver')
  created.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true })
  created.removeMenu()
  // 把这几个数写进日志：将来"面板压到小地图/位置不对"时，第一眼就能看到实际落点。
  // 横条和面板在**同一个窗口**里的两块绝对定位区域（见 inGameUnionBounds）。
  console.log(
    '[in-game-panel] screen=' + screenWidth + 'x' + screenHeight +
      ' bounds=' + JSON.stringify(created.getBounds()) +
      ' minimapReserve=' + MINIMAP_RESERVE
  )
  created.on('closed', () => {
    stopTopmostKeeper()
    stopCursorWatcher()
    stopTabWatcher()
    if (inGameWindow === created) {
      inGameWindow = null
    }
  })
  created.on('hide', () => {
    stopTopmostKeeper()
    stopCursorWatcher()
  })
  // **TAB 轮询跟着窗口的"存在"，不跟"显示"** —— 挂在 show 事件上试过，太脆：
  // 透明窗口的首帧/显示时序本来就踩过坑（见 ensureVisible 那三个兜底），
  // 再让读键依赖其中一个事件，就是给自己埋雷。窗口在就轮询，窗口关才停。
  // 只读助手随这个窗口存在；关闭窗口时断开管道，助手自行退出。
  startTabWatcher()
  created.on('focus', () => console.log('[in-game-panel] 获得键盘焦点'))
  created.on('blur', () => {
    console.log('[in-game-panel] 释放键盘焦点')
  })
  // 平时是「隐形 + 鼠标穿透」状态，识别到强化卡再亮起来；
  // 亮起来之后也不是整窗可点 —— 只有鼠标压到可点区域才唤醒（见 applyInGameMousePolicy）
  // **forward: false** —— 同上，避免在主进程装 WH_MOUSE_LL 全局钩子。
  created.setIgnoreMouseEvents(true, { forward: false })
  const ensureVisible = () => {
    if (!created.isDestroyed() && !created.isVisible()) {
      created.showInactive()
    }
  }
  // 只靠 ready-to-show 不够稳（透明窗口首帧可能迟迟不来），加载完再兜一次
  created.once('ready-to-show', ensureVisible)
  created.webContents.once('did-finish-load', ensureVisible)
  created.once('show', ensureVisible)
  loadOverlayPage(created, options, 'in-game')
  inGameWindow = created
  return created
}

/**
 * 切换形态：局内只留贴片（助手窗口先收起来），回到选人再把助手放回来。
 */
/**
 * 局内窗口的 URL 里还挂着 dev 开关吗（`preview=1` / `scan=1`）。
 *
 * 为什么要在进对局时检查：这两个开关是**只给开发用**的，但它们挂在窗口的 URL 上，
 * 而窗口在局间只是 hide()、**不重新加载** —— 也就是说**调试完忘了复位，下一次真对局就会带着它们跑**：
 * preview 会显示假数据且根本不扫描，scan 会绕过模式门控。
 * 我自己在收尾时就撞到过两次。所以进对局时检查一下并明确记一行，别让它静默发生。
 */
function warnIfDevFlagsArmed(): void {
  const strip = hextechOverlayWindow('in-game')
  if (!strip || strip.isDestroyed()) {
    return
  }
  try {
    const url = strip.webContents.getURL()
    if (url.includes('preview=1') || url.includes('scan=1')) {
      console.warn(
        '[in-game-panel] 警告：局内窗口 URL 还带着 dev 开关（' +
          [
            url.includes('preview=1') ? 'preview=1' : '',
            url.includes('scan=1') ? 'scan=1' : ''
          ].filter(Boolean).join(' + ') +
          '）—— 这一局会显示假数据 / 绕过门控。关掉这个窗口重开即可复位。'
      )
    }
  } catch {
    // 读 URL 失败不影响流程
  }
}

export function applyHextechOverlayMode(mode: HextechOverlayMode, options?: HextechOverlayOptions): void {
  if (mode === 'in-game') {
    warnIfDevFlagsArmed()
    const assistant = hextechOverlayWindow('champ-select')
    if (assistant?.isVisible()) {
      assistantWasVisible = true
      assistant.hide()
    }
    if (options) {
      const strip = createInGameWindow(options)
      strip.showInactive()
      // 横条和面板现在是**同一个窗口**里的两块区域（见 inGameUnionBounds）
    } else {
      hextechOverlayWindow('in-game')?.showInactive()
    }
    return
  }

  hextechOverlayWindow('in-game')?.hide()
  const assistant = options ? createAssistantWindow(options) : hextechOverlayWindow('champ-select')
  if (assistant && (assistantWasVisible || !assistant.isVisible())) {
    assistant.show()
    assistantWasVisible = false
  }
}

/** 打开某个形态（幂等）：两种形态互斥，打开一个就把另一个收起来。 */
export function openHextechOverlay(options: HextechOverlayOptions, mode: HextechOverlayMode): void {
  if (mode === 'in-game') {
    const assistant = hextechOverlayWindow('champ-select')
    if (assistant?.isVisible()) {
      assistantWasVisible = true
      assistant.hide()
    }
    createInGameWindow(options).showInactive()
    return
  }
  hextechOverlayWindow('in-game')?.hide()
  const assistant = createAssistantWindow(options)
  if (assistant.isMinimized()) {
    assistant.restore()
  }
  userDetachedAssistant = false
  lastDockTarget = ''
  dockAssistantWindow()
  startDockFollower()
  assistant.show()
  assistant.focus()
}

/**
 * 打开某个形态，但**不抢焦点**。
 *
 * 选人阶段自动弹出走这里：参考项目 ARAMGG 弹「英雄详情」也是
 * showInactive + moveTop —— 玩家这时候正在 ban/pick，焦点被抢走是要出事的。
 */
export function openHextechOverlayInactive(options: HextechOverlayOptions, mode: HextechOverlayMode): void {
  if (mode === 'in-game') {
    openHextechOverlay(options, mode)
    return
  }
  hextechOverlayWindow('in-game')?.hide()
  const assistant = createAssistantWindow(options)
  if (assistant.isMinimized()) {
    assistant.restore()
  }
  assistant.showInactive()
  // 每次打开都重新贴一次；玩家这次会话里挪过就不再贴
  userDetachedAssistant = false
  lastDockTarget = ''
  dockAssistantWindow()
  startDockFollower()
  assistant.moveTop()
}

/** 关掉某个形态；返回关掉之后还有没有开着的。 */
export function closeHextechOverlayMode(mode: HextechOverlayMode): boolean {
  hextechOverlayWindow(mode)?.close()
  return isHextechOverlayOpen()
}

/** 开关某个形态，返回切换后的状态。 */
export function toggleHextechOverlay(options: HextechOverlayOptions, mode: HextechOverlayMode): boolean {
  const target = hextechOverlayWindow(mode)
  if (target?.isVisible()) {
    // **走 closeHextechOverlayMode 而不是直接 target.close()** —— 直接关只会关掉
    // mode 注册表里那一个窗口，横条是独立窗口、不在表里，会被落在屏幕上。
    // （这个 bug 有两处来源：close 路径和这里；统一成一条路径就不会再漏。）
    closeHextechOverlayMode(mode)
    return false
  }
  openHextechOverlay(options, mode)
  return true
}
