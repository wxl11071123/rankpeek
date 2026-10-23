import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { EventEmitter } from 'node:events'
import { createRequire } from 'node:module'
import { resolve } from 'node:path'
import { buildSync } from 'esbuild'

/** 运行真实主进程交互代码，仅替换原生窗口与 TAB 检测器；不发送系统输入、不提权。 */
test('页面 hover 与系统光标冲突时，不再覆盖主进程穿透判断', () => {
  const require = createRequire(import.meta.url)
  let point = { x: 486, y: 78 }
  let created!: TestWindow
  class TestWindow extends EventEmitter {
    webContents = Object.assign(new EventEmitter(), { send: () => {}, getURL: () => '', isDestroyed: () => false })
    bounds: { x: number; y: number; width: number; height: number }
    ignored = true
    visible = true
    destroyed = false
    constructor(options: { x: number; y: number; width: number; height: number }) { super(); this.bounds = options; created = this }
    getBounds() { return this.bounds }
    isDestroyed() { return this.destroyed }
    isVisible() { return this.visible }
    showInactive() { this.visible = true }
    setIgnoreMouseEvents(ignore: boolean) { this.ignored = ignore }
    setAlwaysOnTop() {}
    setVisibleOnAllWorkspaces() {}
    moveTop() {}
    removeMenu() {}
    loadURL() { return Promise.resolve() }
    getNativeWindowHandle() { return Buffer.alloc(8) }
    close() { this.destroyed = true; this.emit('closed') }
  }
  const source = readFileSync(resolve('src/main/hextechOverlay.ts'), 'utf8').replace(
    "import { startTabKeyWatcher, type TabKeyWatcher } from './hextechTabReader'",
    'const startTabKeyWatcher = () => ({ available: false, reason: "not-elevated", stop: () => {} })'
  )
  const bundle = buildSync({ stdin: { contents: source, loader: 'ts', resolveDir: resolve('src/main') },
    bundle: true, write: false, format: 'cjs', platform: 'node', external: ['electron', 'koffi'] })
  const compiled = { exports: {} as {
    openHextechOverlay: (options: object, mode: string) => void
    setInGameHitRects: (rects: number[][]) => void
    setInGameStripActive: (active: boolean) => void
    setInGameHoverArmed: (armed: boolean) => void
    closeHextechOverlayMode: (mode: string) => void
  } }
  new Function('require', 'module', 'exports', bundle.outputFiles[0].text)(
    (name: string) => name === 'electron' ? { BrowserWindow: TestWindow, screen: {
      getPrimaryDisplay: () => ({ size: { width: 1920, height: 1080 } }),
      getCursorScreenPoint: () => point
    } } : require(name), compiled, compiled.exports)
  const api = compiled.exports
  try {
    api.openHextechOverlay({ isDev: true, preloadPath: '', iconPath: '' }, 'in-game')
    api.setInGameHitRects([[10, 10, 100, 100]])
    api.setInGameStripActive(true)
    api.setInGameHoverArmed(true)
    assert.equal(created.ignored, false, '光标位于按钮时可交互')
    api.setInGameHoverArmed(false)
    assert.equal(created.ignored, false, '页面误报离开不能在按下/松开之间恢复穿透')
    point = { x: 586, y: 178 }
    api.setInGameHoverArmed(true)
    assert.equal(created.ignored, true, '页面误报命中不能让按钮外的游戏区域被挡住')
    point = { x: 486, y: 78 }
    api.setInGameHitRects([[10, 10, 100, 100]])
    assert.equal(created.ignored, false, '新矩形立即触发命中更新，无需等待轮询')
    api.setInGameStripActive(false)
    assert.equal(created.ignored, true, '没有内容时立即恢复穿透')
  } finally { api.closeHextechOverlayMode('in-game') }
})
