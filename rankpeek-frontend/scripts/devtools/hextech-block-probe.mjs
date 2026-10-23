/**
 * 识别分片探测（离线，不需要进游戏）。
 *
 * 【这个脚本回答什么问题】
 *   识别跑在 Electron 主进程的事件循环上。改之前是**整轮同步 30~45ms**，
 *   出牌那几十秒里每 250/500ms 堵一次 → 玩家看到"鼠标顿一下、面板晚半拍"。
 *   改成分片后，主进程单次占用应该只剩一次前向的时间（约 2ms）。
 *
 * 【怎么造帧】
 *   用 %APPDATA%\RankPeek\captures 里的**真实抓图**（每张 250x25 的标题带），
 *   贴进 250x65 的卡位图里 —— 工作量与真机一致（真机一轮三张 33~45ms）。
 *
 * 用法：node scripts/devtools/hextech-block-probe.mjs [captures目录] [重复次数]
 */
import { readFileSync, readdirSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { recognizeSlots, recognizeSlotsAsync } from '../../src/main/hextech/pipeline.ts'
import { loadModel } from '../../src/main/hextech/model.ts'

const ROOT = process.cwd()
const W = 250
const H = 65
const BAND_TOP = 30

const model = loadModel(join(ROOT, 'public', 'hextech-model'))
const names = JSON.parse(readFileSync(join(ROOT, 'public', 'hextech-model', 'names.json'), 'utf-8'))
  .map((x) => (typeof x === 'string' ? x : x && x.name))
  .filter(Boolean)

/** 最小 PNG 解码器（只支持本项目抓图用的 8 位灰度、无隔行）。 */
function decodeGrayPng(file) {
  const buf = readFileSync(file)
  let pos = 8
  let w = 0
  let h = 0
  const idat = []
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos)
    const type = buf.toString('ascii', pos + 4, pos + 8)
    const data = buf.subarray(pos + 8, pos + 8 + len)
    if (type === 'IHDR') {
      w = data.readUInt32BE(0)
      h = data.readUInt32BE(4)
      if (data[8] !== 8 || data[9] !== 0) throw new Error('只支持 8 位灰度 PNG: ' + file)
    } else if (type === 'IDAT') {
      idat.push(data)
    } else if (type === 'IEND') {
      break
    }
    pos += 12 + len
  }
  const raw = inflateSync(Buffer.concat(idat))
  const stride = w + 1
  const out = new Uint8Array(w * h)
  let prev = new Uint8Array(w)
  for (let y = 0; y < h; y++) {
    const filter = raw[y * stride]
    const line = raw.subarray(y * stride + 1, y * stride + 1 + w)
    const cur = new Uint8Array(w)
    for (let x = 0; x < w; x++) {
      const a = x > 0 ? cur[x - 1] : 0
      const b = prev[x]
      const c = x > 0 ? prev[x - 1] : 0
      let v = line[x]
      if (filter === 1) v += a
      else if (filter === 2) v += b
      else if (filter === 3) v += (a + b) >> 1
      else if (filter === 4) {
        const p = a + b - c
        const pa = Math.abs(p - a)
        const pb = Math.abs(p - b)
        const pc = Math.abs(p - c)
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c
      }
      cur[x] = v & 0xff
    }
    out.set(cur, y * w)
    prev = cur
  }
  return { width: w, height: h, data: out }
}

/** 把一张 250x25 的真实标题带贴进 250x65 的卡位图（BGRA），背景取它自己的暗色底。 */
function slotFromPng(file) {
  const img = decodeGrayPng(file)
  const bg = img.data[0]
  const data = new Uint8Array(W * H * 4)
  for (let i = 0; i < W * H; i++) {
    data[i * 4] = bg
    data[i * 4 + 1] = bg
    data[i * 4 + 2] = bg
    data[i * 4 + 3] = 255
  }
  for (let y = 0; y < img.height; y++) {
    for (let x = 0; x < Math.min(img.width, W); x++) {
      const v = img.data[y * img.width + x]
      const i = ((BAND_TOP + y) * W + x) * 4
      data[i] = v
      data[i + 1] = v
      data[i + 2] = v
    }
  }
  return { width: W, height: H, data }
}

function collectPngs(dir) {
  const out = []
  for (const d of readdirSync(dir, { withFileTypes: true })) {
    if (!d.isDirectory()) continue
    const sub = join(dir, d.name)
    for (const f of readdirSync(sub)) {
      if (f.endsWith('.png')) out.push({ name: d.name, file: join(sub, f) })
    }
  }
  return out.sort((a, b) => a.file.localeCompare(b.file))
}

const capsDir = process.argv[2] || join(process.env.APPDATA || '.', 'RankPeek', 'captures')
const repeat = Number(process.argv[3] || 8)
if (!existsSync(capsDir)) {
  console.error('找不到抓图目录: ' + capsDir)
  process.exit(1)
}
const pngs = collectPngs(capsDir)
console.log('抓图 ' + pngs.length + ' 张 / ' + new Set(pngs.map((p) => p.name)).size + ' 个强化')

// 每轮取三张不同的真实标题带组成一条假"三卡牌面"
const strips = []
for (let i = 0; i + 2 < pngs.length && strips.length < repeat; i += 3) {
  strips.push([slotFromPng(pngs[i].file), slotFromPng(pngs[i + 1].file), slotFromPng(pngs[i + 2].file)])
}
if (!strips.length) {
  console.error('抓图不够组成一轮三张')
  process.exit(1)
}

// 先看这一轮有没有真的跑起分类（闸门没过就一条前向都不会算）
const sample = recognizeSlots(model, strips[0], names)
const gates = sample.slots.map((s) => (s.gate ? 'bg' + s.gate.bg + '/ink' + s.gate.ink + '/rel' + s.gate.rel : 'no-gate'))
console.log('样例闸门: ' + gates.join(' | ') + '  → ' + sample.slots.map((s) => s.name || s.reason).join(' / '))
console.log('样例耗时(同步): ' + sample.ms.toFixed(1) + 'ms')

/**
 * 在一段代码跑动期间，量事件循环的最大停顿。
 *
 * 用 **setImmediate 心跳**而不是 monitorEventLoopDelay：后者靠定时器，Windows 定时器
 * 粒度约 15.6ms，会把 2ms 和 30ms 都抹平成"十几毫秒"。setImmediate 在 check 阶段，
 * 任何同步阻塞都会让回调之间的间隔**精确等于阻塞时长**。
 */
async function measure(label, fn) {
  let maxBlock = 0
  let last = process.hrtime.bigint()
  let running = true
  let heartbeat = 0
  const beat = () => {
    if (!running) return
    const now = process.hrtime.bigint()
    const gap = Number(now - last) / 1e6
    if (heartbeat > 0) maxBlock = Math.max(maxBlock, gap)
    heartbeat++
    last = now
    setImmediate(beat)
  }
  last = process.hrtime.bigint()
  setImmediate(beat)
  await new Promise((resolve) => setImmediate(resolve))
  const per = []
  for (const strip of strips) {
    const t = process.hrtime.bigint()
    await fn(strip)
    per.push(Number(process.hrtime.bigint() - t) / 1e6)
    // 每次识别之间让一拍：这样"最大停顿"量的是**单次识别内部的阻塞**，
    // 而不是把 N 次连续调用累加成一个大数字。
    await new Promise((resolve) => setImmediate(resolve))
  }
  await new Promise((resolve) => setImmediate(resolve))
  running = false
  per.sort((a, b) => a - b)
  return {
    label,
    runs: per.length,
    median: per[per.length >> 1],
    max: per[per.length - 1],
    blockMax: maxBlock
  }
}

// 结果必须完全一致 —— 分片只改"什么时候让出"，不该改任何识别结果
for (const strip of strips) {
  const a = JSON.stringify(recognizeSlots(model, strip, names).slots)
  const b = JSON.stringify((await recognizeSlotsAsync(model, strip, names)).slots)
  if (a !== b) {
    console.error('分片版与同步版结果不一致，停止探测')
    console.error('A: ' + a)
    console.error('B: ' + b)
    process.exit(1)
  }
}
console.log('分片版与同步版结果一致: OK')

const sync = await measure('同步（改动前）', (strip) => recognizeSlots(model, strip, names))
const async_ = await measure('分片（改动后）', (strip) => recognizeSlotsAsync(model, strip, names))

const pad = (s, n) => String(s).padEnd(n, ' ')
const num = (v, n) => v.toFixed(1).padStart(n)
console.log('')
console.log(pad('模式', 16) + pad('单次中位', 12) + pad('单次最慢', 12) + '事件循环最大停顿')
for (const r of [sync, async_]) {
  console.log(pad(r.label, 16) + num(r.median, 10) + 'ms' + num(r.max, 10) + 'ms' + num(r.blockMax, 12) + 'ms')
}
console.log('')
console.log('主进程最大停顿: 改动前 ' + sync.blockMax.toFixed(1) + 'ms → 改动后 ' + async_.blockMax.toFixed(1) + 'ms')
