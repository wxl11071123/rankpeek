/** 完整 App/Router/浮窗页面回归：只推测试 IPC 数据，不发送游戏输入，不抓屏。 */
const { app, BrowserWindow, ipcMain } = require('electron')
const path = require('node:path')
const assert = require('node:assert/strict')
const root = path.resolve(__dirname, '../..')
let cardsVisible = false
let scanCount = 0
let nativeContentActive = false
const logs = []
const yes = () => true
for (const channel of ['hextech-overlay:setMode',
  'hextech-overlay:setHoverArmed', 'hextech-overlay:setHitRects', 'hextech-overlay:keyboardFocus']) {
  ipcMain.handle(channel, yes)
}
ipcMain.handle('hextech-overlay:stripActive', (_event, active) => {
  nativeContentActive = active === true
  return true
})
ipcMain.on('hextech-overlay:panelHeight', () => {})
ipcMain.handle('hextech-overlay:debugLog', (_event, message) => { logs.push(String(message)); return true })
ipcMain.handle('hextech-game:session', () => '测试进程:本轮创建时间')
ipcMain.handle('hextech-game:running', () => true)
ipcMain.handle('hextech-game:level', () => ({ level: 3 }))
ipcMain.handle('hextech-recognizer:setNames', (_event, names) => names.length)
ipcMain.handle('hextech-combo:panel', () => ({ available: false, estimates: [], items: [], comboItems: [] }))
ipcMain.handle('hextech-ocr:recognize', () => {
  scanCount++
  const names = cardsVisible ? ['终极不可阻挡', '火狐', '重量级打击手'] : []
  return { available: true, texts: names, textsBySlot: names.map((name) => [name]) }
})
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms))
async function until(win, expression, ms = 12000) {
  const deadline = Date.now() + ms
  while (Date.now() < deadline) {
    if (await win.webContents.executeJavaScript(expression)) return
    await sleep(80)
  }
  throw Error('页面条件未达成：' + expression)
}
app.whenReady().then(async () => {
  const win = new BrowserWindow({ show: false, width: 1472, height: 771, transparent: true,
    frame: false, focusable: false, webPreferences: { preload: path.join(root, 'dist/preload/preload.js'),
      contextIsolation: true, nodeIntegration: false, backgroundThrottling: false } })
  try {
    await win.loadURL('http://localhost:5173/#/overlay?mode=in-game')
    await until(win, '!!document.querySelector(".ingame-root")')
    await until(win, '!!document.querySelector(".ingame-root") && !document.querySelector(".ingame-panel")')
    for (let round = 0; round < 3; round++) {
      const previousScans = scanCount
      if (round > 0) {
        // 在不可见窗口内触发真实 Vue HMR 重载，覆盖此前空路由占位回归。
        await win.webContents.executeJavaScript(`(async()=>{
          const component = (await import('/views/OverlayView.vue?t=' + Date.now())).default;
          __VUE_HMR_RUNTIME__.reload(component.__hmrId, component);
        })()`)
        await until(win, '!!document.querySelector(".ingame-root")')
      }
      await sleep(600)
      assert.ok(scanCount > previousScans, '重载后扫描定时器仍应运行')
      win.webContents.send('hextech-overlay:tab', { held: true })
      await until(win, '!!document.querySelector(".ingame-panel")')
      await win.webContents.executeJavaScript('document.querySelector(".ingame-stage").click()')
      await until(win, '!!document.querySelector(".ingame-stage.active") && !!document.querySelector(".ingame-input")')
      const keyboard = await win.webContents.executeJavaScript(`(() => {
        const button = document.querySelector('.ingame-stage');
        button.focus();
        const cancelled = [];
        for (let i = 0; i < 8; i++) {
          const event = new KeyboardEvent('keydown', { key:'Tab', code:'Tab', repeat:true,
            shiftKey:i === 7, bubbles:true, cancelable:true });
          button.dispatchEvent(event);
          cancelled.push(event.defaultPrevented);
        }
        const ordinary = new KeyboardEvent('keydown', { key:'a', bubbles:true, cancelable:true });
        button.dispatchEvent(ordinary);
        return {cancelled, sameFocus:document.activeElement === button, ordinaryCancelled:ordinary.defaultPrevented};
      })()`)
      assert.ok(keyboard.cancelled.every(Boolean), '重复 TAB 与 Shift+TAB 的默认焦点遍历必须取消')
      assert.equal(keyboard.sameFocus, true)
      assert.equal(keyboard.ordinaryCancelled, false, '其他按键不能被 TAB 处理拦截')
      win.webContents.send('hextech-overlay:tab', { held: false })
      await until(win, '!document.querySelector(".ingame-panel")')
    }
    win.webContents.send('hextech-overlay:tab', { held: true })
    await until(win, '!!document.querySelector(".ingame-switch")')
    await win.webContents.executeJavaScript('document.querySelector(".ingame-switch").click()')
    await until(win, 'document.querySelector(".ingame-switch")?.classList.contains("on")')
    await sleep(80)
    assert.equal(nativeContentActive, true, '常驻不能只画页面，主进程也须解除整窗穿透')
    win.webContents.send('hextech-overlay:tab', { held: false })
    await until(win, '!!document.querySelector(".ingame-panel")')
    await win.webContents.executeJavaScript('document.querySelector(".ingame-switch").click()')
    await until(win, '!document.querySelector(".ingame-panel")')
    await sleep(80)
    assert.equal(nativeContentActive, false, '关闭常驻后恢复无内容穿透')
    cardsVisible = true
    await until(win, 'document.querySelectorAll(".ingame-card").length === 3 && !!document.querySelector(".ingame-panel")')
    assert.ok(logs.some((line) => line.includes('remember') || line.includes('ocr slots=')), '识别结果应进入页面链路')
    console.log('完整浮窗页面 PASS：三轮 HMR、TAB 显隐与局部焦点遍历阻止、阶段按钮、常驻状态同步、三卡显示')
    console.log('边界：使用测试 IPC 数据与 DOM click，不代表真实抓屏／游戏内鼠标验收')
    app.exit(0)
  } catch (error) {
    console.error(error.stack || String(error))
    console.error('最近页面日志：' + JSON.stringify(logs.slice(-8)))
    app.exit(1)
  }
})
