import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { loadTemplateBank, matchStrip, CachedTemplateMatcher } from '../../src/main/hextech/templateMatch.ts'

const ROOT = process.cwd()
const TPL = join(ROOT, 'public', 'hextech-templates')
const caps = join(process.env.APPDATA, 'RankPeek', 'captures-labeled')
const manifest = JSON.parse(readFileSync(join(TPL, 'manifest.json'), 'utf-8'))
const bin = new Uint8Array(readFileSync(join(TPL, 'templates.bin')))

const t0 = Date.now()
const bank = loadTemplateBank(bin, manifest.names, manifest.width, manifest.height)
console.log('加载模板库耗时 %d ms', Date.now() - t0)
const floats = bank.vectors.length * bank.ch * bank.cw
console.log('模板库内存 ≈ %.1f MB（%d 条 × %d 维 × 4 字节）', (floats * 4) / 1048576, bank.vectors.length, bank.ch * bank.cw)
console.log('磁盘模板文件 %.2f MB', bin.length / 1048576)

function decodeGrayPng(file) {
  const buf = readFileSync(file)
  let pos = 8, w = 0, h = 0
  const idat = []
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos)
    const type = buf.toString('ascii', pos + 4, pos + 8)
    const data = buf.subarray(pos + 8, pos + 8 + len)
    if (type === 'IHDR') { w = data.readUInt32BE(0); h = data.readUInt32BE(4) }
    else if (type === 'IDAT') idat.push(data)
    else if (type === 'IEND') break
    pos += 12 + len
  }
  const raw = inflateSync(Buffer.concat(idat))
  const stride = w + 1
  const out = new Uint8Array(w * h)
  const prev = new Uint8Array(w)
  for (let y = 0; y < h; y++) {
    const filter = raw[y * stride]
    const line = new Uint8Array(raw.subarray(y * stride + 1, y * stride + 1 + w))
    for (let x = 0; x < w; x++) {
      const a = x > 0 ? line[x - 1] : 0, b = prev[x], c = x > 0 ? prev[x - 1] : 0
      let v = line[x]
      if (filter === 1) v += a; else if (filter === 2) v += b
      else if (filter === 3) v += (a + b) >> 1
      else if (filter === 4) { const pa = Math.abs(b - c), pb = Math.abs(a - c), pc = Math.abs(a + b - 2 * c); v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c }
      line[x] = v & 0xff
    }
    prev.set(line)
    out.set(line.subarray(0, w), y * w)
  }
  return { data: out, width: w, height: h }
}

const imgs = []
for (const lab of readdirSync(caps)) {
  let files = []
  try { files = readdirSync(join(caps, lab)).filter((f) => f.endsWith('.png')) } catch { continue }
  for (const f of files) imgs.push(decodeGrayPng(join(caps, lab, f)))
  if (imgs.length > 400) break
}

// 冷匹配计时
const times = []
for (const im of imgs) {
  const t = process.hrtime.bigint()
  matchStrip(im, bank)
  times.push(Number(process.hrtime.bigint() - t) / 1e6)
}
times.sort((a, b) => a - b)
const q = (p) => times[Math.floor(times.length * p)]
console.log('\n冷匹配 %d 帧（每帧都要完整算一遍）:', times.length)
console.log('  中位 %.2f ms   p90 %.2f ms   最快 %.2f   最慢 %.2f',
  q(0.5), q(0.9), times[0], times[times.length - 1])

// 静帧复用
const m = new CachedTemplateMatcher(bank)
const sample = imgs[0]
m.match(sample)
const cached = []
for (let i = 0; i < 200; i++) {
  const t = process.hrtime.bigint()
  m.match({ data: new Uint8Array(sample.data), width: sample.width, height: sample.height })
  cached.push(Number(process.hrtime.bigint() - t) / 1e6)
}
cached.sort((a, b) => a - b)
console.log('静帧复用（面板不动，直接返回上次结果）中位 %.3f ms', cached[100])

console.log('\n换算到每秒的开销:')
console.log('  1 Hz 刷新: %.1f%% 单核', (q(0.5) / 1000) * 100)
console.log('  4 Hz 刷新: %.1f%% 单核', (q(0.5) / 1000) * 400)
console.log('  静帧（复用）: %.2f%% 单核', (cached[100] / 1000) * 400)
