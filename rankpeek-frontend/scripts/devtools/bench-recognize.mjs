import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { inflateSync } from 'node:zlib'
import { loadTemplateBank, matchStrip, stripVector } from '../../src/main/hextech/templateMatch.ts'
import { bandView } from '../../src/main/hextech/pipeline.ts'

const ROOT = process.cwd()
const TPL = join(ROOT, 'public', 'hextech-templates')
const manifest = JSON.parse(readFileSync(join(TPL, 'manifest.json'), 'utf-8'))
const bank = loadTemplateBank(new Uint8Array(readFileSync(join(TPL, 'templates.bin'))), manifest.names, manifest.width, manifest.height)

function decode(file) {
  const buf = readFileSync(file); let pos = 8, w = 0, h = 0; const idat = []
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos); const type = buf.toString('ascii', pos+4, pos+8)
    const data = buf.subarray(pos+8, pos+8+len)
    if (type === 'IHDR') { w = data.readUInt32BE(0); h = data.readUInt32BE(4) }
    else if (type === 'IDAT') idat.push(data); else if (type === 'IEND') break
    pos += 12 + len
  }
  const raw = inflateSync(Buffer.concat(idat)); const stride = w+1
  const out = new Uint8Array(w*h); const prev = new Uint8Array(w)
  for (let y = 0; y < h; y++) {
    const filter = raw[y*stride]
    const line = new Uint8Array(raw.subarray(y*stride+1, y*stride+1+w))
    for (let x = 0; x < w; x++) {
      const a = x>0?line[x-1]:0, b = prev[x], c = x>0?prev[x-1]:0
      let v = line[x]
      if (filter===1) v+=a; else if (filter===2) v+=b
      else if (filter===3) v+=(a+b)>>1
      else if (filter===4){const pa=Math.abs(b-c),pb=Math.abs(a-c),pc=Math.abs(a+b-2*c);v+=pa<=pb&&pa<=pc?a:pb<=pc?b:c}
      line[x]=v&0xff
    }
    prev.set(line); out.set(line.subarray(0,w), y*w)
  }
  return { data: out, width: w, height: h }
}

const caps = join(process.env.APPDATA, 'RankPeek', 'captures-labeled')
let band = null
for (const lab of readdirSync(caps)) {
  const dir = join(caps, lab)
  try { for (const f of readdirSync(dir)) { if (!f.endsWith('.png')) continue; const im = decode(join(dir,f)); if (im.height===25 && im.width===250) { band = im; break } } } catch { continue }
  if (band) break
}
// 把 25 高文字带放进 250x65 的卡位里（上下是亮边框）
const W=250,H=65
const slot = new Uint8Array(W*H)
for (let y=0;y<H;y++) for (let x=0;x<W;x++) {
  slot[y*W+x] = (y<=2||y>=H-3) ? 210 : (y>=25 && y<50 ? band.data[(y-25)*W+x] : 6)
}
const slotImg = { data: slot, width: W, height: H }

function bench(label, fn, n=30) {
  for (let i=0;i<5;i++) fn()
  const t0 = process.hrtime.bigint()
  for (let i=0;i<n;i++) fn()
  const ms = Number(process.hrtime.bigint()-t0)/1e6/n
  console.log('  ' + label.padEnd(28) + ms.toFixed(2) + ' ms')
  return ms
}

console.log('单卡位耗时（250x65 实时卡位）:')
const tBand = bench('bandView（裁标题带）', () => bandView(slotImg.data, W, H))
const bv = bandView(slotImg.data, W, H)
const tMatch = bench('matchStrip（9 档 × 211 模板）', () => matchStrip({ data: bv.data, width: bv.width, height: bv.height }, bank))
console.log('')
console.log('估算三张卡一轮: 3 × ' + (tMatch).toFixed(2) + ' ≈ ' + (3*tMatch).toFixed(1) + ' ms  + 抓屏约 6 ms ≈ ' + (3*tMatch+6).toFixed(0) + ' ms')
console.log('对比：分类器路径 一轮约 30~45 ms（代码注释实测）')
