/**
 * 模板匹配通道的离线评测：用已标注的真实抓图跑一遍，输出按帧与按强化的准确率。
 *
 * 用法：node --experimental-strip-types scripts/devtools/hextech-template-eval.mjs [抓图目录]
 */
import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { loadTemplateBank, matchStrip } from '../../src/main/hextech/templateMatch.ts'

const ROOT = process.cwd()
const TPL_DIR = join(ROOT, 'public', 'hextech-templates')
const capsDir = process.argv[2] || join(process.env.APPDATA || '', 'RankPeek', 'captures-labeled')

const manifest = JSON.parse(readFileSync(join(TPL_DIR, 'manifest.json'), 'utf-8'))
const bin = new Uint8Array(readFileSync(join(TPL_DIR, 'templates.bin')))
const bank = loadTemplateBank(bin, manifest.names, manifest.width, manifest.height)
console.log('模板 %s 张 -> %d 条向量（丢了 %d 条空模板）'
  .replace('%s', String(manifest.names.length))
  .replace('%d', String(bank.names.length))
  .replace('%d', String(manifest.names.length - bank.names.length)))

/** 8 位灰度、无隔行 PNG 解码（与 hextech-real-eval.mjs 同口径）。 */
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
      const a = x > 0 ? line[x - 1] : 0
      const b = prev[x]
      const c = x > 0 ? prev[x - 1] : 0
      let v = line[x]
      if (filter === 1) v += a
      else if (filter === 2) v += b
      else if (filter === 3) v += (a + b) >> 1
      else if (filter === 4) {
        const pa = Math.abs(b - c), pb = Math.abs(a - c), pc = Math.abs(a + b - 2 * c)
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c
      }
      line[x] = v & 0xff
    }
    prev.set(line)
    out.set(line.subarray(0, w), y * w)
  }
  return { data: out, width: w, height: h }
}

const vocab = new Set(manifest.names)
const folders = readdirSync(capsDir).filter((d) => {
  try { return statSync(join(capsDir, d)).isDirectory() && vocab.has(d) } catch { return false }
})

const perLabel = new Map()
const t0 = Date.now()
let frames = 0
for (const lab of folders) {
  const rows = []
  for (const f of readdirSync(join(capsDir, lab)).sort()) {
    if (!f.endsWith('.png')) continue
    const img = decodeGrayPng(join(capsDir, lab, f))
    const hit = matchStrip(img, bank)
    frames++
    rows.push(hit ? { name: hit.name, margin: hit.margin } : { name: null, margin: 0 })
  }
  perLabel.set(lab, rows)
}
const secs = (Date.now() - t0) / 1000
console.log('评测 %d 帧 / %d 个名字，耗时 %.1fs（%.1f ms/帧）'
  .replace('%d', String(frames)).replace('%d', String(folders.length))
  .replace('%.1f', secs.toFixed(1)).replace('%.1f', ((secs * 1000) / frames).toFixed(1)))

function pct(a, b) { return b ? ((100 * a) / b).toFixed(2) + '%' : '-' }

const all = [...perLabel.entries()].flatMap(([lab, rows]) => rows.map((r) => ({ lab, ...r })))
const okAll = all.filter((r) => r.name === r.lab).length
console.log('\n按帧 Top1: %s (%d/%d)'.replace('%s', pct(okAll, all.length)).replace('%d', String(okAll)).replace('%d', String(all.length)))

for (const thr of [0.02, 0.05, 0.1, 0.15, 0.2]) {
  const kept = all.filter((r) => r.name && r.margin >= thr)
  const ok = kept.filter((r) => r.name === r.lab).length
  let vok = 0, vn = 0
  for (const [, rows] of perLabel) {
    const k = rows.filter((r) => r.name && r.margin >= thr)
    if (!k.length) continue
    vn++
    const cnt = new Map()
    for (const r of k) cnt.set(r.name, (cnt.get(r.name) || 0) + 1)
    const top = [...cnt.entries()].sort((a, b) => b[1] - a[1])[0][0]
    if (top === [...perLabel.entries()].find(([, rr]) => rr === rows)[0]) vok++
  }
  console.log('  差>%.2f  按帧 %s（覆盖 %s）  按强化投票 %s (%d/%d)'
    .replace('%.2f', thr.toFixed(2)).replace('%s', pct(ok, kept.length))
    .replace('%s', pct(kept.length, all.length)).replace('%s', pct(vok, vn))
    .replace('%d', String(vok)).replace('%d', String(vn)))
}

let vok = 0, vn = 0
for (const [lab, rows] of perLabel) {
  const k = rows.filter((r) => r.name)
  if (!k.length) continue
  vn++
  const cnt = new Map()
  for (const r of k) cnt.set(r.name, (cnt.get(r.name) || 0) + 1)
  const top = [...cnt.entries()].sort((a, b) => b[1] - a[1])[0][0]
  if (top === lab) vok++
}
console.log('  不限阈值  按强化投票 %s (%d/%d)'
  .replace('%s', pct(vok, vn)).replace('%d', String(vok)).replace('%d', String(vn)))
