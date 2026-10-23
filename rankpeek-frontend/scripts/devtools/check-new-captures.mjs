import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { loadTemplateBank, matchStrip } from '../../src/main/hextech/templateMatch.ts'

const ROOT = process.cwd()
const TPL = join(ROOT, 'public', 'hextech-templates')
const caps = join(process.env.APPDATA, 'RankPeek', 'captures')
const manifest = JSON.parse(readFileSync(join(TPL, 'manifest.json'), 'utf-8'))
const bin = new Uint8Array(readFileSync(join(TPL, 'templates.bin')))
const bank = loadTemplateBank(bin, manifest.names, manifest.width, manifest.height)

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

const cutoff = Date.now() - 6 * 3600 * 1000   // 最近 6 小时
const vocab = new Set(manifest.names)
let total = 0, correct = 0
const margins = []
const sizes = new Map()
const wrongs = []
for (const lab of readdirSync(caps)) {
  let dir
  try { dir = join(caps, lab); if (!statSync(dir).isDirectory() || lab.startsWith('_')) continue } catch { continue }
  for (const f of readdirSync(dir)) {
    if (!f.endsWith('.png')) continue
    const p = join(dir, f)
    let st
    try { st = statSync(p) } catch { continue }
    if (st.mtimeMs < cutoff) continue
    const img = decodeGrayPng(p)
    const key = img.width + 'x' + img.height
    sizes.set(key, (sizes.get(key) || 0) + 1)
    total++
    if (!vocab.has(lab)) continue
    const hit = matchStrip(img, bank)
    if (!hit) continue
    margins.push(hit.margin)
    if (hit.name === lab) correct++
    else if (wrongs.length < 8) wrongs.push(lab + ' -> ' + hit.name + ' 差' + hit.margin.toFixed(3))
  }
}
console.log('最近 6 小时新抓取:', total, '张')
console.log('尺寸分布:')
for (const [k, v] of [...sizes.entries()].sort((a,b)=>b[1]-a[1]).slice(0,6)) console.log('  ' + k + '  ' + v + ' 张')
const m = margins.slice().sort((a,b)=>a-b)
const med = m.length ? m[Math.floor(m.length/2)] : 0
console.log('\n可匹配帧:', margins.length, ' Top1 正确:', correct, '(' + (margins.length ? (100*correct/margins.length).toFixed(1) : 0) + '%)')
console.log('margin 中位 ' + med.toFixed(3) + '  最大 ' + (m.length?m[m.length-1].toFixed(3):0) + '  ≥0.05 占比 ' + (m.length ? (100*m.filter(x=>x>=0.05).length/m.length).toFixed(1) : 0) + '%')
console.log('\n错例:')
for (const w of wrongs) console.log('  ' + w)
