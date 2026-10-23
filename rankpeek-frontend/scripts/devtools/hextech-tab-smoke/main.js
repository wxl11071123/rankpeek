/**
 * TAB IPC 链路冒烟 —— 用**真的 preload**（dist/preload/preload.js）验证这一条：
 *
 *   主进程 webContents.send('hextech-overlay:tab')
 *     → preload 的 onHextechTabState
 *     → 页面回调
 *
 * 【为什么值得单独跑】这条链路的两个端点在两个文件里（hextechOverlay.ts / preload.ts），
 * 频道名写错一个字就**静默失效** —— 而这个项目在"静默失效"上已经踩过好几次
 * （中继用了未定义的变量、slots 数据源被覆写、CSS 类名冲突）。跑一次 10 秒能挡掉这一类。
 *
 * 【不测什么】不测 GetAsyncKeyState（2026-10-07 已在游戏内实测过，不重复），
 * 也不测状态机（src/shared/hextechTab.test.ts 有 7 个用例）。这里只测 IPC 这一环。
 *
 *   npx electron scripts/devtools/hextech-tab-smoke/main.js
 */
const { app, BrowserWindow, ipcMain } = require('electron')
const path = require('node:path')

// __dirname = <root>/scripts/devtools/hextech-tab-smoke → 要退三层才到项目根
const PRELOAD = path.join(__dirname, '..', '..', '..', 'dist', 'preload', 'preload.js')

/**
 * 主进程会推的一串状态。语义是**按下就出现、松开就消失（没有尾巴）**，
 * 所以这里只有两个真值来回翻 —— 中间不该冒出任何"还亮着"的第三态。
 */
const SEQ = [
  { held: false, note: '初始' },
  { held: true, note: '按下 → 面板出现' },
  { held: false, note: '松开 → 面板立刻消失' },
  { held: true, note: '再按一次' },
  { held: false, note: '再松开' }
]

const got = []
let ready = false
let missing = false

ipcMain.handle('hextech-overlay:debugLog', (_event, message) => {
  const text = String(message)
  console.log('[renderer] ' + text)
  const hit = text.match(/^TABSTATE (.*)$/)
  if (hit) {
    if (hit[1] === 'READY') ready = true
    else if (hit[1] === 'MISSING') missing = true
    else {
      try {
        got.push(JSON.parse(hit[1]).held)
      } catch {
        /* 不是我们关心的行 */
      }
    }
  }
  return true
})

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))

app.whenReady().then(async () => {
  console.log('preload = ' + PRELOAD)
  const win = new BrowserWindow({
    width: 400,
    height: 200,
    show: false,
    webPreferences: { contextIsolation: true, nodeIntegration: false, preload: PRELOAD }
  })
  await win.loadFile(path.join(__dirname, 'index.html'))
  await sleep(600)

  if (missing) {
    console.log('TAB IPC 链路 FAIL —— preload 没暴露 onHextechTabState')
    app.exit(1)
    return
  }
  if (!ready) {
    console.log('TAB IPC 链路 FAIL —— 页面没订阅上（preload 未就绪？）')
    app.exit(1)
    return
  }

  for (const step of SEQ) {
    win.webContents.send('hextech-overlay:tab', { held: step.held })
    await sleep(180)
  }
  await sleep(400)

  const want = SEQ.map((s) => s.held)
  const ok = got.length === want.length && want.every((v, i) => got[i] === v)
  console.log('收到序列 = ' + JSON.stringify(got))
  console.log('期望序列 = ' + JSON.stringify(want))
  console.log(ok ? 'TAB IPC 链路 PASS' : 'TAB IPC 链路 FAIL')
  app.exit(ok ? 0 : 1)
})

app.on('window-all-closed', () => app.quit())
