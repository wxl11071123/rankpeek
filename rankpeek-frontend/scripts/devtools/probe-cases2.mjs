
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
      const a = x > 0 ? cur[x - 1] : 0, b = prev[x], c = x > 0 ? prev[x - 1] : 0; let v = line[x]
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
function buildSlot(file) {
  const img = decodeGrayPng(file)
  const bg = img.data[0]
  const data = new Uint8Array(W * H * 4)
  for (let i = 0; i < W * H; i++) { data[i*4]=bg; data[i*4+1]=bg; data[i*4+2]=bg; data[i*4+3]=255 }
  // 与 harness 完全一致：整张贴在 y=BAND_TOP
  for (let y = 0; y < img.height; y++) for (let x = 0; x < img.width; x++) {
    const ty = BAND_TOP + y, tx = x
    if (ty < 0 || ty >= H || tx < 0 || tx >= W) continue
    const v = img.data[y * img.width + x]; const i = (ty * W + tx) * 4
    data[i]=v; data[i+1]=v; data[i+2]=v
  }
  return { width: W, height: H, data }
}
const B = 'C:/Users/WXL1107/AppData/Roaming/RankPeek/captures-labeled/'
const cases = [
  ['牙仙子(3字)', B + '牙仙子/牙仙子__2026-10-18T11-45-06-278Z.png'],
  ['魔法转物理(5字)', B + '魔法转物理/魔法转物理__2026-10-18T10-15-15-671Z.png'],
  ['双生火焰(4字)', B + '双生火焰/双生火焰__2026-10-18T10-10-21-670Z.png'],
  ['弹球(2字)', B + '弹球/下雪天__2026-10-18T09-58-21-028Z.png'],
  ['捐赠(2字)', B + '捐赠/吞噬灵魂__2026-10-18T09-58-21-028Z.png'],
  ['练腿日(3字)', B + '练腿日/练腿日__2026-10-18T11-45-06-278Z.png'],
]
for (const [label, file] of cases) {
  try {
    const slot = buildSlot(file)
    const res = recognizeSlots(model, [slot, slot, slot], names)
    const s = res.slots[0]
    console.log(label.padEnd(14), '识别=', String(s.name).padEnd(10), '猜测=', String(s.bestGuess).padEnd(14), '格数=', String(s.chars).padEnd(5), '分=', (s.score ?? 0).toFixed(2), 'reason=', s.reason)
  } catch (e) { console.log(label, 'ERR', String(e).slice(0,80)) }
}
