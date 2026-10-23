import { readFileSync, readdirSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { loadTemplateBank, matchStrip } from '../../src/main/hextech/templateMatch.ts'
import { bandView } from '../../src/main/hextech/pipeline.ts'

const ROOT = process.cwd()
const TPL = join(ROOT, 'public', 'hextech-templates')
const manifest = JSON.parse(readFileSync(join(TPL, 'manifest.json'), 'utf-8'))
const bank = loadTemplateBank(new Uint8Array(readFileSync(join(TPL, 'templates.bin'))), manifest.names, manifest.width, manifest.height)

function decode(file) {
  const buf = readFileSync(file); let pos = 8, w = 0, h = 0; const idat = []
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos); const type = buf.toString('ascii', pos + 4, pos + 8)
    const data = buf.subarray(pos + 8, pos + 8 + len)
    if (type === 'IHDR') { w = data.readUInt32BE(0); h = data.readUInt32BE(4) }
    else if (type === 'IDAT') idat.push(data); else if (type === 'IEND') break
    pos += 12 + len
  }
  const raw = inflateSync(Buffer.concat(idat)); const stride = w + 1
  const out = new Uint8Array(w * h); const prev = new Uint8Array(w)
  for (let y = 0; y < h; y++) {
    const filter = raw[y * stride]
    const line = new Uint8Array(raw.subarray(y * stride + 1, y * stride + 1 + w))
    for (let x = 0; x < w; x++) {
      const a = x > 0 ? line[x-1] : 0, b = prev[x], c = x > 0 ? prev[x-1] : 0
      let v = line[x]
      if (filter === 1) v += a; else if (filter === 2) v += b
      else if (filter === 3) v += (a+b) >> 1
      else if (filter === 4) { const pa=Math.abs(b-c),pb=Math.abs(a-c),pc=Math.abs(a+b-2*c); v += pa<=pb&&pa<=pc?a:pb<=pc?b:c }
      line[x] = v & 0xff
    }
    prev.set(line); out.set(line.subarray(0, w), y * w)
  }
  return { data: out, width: w, height: h }
}

const caps = join(process.env.APPDATA, 'RankPeek', 'captures-labeled')
const targets = []
for (const lab of readdirSync(caps)) {
  const dir = join(caps, lab)
  try { if (!statSync(dir).isDirectory()) continue } catch { continue }
  for (const f of readdirSync(dir)) {
    if (!f.endsWith('.png')) continue
    const img = decode(join(dir, f))
    if (img.height < 40) continue
    targets.push({ lab, img })
    if (targets.length >= 6) break
  }
  if (targets.length >= 6) break
}

console.log('用 ' + targets.length + ' 张高卡位图对比：')
console.log('  文件名                       尺寸        直接喂  裁带后')
for (const t of targets) {
  const raw = matchStrip(t.img, bank)
  const bv = bandView(t.img.data, t.img.width, t.img.height)
  const cut = matchStrip({ data: bv.data, width: bv.width, height: bv.height }, bank)
  const fmt = (h) => h ? (h.name + ' 差' + h.margin.toFixed(3)) : '无'
  console.log('  ' + (t.lab + ' ' + t.img.width + 'x' + t.img.height).padEnd(30) + fmt(raw).padEnd(22) + fmt(cut))
}
