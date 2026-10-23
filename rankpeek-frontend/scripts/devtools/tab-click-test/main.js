/**
 * TAB 点击可达性实验 v2（临时工具 —— 结论出来后可删除）
 *
 * v2 相比 v1 的改动：
 *   - 去掉所有 globalShortcut 的 F8/F9（游戏里 F8 是录制键，会打架）
 *   - 模式改用命令行参数 / 窗口内 Countdown 自动退出；不再需要任何热键
 *   - 新增「实时按键面板」：TAB / 鼠标左键 / 空格 / Esc 的按下状态
 *     → 一眼看出 GetAsyncKeyState 在游戏内到底有没有效
 *   - 新增前台窗口 HWND 日志：确认游戏确实在前台
 *   - 新增管理员权限自检 + run-admin.bat（判断是不是 UIPI 拦了读键）
 *   - --tab-hotkey：改用 RegisterHotKey 读 TAB，验证「会不会被游戏 raw input 抢走」
 *
 * 用法：electron main.js --mode=A|B|C|D --seconds=150 [--tab-hotkey]
 */
const { app, BrowserWindow, screen, globalShortcut, ipcMain, desktopCapturer } = require('electron')
const path = require('node:path')
const fs = require('node:fs')

const LOG_FILE = path.join(__dirname, 'tab-click-test.log')
const LOG_MAX_BYTES = 4 * 1024 * 1024

function log(...parts) {
  const line = `[${new Date().toISOString()}] ${parts.join(' ')}`
  console.log(line)
  try {
    if (fs.existsSync(LOG_FILE) && fs.statSync(LOG_FILE).size > LOG_MAX_BYTES) {
      fs.renameSync(LOG_FILE, LOG_FILE + '.old')
    }
    fs.appendFileSync(LOG_FILE, line + '\n')
  } catch {
    /* 日志写不进去不影响实验 */
  }
}

function argValue(name, fallback) {
  const hit = process.argv.find((a) => a.startsWith('--' + name + '='))
  return hit ? hit.slice(name.length + 3) : fallback
}
const MODE_ARG = String(argValue('mode', 'A')).toUpperCase()
const SECONDS = Math.max(20, Number(argValue('seconds', '150')) || 150)
const TAB_HOTKEY = process.argv.includes('--tab-hotkey')

// ---------- Win32 ----------
const VK = {
  LBUTTON: 0x01,
  TAB: 0x09,
  CONTROL: 0x11,
  MENU: 0x12,
  ESCAPE: 0x1b,
  SPACE: 0x20,
  D1: 0x31,
  D2: 0x32,
  D3: 0x33,
  D4: 0x34,
  D0: 0x30,
  // GetAsyncKeyState 对 VK_CONTROL / VK_MENU 这类通用修饰键不可靠，必须查左右专用 VK
  LCONTROL: 0xa2,
  RCONTROL: 0xa3,
  LMENU: 0xa4,
  RMENU: 0xa5
}

let getAsyncKeyState = null
let getForegroundWindow = null
let isUserAnAdmin = null
let probeHitTest = null
try {
  const koffi = require('koffi')
  const user32 = koffi.load('user32.dll')
  getAsyncKeyState = user32.func('short __stdcall GetAsyncKeyState(int vKey)')
  getForegroundWindow = user32.func('uintptr_t __stdcall GetForegroundWindow()')
  try {
    // 命中的窗口是谁：setIgnoreMouseEvents(true) 会给窗口加 WS_EX_TRANSPARENT，WindowFromPoint 会跳过它
    const POINT = koffi.struct('POINT', { x: 'long', y: 'long' })
    const getCursorPos = user32.func('bool __stdcall GetCursorPos(_Out_ POINT *p)')
    const windowFromPoint = user32.func('void *__stdcall WindowFromPoint(POINT pt)')
    const getAncestor = user32.func('void *__stdcall GetAncestor(void *hwnd, uint flags)')
    probeHitTest = () => {
      const p = { x: 0, y: 0 }
      if (!getCursorPos(p)) return null
      const h = windowFromPoint(p)
      let addr = '0'
      let root = '0'
      try {
        // WindowFromPoint 给的是最深层子窗口（Electron 是 Chrome_RenderWidgetHostHWND），
        // 必须取 GA_ROOT(2) 才是顶层窗口，否则永远比不中。
        addr = String(koffi.address(h))
        root = String(koffi.address(getAncestor(h, 2)))
      } catch {
        addr = String(h)
        root = String(h)
      }
      return { x: p.x, y: p.y, hwnd: root, child: addr }
    }
    log('命中测试探针就绪：GetCursorPos + WindowFromPoint')
  } catch (error) {
    log('命中测试探针不可用：' + String(error))
  }
  try {
    const shell32 = koffi.load('shell32.dll')
    isUserAnAdmin = shell32.func('bool __stdcall IsUserAnAdmin()')
  } catch {
    /* 拿不到就不显示 */
  }
  log('koffi 就绪：GetAsyncKeyState / GetForegroundWindow')
} catch (error) {
  log('koffi 加载失败：' + String((error && error.message) || error))
}

const MODES = {
  // visible: 'tab' = 按住 TAB 才出现、松开就隐藏（正式设计）；'always' = 一直显示（调试用）
  A: { id: 'A', label: 'A · 目标设计  按住TAB才出现 + 才可点', focusable: false, click: 'tab', visible: 'tab' },
  B: { id: 'B', label: 'B · 对照      focusable=true，其余同 A', focusable: true, click: 'tab', visible: 'tab' },
  C: { id: 'C', label: 'C · 对照      常显 + 全程穿透（测 hover）', focusable: false, click: 'never', visible: 'always' },
  D: { id: 'D', label: 'D · 对照      常显 + 全程可点（不用按TAB）', focusable: false, click: 'always', visible: 'always' }
}
const MODE_ORDER = ['A', 'B', 'C', 'D']

let win = null
let mode = MODES[MODE_ARG] || MODES.A
let tabDown = false
let ignoring = null
let pollTimer = null
let keeperTimer = null
let countdownTimer = null
let remaining = SECONDS
let tabRawLogged = false
let lastForeground = null
let lastHitKey = ''
let exitReason = '倒计时结束'

const currentMode = () => mode

function desiredIgnore() {
  if (currentMode().click === 'never') return true
  if (currentMode().click === 'always') return false
  return !tabDown
}

function keyDown(vk) {
  if (!getAsyncKeyState) return false
  let raw = 0
  try {
    raw = getAsyncKeyState(vk)
  } catch {
    return false
  }
  return (raw & 0x8000) !== 0
}

function sendState(extra) {
  if (!win || win.isDestroyed()) return
  win.webContents.send('state', {
    modeLabel: currentMode().label,
    tabDown,
    ignoring: ignoring === true,
    focused: win.isFocused(),
    clickMode: currentMode().click,
    remaining,
    admin: isUserAnAdmin ? Boolean(isUserAnAdmin()) : null,
    tabHotkey: TAB_HOTKEY,
    hitMine: (() => {
      if (!probeHitTest) return null
      const hit = probeHitTest()
      return hit ? hit.hwnd === ownHwnd() : null
    })(),
    keys: {
      tab: keyDown(VK.TAB),
      lbutton: keyDown(VK.LBUTTON),
      space: keyDown(VK.SPACE),
      escape: keyDown(VK.ESCAPE)
    },
    ...(extra || {})
  })
}

let shotDir = null
let shotIndex = 0

/**
 * 截一张整屏。**窗口显示的那一瞬间必须截一张** —— 按住 TAB 的时间可能只有
 * 一两百毫秒，定期截图根本抓不到，只有这样才能证明"面板到底有没有画到游戏上"。
 */
async function captureShot(tag) {
  if (!shotDir || !win || win.isDestroyed() || !win.isVisible()) return
  try {
    const sources = await desktopCapturer.getSources({
      types: ['screen'],
      thumbnailSize: { width: 1280, height: 720 }
    })
    const src = sources[0]
    if (!src) return
    shotIndex += 1
    const file = path.join(shotDir, `shot-${String(shotIndex).padStart(3, '0')}-${tag}.png`)
    fs.writeFileSync(file, src.thumbnail.toPNG())
    const all = fs.readdirSync(shotDir).filter((x) => x.endsWith('.png')).sort()
    while (all.length > 40) {
      fs.unlinkSync(path.join(shotDir, all.shift()))
    }
    log(`[截图] ${path.basename(file)}`)
  } catch (error) {
    log('截图失败：' + String(error))
  }
}

/**
 * 窗口可见性：正式设计是「按住 TAB 才出现、松开就隐藏」。
 * 模式 C/D 是调试用的常显形态。
 */
function applyVisibility(force) {
  if (!win || win.isDestroyed()) return
  const wantVisible = currentMode().visible === 'always' || tabDown
  if (!force && wantVisible === win.isVisible()) return
  try {
    if (wantVisible) {
      win.showInactive()
      win.setAlwaysOnTop(true, 'screen-saver')
      win.moveTop()
    } else {
      win.hide()
    }
  } catch (error) {
    log('切换可见性失败：' + String(error))
  }
  log(`窗口 ${wantVisible ? '显示' : '隐藏'}（tabDown=${tabDown} mode=${currentMode().id}）`)
  if (wantVisible) {
    // 150ms 后回读一次：确认 showInactive 真的把窗口放出来了（而不是"调了没生效"）
    setTimeout(() => {
      if (win && !win.isDestroyed()) {
        log(`[显示后150ms] isVisible=${win.isVisible()} topmost=${win.isAlwaysOnTop()}`)
      }
    }, 150)
    setTimeout(() => void captureShot('tab'), 200)
  }
}

function applyIgnore(force) {
  if (!win || win.isDestroyed()) return
  const want = desiredIgnore()
  if (!force && want === ignoring) return
  ignoring = want
  try {
    if (want) win.setIgnoreMouseEvents(true, { forward: true })
    else win.setIgnoreMouseEvents(false)
  } catch (error) {
    log('setIgnoreMouseEvents 失败：' + String(error))
  }
  log(`setIgnoreMouseEvents(${want}${want ? ', forward:true' : ''})  tabDown=${tabDown}  isFocused=${win.isFocused()}`)
}

function switchMode(letter, reason) {
  if (!MODES[letter]) return
  mode = MODES[letter]
  let ok = true
  try {
    win.setFocusable(mode.focusable)
  } catch (error) {
    ok = false
    log('setFocusable 失败：' + String(error))
  }
  ignoring = null
  log(`切换模式 → ${mode.id} | ${mode.label} | focusable=${mode.focusable} 生效=${ok} | 触发=${reason}`)
  applyVisibility(true)
  applyIgnore(true)
  sendState()
}

function ownHwnd() {
  try {
    const buf = win.getNativeWindowHandle()
    return String(buf.readBigUInt64LE(0))
  } catch {
    return '?'
  }
}

const prevDigits = {}
function poll() {
  if (getAsyncKeyState) {
    let raw = 0
    try {
      raw = getAsyncKeyState(VK.TAB)
    } catch {
      /* ignore */
    }
    if (!tabRawLogged) {
      tabRawLogged = true
      log(`GetAsyncKeyState(VK_TAB) 首次读数 = ${raw}（高位=0x8000 才算按下）`)
    }
    const down = (raw & 0x8000) !== 0
    if (down !== tabDown) {
      tabDown = down
      log(`[轮询] TAB ${down ? '按下' : '松开'}`)
      applyVisibility(false)
      applyIgnore(false)
    }
    // Ctrl+Alt+1..4 切模式 / Ctrl+Alt+0 退出
    const combo =
      (keyDown(VK.LCONTROL) || keyDown(VK.RCONTROL) || keyDown(VK.CONTROL)) &&
      (keyDown(VK.LMENU) || keyDown(VK.RMENU) || keyDown(VK.MENU))
    // 注意：Ctrl+Alt 会先被按住一段时间，所以不能拿 combo 的上升沿去判数字键；
    // 数字键各自做上升沿判断即可。
    for (const [vk, letter] of [[VK.D1, 'A'], [VK.D2, 'B'], [VK.D3, 'C'], [VK.D4, 'D'], [VK.D0, null]]) {
      const down = keyDown(vk)
      if (combo && down && !prevDigits[vk]) {
        if (letter) {
          switchMode(letter, 'Ctrl+Alt+' + letter)
        } else {
          exitReason = 'Ctrl+Alt+0'
          shutdown()
        }
      }
      prevDigits[vk] = down
    }
  }
  if (win && !win.isDestroyed()) {
    let fg = '?'
    try {
      fg = String(getForegroundWindow())
    } catch {
      /* ignore */
    }
    if (fg !== lastForeground) {
      lastForeground = fg
      log(`前台窗口 HWND = ${fg}（本窗口 = ${ownHwnd()}）${fg === ownHwnd() ? ' ← 我们抢到前台了' : ''}`)
    }
    if (probeHitTest) {
      const hit = probeHitTest()
      const own = ownHwnd()
      const key = hit ? hit.x + ',' + hit.y + ',' + hit.hwnd + ',' + (hit.hwnd === own) : 'none'
      if (key !== lastHitKey) {
        lastHitKey = key
        if (hit) {
          const mine = hit.hwnd === own
          log(
            `[命中测试] 鼠标@${hit.x},${hit.y} WindowFromPoint=${hit.hwnd} 本窗口=${own} → ` +
              (mine ? '命中我们 ✅ 点击会落到窗口上' : '命中别人 ❌ 点击会穿过去')
          )
        }
      }
    }
    sendState()
  }
}

let shuttingDown = false
function shutdown() {
  if (shuttingDown) return
  shuttingDown = true
  log('退出：' + exitReason)
  if (pollTimer) clearInterval(pollTimer)
  if (keeperTimer) clearInterval(keeperTimer)
  if (countdownTimer) clearInterval(countdownTimer)
  try {
    globalShortcut.unregisterAll()
  } catch {
    /* ignore */
  }
  app.quit()
}

app.whenReady().then(() => {
  const display = screen.getPrimaryDisplay()
  const { width, height } = display.size
  const bounds = {
    x: Math.round(width * 0.78),
    y: Math.round(height * 0.2),
    width: Math.round(width * 0.22),
    height: Math.round(height * 0.5)
  }
  log('='.repeat(72))
  log(`模式=${mode.id} 时长=${SECONDS}s tab-hotkey=${TAB_HOTKEY} 管理员=${isUserAnAdmin ? isUserAnAdmin() : '未知'}`)
  log(`主屏 ${width}x${height} scale=${display.scaleFactor} → 窗口 ${JSON.stringify(bounds)}`)
  log('玩法：进训练/自定义 → 鼠标移到窗口上 → 按住 TAB 点蓝色按钮。Ctrl+Alt+1..4 切模式，Ctrl+Alt+0 退出。')

  win = new BrowserWindow({
    ...bounds,
    show: false,
    frame: false,
    transparent: false,
    backgroundColor: '#0e1016',
    hasShadow: false,
    resizable: false,
    movable: false,
    minimizable: false,
    maximizable: false,
    skipTaskbar: true,
    alwaysOnTop: true,
    fullscreenable: false,
    focusable: mode.focusable,
    title: 'TAB 点击可达性实验',
    webPreferences: { nodeIntegration: true, contextIsolation: false, backgroundThrottling: false }
  })
  win.setAlwaysOnTop(true, 'screen-saver')
  win.setVisibleOnAllWorkspaces(true, { visibleOnFullScreen: true })
  win.removeMenu()
  win.setIgnoreMouseEvents(true, { forward: true })
  ignoring = true

  win.on('focus', () => {
    log('窗口获得焦点（此刻游戏应已失焦）')
    sendState()
  })
  win.on('blur', () => {
    log('窗口失去焦点')
    sendState()
  })
  win.on('closed', () => {
    win = null
  })
  win.webContents.on('did-finish-load', () => {
    log('渲染进程加载完成')
    switchMode(mode.id, '启动')
  })
  win.loadFile(path.join(__dirname, 'index.html'))

  ipcMain.on('renderer-event', (_e, text) => log('[renderer] ' + String(text)))
  ipcMain.on('click-hit', (_e, count) => log(`*** 收到点击 *** 第 ${count} 次（点击能落到窗口上）`))

  if (TAB_HOTKEY) {
    const ok = globalShortcut.register('Tab', () => {
      log('*** RegisterHotKey(Tab) 触发 ***  —— 此刻请确认：游戏自己的记分板还能不能弹出来？')
      if (win && !win.isDestroyed()) {
        win.setIgnoreMouseEvents(false)
        ignoring = false
        sendState()
        setTimeout(() => {
          if (win && !win.isDestroyed()) applyIgnore(true)
        }, 5000)
      }
    })
    log(ok ? '已注册 RegisterHotKey(Tab)：按下时窗口可点 5 秒' : '⚠ RegisterHotKey(Tab) 注册失败')
  }

  // 每 5 秒记一次窗口状态，便于事后和截图对照
  setInterval(() => {
    if (!win || win.isDestroyed()) return
    let fg = '?'
    try {
      fg = String(getForegroundWindow())
    } catch {
      /* ignore */
    }
    log(
      `[状态] visible=${win.isVisible()} topmost=${win.isAlwaysOnTop()} focused=${win.isFocused()} ` +
        `bounds=${JSON.stringify(win.getBounds())} 前台HWND=${fg} 本窗口=${ownHwnd()}`
    )
  }, 5000)

  shotDir = path.join(__dirname, 'shots')
  fs.mkdirSync(shotDir, { recursive: true })
  const shotSecs = Number(argValue('shots', '0')) || 0
  if (shotSecs > 0) {
    setInterval(() => void captureShot('tick'), shotSecs * 1000)
  }
  log('截屏就绪：窗口每次显示都会自动截一张 → ' + shotDir)

  pollTimer = setInterval(poll, 50)
  keeperTimer = setInterval(() => {
    if (!win || win.isDestroyed() || !win.isVisible()) return
    try {
      win.setAlwaysOnTop(true, 'screen-saver')
      win.moveTop()
    } catch {
      /* ignore */
    }
  }, 2000)
  countdownTimer = setInterval(() => {
    remaining -= 1
    if (remaining <= 0) {
      exitReason = '倒计时结束'
      shutdown()
    }
  }, 1000)
  log('就绪。' + SECONDS + ' 秒后自动退出。')
})

app.on('will-quit', () => {
  try {
    globalShortcut.unregisterAll()
  } catch {
    /* ignore */
  }
})
app.on('window-all-closed', () => {
  if (!shuttingDown) {
    exitReason = '窗口被关闭'
    shutdown()
  }
})
