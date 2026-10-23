
import { readFileSync } from 'node:fs'
import { inflateSync } from 'node:zlib'
import { slotFeatures } from '../../src/main/hextech/pipeline.ts'
const W = 250, H = 65, BAND_TOP = 30
function decodeGrayPng(file) {
  const buf = readFileSync(file); let pos = 8, w = 0, h = 0; const idat = []
  while (pos < buf.length) {
    const len = buf.readUInt32BE(pos); const type = buf.toString('ascii', pos + 4, pos + 8)
    const data = buf.subarray(pos + 8, pos + 8 + len)
    if (type === 'IHDR') { w = data.readUInt32BE(0); h = data.readUInt32BE(4) }
    else if (type === 'IDAT') idat.push(data)
    else if (type === 'IEND') break
    pos += 12 + len
  }
  const raw = inflateSync(Buffer.concat(idat)); const stride = w + 1
  const out = new Uint8Array(w * h); let prev = new Uint8Array(w)
  for (let y = 0; y < h; y++) {
    const filter = raw[y * stride]; const line = raw.subarray(y * stride + 1, y * stride + 1 + w); const cur = new Uint8Array(w)
    for (let x = 0; x < w; x++) {
      const a = x > 0 ? cur[x-1] : 0, b = prev[x], c = x > 0 ? prev[x-1] : 0; let v = line[x]
      if (filter === 1) v += a; else if (filter === 2) v += b
      else if (filter === 3) v += (a+b)>>1
      else if (filter === 4) { const p=a+b-c, pa=Math.abs(p-a), pb=Math.abs(p-b), pc=Math.abs(p-c); v += pa<=pb&&pa<=pc?a:pb<=pc?b:c }
      cur[x] = v & 0xff
    }
    out.set(cur, y*w); prev = cur
  }
  return { width: w, height: h, data: out }
}
function slot(img) {
  const bg = img.data[0]
  const data = new Uint8Array(W*H*4)
  for (let i=0;i<W*H;i++){data[i*4]=bg;data[i*4+1]=bg;data[i*4+2]=bg;data[i*4+3]=255}
  for (let y=0;y<img.height;y++) for (let x=0;x<img.width;x++) {
    const ty = BAND_TOP+y, tx = x
    if (ty<0||ty>=H||tx<0||tx>=W) continue
    const v = img.data[y*img.width+x]; const i=(ty*W+tx)*4
    data[i]=v;data[i+1]=v;data[i+2]=v
  }
  return { width: W, height: H, data }
}
const B = 'C:/Users/WXL1107/AppData/Roaming/RankPeek/captures-labeled/'
const cases = [
  ['更万用的瞄准镜', '更万用的瞄准镜/更万用的瞄准镜__2026-10-18T10-35-06-278Z.png'],
  ['炼狱龙魂', '炼狱龙魂/炼狱龙魂__2026-10-18T11-45-06-278Z.png'],
  ['物理转魔法', '物理转魔法/物理转魔法__2026-10-18T10-15-15-671Z.png'],
]
// 用 dump 里的真实路径更稳
const dump = JSON.parse(readFileSync('D:/rankpeek rebuild/output/labeled-clean2.json','utf-8'))
const targets = ['更万用的瞄准镜','炼狱龙魂','物理转魔法','注魔','逃跑计划']
for (const t of targets) {
  const rec = dump.detail.find(d => d.mode === 'none' && d.label === t && !d.name)
  if (!rec) { console.log(t, '(找不到记录)'); continue }
  const img = decodeGrayPng(rec.file)
  const s = slot(img)
  const gray = new Uint8Array(s.width * s.height)
  for (let i = 0; i < gray.length; i++) gray[i] = s.data[i * 4]
  const f = slotFeatures(gray, s.width, s.height)
  console.log(t.padEnd(10), '原图', img.width+'x'+img.height,
    '| bg=', f.bgMean.toFixed(1), 'ink=', (f.inkRatio*100).toFixed(2)+'%',
    'relBand=', f.relBand.toFixed(3), 'gate=', f.gate)
}
console.log('\n闸门: bg<70, ink 0.5%~25%, relBand 0.20~0.40')
