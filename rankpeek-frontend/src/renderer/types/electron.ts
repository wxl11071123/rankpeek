import type { LocalDatabaseAPI } from './localDatabase'
import type { OpggChampionQuery } from '@/services/opggChampionQuery'

export interface OpenExternalResult {
  success: boolean
  error?: string
}

export interface ElectronCacheClearResult {
  deletedPaths: string[]
  failedPaths: Array<{ path: string; error: string }>
}

export type ElectronOperationResult<T> = {
  success: true
  data: T
} | {
  success: false
  error: string
}

export interface ElectronAPI {
  minimizeWindow: () => Promise<void>
  maximizeWindow: () => Promise<void>
  closeWindow: () => Promise<void>
  openOpggWindow: (query?: OpggChampionQuery) => Promise<ElectronOperationResult<{ opened: boolean }>>
  openExternal: (url: string) => Promise<OpenExternalResult>
  getVersion: () => Promise<string>
  checkUpdate: () => Promise<{ version: string; url: string; mirrors?: string[] } | null>
  downloadUpdate: (urls: string | string[]) => Promise<string>
  installUpdate: (filePath: string) => Promise<void>
  onDownloadProgress: (cb: (p: { downloaded: number; total: number; percent: number }) => void) => () => void
  getLogs: () => Promise<Record<string, string>>
  clearChromiumCache: () => Promise<ElectronOperationResult<ElectronCacheClearResult>>
  platform: string
  onBackendReady: (callback: () => void) => () => void
  onTrayNavigate: (callback: (path: string) => void) => () => void
  onOpggInitialQuery: (callback: (query: OpggChampionQuery) => void) => () => void
  /** 悬浮窗：open = 有没有开着，inGameOpen = 局内贴片开着没，autoOpen = 是否「海斗对局中自动弹出」 */
  getHextechOverlayState: () => Promise<HextechOverlaySwitchState>
  openHextechOverlay: (mode: HextechOverlayMode) => Promise<HextechOverlaySwitchState>
  toggleHextechOverlay: (mode: HextechOverlayMode) => Promise<HextechOverlaySwitchState>
  setHextechOverlayAutoOpen: (enabled: boolean) => Promise<HextechOverlaySwitchState>
  setHextechOverlayStripActive: (active: boolean) => Promise<boolean>
  setHextechOverlayHoverArmed: (armed: boolean) => Promise<boolean>
  setHextechOverlayHitRects: (rects: number[][]) => Promise<boolean>
  /** TAB 态订阅（进程内只读轮询 VK_TAB，不抢占 TAB）；available=false 表示非管理员、TAB 唤出不可用。 */
  onHextechTabState: (callback: (state: { held: boolean; available: boolean }) => void) => () => void
  /** 主动拉一次 TAB 唤出是否可用（推送可能早于渲染层订阅）。 */
  getHextechTabAvailable: () => Promise<{ available: boolean }>
  /** 游戏是不是跑在主显示器上；onPrimary=null 表示游戏没在跑（不提示）。 */
  getHextechGameOnPrimary: () => Promise<{ onPrimary: boolean | null }>
  hextechComboPanel: (payload: unknown) => Promise<{
    available: boolean
    estimates: Array<{ winRate: number | null; samples: number; level: string; confident: boolean }>
    items: Array<{ itemId: number; winRate: number; samples: number; bonus: number; confident: boolean; pickRate: number; score: number }>
    /** 组合装备推荐：叠上"已选强化 × 装备"之后的出装（3 件）。 */
    comboItems: Array<{ itemId: number; winRate: number; samples: number; bonus: number; confident: boolean; pickRate: number; score: number }>
    message?: string
  }>
  diagCompare: () => Promise<Record<string, unknown>>
  diagNudgeStrip: () => Promise<Record<string, unknown>>
  diagCaptureStrip: () => Promise<Record<string, unknown>>
  hextechGameLevel: () => Promise<{ level: number | null }>
  /** 游戏进程的一次启动身份；只用于隔离局内记录。 */
  hextechGameSession: () => Promise<string | null>
  reportHextechPanelHeight: (height: number) => void
  publishHextechStripSlots: (payload: unknown) => void
  onHextechStripSlots: (callback: (payload: unknown) => void) => () => void
  hextechComboStatus: () => Promise<Record<string, unknown>>
  hextechOverlayDebugLog: (message: string) => Promise<boolean>
  database: LocalDatabaseAPI
}

export type HextechOverlayMode = 'champ-select' | 'in-game'

export interface HextechOverlaySwitchState {
  open: boolean
  inGameOpen: boolean
  autoOpen: boolean
}
