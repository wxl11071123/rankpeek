import { contextBridge, ipcRenderer } from 'electron'
import type {
  AiAnalysisDeleteOptions,
  AiAnalysisDeleteResult,
  AiAnalysisListOptions,
  AiMemoryExportResult,
  AiMemoryStats,
  AiAnalysisResult,
  AiAnalysisResultInput,
  DatabaseResult,
  LocalDatabaseAPI,
  MatchDetail,
  MatchDetailInput,
  MatchRecord,
  MatchRecordInput,
  MatchRecordListOptions,
  LocalStorageHealthStats,
  LocalStorageRetentionResult,
  SummonerAccount,
  SummonerAccountInput
} from '../renderer/types/localDatabase'
import type { HextechOverlayMode, HextechOverlaySwitchState } from '../renderer/types/electron'

/**
 * 后端端口 —— 由主进程通过 BrowserWindow 的 additionalArguments 传下来。
 *
 * 为什么要这么绕：8080 在用户机器上容易被占（Docker / Jenkins / 上次没退干净的
 * RankPeek），主进程会挑一个能用的（8080~8120，8080 优先）。渲染层的 base URL
 * 是模块级常量，没法等异步 IPC，所以端口在建窗口时就同步传进来。
 *
 * 取不到就退回 8080 —— 开发和"主进程还没挑端口"这两种情况都是它。
 */
const backendPort = (() => {
  const arg = process.argv.find((item) => item.startsWith('--rankpeek-backend-port='))
  const parsed = Number(arg?.slice('--rankpeek-backend-port='.length))
  return Number.isInteger(parsed) && parsed > 0 && parsed < 65536 ? parsed : 8080
})()

contextBridge.exposeInMainWorld('electronAPI', {
  /** 后端端口（8080~8120 里主进程挑中的那个）。渲染层用它拼 base URL。 */
  backendPort,
  minimizeWindow: () => ipcRenderer.invoke('window:minimize'),
  maximizeWindow: () => ipcRenderer.invoke('window:maximize'),
  closeWindow: () => ipcRenderer.invoke('window:close'),
  /** 悬浮窗开关状态：open = 有没有开着，inGameOpen = 局内贴片开着没，autoOpen = 是否「海斗对局中自动弹出」 */
  getHextechOverlayState: () =>
    ipcRenderer.invoke('hextech-overlay:state') as Promise<HextechOverlaySwitchState>,
  /** 手动开关悬浮窗（幂等打开 / 开关切换）；mode 决定操作哪个形态 */
  openHextechOverlay: (mode: HextechOverlayMode) =>
    ipcRenderer.invoke('hextech-overlay:open', mode) as Promise<HextechOverlaySwitchState>,
  toggleHextechOverlay: (mode: HextechOverlayMode) =>
    ipcRenderer.invoke('hextech-overlay:toggle', mode) as Promise<HextechOverlaySwitchState>,
  /** 把贴片的检测过程写进主进程日志（排查用） */
  hextechOverlayDebugLog: (message: string) =>
    ipcRenderer.invoke('hextech-overlay:debugLog', message) as Promise<boolean>,
  /** 局内贴片有没有内容：false = 透明 + 鼠标穿透（不挡游戏操作） */
  setHextechOverlayStripActive: (active: boolean) =>
    ipcRenderer.invoke('hextech-overlay:stripActive', active) as Promise<boolean>,
  /** 鼠标压在局内面板的可点区域上 -> 唤醒交互；移开 -> 还回穿透 */
  setHextechOverlayHoverArmed: (armed: boolean) =>
    ipcRenderer.invoke('hextech-overlay:setHoverArmed', armed) as Promise<boolean>,
  /**
   * 把可点区域的矩形报给主进程（窗口内坐标）。
   *
   * 主进程拿它自己轮询光标位置做命中判断 —— 这条链路不依赖 `forward: true`
   * 的事件转发（实测 RP 自己的窗口收不到转发事件，见 hextechOverlay.ts 注释）。
   */
  setHextechOverlayHitRects: (rects: number[][]) =>
    ipcRenderer.invoke('hextech-overlay:setHitRects', rects) as Promise<boolean>,
  /**
   * TAB 态订阅：**按住 TAB → 面板出现，松开 → 立刻消失**（没有尾巴）。
   *
   * 主进程**进程内只读轮询** TAB（不挂钩子、不注册热键、不抢占 TAB），
   * 游戏自己的记分板照常工作。
   *
   * `available=false` 表示**当前不是管理员运行**，TAB 唤出不可用 ——
   * 面板要据此写一行提示，否则玩家只会觉得"按 TAB 没反应"。
   * 返回取消订阅函数。
   */
  onHextechTabState: (callback: (state: { held: boolean; available: boolean }) => void) => {
    const listener = (_event: Electron.IpcRendererEvent, state: { held: boolean; available: boolean }) => callback(state)
    ipcRenderer.on('hextech-overlay:tab', listener)
    return () => { ipcRenderer.removeListener('hextech-overlay:tab', listener) }
  },
  /**
   * 主动拉一次"TAB 唤出是否可用"。
   *
   * **不能只靠 onHextechTabState 的推送**：主进程的 startTabWatcher() 紧跟在
   * loadOverlayPage() 后面跑，那一刻渲染层还没 mount、还没订阅，推送会丢掉 ——
   * 实测就是面板里那行"需要管理员"提示永远不出现。
   */
  getHextechTabAvailable: () =>
    ipcRenderer.invoke('hextech-overlay:tabAvailable') as Promise<{ available: boolean }>,
  /** 游戏是不是跑在主显示器上；onPrimary=null 表示游戏没在跑（不提示）。 */
  getHextechGameOnPrimary: () =>
    ipcRenderer.invoke('hextech-game:onPrimaryDisplay') as Promise<{ onPrimary: boolean | null }>,
  /** 「海斗对局中自动弹出」开关 */
  setHextechOverlayAutoOpen: (enabled: boolean) =>
    ipcRenderer.invoke('hextech-overlay:autoOpen', enabled) as Promise<HextechOverlaySwitchState>,
  /** 悬浮窗形态：选人阶段不置顶，局内置顶贴在三张强化卡上方 */
  setHextechOverlayMode: (mode: 'champ-select' | 'in-game') =>
    ipcRenderer.invoke('hextech-overlay:setMode', mode) as Promise<boolean>,
  /**
   * 局内悬浮窗：主进程按需抓三块标题区域并识别。
   *
   * 抓屏是 GDI（零 GPU、按需，不再有常驻桌面视频流），识别是 0.85MB 的极小分类器
   * （一轮三张约 5ms）。识别不出时 available=true 但 texts 为空，前端按"没卡"处理。
   */
  recognizeAugmentTitles: () => ipcRenderer.invoke('hextech-ocr:recognize') as Promise<{
    available: boolean
    texts: string[]
    message?: string
    elapsedMs: number
  }>,
  /**
   * 把当前版本的强化名字表推给主进程。
   *
   * 识别器学的是"字"而不是"某个强化"，所以要认出新强化只需要更新名字表 ——
   * 海斗更新后这里一推，新强化立刻可识别（只有出现全新汉字才需要重训模型）。
   */
  setHextechRecognizerNames: (names: string[]) =>
    ipcRenderer.invoke('hextech-recognizer:setNames', names) as Promise<number>,
  /** 游戏主进程是否在跑：LCU 阶段在对局中会掉成 None，识别扫描用它兜底 */
  isHextechGameRunning: () => ipcRenderer.invoke('hextech-game:running') as Promise<boolean>,
  /** 游戏进程启动身份：跨局清空记录，客户端阶段抖动时保留。 */
  hextechGameSession: () => ipcRenderer.invoke('hextech-game:session') as Promise<string | null>,
  /** 当前玩家等级（Live Client API 只读）；拿不到时 level 为 null */
  hextechGameLevel: () => ipcRenderer.invoke('hextech-game:level') as Promise<{ level: number | null }>,
  /** 识别器诊断信息（模型是否加载、候选名数量、抓屏是否就绪） */
  hextechRecognizerStatus: () => ipcRenderer.invoke('hextech-recognizer:status') as Promise<Record<string, unknown>>,
  /** 局内面板要的那一块数据：三张牌的胜率估计 + 该英雄的装备推荐 */
  hextechComboPanel: (payload: unknown) =>
    ipcRenderer.invoke('hextech-combo:panel', payload) as Promise<{
      available: boolean
      estimates: Array<{ winRate: number | null; samples: number; level: string; confident: boolean }>
      items: Array<{ itemId: number; winRate: number; samples: number; bonus: number; confident: boolean; pickRate: number; score: number }>
      /** 组合装备推荐：叠上"已选强化 × 装备"之后的出装（3 件）。 */
      comboItems: Array<{ itemId: number; winRate: number; samples: number; bonus: number; confident: boolean; pickRate: number; score: number }>
      /**
       * 该英雄全 211 张牌的快照统计（胜率 / 样本 / 选取率 / 名次）。
       *
       * 局内面板的"普通胜率、选取率、排名"全部走这份 —— 我们自己的 324 万局，
       * 不再吃后端那份第三方英雄矩阵（两个源混着显示时同一个格子会对不上）。
       */
      augmentStats: Array<{ augmentId: number; winRate: number | null; samples: number; pickRate: number | null; rank: number | null; ranked: number }>
      /** 全局强化榜（所有英雄合计），英雄没数据时的兜底。同样是快照口径。 */
      globalStats: Array<{ augmentId: number; winRate: number | null; samples: number; pickRate: number | null; rank: number | null; ranked: number }>
      message?: string
    }>,
  /** ⚠️【临时诊断】对比两个局内窗口的存活状态 */
  diagCompare: () => ipcRenderer.invoke('hextech-diag:compare') as Promise<Record<string, unknown>>,
  /** ⚠️【临时诊断】推横条窗口一下 */
  diagNudgeStrip: () => ipcRenderer.invoke('hextech-diag:nudgeStrip') as Promise<Record<string, unknown>>,
  /** ⚠️【临时诊断】横条窗口自截图 */
  diagCaptureStrip: () => ipcRenderer.invoke('hextech-diag:captureStrip') as Promise<Record<string, unknown>>,
  /** 面板内容高度回报（主进程据此把窗口缩到刚好）。 */
  reportHextechPanelHeight: (height: number) => ipcRenderer.send('hextech-overlay:panelHeight', height),
  /** 面板窗口把识别结果发给横条窗口（经主进程转发）。 */
  publishHextechStripSlots: (payload: unknown) => ipcRenderer.send('hextech-strip:publish', payload),
  /** 横条窗口订阅识别结果；返回取消订阅函数。 */
  onHextechStripSlots: (callback: (payload: unknown) => void) => {
    const listener = (_event: unknown, payload: unknown) => callback(payload)
    ipcRenderer.on('hextech-strip:slots', listener)
    return () => ipcRenderer.removeListener('hextech-strip:slots', listener)
  },
  /** 组合推荐快照状态（诊断用） */
  hextechComboStatus: () => ipcRenderer.invoke('hextech-combo:status') as Promise<Record<string, unknown>>,
  openOpggWindow: (query?: unknown) => ipcRenderer.invoke('opgg:openWindow', query),
  openExternal: (url: string) => ipcRenderer.invoke('shell:openExternal', url) as Promise<{ success: boolean; error?: string }>,
  getVersion: () => ipcRenderer.invoke('app:getVersion'),
  checkUpdate: () => ipcRenderer.invoke('app:checkUpdate'),
  downloadUpdate: (urls: string | string[]) => ipcRenderer.invoke('app:downloadUpdate', urls) as Promise<string>,
  installUpdate: (filePath: string) => ipcRenderer.invoke('app:installUpdate', filePath) as Promise<void>,
  onDownloadProgress: (cb: (p: { downloaded: number; total: number; percent: number }) => void) => {
    const handler = (_e: Electron.IpcRendererEvent, p: { downloaded: number; total: number; percent: number }) => cb(p)
    ipcRenderer.on('app:downloadProgress', handler)
    return () => { ipcRenderer.removeListener('app:downloadProgress', handler) }
  },
  getLogs: () => ipcRenderer.invoke('app:getLogs') as Promise<Record<string, string>>,
  clearChromiumCache: () => ipcRenderer.invoke('app:clearChromiumCache'),
  platform: process.platform,
  onBackendReady: (callback: () => void) => {
    ipcRenderer.on('backend:ready', callback)
    return () => ipcRenderer.removeListener('backend:ready', callback)
  },
  onTrayNavigate: (callback: (path: string) => void) => {
    const listener = (_event: Electron.IpcRendererEvent, path: string) => callback(path)
    ipcRenderer.on('tray:navigate', listener)
    return () => ipcRenderer.removeListener('tray:navigate', listener)
  },
  onOpggInitialQuery: (callback: (query: unknown) => void) => {
    const listener = (_event: Electron.IpcRendererEvent, query: unknown) => callback(query)
    ipcRenderer.on('opgg:initialQuery', listener)
    return () => ipcRenderer.removeListener('opgg:initialQuery', listener)
  },
  database: {
    upsertAccount: (account: SummonerAccountInput) => (
      ipcRenderer.invoke('db:account:upsert', account) as Promise<DatabaseResult<SummonerAccount>>
    ),
    listAccounts: () => (
      ipcRenderer.invoke('db:account:list') as Promise<DatabaseResult<SummonerAccount[]>>
    ),
    getLastSelectedAccount: () => (
      ipcRenderer.invoke('db:account:getLastSelected') as Promise<DatabaseResult<SummonerAccount | null>>
    ),
    setLastSelectedAccount: (region: string, puuid: string) => (
      ipcRenderer.invoke('db:account:setLastSelected', { region, puuid }) as Promise<DatabaseResult<SummonerAccount>>
    ),
    upsertMatchRecords: (records: MatchRecordInput[]) => (
      ipcRenderer.invoke('db:match:upsertRecords', records) as Promise<DatabaseResult<MatchRecord[]>>
    ),
    listMatchRecordsByAccount: (accountPuuid: string, options?: MatchRecordListOptions) => (
      ipcRenderer.invoke('db:match:listByAccount', { accountPuuid, options }) as Promise<DatabaseResult<MatchRecord[]>>
    ),
    getMatchDetail: (region: string, matchId: string) => (
      ipcRenderer.invoke('db:match:getDetail', { region, matchId }) as Promise<DatabaseResult<MatchDetail | null>>
    ),
    upsertMatchDetail: (detail: MatchDetailInput) => (
      ipcRenderer.invoke('db:match:upsertDetail', detail) as Promise<DatabaseResult<MatchDetail>>
    ),
    saveAnalysisResult: (result: AiAnalysisResultInput) => (
      ipcRenderer.invoke('db:ai:saveResult', result) as Promise<DatabaseResult<AiAnalysisResult>>
    ),
    listAnalysisResultsByAccount: (accountPuuid: string, options?: AiAnalysisListOptions) => (
      ipcRenderer.invoke('db:ai:listByAccount', { accountPuuid, options }) as Promise<DatabaseResult<AiAnalysisResult[]>>
    ),
    getAnalysisResultById: (id: number) => (
      ipcRenderer.invoke('db:ai:getById', id) as Promise<DatabaseResult<AiAnalysisResult | null>>
    ),
    findAnalysisByInputHash: (inputHash: string) => (
      ipcRenderer.invoke('db:ai:findByInputHash', inputHash) as Promise<DatabaseResult<AiAnalysisResult | null>>
    ),
    deleteAnalysisResultsByAccount: (accountPuuid: string, options?: AiAnalysisDeleteOptions) => (
      ipcRenderer.invoke('db:ai:deleteByAccount', { accountPuuid, options }) as Promise<DatabaseResult<AiAnalysisDeleteResult>>
    ),
    getAiMemoryStats: (accountPuuid: string) => (
      ipcRenderer.invoke('db:ai:getMemoryStats', accountPuuid) as Promise<DatabaseResult<AiMemoryStats>>
    ),
    exportAiMemory: (accountPuuid: string) => (
      ipcRenderer.invoke('db:ai:exportMemory', accountPuuid) as Promise<DatabaseResult<AiMemoryExportResult>>
    ),
    runStorageRetention: () => (
      ipcRenderer.invoke('db:storage:runRetention') as Promise<DatabaseResult<LocalStorageRetentionResult>>
    ),
    getStorageHealthStats: () => (
      ipcRenderer.invoke('db:storage:getHealthStats') as Promise<DatabaseResult<LocalStorageHealthStats>>
    )
  }
} satisfies { database: LocalDatabaseAPI } & Record<string, unknown>)
