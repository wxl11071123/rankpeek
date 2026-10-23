/**
 * 局内抓帧窗口（Windows Graphics Capture 路径）。
 *
 * 【为什么不是主进程直接抓】
 * 主进程原来用 GDI 的 BitBlt 抓屏。BitBlt 读屏**会强制 GPU 管线同步** —— 显卡必须
 * 把当前帧画完、再从显存拷回内存。平时 GPU 空载 2~11ms 就完了；但打团时 GPU 队列里
 * 堆着几百个绘制任务，一次同步要排空整条队列（实测单帧最高 104ms）→ 游戏主循环停住
 * → 音频引擎（Wwise）错过更新周期 → **画面冻结 + 声音卡断同时发生**。
 *
 * WGC 是异步的，不冲刷管线。但它要用 getDisplayMedia / ImageCapture，主进程没有 DOM，
 * 所以这里开一个**专用的隐藏窗口**只干抓帧这一件事：
 *   - 不显示、不参与画面合成，碰不到游戏的呈现
 *   - backgroundThrottling: false，后台也不被节流
 *   - 和贴片窗口完全分开，抓帧不占它的渲染线程
 *
 * 抓到的帧在窗口里就裁成三个卡位（977×65 那条），只把这一小块通过 IPC 送给主进程，
 * 识别照旧在主进程跑。这样 IPC 传的是 250KB 而不是全屏的 8MB。
 */
import { BrowserWindow, ipcMain, protocol } from 'electron'

/**
 * 抓帧页面用的自定义协议。
 *
 * 【为什么不能用 data: URL —— 2026-10-18 实测的坑】
 * `navigator.mediaDevices` **只在安全上下文里存在**，而 `data:` URL 是不透明源，
 * 不算安全上下文：页面里 `navigator.mediaDevices` 直接是 undefined，
 * getDisplayMedia 抛 "Cannot read properties of undefined" —— 抓帧链路一个字节都送不出来
 * （日志里刷了几十行 getDisplayMedia 失败，识别永远停在"抓帧通道还没就绪"）。
 *
 * 修法：注册一个 **secure** 的自定义协议，页面就有正常源、有 mediaDevices，
 * 而且页面仍然内联在代码里，不需要往磁盘写 HTML 文件（打包后也不用管资源路径）。
 * registerSchemesAsPrivileged 必须在 app ready 之前调用 —— 本模块在 main.ts 顶部被 import，
 * 正好满足。
 */
const CAPTURE_SCHEME = 'rankpeek-capture'
const CAPTURE_URL = CAPTURE_SCHEME + '://page/index.html'

protocol.registerSchemesAsPrivileged([
  {
    scheme: CAPTURE_SCHEME,
    privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true }
  }
])

let captureProtocolInstalled = false

/** 把抓帧页面挂到自定义协议上（只装一次）。 */
function ensureCaptureProtocol(): void {
  if (captureProtocolInstalled) {
    return
  }
  captureProtocolInstalled = true
  protocol.handle(CAPTURE_SCHEME, () => {
    return new Response(CAPTURE_PAGE, {
      headers: { 'content-type': 'text/html; charset=utf-8' }
    })
  })
}

/** 抓帧窗口的页面。内联在代码里，由上面的自定义协议提供。 */
const CAPTURE_PAGE = [
  '<!doctype html><html><head><meta charset="utf-8"></head><body>',
  '<script>',
  'const { ipcRenderer } = require("electron");',
  'let stream = null, video = null, timer = null, fps = 2, geom = null, busy = false, sent = 0, loggedStream = false;',
  'function log(msg) { ipcRenderer.send("hextech-capture:log", msg); }',
  'async function ensureStream() {',
  '  if (stream && video && video.readyState >= 2) return true;',
  '  if (!navigator.mediaDevices || !navigator.mediaDevices.getDisplayMedia) {',
  '    log("navigator.mediaDevices 不可用（页面不是安全上下文），抓帧建立不起来");',
  '    return false;',
  '  }',
  '  try {',
  '    stream = await navigator.mediaDevices.getDisplayMedia({',
  '      video: { frameRate: { ideal: 4, max: 8 } }, audio: false',
  '    });',
  '    const track = stream.getVideoTracks()[0];',
  '    if (track) track.addEventListener("ended", () => { stream = null; video = null; });',
  '    // 用 <video> + drawImage 而不是 ImageCapture：ImageCapture 在部分环境里不存在，',
  '    // 而 video 是 Chromium 一定会有的那条路（也更好排查）。',
  '    video = document.createElement("video");',
  '    video.muted = true;',
  '    video.playsInline = true;',
  '    video.srcObject = stream;',
  '    await video.play();',
  '    if (!loggedStream) { loggedStream = true; log("屏幕流已建立: " + (track ? track.label : "?")); }',
  '    return true;',
  '  } catch (e) { stream = null; video = null; log("getDisplayMedia 失败: " + String(e)); return false; }',
  '}',
  'async function grabOnce() {',
  '  if (busy || !geom) return;',
  '  busy = true;',
  '  try {',
  '    if (!(await ensureStream())) return;',
  '    const sx = geom.strip.x, sy = geom.strip.y, sw = geom.strip.width, sh = geom.strip.height;',
  '    const canvas = new OffscreenCanvas(sw, sh);',
  '    const ctx = canvas.getContext("2d");',
  '    ctx.drawImage(video, sx, sy, sw, sh, 0, 0, sw, sh);',
  '    const img = ctx.getImageData(0, 0, sw, sh);',
  '    const slots = geom.regions.map((r) => {',
  '      const [x0, x1] = r;',
  '      const w = x1 - x0, out = new Uint8Array(w * sh * 4);',
  '      for (let y = 0; y < sh; y++) {',
  '        const src = (y * sw + x0) * 4;',
  '        out.set(img.data.subarray(src, src + w * 4), y * w * 4);',
  '      }',
  '      return { width: w, height: sh, data: out };',
  '    });',
  '    sent++;',
  '    ipcRenderer.send("hextech-capture:frame-from-window", slots);',
  '  } catch (e) {',
  '    stream = null; video = null;',
  '  } finally { busy = false; }',
  '}',
  'function retime() {',
  '  if (timer) clearInterval(timer);',
  '  timer = setInterval(grabOnce, Math.max(120, Math.round(1000 / fps)));',
  '}',
  'ipcRenderer.on("hextech-capture:command", (_e, cmd) => {',
  '  if (cmd.type === "geometry") { geom = cmd.geometry; retime(); }',
  '  if (cmd.type === "fps") { fps = cmd.fps; retime(); }',
  '  if (cmd.type === "stop") { if (timer) clearInterval(timer); timer = null; if (stream) { stream.getTracks().forEach((t) => t.stop()); stream = null; } }',
  '});',
  'ipcRenderer.send("hextech-capture:log", "page ready");',
  '</script></body></html>'
].join('\n')

let captureWindow: BrowserWindow | null = null

export interface CaptureGeometryPayload {
  strip: { x: number; y: number; width: number; height: number }
  regions: Array<[number, number]>
}

/** 开抓帧窗口（隐藏）。已经在开就不重复创建。 */
export function startCaptureWindow(geometry: CaptureGeometryPayload): BrowserWindow | null {
  if (captureWindow && !captureWindow.isDestroyed()) {
    captureWindow.webContents.send('hextech-capture:command', { type: 'geometry', geometry })
    return captureWindow
  }
  const win = new BrowserWindow({
    show: false,
    width: 320,
    height: 240,
    skipTaskbar: true,
    webPreferences: {
      // **必须关掉节流**：这个窗口永远不可见，不关掉的话定时器会被降到 1 次/秒，
      // 抓帧就跟不上识别节奏了。（讽刺的是贴片窗口那条"节流关掉"在这里成了必要条件。）
      backgroundThrottling: false,
      // 这个窗口只加载下面那段**内联字符串**、不加载任何外部内容、也不接受用户输入，
      // 所以直接开 nodeIntegration 拿 ipcRenderer —— 省掉一个专用 preload 文件。
      nodeIntegration: true,
      contextIsolation: false
    }
  })
  ensureCaptureProtocol()
  // 走自定义的 secure 协议，**不是 data: URL** —— 原因见文件顶部（mediaDevices 只在安全上下文里有）
  void win.loadURL(CAPTURE_URL)
  win.on('closed', () => {
    captureWindow = null
  })
  win.webContents.on('did-finish-load', () => {
    // 页面加载完再发几何 —— 加载前发过去页面还没挂监听，会丢。
    win.webContents.send('hextech-capture:command', { type: 'geometry', geometry })
  })
  captureWindow = win
  return win
}

/** 调整抓帧频率（平时 2fps，选强化阶段 4fps）。 */
export function setCaptureFps(fps: number): void {
  if (!captureWindow || captureWindow.isDestroyed()) return
  captureWindow.webContents.send('hextech-capture:command', { type: 'fps', fps })
}

/** 关掉抓帧窗口，释放 GPU 上的捕获流。**退出对局一定要调**，不然流会一直挂着。 */
export function stopCaptureWindow(): void {
  if (!captureWindow || captureWindow.isDestroyed()) {
    captureWindow = null
    return
  }
  try {
    captureWindow.webContents.send('hextech-capture:command', { type: 'stop' })
  } catch {
    /* 窗口已经没了就算了 */
  }
  captureWindow.destroy()
  captureWindow = null
}

/** 抓帧窗口是不是开着。 */
export function isCaptureWindowOpen(): boolean {
  return Boolean(captureWindow && !captureWindow.isDestroyed())
}

/**
 * 主进程侧的接线：把窗口发来的帧转给识别器。
 *
 * 由 main.ts 在启动时调一次。这里只负责转发，不碰识别的任何逻辑。
 */
export function installCaptureFrameBridge(
  onFrame: (slots: Array<{ width: number; height: number; data: Uint8Array }>) => void,
  onLog: (message: string) => void = () => {}
): void {
  ipcMain.removeAllListeners('hextech-capture:log')
  ipcMain.on('hextech-capture:log', (_event, message: unknown) => {
    onLog(String(message ?? ''))
  })
  ipcMain.removeAllListeners('hextech-capture:frame-from-window')
  ipcMain.on('hextech-capture:frame-from-window', (_event, payload: unknown) => {
    const list = Array.isArray(payload) ? payload : null
    if (!list || list.length !== 3) return
    onFrame(
      list.map((entry) => {
        const item = entry as { width?: number; height?: number; data?: Uint8Array }
        return {
          width: Number(item.width ?? 0),
          height: Number(item.height ?? 0),
          data: item.data instanceof Uint8Array ? item.data : new Uint8Array(0)
        }
      })
    )
  })
}
