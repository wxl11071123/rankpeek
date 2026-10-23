
import { readFileSync } from 'node:fs'
import { inflateSync } from 'node:zlib'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'
import { loadModel } from '../../src/main/hextech/model.ts'

const modelDir = 'public/hextech-model'
const model = loadModel(modelDir)
const names = JSON.parse(readFileSync(modelDir + '/names.json', 'utf-8')).map(x => typeof x === 'string' ? x : x && x.name).filter(Boolean)
const W = 250, H = 65, BAND_TOP = 30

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
  let prev = new Uint8Array(w)
  for (let y = 0; y < h; y++) {
    const filter = raw[y * stride]
    const line = raw.subarray(y * stride + 1, y * stride + 1 + w)
    const cur = new Uint8Array(w)
    for (let x = 0; x < w; x++) {
      const a = x > 0 ? cur[x - 1] : 0, b = prev[x], c = x > 0 ? prev[x - 1] : 0
      let v = line[x]
      if (filter === 1) v += a
      else if (filter === 2) v += b
      else if (filter === 3) v += (a + b) >> 1
      else if (filter === 4) { const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c); v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c }
      cur[x] = v & 0xff
    }
    out.set(cur, y * w); prev = cur
  }
  return { width: w, height: h, data: out }
}
function inkBox(img) {
  let x0 = img.width, x1 = -1, y0 = img.height, y1 = -1
  for (let y = 0; y < img.height; y++) for (let x = 0; x < img.width; x++) {
    if (img.data[y * img.width + x] > 60) { if (x < x0) x0 = x; if (x > x1) x1 = x; if (y < y0) y0 = y; if (y > y1) y1 = y }
  }
  return x1 < 0 ? null : { x0, x1, y0, y1 }
}
function buildSlot(file) {
  const img = decodeGrayPng(file)
  const bg = img.data[0]
  const data = new Uint8Array(W * H * 4)
  for (let i = 0; i < W * H; i++) { data[i*4]=bg; data[i*4+1]=bg; data[i*4+2]=bg; data[i*4+3]=255 }
  const b = inkBox(img)
  if (!b) return null
  for (let y = 0; y < img.height; y++) for (let x = b.x0; x <= b.x1 && x < img.width; x++) {
    const ty = BAND_TOP + y - b.y0, tx = 8 + (x - b.x0)
    if (ty < 0 || ty >= H || tx < 0 || tx >= W) continue
    const v = img.data[y * img.width + x]; const i = (ty * W + tx) * 4
    data[i]=v; data[i+1]=v; data[i+2]=v
  }
  return { width: W, height: H, data }
}
const cases = [
  ['牙仙子', 'C:/Users/WXL1107/AppData/Roaming/RankPeek/captures-labeled/牙仙子/牙仙子__2026-10-18T11-45-06-278Z.png'],
  ['魔法转物理', 'C:/Users/WXL1107/AppData/Roaming/RankPeek/captures-labeled/魔法转物理/魔法转物理__2026-10-18T10-15-15-671Z.png'],
  ['双生火焰', 'C:/Users/WXL1107/AppData/Roaming/RankPeek/captures-labeled/双生火焰/双生火焰__2026-10-18T10-10-21-670Z.png'],
  ['弹球', 'C:/Users/WXL1107/AppData/Roaming/RankPeek/captures-labeled/弹球/下雪天__2026-10-18T09-58-21-028Z.png'],
]
for (const [label, file] of cases) {
  const slot = buildSlot(file)
  if (!slot) { console.log(label, ': 无墨迹'); continue }
  const res = recognizeSlots(model, [slot, slot, slot], names)
  const s = res.slots[0]
  console.log(label.padEnd(8), '识别=', String(s.name), '| 最佳猜测=', String(s.bestGuess), '| 理由=', s.reason, '| 切出格数=', s.chars, '| 分=', (s.score??0).toFixed(2))
}
