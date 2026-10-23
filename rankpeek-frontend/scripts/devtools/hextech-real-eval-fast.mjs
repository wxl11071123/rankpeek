/**
 * 真实抓图评测：用**线上同一条 pipeline** 端到端打分（切分 + 分类 + 约束解码）。
 *
 * 为什么不能只测单字：线上是"切分 -> 逐字分类 -> 用官方名字表约束解码"，
 * 任何一环错了最终都读不出名字。只测单字会高估。
 *
 * 试卷 = %APPDATA%\RankPeek\captures 里用户实机抓的图，文件夹名就是标签
 * （标签已人眼抽查过 30 个海斗，全部对得上）。
 *
 * 还测"各种切分"：把标题带按不同方式错切（整体偏移 / 切窄 / 带进右边邻居），
 * 看识别还能不能扛住 —— 这正是线上最容易出错的地方。
 *
 * 用法：node scripts/devtools/hextech-real-eval.mjs [模型目录] [captures目录]
 */
import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'
import { loadModel } from '../../src/main/hextech/model.ts'
import { loadTemplateBank } from '../../src/main/hextech/templateMatch.ts'

const ROOT = process.cwd()
/** 位置参数要跳过 --dump <file> 这种带值的开关。 */
const positional = []
for (let i = 2; i < process.argv.length; i++) {
  if (process.argv[i] === '--dump' || process.argv[i] === '--folders' || process.argv[i] === '--sweep') {
    i++
    continue
  }
  positional.push(process.argv[i])
}
const modelDir = positional[0] || join(ROOT, 'public', 'hextech-model')
const capsDir = positional[1] || join(process.env.APPDATA || '.', 'RankPeek', 'captures')

const W = 250
const H = 65
/** 标题带贴进卡位的位置：让墨迹落在 23~41 行，relBand≈0.29（与真机实测一致）。 */
const BAND_TOP = 30

const model = loadModel(modelDir)
const TB = process.env.TPL_DIR || join(ROOT, 'public', 'hextech-templates')
const tbank = (() => {
  try {
    const mf = JSON.parse(readFileSync(join(TB, 'manifest.json'), 'utf-8'))
    return loadTemplateBank(new Uint8Array(readFileSync(join(TB, 'templates.bin'))), mf.names, mf.width, mf.height)
  } catch (e) { console.log('模板库加载失败:', String(e).slice(0, 80)); return null }
})()
console.log('模板库:', tbank ? tbank.names.length + ' 张' : '无（不启用路径 D）')
const names = JSON.parse(readFileSync(join(modelDir, 'names.json'), 'utf-8'))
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

const MODES = ['none']

/**
 * 把一张标题带按指定"切分错误"贴进 250x65 的卡位图。
 *
 *   shift  整条上下/左右偏 2 像素
 *   narrow 格子切窄了（右边被切掉 15%）
 *   wide   格子切宽了（右边多带 15% 的邻居区域）
 */
/** 找墨迹外接框（>60 算墨，与线上 inkBounds 同判据），用来定位标题文字。 */
function inkBox(img) {
  let x0 = img.width
  let x1 = -1
  let y0 = img.height
  let y1 = -1
  for (let y = 0; y < img.height; y++) {
    for (let x = 0; x < img.width; x++) {
      if (img.data[y * img.width + x] > 60) {
        if (x < x0) x0 = x
        if (x > x1) x1 = x
        if (y < y0) y0 = y
        if (y > y1) y1 = y
      }
    }
  }
  return x1 < 0 ? null : { x0, x1, y0, y1 }
}

function blankSlot(bg) {
  const data = new Uint8Array(W * H * 4)
  for (let i = 0; i < W * H; i++) {
    data[i * 4] = bg
    data[i * 4 + 1] = bg
    data[i * 4 + 2] = bg
    data[i * 4 + 3] = 255
  }
  return data
}

function blit(data, img, srcX0, srcX1, dstX, dstY) {
  for (let y = 0; y < img.height; y++) {
    for (let x = srcX0; x <= srcX1 && x < img.width; x++) {
      const ty = dstY + y
      const tx = dstX + (x - srcX0)
      if (ty < 0 || ty >= H || tx < 0 || tx >= W) continue
      const v = img.data[y * img.width + x]
      const i = (ty * W + tx) * 4
      data[i] = v
      data[i + 1] = v
      data[i + 2] = v
    }
  }
}

/**
 * 把一张标题带按指定"切分错误"贴进 250x65 的卡位图。
 *
 * 模拟的是**线上格子边界抠错了**（不是整体平移），这是实测最真实的失败模式：
 *   shift     整条偏 2 像素（抠框边界抖动）
 *   cut35     格子切窄了 35%（把最后一个字切掉）—— 现役模型在合成集上这类只有 5.79%
 *   neighbor  格子抠宽了：把**旁边那张牌的碎片**一起框进来
 *             （实测「轻拍背部 -> 哎哟，我的硬币！」就是这一类）
 */
function slotFrom(img, mode, neighborImg) {
  const bg = img.data[0]
  const data = blankSlot(bg)
  if (mode === 'neighbor' && neighborImg) {
    const a = inkBox(img)
    const b = inkBox(neighborImg)
    if (a && b) {
      // 当前这张牌的文字放在左边，邻居的文字贴在右边 —— 合成"一个格子里有两张牌的碎片"
      blit(data, img, a.x0, a.x1, 8, BAND_TOP + a.y0 - 3)
      blit(data, neighborImg, b.x0, b.x1, 150, BAND_TOP + b.y0 - 3)
      return { width: W, height: H, data }
    }
  }
  const dx = mode === 'shift' ? 2 : 0
  const dy = mode === 'shift' ? 2 : 0
  const limitX = mode === 'cut35' ? Math.round(img.width * 0.65) : img.width
  blit(data, img, 0, limitX - 1, dx, BAND_TOP + dy)
  return { width: W, height: H, data }
}

function collect() {
  const out = []
  for (const entry of readdirSync(capsDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue
    if (onlyFolders && !onlyFolders.has(entry.name)) continue
    const dir = join(capsDir, entry.name)
    for (const f of readdirSync(dir).sort()) {
      if (f.endsWith('.png')) out.push({ label: entry.name, file: join(dir, f) })
    }
  }
  return out
}

/** --dump <文件>：把每张图的判定结果写出来（用于两个模型对比 / 人工核对分歧）。 */
const dumpIndex = process.argv.indexOf('--dump')
const dumpPath = dumpIndex >= 0 ? process.argv[dumpIndex + 1] : null
/** --folders <split.json>：只评留出集里的海斗（考卷不参与训练）。 */
const foldersIndex = process.argv.indexOf('--folders')
const foldersPath = foldersIndex >= 0 ? process.argv[foldersIndex + 1] : null
const onlyFolders = foldersPath
  ? new Set(JSON.parse(readFileSync(foldersPath, 'utf-8')).holdout)
  : null

const samples = collect()
if (!samples.length) {
  console.error('抓图目录是空的: ' + capsDir)
  process.exit(1)
}
const images = samples.map((s) => ({ label: s.label, file: s.file, img: decodeGrayPng(s.file) }))

console.log('模型: ' + modelDir)
console.log('试卷: ' + images.length + ' 张真实抓图 / ' + new Set(samples.map((s) => s.label)).size + ' 个海斗\n')

const pad = (s, n) => String(s).padEnd(n, ' ')
console.log(pad('切分方式', 12) + pad('识别对', 9) + pad('闸门挡掉', 10) + pad('读错', 8) + '准确率')
const summary = {}
const failures = []
const records = []
const detail = []

for (const mode of MODES) {
  let ok = 0
  let gate = 0
  let wrong = 0
  for (let si = 0; si < images.length; si++) {
    const s = images[si]
    // neighbor 模式需要"旁边那张牌"：取下一张（标签不同的）当邻居
    let neighbor = images[(si + 1) % images.length]
    if (neighbor.label === s.label) neighbor = images[(si + 2) % images.length]
    const slot = slotFrom(s.img, mode, neighbor.img)
    const result = recognizeSlots(model, [slot, slot, slot], names, tbank)
    const slot0 = result.slots[0] || {}
    const got = slot0.name || null
    const reason = slot0.reason || 'unknown'
    // 候选与分数：ok 时 name 是接受的名字，low-score 时 bestGuess 是"本来会说的名字"
    detail.push({
      label: s.label,
      file: s.file,
      mode: mode,
      name: got,
      reason: reason,
      score: typeof slot0.score === 'number' ? slot0.score : null,
      second: typeof slot0.second === 'number' ? slot0.second : null,
      candidate: slot0.name || slot0.bestGuess || null,
    chars: slot0.chars ?? null
    })
    if (got === s.label) {
      ok++
    } else if (got === null && (reason === 'no-card' || reason === 'no-band' || reason === 'no-ink')) {
      gate++
    } else {
      wrong++
      if (mode === 'none' && failures.length < 15) {
        failures.push(s.label + ' -> ' + (got || '(' + reason + ')'))
      }
    }
    if (dumpPath) {
      records.push({ mode: mode, file: s.file, label: s.label, got: got, reason: reason })
    }
  }
  const total = images.length
  summary[mode] = { ok, gate, wrong, total }
  console.log(pad(mode, 12) + pad(ok, 9) + pad(gate, 10) + pad(wrong, 8) + ((ok / total) * 100).toFixed(2) + '%')
}

if (failures.length) {
  console.log('\n未错切时的失败样本（最多 15 条）:')
  for (const f of failures) console.log('  ' + f)
}

/*
 * 按**每个海斗多数投票**再算一次。
 *
 * 为什么需要：抓图是连拍（同一张牌 5 帧几乎一样），按张数算等于把同一个样本数了 5 遍，
 * 一张牌读错就会把准确率拉低 5 张的量。按海斗投票才是"这个强化认不认得出来"的真实水平。
 */
console.log('')
console.log(pad('切分方式', 12) + pad('海斗数', 9) + pad('认对', 8) + '按海斗准确率')
for (const mode of MODES) {
  const byLabel = new Map()
  for (const s of images) {
    const slot = slotFrom(s.img, mode, images[(images.indexOf(s) + 1) % images.length].img)
    const result = recognizeSlots(model, [slot, slot, slot], names, tbank)
    const got = result.slots[0] ? result.slots[0].name : null
    if (!byLabel.has(s.label)) byLabel.set(s.label, [])
    byLabel.get(s.label).push(got)
  }
  let augOk = 0
  for (const [label, guesses] of byLabel) {
    const tally = new Map()
    for (const g of guesses) tally.set(g, (tally.get(g) || 0) + 1)
    let best = null
    let bestN = -1
    for (const [g, n] of tally) {
      if (n > bestN) {
        best = g
        bestN = n
      }
    }
    if (best === label) augOk++
  }
  console.log(pad(mode, 12) + pad(byLabel.size, 9) + pad(augOk, 8) + ((augOk / byLabel.size) * 100).toFixed(1) + '%')
}
/*
 * 阈值扫描：线上的接受判据是 score >= NAME_SCORE 或 (score >= LOOSE_SCORE 且领先第二名 >= MARGIN)。
 * 这套阈值是照着**现役模型**的分数分布调的 —— 换模型必须重新标定，否则正确答案会被 low-score 挡掉。
 * 这里用记录下来的 (候选, score, second) 离线重算各种阈值下的准确率。
 */
if (process.argv.includes('--sweep')) {
  const rows = detail.filter((d) => d.mode === 'none' && d.candidate && d.score !== null)
  const decide = (d, t1, t2, m) => {
    const margin = d.second === null ? 99 : d.score - d.second
    return d.score >= t1 || (d.score >= t2 && margin >= m)
  }
  const acc = (t1, t2, m) => rows.filter((d) => decide(d, t1, t2, m) && d.candidate === d.label).length / images.length
  console.log('')
  console.log('可判定的样本 ' + rows.length + ' / ' + images.length + '（其余是闸门挡掉的）')
  const scores = rows.map((d) => d.score).sort((a, b) => a - b)
  const q = (p) => scores[Math.min(scores.length - 1, Math.floor(scores.length * p))]
  console.log('候选分数分布: 最小 ' + scores[0].toFixed(2) + ' / 25% ' + q(0.25).toFixed(2) + ' / 中位 ' + q(0.5).toFixed(2) + ' / 75% ' + q(0.75).toFixed(2) + ' / 最大 ' + scores[scores.length - 1].toFixed(2))
  const grid = []
  for (const t1 of [-3, -4, -5, -6, -8, -10, -12, -15]) {
    for (const t2 of [-13, -20, -30, -50, -80]) {
      for (const m of [1, 0.5, 0.2]) {
        grid.push({ t1, t2, m, a: acc(t1, t2, m) })
      }
    }
  }
  grid.sort((x, y) => y.a - x.a)
  console.log('现役阈值 (t1=-3, t2=-13, m=1) 准确率: ' + (acc(-3, -13, 1) * 100).toFixed(2) + '%')
  console.log('扫描最优（前 5）:')
  for (const g of grid.slice(0, 5)) {
    console.log('  t1=' + g.t1 + ' t2=' + g.t2 + ' m=' + g.m + ' -> ' + (g.a * 100).toFixed(2) + '%')
  }
}

if (dumpPath) {
  writeFileSync(dumpPath, JSON.stringify({ model: modelDir, records, detail }, null, 1))
  console.log('明细已写入 ' + dumpPath)
}
console.log('\nJSON ' + JSON.stringify({ model: modelDir, samples: images.length, summary }))