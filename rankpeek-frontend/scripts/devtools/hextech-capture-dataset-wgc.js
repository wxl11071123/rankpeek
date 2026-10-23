#!/usr/bin/env node
/**
 * 海斗抓图小程序（**WGC 版**，独立跑，不进应用、不进包）。
 *
 * 【为什么不用原来那份】
 * 原来那份（hextech-capture-dataset.mjs）用 **GDI BitBlt** 抓屏 —— 正是我们换成
 * Windows Graphics Capture 要躲开的那条路：BitBlt 会强制 GPU 管线同步，打团时
 * 单帧实测 104ms，边打边抓等于把刚修好的卡顿又加回去，还会污染"打团到底还卡不卡"的验证。
 * 这份用和正式功能**同一条 WGC 路径**（隐藏窗口 + getDisplayMedia + canvas 裁三个卡位），
 * 但完全独立于应用：不启动 RankPeek，也不往应用里加任何代码。
 *
 * 【规则（用户 2026-10-17 定，与旧版一致）】
 *   - 三个卡位分开存，一个卡位一张牌
 *   - 用当前模型预识别，识别出的名字就是文件夹名；没认出名字的不存
 *   - 同一个海斗 2 分钟内不再开新一轮；一旦开始就**连拍 5 张**（覆盖牌展开到稳定的全过程）
 *   - 每个海斗最多 20 张
 *   - 只存标题带（闸门算出的 band，上下各留 3 像素），8 位灰度 PNG
 *
 * 用法：
 *   npx electron scripts/devtools/hextech-capture-dataset-wgc.js [输出目录] [fps]
 *   npm run hextech:capture:wgc
 *   npx electron scripts/devtools/hextech-capture-dataset-wgc.js --selftest   # 只验留档逻辑
 */
const { app, BrowserWindow, ipcMain, protocol, session, desktopCapturer, screen } = require('electron')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const { pathToFileURL } = require('node:url')
const { deflateSync } = require('node:zlib')
const { execSync } = require('node:child_process')

/*
 * 游戏门控。
 *
 * 【为什么必须有】抓图工具是按**屏幕坐标**抓固定区域的，跟游戏状态无关。
 * 实测（2026-10-18 11:09）：人不在游戏里、屏幕中间正好是一段文档/聊天文字时，
 * 工具照样抓下来，闸门和模型还把「（海斗、只存标题带）。」这种文字认成了
 * "沃格勒特的巫师帽" —— 5 张垃圾图就这样进了数据集，其中一部分还被当成训练样本，
 * 等于在教模型"文档文字 = 某个海斗名"。
 *
 * 判据与主进程一致（lcuReader.ts 的 GAME_PROCESS_NAME）。缓存 5 秒，别每帧都开进程。
 */
const GAME_PROCESS_NAME = 'League of Legends.exe'
let gameRunningCache = { at: 0, value: false }

function isGameRunning() {
  const now = Date.now()
  if (now - gameRunningCache.at < 5000) {
    return gameRunningCache.value
  }
  let value = false
  try {
    const out = execSync('tasklist /FI "IMAGENAME eq ' + GAME_PROCESS_NAME + '" /NH', {
      encoding: 'utf8',
      windowsHide: true
    })
    value = out.includes(GAME_PROCESS_NAME)
  } catch {
    value = false
  }
  gameRunningCache = { at: now, value }
  return value
}

const ROOT = path.resolve(__dirname, '..', '..')
const OUT = process.argv[2] && !process.argv[2].startsWith('--') ? process.argv[2] : path.join(process.env.APPDATA || '.', 'RankPeek', 'captures')
const FPS = Number(process.argv[3] && !process.argv[3].startsWith('--') ? process.argv[3] : 3)
const COOLDOWN_MS = 2 * 60 * 1000
const MAX_PER_AUG = 20
const BURST = 5
const BAND_PAD = 3
const SCHEME = 'rankpeek-capture'

// **必须在 app ready 之前注册**（Electron 的硬性要求），所以放在模块顶层、不能等在 await 后面。
protocol.registerSchemesAsPrivileged([
  { scheme: SCHEME, privileges: { standard: true, secure: true, supportFetchAPI: true, stream: true } }
])

/* ------------------------------------------------------------------ *
 * 识别用到的 TS 源码打成 bundle（Electron 不能直接 import .ts）
 * ------------------------------------------------------------------ */
async function loadRecognizer() {
  const entry = path.join(os.tmpdir(), 'rp-wgc-entry.ts')
  const outfile = path.join(os.tmpdir(), 'rp-wgc-bundle.mjs')
  fs.writeFileSync(
    entry,
    [
      'export { geomForScreen } from ' + JSON.stringify(path.join(ROOT, 'src/main/hextech/capture.ts')),
      'export { recognizeSlots, slotFeatures, bandView } from ' + JSON.stringify(path.join(ROOT, 'src/main/hextech/pipeline.ts')),
      'export { loadModel } from ' + JSON.stringify(path.join(ROOT, 'src/main/hextech/model.ts')),
      'export { loadTemplateBank, matchStrip } from ' + JSON.stringify(path.join(ROOT, 'src/main/hextech/templateMatch.ts'))
    ].join('\n')
  )
  require('esbuild').buildSync({
    entryPoints: [entry],
    bundle: true,
    platform: 'node',
    format: 'esm',
    outfile,
    external: ['electron', 'koffi'],
    logLevel: 'error'
  })
  return import(pathToFileURL(outfile).href)
}

/* ------------------------------------------------------------------ *
 * 留档（与旧版规则一致）
 * ------------------------------------------------------------------ */
let CRC_T = null
function crc32(buf) {
  if (!CRC_T) {
    CRC_T = new Int32Array(256)
    for (let n = 0; n < 256; n++) {
      let c = n
      for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1
      CRC_T[n] = c
    }
  }
  let c = -1
  for (let i = 0; i < buf.length; i++) c = CRC_T[(c ^ buf[i]) & 0xff] ^ (c >>> 8)
  return c ^ -1
}

function pngGray(w, h, px) {
  const raw = Buffer.alloc((w + 1) * h)
  for (let y = 0; y < h; y++) {
    raw[y * (w + 1)] = 0
    px.copy(raw, y * (w + 1) + 1, y * w, (y + 1) * w)
  }
  const chunk = (type, data) => {
    const len = Buffer.alloc(4)
    len.writeUInt32BE(data.length)
    const body = Buffer.concat([Buffer.from(type, 'ascii'), data])
    const crc = Buffer.alloc(4)
    crc.writeUInt32BE(crc32(body) >>> 0)
    return Buffer.concat([len, body, crc])
  }
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(w, 0)
  ihdr.writeUInt32BE(h, 4)
  ihdr[8] = 8
  ihdr[9] = 0
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0))
  ])
}

let skippedNotInGame = false
let skippedNotACard = false
const lastRoundAt = new Map()
const counts = new Map()
const burstLeft = new Map()

function countExisting(dir) {
  try {
    return fs.readdirSync(dir).filter((f) => f.endsWith('.png')).length
  } catch {
    return 0
  }
}

/** 存一张标题带。返回 true 表示真的写了。 */
function saveBand(name, gray, w, h, band) {
  const folder = path.join(OUT, name)
  let count = counts.get(name)
  if (count === undefined) {
    count = countExisting(folder)
    counts.set(name, count)
  }
  if (count >= MAX_PER_AUG) return false
  const y0 = Math.max(0, band.y0 - BAND_PAD)
  const y1 = Math.min(h - 1, band.y1 + BAND_PAD)
  const rows = y1 - y0 + 1
  const pixels = Buffer.alloc(w * rows)
  for (let y = 0; y < rows; y++) {
    gray.copy(pixels, y * w, (y0 + y) * w, (y0 + y + 1) * w)
  }
  fs.mkdirSync(folder, { recursive: true })
  const stamp = new Date().toISOString().replace(/[:.]/g, '-')
  fs.writeFileSync(path.join(folder, stamp + '.png'), pngGray(w, rows, pixels))
  counts.set(name, count + 1)
  return true
}

/** 一帧三个卡位：预识别 + 按规则留档。 */
function handleFrame(slots, deps) {
  const { recognizeSlots, slotFeatures, model, names } = deps
  const images = slots.map((s) => ({
    width: s.width,
    height: s.height,
    data: Buffer.from(s.data.buffer, s.data.byteOffset, s.data.byteLength)
  }))
  const result = recognizeSlots(model, images, names)
  const recognized = result.slots.filter((s) => s && s.name).length

  // ---- 模板匹配对照（不改留档逻辑，只多打一行日志做真机 A/B）----
  if (deps.bank) {
    const MIN_MARGIN = Number(process.env.RANKPEEK_HEXTECH_TEMPLATE_MARGIN) || 0.05
    const tpl = images.map((img) => {
      const gray = new Uint8Array(img.width * img.height)
      for (let p = 0, q = 0; q < gray.length; p += 4, q++) gray[q] = img.data[p]
      // 与正式识别同口径：先裁标题带（去掉卡框发光/稀有度边框），否则 margin 会塌到 0.01
      const bv = deps.bandView ? deps.bandView(gray, img.width, img.height) : { data: gray, width: img.width, height: img.height }
      return deps.matchStrip({ data: bv.data, width: bv.width, height: bv.height }, deps.bank)
    })
    const clsNames = result.slots.map((s) => (s && s.name) || '—')
    const tplNames = tpl.map((h) => (h ? (h.margin >= MIN_MARGIN ? h.name : '[' + h.name + ' 差' + h.margin.toFixed(2) + ']') : '—'))
    const key = clsNames.join('|') + '#' + tplNames.join('|')
    if (key !== global.__lastCompareKey) {
      global.__lastCompareKey = key
      console.log('[对照] 分类器: ' + clsNames.join(' / '))
      console.log('[对照] 模板  : ' + tplNames.join(' / '))
      const agree = clsNames.filter((n, i) => n !== '—' && tplNames[i] && tplNames[i].startsWith(n)).length
      if (agree < 3) console.log('[对照] 两者不一致（一致 ' + agree + '/3）')
    }
  }
  /*
   * 【内容门控：至少 2 个卡位认出名字】
   *
   * 海斗的强化牌**永远三张一起出**（用户给的规律：一轮最多刷新两次、绝大多数是 3 张）。
   * 而误抓的东西只占一个卡位：实测抓到的"金币计数器"（💰 900 / 1250 / 2700）只在一个
   * 卡位里有内容，另外两个是空的。要求 >=2 个卡位同时认出名字，这类垃圾一个都进不来。
   */
  // 【2026-10-18 加严：2 → 3】
  // 用户确认「海斗的牌永远三张一起出」。要求**三个卡位全认出**之后，
  // 金币计数器 / 游戏场景 / 文档残句这类只占一两个卡位的东西基本进不来
  //（实测：清掉 59 张垃圾后，仍有零星垃圾从 2 卡位这条缝里钻进来）。
  if (recognized < 3) {
    if (!skippedNotACard) {
      skippedNotACard = true
      console.log('[capture] 这一帧不像卡牌界面（只认出 ' + recognized + '/3 个卡位），跳过留档')
    }
    return { names: result.slots.map((s) => (s && s.name) || '—'), saved: [] }
  }
  skippedNotACard = false
  const now = Date.now()
  const saved = []
  for (let i = 0; i < result.slots.length; i++) {
    const name = result.slots[i] && result.slots[i].name
    if (!name) continue
    const left = burstLeft.get(name) || 0
    if (left <= 0) {
      const last = lastRoundAt.get(name) || 0
      if (now - last < COOLDOWN_MS) continue
      lastRoundAt.set(name, now)
      burstLeft.set(name, BURST)
    }
    const slot = images[i]
    const gray = Buffer.alloc(slot.width * slot.height)
    for (let p = 0, q = 0; q < gray.length; p += 4, q++) gray[q] = slot.data[p]
    const feature = slotFeatures(gray, slot.width, slot.height)
    if (!feature.band) continue
    if (saveBand(name, gray, slot.width, slot.height, feature.band)) {
      burstLeft.set(name, (burstLeft.get(name) || 1) - 1)
      saved.push(name)
    }
  }
  if (saved.length) {
    console.log('[' + new Date().toLocaleTimeString() + '] 留档: ' + saved.join(' / ') + '  (共 ' + totalImages() + ' 张)')
  }
  return { names: result.slots.map((s) => (s && s.name) || '—'), saved }
}

function totalImages() {
  let n = 0
  for (const value of counts.values()) n += value
  return n
}

/* ------------------------------------------------------------------ *
 * 抓帧页面（和正式功能同一条 WGC 路径）
 * ------------------------------------------------------------------ */
const PAGE = `<!doctype html><html><head><meta charset="utf-8"></head><body><script>
const { ipcRenderer } = require('electron')
const FPS = __FPS__
let stream = null, video = null, timer = null, geom = null, busy = false, sent = 0
function log(m) { ipcRenderer.send('log', m) }
async function ensureStream() {
  if (stream && video && video.readyState >= 2) return true
  if (!navigator.mediaDevices || !navigator.mediaDevices.getDisplayMedia) {
    log('navigator.mediaDevices 不可用（页面不是安全上下文）'); return false
  }
  try {
    stream = await navigator.mediaDevices.getDisplayMedia({ video: { frameRate: { ideal: 5, max: 10 } }, audio: false })
    const track = stream.getVideoTracks()[0]
    if (track) track.addEventListener('ended', () => { stream = null; video = null })
    video = document.createElement('video')
    video.muted = true; video.playsInline = true; video.srcObject = stream
    await video.play()
    log('屏幕流已建立: ' + (track ? track.label : '?'))
    return true
  } catch (e) { stream = null; video = null; log('getDisplayMedia 失败: ' + String(e)); return false }
}
async function grab() {
  if (busy || !geom) return
  busy = true
  try {
    if (!(await ensureStream())) return
    const strip = geom.strip, regions = geom.regions
    const canvas = new OffscreenCanvas(strip.width, strip.height)
    const ctx = canvas.getContext('2d')
    ctx.drawImage(video, strip.x, strip.y, strip.width, strip.height, 0, 0, strip.width, strip.height)
    const img = ctx.getImageData(0, 0, strip.width, strip.height)
    const slots = regions.map((r) => {
      const x0 = r[0], x1 = r[1], w = x1 - x0
      const out = new Uint8Array(w * strip.height * 4)
      for (let y = 0; y < strip.height; y++) {
        const src = (y * strip.width + x0) * 4
        out.set(img.data.subarray(src, src + w * 4), y * w * 4)
      }
      return { width: w, height: strip.height, data: out }
    })
    sent++
    ipcRenderer.send('frame', slots)
  } catch (e) { stream = null; video = null } finally { busy = false }
}
ipcRenderer.on('geom', (_e, g) => {
  geom = g
  if (timer) clearInterval(timer)
  timer = setInterval(grab, Math.max(120, Math.round(1000 / FPS)))
  log('开始抓帧: strip=' + JSON.stringify(g.strip) + ' fps=' + FPS)
})
</script></body></html>`.replace('__FPS__', String(FPS))

/* ------------------------------------------------------------------ *
 * 主流程
 * ------------------------------------------------------------------ */
async function selftest(deps) {
  const w = 250
  const h = 65
  const gray = Buffer.alloc(w * h)
  for (let y = 0; y < h; y++) {
    for (let x = 0; x < w; x++) {
      gray[y * w + x] = y >= 30 && y <= 47 && x >= 60 && x < 190 && x % 7 < 3 ? 235 : 20
    }
  }
  const feature = deps.slotFeatures(gray, w, h)
  console.log('自检：band=' + JSON.stringify(feature.band))
  const ok = saveBand('__selftest__', gray, w, h, feature.band)
  const folder = path.join(OUT, '__selftest__')
  const files = fs.existsSync(folder) ? fs.readdirSync(folder) : []
  console.log('自检：写入=' + ok + ' 文件数=' + files.length + ' 目录=' + folder)
  const png = files.length ? fs.readFileSync(path.join(folder, files[0])) : null
  if (png) {
    console.log('自检：PNG ' + png.readUInt32BE(16) + 'x' + png.readUInt32BE(20) + '，' + png.length + ' 字节')
  }
  fs.rmSync(folder, { recursive: true, force: true })
  console.log('自检：清理完成（' + (fs.existsSync(folder) ? '失败' : '已删') + '）')
}

async function main() {
  // 注意：import() 拿到的是 ESM 模块命名空间对象，**不可写** —— 所以要拷成一个普通对象再挂东西。
  const loaded = await loadRecognizer()
  const modelDir = path.join(ROOT, 'public', 'hextech-model')
  const model = loaded.loadModel(modelDir)
  const deps = {
    geomForScreen: loaded.geomForScreen,
    recognizeSlots: loaded.recognizeSlots,
    matchStrip: loaded.matchStrip,
    bandView: loaded.bandView,
    slotFeatures: loaded.slotFeatures,
    loadModel: loaded.loadModel,
    model,
    names: JSON.parse(fs.readFileSync(path.join(modelDir, 'names.json'), 'utf-8'))
      .map((x) => (typeof x === 'string' ? x : x && x.name))
      .filter(Boolean)
  }
  // 模板库（对照用；加载失败不影响留档）
  try {
    const tplDir = path.join(ROOT, 'public', 'hextech-templates')
    const manifest = JSON.parse(fs.readFileSync(path.join(tplDir, 'manifest.json'), 'utf-8'))
    const bin = new Uint8Array(fs.readFileSync(path.join(tplDir, 'templates.bin')))
    deps.bank = loaded.loadTemplateBank(bin, manifest.names, manifest.width, manifest.height)
    deps.tplMatch = loaded.matchStrip
    console.log('模板: ' + deps.bank.names.length + ' 张（对照开启，门槛 ' +
      (Number(process.env.RANKPEEK_HEXTECH_TEMPLATE_MARGIN) || 0.05) + '）')
  } catch (e) {
    console.log('模板加载失败（对照关闭）: ' + e.message)
  }

  console.log('模型: ' + model.chars.length + ' 字 / 候选名 ' + deps.names.length + ' 个')
  console.log('输出目录: ' + OUT)
  console.log('规则: 每轮连拍 ' + BURST + ' 张，冷却 ' + COOLDOWN_MS / 1000 + 's，上限 ' + MAX_PER_AUG + ' 张/海斗，fps=' + FPS)

  if (process.argv.includes('--selftest')) {
    await selftest(deps)
    // 自检跑完必须自己退出，否则 Electron 会一直挂着（管道也不会 flush 出结果）
    app.exit(0)
    return
  }

  await app.whenReady()
  const display = screen.getPrimaryDisplay()
  const width = Math.round(display.size.width * display.scaleFactor)
  const height = Math.round(display.size.height * display.scaleFactor)
  const geom = deps.geomForScreen(width, height)
  console.log('屏幕 ' + width + 'x' + height + '，抓取区 ' + JSON.stringify(geom.strip))

  session.defaultSession.setDisplayMediaRequestHandler((_request, callback) => {
    desktopCapturer
      .getSources({ types: ['screen'] })
      .then((sources) => callback(sources.length ? { video: sources[0] } : {}))
      .catch(() => callback({}))
  })
  protocol.handle(SCHEME, () => new Response(PAGE, { headers: { 'content-type': 'text/html; charset=utf-8' } }))

  ipcMain.on('log', (_event, message) => console.log('[capture] ' + String(message)))
  ipcMain.on('frame', (_event, slots) => {
    if (!Array.isArray(slots) || slots.length !== 3) return
    // **游戏门控**：不在对局里就不识别、不留档（否则会把桌面上的文字当成卡牌存下来）
    if (!isGameRunning()) {
      if (!skippedNotInGame) {
        skippedNotInGame = true
        console.log('[capture] 不在对局里（没找到 ' + GAME_PROCESS_NAME + '），暂停识别与留档')
      }
      return
    }
    if (skippedNotInGame) {
      skippedNotInGame = false
      console.log('[capture] 检测到游戏进程，恢复识别与留档')
    }
    try {
      handleFrame(slots, deps)
    } catch (error) {
      console.log('[capture] 识别失败: ' + String(error))
    }
  })

  const win = new BrowserWindow({
    show: false,
    width: 320,
    height: 240,
    skipTaskbar: true,
    webPreferences: { backgroundThrottling: false, nodeIntegration: true, contextIsolation: false }
  })
  await win.loadURL(SCHEME + '://page/index.html')
  win.webContents.send('geom', geom)
  console.log('抓帧窗口已就绪。Ctrl+C 停止。')
}

main().catch((error) => {
  console.error('启动失败: ' + String(error))
  app.quit()
})