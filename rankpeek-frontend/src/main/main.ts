import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  Menu,
  screen,
  session,
  shell,
  Tray,
  type IpcMainInvokeEvent,
  type MenuItemConstructorOptions,
  type Rectangle
} from 'electron'
// 把光标位置注入识别器：鼠标压在卡片上时卡片会进 hover 态（放大/描边），标题的位置
// 和像素都变，切分整体偏移 → 误识别。实测"重掷后鼠标停在识别区上"就是这么读错的。
// 注入而不是让 recognizer.ts 直接 import electron —— 那个模块被纯 Node 的测试引用。
setCursorGetter(() => screen.getCursorScreenPoint())

import { dirname, join } from 'path'

/**
 * 把后端端口传给渲染层。
 *
 * 用 additionalArguments 而不是 IPC：渲染层的 httpClient 里 base URL 是**模块级常量**，
 * 而 IPC 是异步的 —— 改成异步初始化要动一大片调用点。additionalArguments 在建窗口时
 * 就定好，preload 同步读 process.argv 就能拿到。
 *
 * 注意：主窗口必须在后端端口挑好之后才创建（启动顺序就是这样的）。
 */
const backendPortArgs = () => [`--rankpeek-backend-port=${getBackendPort()}`]
import { homedir, tmpdir } from 'os'
import { spawn, ChildProcess } from 'child_process'
import * as fs from 'fs'
import * as https from 'https'
import * as http from 'http'
import {
  closeLocalDatabase,
  getLocalDatabase,
  initLocalDatabase,
  registerDatabaseIpcHandlers,
  type LocalDatabaseLogger
} from './database/index'
import {
  BACKEND_PORT_FROM,
  BackendIdentityMismatchError,
  backendBaseUrl,
  createBackendInstanceId,
  fetchBackendIdentity,
  findFreeBackendPort,
  getBackendPort,
  setBackendPort,
  waitForBackend
} from './backendStartup'
import { getTrayMenuEntries, getWindowCloseAction, getWindowMinimizeAction, type TrayMenuAction } from './trayBehavior'
import {
  diagnoseLcuReader,
  getLcuAuthInfo,
  isLcuReaderAvailable,
  isLeagueGameRunning,
  getLeagueGameSessionKey,
  type LcuAuthInfo
} from './lcuReader'
import { sendDailyPing } from './dailyPing'
import { startHextechGameWatcher } from './hextechGameWatcher'
import { findLeagueClientBounds, findLeagueGameBounds, leagueWindowDiagnostics } from './leagueWindow'
import {
  applyHextechOverlayMode,
  closeHextechOverlay,
  closeHextechOverlayMode,
  isHextechOverlayOpen,
  hextechOverlayWindow,
  resizeInGamePanelToContent,
  isInGameOverlayOpen,
  openHextechOverlay,
  openHextechOverlayInactive,
  setInGameHitRects,
  setInGameHoverArmed,
  setInGameStripActive,
  isInGameTabAvailable,
  toggleHextechOverlay,
  flushOverlayBounds,
  type HextechOverlayMode
} from './hextechOverlay'
import { recognizeNowAsync, recognizerPerfSummary, recognizerStatus, setCandidateNames, setCursorGetter, setFrameProvider, warmUp } from './hextech/recognizer.ts'
import { geomForScreen } from './hextech/capture.ts'
import {
  installCaptureFrameBridge,
  isCaptureWindowOpen,
  setCaptureFps,
  startCaptureWindow,
  stopCaptureWindow
} from './hextechCaptureWindow.ts'
import { readLiveClientLevel } from './liveClient.ts'
import {
  championAugmentStats,
  comboStatus,
  estimateAugments,
  globalAugmentStats,
  recommendItems,
  setSnapshotCacheDir,
  warmUpCombo
} from './hextech/combo.ts'

/**
 * 透明贴片盖在游戏窗口上时，Chromium 的「原生窗口遮挡计算」会把它判定成被遮住，
 * 于是不再出帧 —— 表现就是窗口 IsWindowVisible=true 但屏幕上什么都没有。
 * 顺手把后台节流也关掉，贴片/OCR 才不会因为"看不见"被降频。
 */
app.commandLine.appendSwitch('disable-features', 'CalculateNativeWinOcclusion')
app.commandLine.appendSwitch('disable-backgrounding-occluded-windows')
// **不要开全局 disable-renderer-backgrounding。**
// 那等于让每个渲染进程（主窗口、设置页、OP.GG、抓帧窗）都不许被节流 ——
// 明明只有贴片窗口需要"看不见也保持时序"。需要的那两个窗口
// （hextechOverlay / hextechCaptureWindow）各自在 webPreferences 里设了
// backgroundThrottling:false，作用域正好，别在这里一刀切。


let mainWindow: BrowserWindow | null = null
let splashWindow: BrowserWindow | null = null
let opggWindow: BrowserWindow | null = null
let backendProcess: ChildProcess | null = null
let appTray: Tray | null = null
let isQuitting = false
let startupFallbackTimer: ReturnType<typeof setTimeout> | null = null
let startupCheckInterval: ReturnType<typeof setInterval> | null = null
let noLcuTimeout: ReturnType<typeof setTimeout> | null = null
let minimumSplashTimer: ReturnType<typeof setTimeout> | null = null
let startupExitStarted = false
let startupStartedAt = 0
let backendShutdownInProgress = false
let backendShutdownCompleted = false
let backendInstanceId: string | null = null
let lcuAuthPushInterval: ReturnType<typeof setInterval> | null = null
let lastPushedAuth: LcuAuthInfo | null = null
let lastPushedBackendInstanceId: string | null = null
let lastBackendIdentityCheckAt = 0

const isDev = process.env.NODE_ENV === 'development' || !app.isPackaged
/** 后端 API 前缀。端口是运行时定的，所以每次取。 */
const apiBaseUrl = () => backendBaseUrl() + '/api/v1'
const STARTUP_CHECK_INTERVAL_MS = 500
const NO_LCU_TIMEOUT_MS = 6000
const STARTUP_FORCE_TIMEOUT_MS = 10000
const MIN_SPLASH_VISIBLE_MS = 3600
const BACKEND_SHUTDOWN_REQUEST_TIMEOUT_MS = 2000
const BACKEND_GRACEFUL_EXIT_TIMEOUT_MS = 5000
const OPGG_WINDOW_TITLE = 'RP-OPGG'
const LOG_ROTATION_MAX_BYTES = 4 * 1024 * 1024
const LOG_ROTATION_KEEP_COUNT = 3
/**
 * 整个日志目录的硬上限。
 *
 * 实测（用户朋友的日志，2026-10-17）：**一天 32MB、17 万行**，其中三万多行是后端
 * 每 2.75 秒一次的段位轮询。老版本只在**启动时**轮转一次，应用一直不重启就一直长。
 * 所以这里加了总上限：启动时超过就**直接丢掉重建**，不走轮转 —— 轮转只是改名，
 * 磁盘还占着，对已经涨到几百 MB 的老用户没用。
 */
const LOG_TOTAL_MAX_BYTES = 12 * 1024 * 1024
const CORRUPT_BACKUP_KEEP_COUNT = 3

type StartupExitMode = 'smooth' | 'quick'

/**
 * 实测一个目录能不能写：建目录 + 写探针文件 + 删掉。
 *
 * 为什么不能直接信默认目录：有些机器（企业策略、安全软件、或刚编译出来的未签名 exe）
 * 会拒绝对 %APPDATA% 和 %TEMP% 的写入。那种情况下 Electron 在创建日志写流时会抛
 * 未捕获异常直接退出，用户看到的就是"双击没反应"—— 报错还被吞掉了，极难排查。
 */
function isDirWritable(dir: string): boolean {
  try {
    fs.mkdirSync(dir, { recursive: true })
    const probe = join(dir, '.rankpeek-write-probe')
    fs.writeFileSync(probe, 'ok')
    fs.rmSync(probe, { force: true })
    return true
  } catch {
    return false
  }
}

/** 按顺序挑第一个实测能写的目录。 */
function pickWritableDir(candidates: (string | undefined | null)[]): string | null {
  for (const candidate of candidates) {
    if (candidate && isDirWritable(candidate)) {
      return candidate
    }
  }
  return null
}

// 默认用户数据目录写不进去就退到安装目录下的 data，再不行退到系统临时目录下的 RankPeek。
const defaultUserDataDir = app.getPath('userData')
const fallbackUserDataDir = pickWritableDir([
  defaultUserDataDir,
  join(dirname(app.getPath('exe')), 'data'),
  join(tmpdir(), 'RankPeek')
])
const userDataDir = fallbackUserDataDir ?? defaultUserDataDir
if (userDataDir !== defaultUserDataDir) {
  app.setPath('userData', userDataDir)
  app.setPath('logs', join(userDataDir, 'logs'))
}

const logDir = app.getPath('logs')
const logFile = join(logDir, 'rankpeek.log')

// 日志写不进去也不能把应用弄死：降级成只写控制台
let logStream: fs.WriteStream | null = null
try {
  if (!fs.existsSync(logDir)) {
    fs.mkdirSync(logDir, { recursive: true })
  }
  rotateLogFile(logFile)
  logStream = fs.createWriteStream(logFile, { flags: 'a' })
  logStream.on('error', () => {
    logStream = null
  })
} catch (error) {
  logStream = null
  console.warn(`RankPeek log file unavailable, continuing without it: ${String(error)}`)
}

const boundsFile = join(userDataDir, 'window-bounds.json')
const opggBoundsFile = join(userDataDir, 'opgg-window-bounds.json')

/**
 * 后端的数据根目录。
 *
 * 默认是 %USERPROFILE%\.rankpeek，但有些机器上连这个目录都建不出来
 * （实测 AccessDeniedException 直接让后端起不来），所以这里挑一个实测能写的。
 * 已经存在旧目录的话优先沿用，不让老用户的数据"搬家"。
 */
const legacyDataRoot = join(homedir(), '.rankpeek')
const localDataRoot = pickWritableDir([
  process.env.RANKPEEK_LOCAL_DATA_ROOT,
  fs.existsSync(legacyDataRoot) ? legacyDataRoot : null,
  join(userDataDir, 'local-data'),
  join(dirname(app.getPath('exe')), 'data-root')
]) ?? join(userDataDir, 'local-data')
let storageRetentionTimer: NodeJS.Immediate | null = null

interface OpggChampionQuery {
  enabled?: boolean
  reason?: string
  championId?: number | null
  mode?: string
  region?: 'kr' | string
  tier?: string
  position?: string
  filterLabel?: string
}

interface OpggWindowBoundsState {
  bounds: Rectangle
  userMoved: boolean
}

/** 删掉超出保留数量的旧分卷（不管当前文件多大都清一遍）。 */
function pruneOldLogs(filePath: string) {
  for (let index = LOG_ROTATION_KEEP_COUNT + 1; index <= LOG_ROTATION_KEEP_COUNT + 5; index += 1) {
    fs.rmSync(`${filePath}.${index}`, { force: true })
  }
}

function rotateLogFile(filePath: string) {
  try {
    if (!fs.existsSync(filePath)) {
      return
    }
    const size = fs.statSync(filePath).size

    // 已经涨到总上限以上（老用户升级上来常见）：直接丢掉重建，别走轮转。
    if (size > LOG_TOTAL_MAX_BYTES) {
      fs.rmSync(filePath, { force: true })
      pruneOldLogs(filePath)
      return
    }

    if (size < LOG_ROTATION_MAX_BYTES) {
      // 当前文件没超，但旧分卷可能还堆着 —— 顺手清一遍
      pruneOldLogs(filePath)
      return
    }

    for (let index = LOG_ROTATION_KEEP_COUNT - 1; index >= 1; index -= 1) {
      const source = `${filePath}.${index}`
      const target = `${filePath}.${index + 1}`
      if (fs.existsSync(source)) {
        fs.renameSync(source, target)
      }
    }

    fs.renameSync(filePath, `${filePath}.1`)
    pruneOldLogs(filePath)
  } catch (error) {
    console.warn(`Failed to rotate RankPeek log: ${String(error)}`)
  }
}

function log(level: string, message: string) {
  const timestamp = new Date().toISOString()
  const logLine = `[${timestamp}] [${level}] ${message}\n`
  logStream?.write(logLine)
  console.log(logLine.trim())
}

const databaseLogger: LocalDatabaseLogger = {
  info: (message) => log('INFO', message),
  warn: (message) => log('WARN', message),
  error: (message) => log('ERROR', message)
}

function getMainIconPath() {
  return getPublicAssetPath('icon.ico')
}

function getTrayIconPath() {
  return getPublicAssetPath('tray-icon.ico')
}

function getPublicAssetPath(fileName: string) {
  return isDev
    ? join(__dirname, '../../public', fileName)
    : join(process.resourcesPath, 'public', fileName)
}

function scheduleLocalStorageRetention() {
  if (storageRetentionTimer) {
    return
  }

  storageRetentionTimer = setImmediate(async () => {
    storageRetentionTimer = null
    try {
      // 宿主进程模式下 getLocalDatabase() 是 Proxy，方法返回 Promise —— 必须 await，
      // 否则 result 是个 Promise，下面那行日志永远不会打印（功能静默失效，不报错）。
      const result = await getLocalDatabase().runStorageRetention()
      if (result.matchRecordsDeleted > 0 || result.matchDetailsDeleted > 0) {
        log(
          'INFO',
          `Local database retention applied: matchRecordsDeleted=${result.matchRecordsDeleted}, `
            + `matchDetailsDeleted=${result.matchDetailsDeleted}`
        )
      }
    } catch (error) {
      log('WARN', `Local database retention failed: ${String(error)}`)
    }
  })
}

async function saveAiMemoryExport({ payload }: Parameters<NonNullable<Parameters<typeof registerDatabaseIpcHandlers>[3]>['exportAiMemory']>[0]) {
  const defaultFileName = `rankpeek-ai-memory-${sanitizeFileToken(payload.accountPuuid)}-${Date.now()}.json`
  const saveResult = await dialog.showSaveDialog(mainWindow ?? undefined, {
    title: '导出 AI 记忆',
    defaultPath: join(app.getPath('documents'), defaultFileName),
    filters: [
      { name: 'JSON', extensions: ['json'] }
    ]
  })

  if (saveResult.canceled || !saveResult.filePath) {
    return {
      filePath: null,
      exportedCount: 0,
      canceled: true
    }
  }

  await fs.promises.writeFile(saveResult.filePath, JSON.stringify(payload, null, 2), 'utf8')
  return {
    filePath: saveResult.filePath,
    exportedCount: payload.records.length,
    canceled: false
  }
}

function sanitizeFileToken(value: string) {
  return value.replace(/[^a-zA-Z0-9_-]+/g, '-').slice(0, 32) || 'account'
}

async function clearElectronCacheArtifacts() {
  const userDataPath = app.getPath('userData')
  const deletedPaths: string[] = []
  const failedPaths: Array<{ path: string; error: string }> = []

  try {
    await session.defaultSession.clearCache()
  } catch (error) {
    failedPaths.push({ path: 'electron-session-cache', error: String(error) })
  }

  for (const directoryName of ['Cache', 'Code Cache', 'GPUCache']) {
    const directoryPath = join(userDataPath, directoryName)
    try {
      await fs.promises.rm(directoryPath, { recursive: true, force: true })
      deletedPaths.push(directoryPath)
    } catch (error) {
      failedPaths.push({ path: directoryPath, error: String(error) })
    }
  }

  for (const directoryPath of [userDataPath, join(userDataPath, 'user-store')]) {
    const deleted = await pruneCorruptUserStoreBackups(directoryPath)
    deletedPaths.push(...deleted)
  }

  return {
    deletedPaths,
    failedPaths
  }
}

async function pruneCorruptUserStoreBackups(directoryPath: string) {
  try {
    const entries = await fs.promises.readdir(directoryPath, { withFileTypes: true })
    const backups = await Promise.all(
      entries
        .filter((entry) => entry.isFile() && /^rankpeek-user-store\.corrupt-.*\.json$/.test(entry.name))
        .map(async (entry) => {
          const filePath = join(directoryPath, entry.name)
          const stat = await fs.promises.stat(filePath)
          return { filePath, mtimeMs: stat.mtimeMs }
        })
    )

    backups.sort((left, right) => left.mtimeMs - right.mtimeMs || left.filePath.localeCompare(right.filePath))
    const deleted: string[] = []
    for (const backup of backups.slice(0, Math.max(0, backups.length - CORRUPT_BACKUP_KEEP_COUNT))) {
      await fs.promises.rm(backup.filePath, { force: true })
      deleted.push(backup.filePath)
    }
    return deleted
  } catch {
    return []
  }
}

function loadWindowBounds(): { width: number; height: number; x: number; y: number } | null {
  try {
    if (fs.existsSync(boundsFile)) {
      return JSON.parse(fs.readFileSync(boundsFile, 'utf-8'))
    }
  } catch {
    log('WARN', 'Failed to load window bounds')
  }

  return null
}

/** 窗口位置落盘用的合并定时器（见 saveWindowBounds 的说明）。 */
let boundsSaveTimer: ReturnType<typeof setTimeout> | null = null

/** 立刻落盘。退出前必须调一次，否则最后 300ms 的移动会丢。 */
function writeWindowBoundsNow() {
  if (boundsSaveTimer) {
    clearTimeout(boundsSaveTimer)
    boundsSaveTimer = null
  }
  if (!mainWindow) {
    return
  }

  try {
    const bounds = mainWindow.getBounds()
    // 异步写：拖动窗口时主进程不能等磁盘。写失败只记一条日志，位置丢了不影响任何功能。
    void fs.promises.writeFile(boundsFile, JSON.stringify(bounds)).catch(() => {
      log('WARN', 'Failed to save window bounds')
    })
  } catch {
    log('WARN', 'Failed to save window bounds')
  }
}

/**
 * 存窗口位置 —— **合并成一次异步写**。
 *
 * 拖动/缩放窗口时 move/resize 事件每秒几十次，原来每一次都 writeFileSync：
 * 主进程同步等磁盘 + 事件循环被反复打断（拖动会一顿一顿的）。
 * 合并 300ms 既能保住"记住位置"，也不会在拖动时写盘。
 */
function saveWindowBounds() {
  if (!mainWindow) {
    return
  }
  if (boundsSaveTimer) {
    return
  }
  boundsSaveTimer = setTimeout(() => {
    boundsSaveTimer = null
    writeWindowBoundsNow()
  }, 300)
}

function loadOpggWindowBounds(): OpggWindowBoundsState | null {
  try {
    if (!fs.existsSync(opggBoundsFile)) {
      return null
    }

    const parsed = JSON.parse(fs.readFileSync(opggBoundsFile, 'utf-8'))
    const bounds = isWindowBounds(parsed?.bounds) ? parsed.bounds : parsed
    if (!isWindowBounds(bounds)) {
      return null
    }

    return {
      bounds,
      userMoved: parsed?.userMoved !== false
    }
  } catch {
    log('WARN', 'Failed to load OP.GG window bounds')
    return null
  }
}

function saveOpggWindowBounds(bounds: Rectangle, userMoved = true) {
  try {
    fs.writeFileSync(opggBoundsFile, JSON.stringify({ bounds, userMoved }))
  } catch {
    log('WARN', 'Failed to save OP.GG window bounds')
  }
}

function isWindowBounds(value: unknown): value is Rectangle {
  if (!isRecord(value)) {
    return false
  }

  return ['x', 'y', 'width', 'height'].every(key => {
    const numberValue = value[key]
    return typeof numberValue === 'number' && Number.isFinite(numberValue)
  })
}

function showMainWindow() {
  if (!mainWindow) {
    createWindow()
    return
  }

  if (mainWindow.isMinimized()) {
    mainWindow.restore()
  }

  if (!mainWindow.isVisible()) {
    mainWindow.show()
  }

  mainWindow.focus()
}

function hideWindowToTray() {
  if (!mainWindow) {
    return
  }

  saveWindowBounds()
  mainWindow.hide()
  log('INFO', 'Window hidden to tray')
}

function navigateRenderer(path: string) {
  if (!mainWindow) {
    return
  }

  showMainWindow()
  if (mainWindow.webContents.isLoadingMainFrame()) {
    mainWindow.webContents.once('did-finish-load', () => {
      mainWindow?.webContents.send('tray:navigate', path)
    })
    return
  }

  mainWindow.webContents.send('tray:navigate', path)
}

function toggleDevTools() {
  if (!mainWindow) {
    return
  }

  if (mainWindow.webContents.isDevToolsOpened()) {
    mainWindow.webContents.closeDevTools()
    return
  }

  mainWindow.webContents.openDevTools({ mode: 'detach' })
}

function handleTrayAction(action: TrayMenuAction) {
  switch (action) {
    case 'show-window':
      showMainWindow()
      return
    case 'hide-window':
      hideWindowToTray()
      return
    case 'navigate-home':
      navigateRenderer('/')
      return
    case 'navigate-summoner':
      navigateRenderer('/summoner')
      return
    case 'navigate-match-history':
      navigateRenderer('/match-history')
      return
    case 'toggle-devtools':
      toggleDevTools()
      return
    case 'quit':
      isQuitting = true
      app.quit()
      return
    default:
      return
  }
}

function createTray() {
  if (appTray) {
    return
  }

  appTray = new Tray(getTrayIconPath())
  appTray.setToolTip('RankPeek')

  const menuEntries: MenuItemConstructorOptions[] = getTrayMenuEntries().map((entry) => (
    entry.action === 'separator'
      ? { type: 'separator' }
      : {
          label: entry.label,
          click: () => handleTrayAction(entry.action)
        }
  ))

  appTray.setContextMenu(Menu.buildFromTemplate(menuEntries))

  appTray.on('click', () => {
    if (mainWindow?.isVisible()) {
      hideWindowToTray()
      return
    }

    showMainWindow()
  })
}

function createSplashWindow() {
  if (splashWindow) {
    return
  }

  splashWindow = new BrowserWindow({
    width: 480,
    height: 520,
    frame: false,
    transparent: false,
    backgroundColor: '#000000',
    resizable: false,
    show: false,
    minimizable: false,
    maximizable: false,
    fullscreenable: false,
    center: true,
    skipTaskbar: true,
    webPreferences: {
      nodeIntegration: false,
      contextIsolation: true,
      sandbox: true
    }
  })

  splashWindow.removeMenu()
  void splashWindow.loadFile(getPublicAssetPath('loading.html')).catch((error) => {
    log('WARN', `Failed to load splash screen: ${String(error)}`)
  })

  splashWindow.once('ready-to-show', () => {
    if (splashWindow) {
      showSplashWindowOnceOnTop(splashWindow)
    }
  })

  splashWindow.on('closed', () => {
    splashWindow = null
  })
}

function showSplashWindowOnceOnTop(window: BrowserWindow) {
  if (window.isDestroyed()) {
    return
  }

  window.setAlwaysOnTop(true)
  window.show()
  window.focus()
  window.setAlwaysOnTop(false)
}

function closeSplashWindow() {
  if (!splashWindow) {
    return
  }

  if (!splashWindow.isDestroyed()) {
    splashWindow.close()
  }
  splashWindow = null
}

function getOpggWindowUrl() {
  return isDev
    ? 'http://localhost:5173/#/opgg'
    : join(__dirname, '../renderer/index.html')
}

async function openOpggWindow(query?: OpggChampionQuery) {
  try {
    const opened = await focusOrCreateOpggWindow(query)
    return {
      success: true,
      data: { opened }
    }
  } catch (error) {
    log('WARN', `Failed to open OP.GG window: ${String(error)}`)
    return {
      success: false,
      error: String(error)
    }
  }
}

async function focusOrCreateOpggWindow(query?: OpggChampionQuery): Promise<boolean> {
  if (opggWindow && !opggWindow.isDestroyed()) {
    if (opggWindow.isMinimized()) {
      opggWindow.restore()
    }
    if (!opggWindow.isVisible()) {
      opggWindow.show()
    }
    opggWindow.focus()
    sendOpggInitialQuery(query)
    return false
  }

  await createOpggWindow(query)
  return true
}

async function createOpggWindow(query?: OpggChampionQuery) {
  const storedBounds = loadOpggWindowBounds()
  const initialBounds = storedBounds?.userMoved
    ? storedBounds.bounds
    : await resolveInitialOpggWindowBounds()
  let trackingUserBounds = false

  opggWindow = new BrowserWindow({
    width: initialBounds.width,
    height: initialBounds.height,
    x: initialBounds.x,
    y: initialBounds.y,
    minWidth: 720,
    minHeight: 560,
    show: false,
    frame: false,
    transparent: false,
    backgroundColor: '#111827',
    webPreferences: {
      nodeIntegration: false,
      contextIsolation: true,
      preload: join(__dirname, '../preload/preload.js'),
      webSecurity: true,
      spellcheck: false,
      additionalArguments: backendPortArgs()
    },
    icon: getMainIconPath(),
    title: OPGG_WINDOW_TITLE,
    titleBarStyle: 'hidden',
    thickFrame: true
  })

  const createdWindow = opggWindow
  const saveMovedBounds = () => {
    if (!trackingUserBounds || createdWindow.isDestroyed()) {
      return
    }
    saveOpggWindowBounds(createdWindow.getBounds(), true)
  }

  createdWindow.removeMenu()
  createdWindow.setTitle(OPGG_WINDOW_TITLE)
  createdWindow.on('page-title-updated', (event) => {
    event.preventDefault()
    createdWindow.setTitle(OPGG_WINDOW_TITLE)
  })
  createdWindow.on('closed', () => {
    if (opggWindow === createdWindow) {
      opggWindow = null
    }
  })
  createdWindow.on('move', saveMovedBounds)
  createdWindow.on('resize', saveMovedBounds)
  createdWindow.once('ready-to-show', () => {
    createdWindow.show()
    createdWindow.focus()
    setTimeout(() => {
      trackingUserBounds = true
    }, 300)
  })
  createdWindow.webContents.once('did-finish-load', () => {
    sendOpggInitialQuery(query)
  })
  createdWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (url.startsWith('http')) {
      void shell.openExternal(url)
    }
    return { action: 'deny' }
  })

  if (isDev) {
    void createdWindow.loadURL(getOpggWindowUrl())
  } else {
    void createdWindow.loadFile(getOpggWindowUrl(), { hash: '/opgg' })
  }
}

function sendOpggInitialQuery(query?: OpggChampionQuery) {
  if (!opggWindow || opggWindow.isDestroyed() || !query) {
    return
  }

  if (opggWindow.webContents.isLoadingMainFrame()) {
    opggWindow.webContents.once('did-finish-load', () => {
      opggWindow?.webContents.send('opgg:initialQuery', query)
    })
    return
  }

  opggWindow.webContents.send('opgg:initialQuery', query)
}

async function resolveInitialOpggWindowBounds(): Promise<Rectangle> {
  const defaultSize = { width: 980, height: 720 }
  const workArea = screen.getPrimaryDisplay().workArea
  return clampBoundsToWorkArea({
    x: Math.round(workArea.x + (workArea.width - defaultSize.width) / 2),
    y: Math.round(workArea.y + (workArea.height - defaultSize.height) / 2),
    ...defaultSize
  }, workArea)
}

function clampBoundsToWorkArea(bounds: Rectangle, workArea: Rectangle): Rectangle {
  const width = Math.min(bounds.width, workArea.width)
  const height = Math.min(bounds.height, workArea.height)
  return {
    width,
    height,
    x: Math.min(Math.max(bounds.x, workArea.x), workArea.x + workArea.width - width),
    y: Math.min(Math.max(bounds.y, workArea.y), workArea.y + workArea.height - height)
  }
}

function clearStartupTimers() {
  if (!startupFallbackTimer) {
    // Continue clearing the other startup timers below.
  } else {
    clearTimeout(startupFallbackTimer)
    startupFallbackTimer = null
  }

  if (startupCheckInterval) {
    clearInterval(startupCheckInterval)
    startupCheckInterval = null
  }

  if (noLcuTimeout) {
    clearTimeout(noLcuTimeout)
    noLcuTimeout = null
  }

  if (minimumSplashTimer) {
    clearTimeout(minimumSplashTimer)
    minimumSplashTimer = null
  }
}

function requestStartupExit(mode: StartupExitMode) {
  if (startupExitStarted) {
    return
  }

  if (mode === 'smooth') {
    const remainingVisibleTime = MIN_SPLASH_VISIBLE_MS - (Date.now() - startupStartedAt)
    if (remainingVisibleTime > 0) {
      if (!minimumSplashTimer) {
        minimumSplashTimer = setTimeout(() => {
          minimumSplashTimer = null
          requestStartupExit(mode)
        }, remainingVisibleTime)
      }
      return
    }
  }

  runStartupExit(mode)
}

function runStartupExit(mode: StartupExitMode) {
  if (startupExitStarted || !mainWindow || mainWindow.isDestroyed()) {
    return
  }

  startupExitStarted = true
  clearStartupTimers()

  const showMainWindowAfterSplash = () => {
    closeSplashWindow()
    if (!mainWindow || mainWindow.isDestroyed()) {
      return
    }

    mainWindow.show()
    mainWindow.focus()
  }

  if (splashWindow && !splashWindow.isDestroyed()) {
    const exitScript = mode === 'smooth'
      ? 'typeof window.finishWithLCU === "function" && window.finishWithLCU()'
      : 'typeof window.finishWithoutLCU === "function" && window.finishWithoutLCU()'

    void splashWindow.webContents
      .executeJavaScript(exitScript)
      .catch((error) => {
        log('WARN', `Failed to finish splash animation: ${String(error)}`)
      })

    setTimeout(showMainWindowAfterSplash, mode === 'smooth' ? 2500 : 1700)
    return
  }

  showMainWindowAfterSplash()
}

function startStartupReadinessChecks() {
  clearStartupTimers()
  startupStartedAt = Date.now()

  let lcuReady = false
  let dataReady = false
  let isChecking = false

  const checkReadiness = async () => {
    if (startupExitStarted || dataReady || isChecking) {
      return
    }

    isChecking = true
    try {
      lcuReady = await checkLcuReady()
      if (!lcuReady) {
        return
      }

      dataReady = await checkHomeDataReady()
      if (dataReady) {
        requestStartupExit('smooth')
      }
    } finally {
      isChecking = false
    }
  }

  startupCheckInterval = setInterval(() => {
    void checkReadiness()
  }, STARTUP_CHECK_INTERVAL_MS)

  void checkReadiness()

  noLcuTimeout = setTimeout(() => {
    if (!dataReady && !lcuReady) {
      requestStartupExit('quick')
    }
  }, NO_LCU_TIMEOUT_MS)

  startupFallbackTimer = setTimeout(() => {
    requestStartupExit('quick')
  }, STARTUP_FORCE_TIMEOUT_MS)
}

async function checkLcuReady() {
  const gameStatePayload = await fetchStartupJson(`${apiBaseUrl()}/session/game-state`)
  const gameState = unwrapApiResponse(gameStatePayload)
  if (isConnectedPayload(gameState)) {
    return true
  }

  const connectedPayload = await fetchStartupJson(`${apiBaseUrl()}/session/connected`)
  const connected = unwrapApiResponse(connectedPayload)
  if (connected === true || isConnectedPayload(connected)) {
    return true
  }

  return false
}

async function checkHomeDataReady() {
  const gameStatePayload = await fetchStartupJson(`${apiBaseUrl()}/session/game-state`)
  const gameState = unwrapApiResponse(gameStatePayload)
  const gameStatePuuid = getSummonerPuuid(gameState)

  const summonerPayload = await fetchStartupJson(`${apiBaseUrl()}/summoner/me`)
  const summoner = unwrapApiResponse(summonerPayload)
  const puuid = getSummonerPuuid(summoner) ?? gameStatePuuid

  if (!puuid) {
    return false
  }

  const [rankPayload, rankedWinRatesPayload, matchesReady] = await Promise.all([
    fetchStartupJson(`${apiBaseUrl()}/summoner/rank/${encodeURIComponent(puuid)}`),
    fetchStartupJson(`${apiBaseUrl()}/summoner/ranked-win-rates/${encodeURIComponent(puuid)}`),
    hasAnalyzableMatches(puuid)
  ])
  const rank = unwrapApiResponse(rankPayload)
  const rankedWinRates = unwrapApiResponse(rankedWinRatesPayload)

  return rank !== null && rankedWinRates !== null && matchesReady
}

async function hasAnalyzableMatches(puuid: string) {
  const matchesPayload = await fetchStartupJson(
    `${apiBaseUrl()}/summoner/matches/${encodeURIComponent(puuid)}?begIndex=0&endIndex=9`
  )
  const matches = unwrapApiResponse(matchesPayload)

  return Array.isArray(matches) && matches.length > 0
}

async function fetchStartupJson(url: string): Promise<unknown> {
  try {
    const response = await fetch(url)
    if (!response.ok) {
      return null
    }

    return await response.json()
  } catch {
    return null
  }
}

function unwrapApiResponse(payload: unknown): unknown {
  if (!isRecord(payload) || !('data' in payload)) {
    return payload
  }

  return payload.data
}

function isConnectedPayload(payload: unknown): boolean {
  if (payload === true) {
    return true
  }

  if (!isRecord(payload)) {
    return false
  }

  return payload.connected === true
}

function getSummonerPuuid(payload: unknown): string | null {
  if (!isRecord(payload)) {
    return null
  }

  if (typeof payload.puuid === 'string' && payload.puuid.length > 0) {
    return payload.puuid
  }

  return getSummonerPuuid(payload.summoner)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null
}

/** 悬浮窗的加载参数（dev 走 Vite，打包后走 renderer/index.html）。 */
function hextechOverlayOptions() {
  return {
    isDev,
    devUrl: 'http://localhost:5173',
    rendererFile: join(__dirname, '../renderer/index.html'),
    preloadPath: join(__dirname, '../preload/preload.js'),
    iconPath: getMainIconPath(),
    // 跟 OP.GG 窗口一样：玩家拖过/拉过的大小记在 userData 里
    boundsFile: join(app.getPath('userData'), 'hextech-overlay-bounds.json')
  }
}

function asOverlayMode(value: unknown): HextechOverlayMode {
  return value === 'in-game' ? 'in-game' : 'champ-select'
}

/** 悬浮窗设置：只存「海斗对局中自动弹出」这一个开关。 */
interface HextechOverlaySettings {
  autoOpen: boolean
}

function loadHextechOverlaySettings(): HextechOverlaySettings {
  for (const file of [join(app.getPath('userData'), 'hextech-overlay.json'), join(app.getAppPath(), 'hextech-overlay.json')]) {
    try {
      const parsed = JSON.parse(fs.readFileSync(file, 'utf-8'))
      return { autoOpen: parsed?.autoOpen === true }
    } catch {
      // 换下一个位置
    }
  }
  return { autoOpen: false }
}

let hextechOverlayAutoOpen = loadHextechOverlaySettings().autoOpen

/**
 * 设置文件写在 userData；写不进去（受限环境/权限）就退到应用目录，
 * 免得开关每次重启都丢。
 */
function hextechSettingsFilePath(): string {
  const primary = join(app.getPath('userData'), 'hextech-overlay.json')
  try {
    fs.mkdirSync(app.getPath('userData'), { recursive: true })
    fs.accessSync(app.getPath('userData'), fs.constants.W_OK)
    return primary
  } catch {
    return join(app.getAppPath(), 'hextech-overlay.json')
  }
}

function hextechOverlayState(): { open: boolean; inGameOpen: boolean; autoOpen: boolean } {
  return {
    open: isHextechOverlayOpen(),
    inGameOpen: isInGameOverlayOpen(),
    autoOpen: hextechOverlayAutoOpen
  }
}

function setHextechOverlayAutoOpen(enabled: boolean): { open: boolean; inGameOpen: boolean; autoOpen: boolean } {
  hextechOverlayAutoOpen = enabled
  try {
    fs.writeFileSync(hextechSettingsFilePath(), JSON.stringify({ autoOpen: enabled }))
  } catch (error) {
    log('WARN', 'hextech overlay settings not saved: ' + String(error))
  }
  return hextechOverlayState()
}

function createWindow() {
  const storedBounds = loadWindowBounds()

  mainWindow = new BrowserWindow({
    width: storedBounds?.width ?? 1200,
    height: storedBounds?.height ?? 800,
    x: storedBounds?.x,
    y: storedBounds?.y,
    minWidth: 900,
    minHeight: 600,
    show: false,
    frame: false,
    transparent: false,
    backgroundColor: '#1a1a2e',
    webPreferences: {
      nodeIntegration: false,
      contextIsolation: true,
      preload: join(__dirname, '../preload/preload.js'),
      webSecurity: true,
      spellcheck: false,
      additionalArguments: backendPortArgs()
    },
    icon: getMainIconPath(),
    titleBarStyle: 'hidden',
    thickFrame: true
  })


  mainWindow.on('close', (event) => {
    const action = getWindowCloseAction({
      isTrayEnabled: Boolean(appTray),
      isQuitting
    })

    if (action === 'hide-to-tray') {
      event.preventDefault()
      hideWindowToTray()
      return
    }

    saveWindowBounds()
  })

  mainWindow.on('minimize', () => {
    const action = getWindowMinimizeAction({
      isTrayEnabled: Boolean(appTray),
      isQuitting
    })

    if (action === 'keep-minimized') {
      saveWindowBounds()
    }
  })

  mainWindow.on('closed', () => {
    clearStartupTimers()
    startupExitStarted = false
    mainWindow = null
  })

  mainWindow.on('resize', () => {
    saveWindowBounds()
  })

  mainWindow.on('move', () => {
    saveWindowBounds()
  })

  startStartupReadinessChecks()

  if (isDev) {
    void mainWindow.loadURL('http://localhost:5173')
    mainWindow.webContents.openDevTools()
  } else {
    void mainWindow.loadFile(join(__dirname, '../renderer/index.html'))
  }

  mainWindow.webContents.setWindowOpenHandler(({ url }) => {
    if (url.startsWith('http')) {
      void shell.openExternal(url)
    }

    return { action: 'deny' }
  })
}

const LCU_AUTH_PUSH_INTERVAL_MS = 3000

/**
 * 局内抓帧频率。
 *
 * **8fps**：让「新牌出现」时主进程手里的帧最多只旧 ~125ms（4fps 时是 250ms）。
 * 用户实测反馈「第三轮识别很慢」——识别链路本身很快（中位 1ms），慢的是「等下一帧」，
 * 所以把帧率提上去比改轮询更直接。WGC 抓帧实测 0~1ms/帧，这点开销可以忽略。
 *
 * 因为牌恰恰是在"没牌"的那一刻弹出来的 —— 降频会把面板出现时间拖到近 1 秒。
 * WGC 抓帧实测 0~1ms（异步，不冲刷 GPU 管线），这点开销可以忽略。
 */
const CAPTURE_FPS = 8
const BACKEND_IDENTITY_CHECK_INTERVAL_MS = 15000

async function resolveBackendInstanceId(): Promise<string | null> {
  const now = Date.now()
  if (now - lastBackendIdentityCheckAt < BACKEND_IDENTITY_CHECK_INTERVAL_MS) {
    return lastPushedBackendInstanceId
  }
  lastBackendIdentityCheckAt = now
  try {
    const identity = await fetchBackendIdentity()
    return identity.instanceId
  } catch {
    return null
  }
}

let lcuPushDiagnosticAt = 0

/**
 * 限频诊断：只在状态变化或每分钟一次时写日志，避免刷屏。
 *
 * **"客户端还没启动"不算异常，降成 INFO（5 分钟一次）。**
 * 实测：应用先于客户端启动时，49 分钟里刷出 49 条 WARN —— 而那只是正常的等待状态
 * （客户端一起来，推送立刻就成功了：日志里 `LCU auth pushed to backend: port=14815`）。
 * 真正值得 WARN 的是"进程在、但命令行读不到"（那种情况推送永远不会成功）。
 */
function logLcuPushSkip(reason: string, level: 'WARN' | 'INFO' = 'WARN', throttleMs = 60000): void {
  const now = Date.now()
  if (now - lcuPushDiagnosticAt < throttleMs) {
    return
  }
  lcuPushDiagnosticAt = now
  log(level, `LCU auth push skipped: ${reason}`)
}

async function pushLcuAuthToBackend(): Promise<void> {
  try {
    if (!isLcuReaderAvailable()) {
      logLcuPushSkip('koffi/LCU reader unavailable')
      return
    }
    const auth = getLcuAuthInfo()
    if (!auth) {
      const diagnosis = diagnoseLcuReader()
      // 进程列表里一个 LCU 都没有 = 客户端没开，属于预期状态（INFO，5 分钟一次）；
      // 进程在但拿不到认证 = 真异常（WARN，1 分钟一次）。
      const processMissing = Array.isArray(diagnosis?.pids) && diagnosis.pids.length === 0
      logLcuPushSkip(
        'LCU process not found or command line unreadable ' + JSON.stringify(diagnosis),
        processMissing ? 'INFO' : 'WARN',
        processMissing ? 300000 : 60000
      )
      return
    }

    // The backend holds LCU credentials in memory only, so a restarted backend needs them again
    // even when the credentials themselves did not change.
    const backendInstanceId = await resolveBackendInstanceId()
    const authUnchanged = lastPushedAuth
      && lastPushedAuth.port === auth.port
      && lastPushedAuth.token === auth.token
    if (authUnchanged && backendInstanceId === lastPushedBackendInstanceId) {
      return
    }

    const response = await fetch(`${apiBaseUrl()}/system/lcu-auth`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(auth)
    })

    if (response.ok) {
      lastPushedAuth = auth
      lastPushedBackendInstanceId = backendInstanceId
      log('INFO', `LCU auth pushed to backend: port=${auth.port}`)
    } else {
      logLcuPushSkip(`backend responded ${response.status}`)
    }
  } catch (e) {
    // 后端可能还没启动；限频记录一次原因，方便排查
    logLcuPushSkip(`request failed: ${String(e)}`)
  }
}

function startLcuAuthPusher(): void {
  if (lcuAuthPushInterval) return
  void pushLcuAuthToBackend()
  lcuAuthPushInterval = setInterval(() => { void pushLcuAuthToBackend() }, LCU_AUTH_PUSH_INTERVAL_MS)
}

function stopLcuAuthPusher(): void {
  if (lcuAuthPushInterval) {
    clearInterval(lcuAuthPushInterval)
    lcuAuthPushInterval = null
  }
}

/**
 * 后端意外退出后的自愈。
 *
 * <p>实测过原生后端在高并发下直接崩掉（exit code 3221225477 = 0xC0000005 访问违例）。
 * 进程一死，界面上什么都做不了 —— 战绩打不开、设置存不了、连不上客户端 ——
 * 但窗口还活着，用户完全不知道发生了什么。这里按时间窗限次重启；
 * 短时间内崩太多次就弹框说明，别再假装一切正常。
 */
const backendCrashTimes: number[] = []
const BACKEND_CRASH_WINDOW_MS = 10 * 60 * 1000
const BACKEND_CRASH_MAX_IN_WINDOW = 5
const BACKEND_RESTART_DELAY_MS = 3000
let backendRestartTimer: ReturnType<typeof setTimeout> | null = null
/**
 * 后端是否成功起来过一次。
 *
 * <p>启动阶段就失败（端口被另一个 RankPeek 占着、后端起不来）不是"崩溃"，
 * 那条路原本的收尾是干净退出 + 报错；以前我在这里也去重启，结果就是
 * 重复启动时白重试 5 次再弹一个"后台服务已停止"的框。
 */
let backendStartupCompleted = false

function maybeRestartBackend(code: number | null, signal: string | null): void {
  if (isDev || isQuitting || backendShutdownInProgress || backendShutdownCompleted) {
    return
  }
  if (!backendStartupCompleted) {
    // 启动阶段就挂了：交给 startBackend 的失败分支（它会记录并退出应用），别在这儿重试
    log('WARN', `Backend failed during startup (code=${String(code)}, signal=${String(signal)}); not restarting`)
    return
  }
  if (backendRestartTimer) {
    return
  }
  const now = Date.now()
  while (backendCrashTimes.length && now - backendCrashTimes[0] > BACKEND_CRASH_WINDOW_MS) {
    backendCrashTimes.shift()
  }
  backendCrashTimes.push(now)
  if (backendCrashTimes.length > BACKEND_CRASH_MAX_IN_WINDOW) {
    log('ERROR', `Backend crashed ${backendCrashTimes.length} times in 10 minutes (last code=${String(code)}, signal=${String(signal)}); giving up auto-restart`)
    dialog.showErrorBox(
      'RankPeek 后台服务已停止',
      '后台服务反复异常退出，战绩、设置、客户端连接都会不可用。\n\n' +
        '请重启 RankPeek；如果一直这样，请把日志一起发给我们。'
    )
    return
  }
  log('WARN', `Backend exited unexpectedly (code=${String(code)}, signal=${String(signal)}); restarting in ${BACKEND_RESTART_DELAY_MS}ms (${backendCrashTimes.length}/${BACKEND_CRASH_MAX_IN_WINDOW} in 10min)`)
  backendRestartTimer = setTimeout(() => {
    backendRestartTimer = null
    void startBackend()
      .then(() => log('INFO', 'Backend restarted after unexpected exit'))
      .catch((error) => log('ERROR', `Backend restart failed: ${String(error)}`))
  }, BACKEND_RESTART_DELAY_MS)
}

/**
 * 挑一个能用的后端端口，并记进 backendStartup 的模块状态里。
 *
 * **为什么需要**：8080 在用户机器上太容易撞车 —— Docker / Jenkins / 代理工具，
 * 或者**上一次没退干净的 RankPeek 自己**。实测有用户就是这么卡在启动界面的：
 * 日志里是 `java.net.BindException: Address already in use`，而界面上只显示
 * "后端启动超时"，用户完全无从下手。
 *
 * **8080 优先**：没冲突时和以前的行为一模一样，只有真撞上了才往后挪。
 */
async function pickBackendPort(): Promise<number> {
  try {
    const port = await findFreeBackendPort()
    if (port !== BACKEND_PORT_FROM) {
      log('WARN', `端口 ${BACKEND_PORT_FROM} 被占用，改用 ${port}`)
    }
    setBackendPort(port)
    return port
  } catch (error) {
    log('WARN', `挑后端端口失败，退回 ${BACKEND_PORT_FROM}：${String(error)}`)
    setBackendPort(BACKEND_PORT_FROM)
    return BACKEND_PORT_FROM
  }
}

async function startBackend(): Promise<void> {
  if (isDev) {
    log('INFO', `Development mode: backend is expected on port ${BACKEND_PORT_FROM}`)
    setBackendPort(BACKEND_PORT_FROM)
    return
  }
  // 端口必须在 spawn 之前定下来（要写进子进程的环境变量）
  const port = await pickBackendPort()
  log('INFO', `Backend port: ${port}`)
  return new Promise((resolve, reject) => {

    const exePath = join(process.resourcesPath, 'backend', 'rankpeek-backend.exe')
    const spawnedBackendInstanceId = createBackendInstanceId()
    backendInstanceId = spawnedBackendInstanceId
    log('INFO', `Starting backend from ${exePath}`)

    // 后端（Tomcat）要在临时目录里建工作目录。挑一个**实测能写**的，而不是直接信 %TEMP%：
    // 一是有些机器上 %TEMP% 权限受限，实测过 AccessDeniedException 让后端直接起不来；
    // 二是别在用户 %TEMP% 里堆几百个 tomcat.8080.* 残留。
    const backendTmpDir = pickWritableDir([
      join(userDataDir, 'backend-tmp'),
      join(dirname(app.getPath('exe')), 'backend-tmp'),
      process.env.TEMP,
      process.env.TMP
    ])
    if (backendTmpDir) {
      log('INFO', `Backend temp dir: ${backendTmpDir}`)
    } else {
      log('WARN', 'No writable temp dir found for the backend; leaving it to the system default')
    }

    // ⚠️ 临时目录只能走环境变量，**不能**写成 -Djava.io.tmpdir=<路径> 命令行参数。
    // GraalVM 的原生 exe 在 Windows 上用 ANSI 代码页解析 argv：路径里只要有中文就会变乱码
    // （用户名是中文就必然中招），后端收到的临时目录不存在，Tomcat 建不了 tempDir 直接退出，
    // 现象是**卡在启动 logo 界面**。环境变量走 UTF-16，没这个问题（已实测对比验证）。
    backendProcess = spawn(exePath, [], {
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
      env: {
        ...process.env,
        ...(backendTmpDir ? { TEMP: backendTmpDir, TMP: backendTmpDir } : {}),
        // 端口走环境变量，不走命令行参数 —— 见 application.yml 里的说明
        RANKPEEK_BACKEND_PORT: String(getBackendPort()),
        RANKPEEK_LOCAL_DATA_ROOT: localDataRoot,
        RANKPEEK_BACKEND_INSTANCE_ID: spawnedBackendInstanceId
      }
    })
    backendShutdownCompleted = false

    const spawnedBackendProcess = backendProcess

    backendProcess.stdout?.on('data', (data) => {
      writeBackendOutput('stdout', data)
    })

    backendProcess.stderr?.on('data', (data) => {
      writeBackendOutput('stderr', data)
    })

    backendProcess.on('error', (error) => {
      log('ERROR', `Failed to start backend process: ${String(error)}`)
      reject(error)
    })

    backendProcess.on('exit', (code, signal) => {
      log('INFO', `Backend process exited: code=${String(code)}, signal=${String(signal)}`)
      if (backendProcess === spawnedBackendProcess) {
        backendProcess = null
        backendInstanceId = null
      }
      maybeRestartBackend(code, signal)
    })

    void waitForBackend({
      expectedInstanceId: spawnedBackendInstanceId,
      log: (message) => log('INFO', message)
    }).then(resolve).catch((error) => {
      if (error instanceof BackendIdentityMismatchError) {
        log('ERROR', error.message)
      }
      reject(error)
    })
  })
}

function writeBackendOutput(streamName: 'stdout' | 'stderr', data: Buffer | string) {
  const text = data.toString()
  for (const line of text.split(/\r?\n/)) {
    if (line.trim().length === 0) {
      continue
    }

    log(streamName === 'stderr' ? 'ERROR' : 'INFO', `Backend ${streamName}: ${line}`)
  }
}

async function stopBackend(): Promise<void> {
  if (isDev) {
    log('INFO', 'Development mode: leaving manually started backend running')
    return
  }

  const processToStop = backendProcess
  if (!processToStop) {
    return
  }

  log('INFO', 'Requesting backend graceful shutdown')
  const shutdownRequested = await requestBackendShutdown(backendInstanceId)

  const exited = await waitForBackendExit(processToStop, BACKEND_GRACEFUL_EXIT_TIMEOUT_MS)
  if (exited) {
    log('INFO', 'Backend exited after graceful shutdown request')
    if (backendProcess === processToStop) {
      backendProcess = null
      backendInstanceId = null
    }
    return
  }

  log('WARN', shutdownRequested
    ? 'Backend did not exit before timeout; falling back to process kill'
    : 'Backend shutdown request was skipped because port 8080 belongs to another backend; killing spawned process'
  )
  processToStop.kill()
  await waitForBackendExit(processToStop, 2000)
  if (backendProcess === processToStop) {
    backendProcess = null
    backendInstanceId = null
  }
}

async function requestBackendShutdown(expectedInstanceId: string | null): Promise<boolean> {
  if (expectedInstanceId) {
    try {
      const identity = await fetchBackendIdentity()
      if (identity.instanceId !== expectedInstanceId) {
        log('WARN', 'Skipping backend graceful shutdown because port 8080 does not belong to the spawned backend')
        return false
      }
    } catch (error) {
      log('WARN', `Could not verify backend identity before shutdown request: ${String(error)}`)
      return false
    }
  }

  const controller = new AbortController()
  const timeout = setTimeout(() => {
    controller.abort()
  }, BACKEND_SHUTDOWN_REQUEST_TIMEOUT_MS)

  try {
    const response = await fetch(`${apiBaseUrl()}/system/shutdown`, {
      method: 'POST',
      signal: controller.signal
    })
    log('INFO', `Backend shutdown request completed: status=${response.status}`)
    return true
  } catch (error) {
    log('WARN', `Backend shutdown request failed; will wait before fallback kill: ${String(error)}`)
    return false
  } finally {
    clearTimeout(timeout)
  }
}

function waitForBackendExit(processToWait: ChildProcess, timeoutMs: number): Promise<boolean> {
  if (processToWait.exitCode !== null || processToWait.signalCode !== null) {
    return Promise.resolve(true)
  }

  return new Promise((resolve) => {
    let settled = false
    const timeout = setTimeout(() => {
      if (settled) {
        return
      }
      settled = true
      processToWait.off('exit', handleExit)
      resolve(false)
    }, timeoutMs)

    const handleExit = () => {
      if (settled) {
        return
      }
      settled = true
      clearTimeout(timeout)
      resolve(true)
    }

    processToWait.once('exit', handleExit)
  })
}

function getIpcSenderWindow(event: IpcMainInvokeEvent) {
  return BrowserWindow.fromWebContents(event.sender) ?? mainWindow
}

ipcMain.handle('window:minimize', (event) => {
  getIpcSenderWindow(event)?.minimize()
})

ipcMain.handle('window:maximize', (event) => {
  const targetWindow = getIpcSenderWindow(event)
  if (targetWindow?.isMaximized()) {
    targetWindow.unmaximize()
    return
  }

  targetWindow?.maximize()
})

// 悬浮窗开关：海斗页里的按钮 + 「对局中自动弹出」选项都走这里
ipcMain.handle('hextech-overlay:toggle', (_event, mode: unknown) => {
  toggleHextechOverlay(hextechOverlayOptions(), asOverlayMode(mode))
  return hextechOverlayState()
})

ipcMain.handle('hextech-overlay:open', (_event, mode: unknown) => {
  openHextechOverlay(hextechOverlayOptions(), asOverlayMode(mode))
  return hextechOverlayState()
})

ipcMain.handle('hextech-overlay:state', () => hextechOverlayState())

// 渲染进程的检测过程写进主进程日志（排查"为什么没弹"用）
ipcMain.handle('hextech-overlay:debugLog', (_event, message: unknown) => {
  if (typeof message === 'string' && message.length <= 400) {
    log('INFO', '[strip] ' + message)
  }
  return true
})

// 局内贴片：识别到强化 -> 亮起来可交互；没识别到 -> 透明 + 鼠标穿透
ipcMain.handle('hextech-overlay:stripActive', (_event, active: unknown) => {
  const on = active === true
  setInGameStripActive(on)
  // 抓帧频率固定 4fps（见 OCR handler 里的说明）—— 这里不再往下降。
  setCaptureFps(CAPTURE_FPS)
  return true
})

ipcMain.handle('hextech-overlay:autoOpen', (_event, enabled: unknown) =>
  setHextechOverlayAutoOpen(enabled === true)
)

/*
 * 旧路径的"标题区域指纹缓存"随 PaddleOCR 一起移除了：新方案一轮三张只要 5ms，
 * 没必要靠缓存省这一步，少一份状态就少一处能出错的地方。
 */

/** 抓屏和识别各花了多久（限频 10 秒一条，别刷屏）。 */
let lastOcrTimingLogAt = 0
function logOcrTiming(captureMs: number, ocrMs: number, cached: boolean): void {
  const now = Date.now()
  if (now - lastOcrTimingLogAt < 10_000) {
    return
  }
  lastOcrTimingLogAt = now
  log('INFO', '[ocr] capture=' + captureMs + 'ms ocr=' + ocrMs + 'ms cached=' + cached)
}

/**
 * 识别是否正在跑。
 *
 * 识别现在是**分片异步**的（每片约 2ms），一次完整识别跨多个事件循环轮次；
 * 渲染层每 250/500ms 调一次，万一上一帧还没算完（机器很慢/首帧要加载模型），
 * 直接返回"这一帧跳过"—— 渲染层收到 available=false 会原样保留上次读数，
 * 不会闪、也不会把识别任务越堆越多。
 */
let ocrInFlight = false

ipcMain.handle('hextech-ocr:recognize', async () => {
  if (ocrInFlight) {
    return {
      available: false,
      textsBySlot: [[], [], []],
      texts: [],
      full: false,
      elapsedMs: 0,
      timing: { captureMs: 0, inferMs: 0 },
      message: '上一帧还在识别，这一帧跳过'
    }
  }
  ocrInFlight = true
  try {
    // 新路径：主进程自己用 GDI 按需抓一小块（978x64，约 6ms，零 GPU）。
    // 不再启动常驻桌面视频流，也不再有 21MB ONNX 模型与 989ms 的主进程加载阻塞。
    // **惰性开抓帧窗口**：只有真的要识别时才开，大厅里永远不会创建。
    if (!isCaptureWindowOpen()) {
      const { screen } = require('electron') as typeof import('electron')
      const display = screen.getPrimaryDisplay()
      const width = Math.round(display.size.width * display.scaleFactor)
      const height = Math.round(display.size.height * display.scaleFactor)
      startCaptureWindow(geomForScreen(width, height))
      // **抓帧频率固定 4fps，不跟着"有没有牌"降。**
      //
      // 原来是"平时 2fps、有牌时 4fps"，但那正好把最慢的一档放在最要紧的时刻：
      // 牌是**在没牌的时候**弹出来的，而 2fps 意味着主进程手里的帧最多已经旧了 500ms，
      // 再叠上 500ms 的轮询间隔 → 面板最坏要等近 1 秒才出现（用户反馈"面板稍微有点慢"）。
      // WGC 抓帧是异步的、实测 0~1ms（不是当年 GDI 那种强制 GPU 同步），
      // 所以 4fps 的代价可以忽略，换来的是"新牌最多旧 250ms"。
      setCaptureFps(CAPTURE_FPS)
      // **刚开窗时把"最后一帧"的基准设成现在。**
      // 看门狗（30 秒没有新帧就关窗）原来拿 0 当基准，于是窗口一开、下一个 10 秒 tick
      // 就把它关掉 —— 抓帧流永远建立不起来，识别一直停在"抓帧通道还没就绪"（2026-10-18 实测）。
      lastFrameWallAt = Date.now()
    }
    const outcome = await recognizeNowAsync()
    logOcrTiming(
      Math.round(outcome.timing.captureMs),
      Math.round(outcome.timing.inferMs),
      outcome.cached === true
    )
    return { ...outcome, cached: outcome.cached === true }
  } catch (error) {
    log('WARN', 'hextech ocr failed: ' + String(error))
    return { available: false, texts: [], textsBySlot: [], message: String(error), elapsedMs: 0 }
  } finally {
    ocrInFlight = false
  }
})

/**
 * 用后端的强化定义更新识别候选名字表（按版本走）。
 *
 * 模型学的是"字"，候选表才是"这个版本有哪些强化名"。海斗更新时只要把新名单推过来，
 * 新强化立刻就能识别——不需要重新训练模型（只有出现全新汉字才需要加字表重训）。
 */
ipcMain.handle('hextech-recognizer:setNames', (_event, payload: unknown) => {
  const list = Array.isArray(payload) ? (payload as unknown[]).map((x) => String(x ?? '')) : []
  const count = setCandidateNames(list)
  log('INFO', '[hextech-recognizer] 候选名字表更新为 ' + count + ' 个')
  return count
})

/**
 * 游戏主进程是否在跑。
 *
 * 国服/WeGame 环境下 LCU 会在对局中途把 gameflow session 掉成 None，渲染层光看
 * LCU 阶段就会停止识别；这个判据跟 LCU 无关，用来兜底。
 */
ipcMain.handle('hextech-game:running', () => isLeagueGameRunning())

/**
 * 游戏是不是跑在**主显示器**上。
 *
 * 局内悬浮窗和抓屏区域都按主显示器算（`hextech/capture.ts` 的 `geomForScreen`），
 * 游戏放副屏时两者都会错位。这里只回答"在不在主屏"，`onPrimary=null` 表示
 * 游戏没在跑 / 最小化 / 读不到 —— 那种情况**不提示**（没游戏时提示没有意义）。
 */
ipcMain.handle('hextech-game:onPrimaryDisplay', () => {
  const game = findLeagueGameBounds()
  if (!game) {
    return { onPrimary: null }
  }
  const primary = screen.getPrimaryDisplay().bounds
  const centerX = game.x + game.width / 2
  const centerY = game.y + game.height / 2
  const onPrimary =
    centerX >= primary.x && centerX < primary.x + primary.width &&
    centerY >= primary.y && centerY < primary.y + primary.height
  return { onPrimary }
})
ipcMain.handle('hextech-game:session', () => getLeagueGameSessionKey())

/**
 * 当前玩家等级（Live Client API，只读）。
 * 面板用它决定"现在是第几轮强化" —— 比"卡片消失又出现"猜轮次可靠得多：
 * 重随不会改等级，所以不会再被误判成新的一轮。
 */
ipcMain.handle('hextech-game:level', async () => {
  const level = await readLiveClientLevel()
  return { level }
})

/*
 * 局内抓屏改由渲染进程做（Windows Graphics Capture）。
 *
 * 【为什么要换】主进程的 GDI BitBlt 读屏**会强制 GPU 管线同步** —— 打团时 GPU 队列里
 * 堆着几百个绘制任务，一次同步要排空整条队列（实测单帧 104ms）→ 游戏主循环停住
 * → 音频引擎错过更新周期 → 画面冻结 + 声音卡断。WGC 是异步的，不冲刷管线。
 *
 * 【为什么帧从渲染进程来】WGC 要用 getDisplayMedia / ImageCapture，主进程没有 DOM。
 * 所以渲染进程按需抽帧、裁三个卡位，通过下面这个 IPC 送过来；识别照旧在主进程跑。
 */
let externalFrame: Array<{ width: number; height: number; data: Uint8Array }> | null = null
let externalFrameAt = 0

/** 渲染进程问一次抓取几何（屏幕绝对坐标 + 三个卡位的局部 x 起止）。 */
ipcMain.handle('hextech-capture:geometry', () => {
  const { screen } = require('electron') as typeof import('electron')
  const display = screen.getPrimaryDisplay()
  const width = Math.round(display.size.width * display.scaleFactor)
  const height = Math.round(display.size.height * display.scaleFactor)
  return geomForScreen(width, height)
})

/** 渲染进程把抽到的三个卡位送过来。 */
ipcMain.on('hextech-capture:frame', (_event, payload: unknown) => {
  const list = Array.isArray(payload) ? payload : null
  if (!list || list.length !== 3) return
  externalFrame = list.map((entry) => {
    const item = entry as { width?: number; height?: number; data?: Uint8Array }
    return {
      width: Number(item.width ?? 0),
      height: Number(item.height ?? 0),
      data: item.data instanceof Uint8Array ? item.data : new Uint8Array(0)
    }
  })
  externalFrameAt = Date.now()
})

// 识别器优先用外部帧。**超过 1 秒没新帧就当这帧不可用**（不回退 GDI，见 recognizer.ts）。
setFrameProvider(() => {
  if (!externalFrame) return null
  if (Date.now() - externalFrameAt > 1000) return null
  return externalFrame
})

// 抓帧窗口发来的帧 → 存起来给识别器用。
installCaptureFrameBridge(
  (slots) => {
    externalFrame = slots
    externalFrameAt = Date.now()
    lastFrameWallAt = Date.now()
  },
  (message) => log('WARN', '[capture] ' + message)
)

/**
 * 退出对局就把抓帧窗口关掉，把 GPU 上的捕获流释放掉。
 *
 * 判据是"多久没有新帧"：只要还在打，抓帧一直是活的；退出对局后渲染层不再请求识别，
 * 也就没有新帧，30 秒后自动关。**大厅里不会有抓帧窗口**，因为它是惰性创建的。
 */
let lastFrameWallAt = 0
setInterval(() => {
  if (!isCaptureWindowOpen()) return
  if (Date.now() - lastFrameWallAt < 30000) return
  stopCaptureWindow()
  externalFrame = null
  log('INFO', '[capture] 30 秒没有新帧，关闭抓帧窗口')
}, 10000)

/** 识别器状态（诊断用）：模型是否加载、候选名数量、抓屏是否就绪。 */
ipcMain.handle('hextech-recognizer:status', () => recognizerStatus())

/** 组合推荐快照的状态（诊断用）。 */
ipcMain.handle('hextech-combo:status', () => comboStatus())

/**
 * 局内面板要的那一块数据：三张牌的胜率估计 + 该英雄的装备推荐。
 *
 * 为什么一次问完而不是逐张问：面板要按估计值给三张牌排序，
 * 逐个 IPC 往返会把"三张同时亮起来"这件事拆成三次。
 * 快照常驻主进程（1.25MB gzip / 3.6MB 展开），这里只回很小的结果。
 */
ipcMain.handle('hextech-combo:panel', (_event, payload: unknown) => {
  const p = (payload ?? {}) as {
    championId?: number | null
    aug1Id?: number | null
    candidates?: Array<number | null>
    pickedAugments?: number[]
  }
  const status = comboStatus()
  if (!status.loaded) {
    return { available: false, estimates: [], items: [], message: status.message }
  }
  const championId = Number(p.championId ?? 0)
  const candidates = (Array.isArray(p.candidates) ? p.candidates : []).map((x) => Number(x ?? 0))
  // **候选牌一来就先给估计，不要因为没有英雄就整块空掉。**
  // estimateAugment 在拿不到英雄时会自然退到"强化对"那一层（只看已选强化1 × 候选），
  // 这仍然是有用的信息："你已选 A，这三张里 B 更搭"。只有装备推荐真的需要英雄 ——
  // 那是"该英雄出什么"，没有英雄就无从谈起。
  const estimates = candidates.some((id) => id > 0)
    ? estimateAugments(championId, p.aug1Id ?? null, candidates)
    : []
  const picked = Array.isArray(p.pickedAugments) ? p.pickedAugments : []
  // 两个装备区（需求：右边只负责点选 + 装备推荐 + 组合装备推荐）：
  //   items     = 该英雄的通用出装（不带已选强化），6 件
  //   comboItems= 叠上"已选强化 × 装备"之后的出装，3 件
  const items = championId > 0 ? recommendItems(championId, [], 6) : []
  // **没点选任何强化就不给"组合装备推荐"** —— 没有组合可谈，给了也只会和上面那个区
  // 一模一样（用户实测就看到了这个：一张牌都没点，两个区并排显示同样的装备）。
  const comboItems = championId > 0 && picked.length > 0 ? recommendItems(championId, picked, 3) : []
  // **局内面板的"普通胜率 / 选取率 / 排名"全部走这两份**（我们自己的 324 万局快照），
  // 不再吃后端那份第三方英雄矩阵 —— 两个源混着显示时同一个格子会对不上
  // （实测女枪×冰寒后端给 44.33%、快照给 48.51%），横条的"普通"和"组合"自相矛盾。
  // 211 张牌 × 2 份 ≈ 30KB，一次 IPC 带过去，渲染层不用再拉一次。
  const augmentStats = championId > 0 ? championAugmentStats(championId) : []
  const globalStats = globalAugmentStats()
  return { available: true, estimates, items, comboItems, augmentStats, globalStats, message: undefined }
})


/**
 * 面板窗口 -> 横条窗口：转发识别结果。
 *
 * 横条**不自己扫**（两个窗口各扫一次等于把抓屏和推理翻倍，而且结果可能不一致，
 * 玩家会看到"面板说 3/3、横条说 2/3"这种自相矛盾的界面）。只有面板扫，横条纯显示。
 */
/** 渲染层量完面板内容高度后回报 —— 主进程据此把窗口缩到刚好（底边不动）。 */
ipcMain.on('hextech-overlay:panelHeight', (_event, height: unknown) => {
  const value = Number(height)
  if (Number.isFinite(value) && value > 0) {
    resizeInGamePanelToContent(value)
  }
})



ipcMain.handle('hextech-overlay:close', (_event, mode: unknown) => {
  if (mode === undefined) {
    closeHextechOverlay()
    return false
  }
  return closeHextechOverlayMode(asOverlayMode(mode))
})

// 悬浮窗按游戏阶段切换形态：选人时助手窗口，局内换成贴片
ipcMain.handle('hextech-overlay:setMode', (_event, mode: unknown) => {
  applyHextechOverlayMode(asOverlayMode(mode), hextechOverlayOptions())
  return true
})

/**
 * 局内面板的鼠标穿透开关。
 *
 * 渲染层用 elementFromPoint 判断鼠标是不是压在可点区域（卡片、按钮）上：
 * 压上了调这里唤醒交互，移开了再还回穿透。默认永远是穿透的 ——
 * 所以面板不会把游戏那一块的鼠标操作吃掉。
 */
ipcMain.handle('hextech-overlay:setHoverArmed', (_event, armed: unknown) => {
  setInGameHoverArmed(Boolean(armed))
  return true
})

/**
 * 渲染层把"哪些区域是可点的"报上来（窗口内坐标）。
 *
 * 主进程拿它做光标命中判断，整条链路不依赖 `forward: true` 的事件转发 ——
 * 详见 hextechOverlay.ts 里 startCursorWatcher 的说明。
 */
ipcMain.handle('hextech-overlay:setHitRects', (_event, rects: unknown) => {
  setInGameHitRects(rects)
  return true
})

/**
 * TAB 唤出是否可用（非管理员时为 false）。
 *
 * **让渲染层主动拉**：主进程的 `startTabWatcher()` 紧跟在 `loadOverlayPage()` 后面跑，
 * 那一刻渲染层还没 mount、`onHextechTabState` 还没订阅，推送会直接丢掉 ——
 * 实测表现就是"面板里那行非管理员提示永远不出现"。推送保留，用于之后的实时变化。
 */
ipcMain.handle('hextech-overlay:tabAvailable', () => ({ available: isInGameTabAvailable() }))

ipcMain.handle('window:close', (event) => {
  getIpcSenderWindow(event)?.close()
})

ipcMain.handle('opgg:openWindow', (_event, query?: OpggChampionQuery) => {
  return openOpggWindow(query)
})

ipcMain.handle('shell:openExternal', async (_, url: string) => {
  try {
    if (!url || !url.startsWith('http')) {
      throw new Error('Invalid URL')
    }

    await shell.openExternal(url, { activate: true })
    return { success: true }
  } catch (error) {
    console.error('Failed to open external link:', error)
    return { success: false, error: String(error) }
  }
})

ipcMain.handle('app:getVersion', () => app.getVersion())

ipcMain.handle('app:checkUpdate', async () => {
  try {
    const { checkForUpdate } = await import('./updateChecker')
    return await checkForUpdate()
  } catch {
    return null
  }
})

/**
 * 下载安装包到临时文件（**带断点续传和"太慢就换源"**）。
 *
 * 【为什么不再是原来那个一次性的 https.get】
 * 2026-10-19 实测：Cloudflare 分给 api.rankpeek.cn 的 IP 在国内被限速到几 KB/s，
 * 而同一个文件的 R2 公开域名能跑 1MB/s。源不止一个，网络还会中途抽风，所以：
 *   ① 已有部分文件就带 Range 续传
 *   ② 20 秒没有任何新数据、或前 256KB 平均低于 30KB/s → 判定这个源不行，换下一个
 *   ③ 源列表由 updateChecker 从 latest.yml 的 mirrors 段读出来（可服务端随时调整）
 */
const DOWNLOAD_STALL_MS = 20_000
const DOWNLOAD_PROBE_BYTES = 256 * 1024
const DOWNLOAD_MIN_BPS = 30 * 1024
const DOWNLOAD_MAX_KEEP = 4

function downloadToFile(
  url: string,
  dest: string,
  onProgress: ((p: { downloaded: number; total: number; percent: number }) => void) | undefined,
  abortIfSlow: boolean
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const mod: any = url.startsWith('https') ? https : http
    let offset = 0
    try {
      if (fs.existsSync(dest)) offset = fs.statSync(dest).size
    } catch {
      offset = 0
    }

    let finished = false
    const finish = (error?: Error): void => {
      if (finished) return
      finished = true
      try { req.destroy() } catch { /* 已经结束 */ }
      if (error) {
        try { file?.destroy() } catch { /* 已经结束 */ }
        reject(error)
        return
      }
      if (!file) {
        resolve()
        return
      }
      // 等写盘真正 flush 完再 resolve：紧接着就要交给安装器，不能只保证"收到的都写进内存"
      file.end(() => resolve())
    }

    let file: fs.WriteStream | null = null
    const headers: Record<string, string> = {}
    if (offset > 0) headers.Range = `bytes=${offset}-`

    const req = mod.get(url, { headers }, (res: any) => {
      const status = Number(res.statusCode ?? 0)
      if (status !== 200 && status !== 206) {
        res.resume()
        finish(new Error(`HTTP ${status}`))
        return
      }
      const resumed = status === 206

      const startOffset = resumed ? offset : 0
      const length = parseInt(String(res.headers['content-length'] ?? '0'), 10)
      const total = length > 0 ? startOffset + length : 0
      file = fs.createWriteStream(dest, resumed ? { flags: 'a' } : { flags: 'w' })

      let received = startOffset
      let lastTickAt = Date.now()
      const startedAt = Date.now()

      const stallTimer = setInterval(() => {
        if (Date.now() - lastTickAt > DOWNLOAD_STALL_MS) {
          finish(new Error('stalled'))
        }
      }, 2000)

      res.on('data', (chunk: Buffer) => {
        received += chunk.length
        lastTickAt = Date.now()
        file?.write(chunk)
        if (total > 0 && onProgress) {
          onProgress({ downloaded: received, total, percent: Math.min(100, Math.round((received / total) * 100)) })
        }
        // **最后一个源不因为慢而放弃**：换源也换不出花样了，慢慢下完总比失败强
        const progressBytes = received - startOffset
        const elapsed = Date.now() - startedAt
        if (abortIfSlow && progressBytes > DOWNLOAD_PROBE_BYTES && elapsed > 8000) {
          const bps = progressBytes / (elapsed / 1000)
          if (bps < DOWNLOAD_MIN_BPS) {
            clearInterval(stallTimer)
            finish(new Error(`too slow (${Math.round(bps / 1024)}KB/s)`))
          }
        }
      })

      res.on('end', () => {
        clearInterval(stallTimer)
        if (!finished) finish()
      })
      res.on('error', (error: Error) => {
        clearInterval(stallTimer)
        finish(error)
      })
      file.on('error', (error: Error) => {
        clearInterval(stallTimer)
        finish(error)
      })
    })

    req.on('error', (error: Error) => finish(error))
    req.setTimeout(30_000, () => finish(new Error('request timeout')))
  })
}

ipcMain.handle('app:downloadUpdate', async (event, payload: string | string[]) => {
  const win = BrowserWindow.fromWebContents(event.sender)
  const urls = (Array.isArray(payload) ? payload : [payload])
    .filter((url): url is string => typeof url === 'string' && url.length > 0)
  if (urls.length === 0) throw new Error('no download url')

  const dest = join(app.getPath('temp'), 'RankPeek-Setup.exe')
  let lastError: unknown = null

  for (const [index, url] of urls.entries()) {
    if (index >= DOWNLOAD_MAX_KEEP) break
    const isLastSource = index === urls.length - 1
    for (let attempt = 1; attempt <= 2; attempt += 1) {
      try {
        await downloadToFile(url, dest, (progress) => {
          win?.webContents.send('app:downloadProgress', progress)
        }, !isLastSource)
        return dest
      } catch (error) {
        lastError = error
        log('WARN', `[update] 下载失败 源=${index + 1}/${urls.length} 第${attempt}次 url=${url} err=${String(error)}`)
        const tooSlow = String(error).includes('too slow')
        if (attempt === 2 || tooSlow) {
          try { fs.rmSync(dest, { force: true }) } catch { /* 忽略 */ }
        }
        if (tooSlow) break
      }
    }
  }

  try { fs.rmSync(dest, { force: true }) } catch { /* 忽略 */ }
  throw lastError instanceof Error ? lastError : new Error(String(lastError ?? 'download failed'))
})

ipcMain.handle('app:installUpdate', async (_, filePath: string) => {
  const installDir = join(app.getPath('exe'), '..')
  const newExe = join(installDir, 'RankPeek.exe')

  // 用批处理：等待安装完成 → 启动新版
  const batPath = join(app.getPath('temp'), 'rp-update.bat')
  const batContent = `@echo off\r\n"${filePath}" /S /D="${installDir}"\r\nstart "" "${newExe}"\r\ndel "%~f0"\r\n`
  fs.writeFileSync(batPath, batContent)

  spawn('cmd', ['/c', batPath], { detached: true, stdio: 'ignore' }).unref()
  app.quit()
})

/**
 * 只读文件末尾 maxBytes。
 *
 * **为什么不能 readFileSync 整份再截断**：玩家机器上的日志可以长到几十 MB
 * （有人一天 32MB / 17 万行），整份读进内存 + 转字符串是一次几百毫秒的同步阻塞，
 * 而这段代码跑在主进程上 —— 点"查看日志"时界面会整卡一下。
 * 直接 seek 到 size-maxBytes 读一段，成本与文件大小无关。
 */
function readFileTail(filePath: string, maxBytes: number): string {
  const fd = fs.openSync(filePath, 'r')
  try {
    const size = fs.fstatSync(fd).size
    const start = Math.max(0, size - maxBytes)
    const len = size - start
    if (len <= 0) {
      return ''
    }
    const buffer = Buffer.allocUnsafe(len)
    let read = 0
    while (read < len) {
      const n = fs.readSync(fd, buffer, read, len - read, start + read)
      if (n <= 0) {
        break
      }
      read += n
    }
    return buffer.subarray(0, read).toString('utf-8')
  } finally {
    fs.closeSync(fd)
  }
}

ipcMain.handle('app:getLogs', () => {
  const result: Record<string, string> = {}
  const maxBytes = 512 * 1024

  try {
    const frontendLogFile = join(app.getPath('logs'), 'rankpeek.log')
    if (fs.existsSync(frontendLogFile)) {
      result.frontendLog = readFileTail(frontendLogFile, maxBytes)
    }
  } catch {
    result.frontendLog = ''
  }

  try {
    const backendLogFile = join(process.resourcesPath, '..', 'logs', 'rankpeek.log')
    if (fs.existsSync(backendLogFile)) {
      result.backendLog = readFileTail(backendLogFile, maxBytes)
    }
  } catch {
    result.backendLog = ''
  }

  return result
})

ipcMain.handle('app:clearChromiumCache', async () => {
  try {
    return {
      success: true,
      data: await clearElectronCacheArtifacts()
    }
  } catch (error) {
    return {
      success: false,
      error: String(error)
    }
  }
})

/**
 * 后端**实际使用**的数据根目录。
 *
 * **问后端要，不要自己算。** 两边各自推断过：后端默认是 `%APPDATA%/RankPeek`，
 * 前端默认是 `%APPDATA%/RankPeek/local-data` —— 只有前端 spawn 后端时传了
 * `RANKPEEK_LOCAL_DATA_ROOT` 才对齐；**dev 下后端是手动起的，两边对不上**（实测）。
 * 快照缓存目录必须跟着后端走，否则后端把文件下到一个地方、前端去另一个地方找。
 *
 * `/api/v1/system/identity` 的 `localDataRoot` 是权威来源。
 * 拿不到（后端没起来 / 端口不对）就退回前端自己算的那份，不至于完全没路径。
 */
async function resolveBackendDataRoot(): Promise<string> {
  try {
    const response = await fetch(apiBaseUrl() + '/system/identity', {
      signal: AbortSignal.timeout(3000)
    })
    if (response.ok) {
      const body = (await response.json()) as { data?: { localDataRoot?: string } }
      const root = body?.data?.localDataRoot
      if (root) {
        return root
      }
    }
  } catch {
    // 后端还没起来：退回前端自己算的那份
  }
  return localDataRoot
}

app.whenReady().then(async () => {
  try {
    /*
     * 允许渲染进程用 getDisplayMedia 拿屏幕流 —— WGC 抓帧的入口。
     *
     * Electron 默认拒绝这个请求；不装 handler，抓帧窗口里 getDisplayMedia 会直接
     * 报 NotAllowedError。装失败也不能把应用弄死：退化成"抓帧不可用"，
     * 识别会返回 available=false，面板保持上次读数，不会崩。
     */
    try {
      const electron = require('electron') as typeof import('electron')
      electron.session.defaultSession.setDisplayMediaRequestHandler((_request, callback) => {
        electron.desktopCapturer
          .getSources({ types: ['screen'] })
          .then((sources) => callback(sources.length ? { video: sources[0] } : {}))
          .catch(() => callback({}))
      })
    } catch (error) {
      log('WARN', '[capture] setDisplayMediaRequestHandler 安装失败: ' + String(error))
    }
    initLocalDatabase({
      userDataPath: app.getPath('userData'),
      logger: databaseLogger,
      runSmokeTest: process.env.RANKPEEK_DB_SMOKE_TEST === '1'
    })
    registerDatabaseIpcHandlers(ipcMain, getLocalDatabase, databaseLogger, {
      exportAiMemory: saveAiMemoryExport,
      onStorageMutation: scheduleLocalStorageRetention
    })
    createSplashWindow()
    createTray()
    await startBackend()
    backendStartupCompleted = true
    startLcuAuthPusher()
    createWindow()
    // 侧栏贴靠要用的客户端窗口位置（顺带验证 koffi 这条读窗口的路通不通）
    log(
      'INFO',
      '[dock] koffi=' + leagueWindowDiagnostics() + ' client=' + JSON.stringify(findLeagueClientBounds())
    )
    // 模板库 1.3MB，加载几毫秒，直接在这里加载完事。
    // 加载失败就明说 —— 不会回退到老 v8 分类器（用户 2026-10-19 明确要求不留回退）。
    const warm = warmUp()
    log(
      'INFO',
      '[hextech-recognizer] 模板' + (warm.ok ? '加载成功' : '加载失败') +
        ' loadMs=' + warm.loadMs + ' names=' + warm.names + (warm.message ? ' err=' + warm.message : '')
    )
    // 组合推荐快照：1.25MB gzip，解压后 3.6MB，全部零拷贝建视图。
    //
    // **先把服务端下发目录设进去，再 warmUpCombo** —— 载入结果会被缓存，之后再设就不生效了。
    // 后端（HextechSelfDataService.refreshCombo）会把服务端发布的 combo.bin 拉到
    // {后端的 localDataRoot}/hextech/ 下，这里优先读它，读不到自动回退到随包内置的那份。
    setSnapshotCacheDir(join(await resolveBackendDataRoot(), 'hextech'))
    const combo = warmUpCombo()
    log(
      'INFO',
      '[hextech-combo] 快照' + (combo.loaded ? '加载成功' : '加载失败') +
        (combo.loaded
          ? ' games=' + combo.games + ' 英雄=' + combo.champs + ' 强化=' + combo.augs +
            ' 装备=' + combo.items + ' 组合格=' + combo.comboCells +
            ' patch=' + (combo.patch ?? '-') +
            // 从哪读的很关键：服务端下发的那份在 {localDataRoot}/hextech/ 下，
            // 拿不到才回退到随包内置。排查"服务端下发了但没生效"就看这一段。
            ' 来源=' + (combo.sourcePath ?? '-')
          : ' err=' + combo.message)
    )
    startHextechGameWatcher({
      backendBaseUrl: backendBaseUrl(),
      // 游戏主进程兜底：LCU 阶段掉成 None 之后，窗口能不能起来全靠它
      isGameProcessRunning: () => isLeagueGameRunning(),
      // watcher 的 warn 以前只进 console、不落日志 —— 排查"面板怎么没出来"时
      // 日志里一片空白，分不清是被门控否了还是窗口没起。接进主进程日志。
      logger: { warn: (message: string) => log('WARN', message) },
      // 进对局：开关打开就起贴片窗口（跟窗口开没开、页面在不在海斗页都无关）
      onInGame: () => {
        log('INFO', 'hextech: entered game, autoOpen=' + hextechOverlayAutoOpen)
        if (hextechOverlayAutoOpen) {
          openHextechOverlay(hextechOverlayOptions(), 'in-game')
        }
      },
      // 出对局：收掉贴片
      onLeaveGame: () => {
        log('INFO', 'hextech: left game, hiding strip')
        hextechOverlayWindow('in-game')?.hide()
      },
      // 进选人：开关打开就把侧栏弹出来（不抢客户端焦点）
      onChampSelect: () => {
        log('INFO', 'hextech: entered champ select, autoOpen=' + hextechOverlayAutoOpen)
        if (hextechOverlayAutoOpen) {
          openHextechOverlayInactive(hextechOverlayOptions(), 'champ-select')
        }
      }
    })

    // 匿名日活：一次启动只发一次，不重试、不提示、不落任何界面。
    // 不 await —— 它跟启动流程没有任何依赖，也不该拖慢其中任何一步。
    // 放在 try 的最后：启动没走完就不算「今天开过」。
    // perf：把本机这一天的识别性能摘要捎上（只有计数和毫秒）。
    // **这是为了不再靠"麻烦别人帮我们测"** —— 玩家正常玩，卡不卡的数据自己就回来了。
    void sendDailyPing({
      installIdFile: join(app.getPath('userData'), 'install-id'),
      appVersion: app.getVersion(),
      perf: recognizerPerfSummary(),
      log: (message) => log('INFO', message)
    })
  } catch (error) {
    log('ERROR', `Failed to start application: ${String(error)}`)
    console.error('Failed to start application:', error)
    closeSplashWindow()
    closeLocalDatabase()
    await stopBackend()
    app.quit()
  }

  app.on('activate', () => {
    showMainWindow()
  })
})

app.on('window-all-closed', () => {
  if (isQuitting && process.platform !== 'darwin') {
    app.quit()
  }
})

app.on('before-quit', (event) => {
  isQuitting = true
  writeWindowBoundsNow()
  // 贴片窗口的位置是合并延后写的（见 hextechOverlay 的 saveBounds），退出前必须补一刀
  flushOverlayBounds()
  clearStartupTimers()
  stopLcuAuthPusher()
  closeSplashWindow()
  appTray?.destroy()
  appTray = null
  closeLocalDatabase()

  if (!isDev && backendProcess && !backendShutdownCompleted) {
    event.preventDefault()
    if (backendShutdownInProgress) {
      return
    }

    backendShutdownInProgress = true
    void stopBackend().finally(() => {
      backendShutdownCompleted = true
      backendShutdownInProgress = false
      app.quit()
    })
  }
})

process.on('uncaughtException', (error) => {
  console.error('Uncaught Exception:', error)
})
