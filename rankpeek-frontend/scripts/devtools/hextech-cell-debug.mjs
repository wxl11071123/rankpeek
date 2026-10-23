// 逐格诊断：把切出来的每一格单独送进模型，看它认成什么
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel, forwardLogProb } from '../../src/main/hextech/model.ts'
const MODEL = join(process.cwd(), 'public', 'hextech-model')
const m = loadModel(MODEL)
const D = 'D:/rankpeek-research/closed-source/2026-10-13/dsh-followup/exp/synth-cards'
const meta = JSON.parse(readFileSync(join(D, 'frames.json'), 'utf-8'))
const target = process.argv[2] || '哎哟，我的硬币！'
const c = meta.cases.find((x) => x.label === target)
if (!c) { console.log('没找到用例'); process.exit(1) }
const W = 978, H = 64
const strip = new Uint8Array(readFileSync(join(D, 'frames', c.file)))
// 只取第 0 槽
const [x0, x1] = meta.regions[0]
const rw = x1 - x0
const g = new Uint8Array(rw * H)
for (let y = 0; y < H; y++) for (let x = 0; x < rw; x++) g[y * rw + x] = strip[(y * W + x0 + x) * 4]
const THRESH = 160, INK = 60
// 行带
const rows = new Int32Array(H)
for (let y = 0; y < H; y++) { let n = 0; for (let x = 0; x < rw; x++) if (g[y * rw + x] > THRESH) n++; rows[y] = n }
let by0 = -1, by1 = -1, bestInk = -1, s = -1
for (let y = 0; y <= H; y++) {
  const v = y < H ? rows[y] : 0
  if (v > 0 && s < 0) s = y
  else if (v === 0 && s >= 0) { let ink = 0; for (let k = s; k < y; k++) ink += rows[k]; if (ink > bestInk) { bestInk = ink; by0 = s; by1 = y - 1 } s = -1 }
}
console.log('目标: ' + target + '  (长度 ' + target.length + ')')
console.log('行带 y=' + by0 + '..' + by1 + '  高=' + (by1 - by0 + 1))
// 列空隙分组
const groups = []
let st = -1
for (let x = 0; x < rw; x++) {
  let any = false
  for (let y = by0; y <= by1; y++) if (g[y * rw + x] > THRESH) { any = true; break }
  if (any) { if (st < 0) st = x } else if (st >= 0) { groups.push([st, x - 1]); st = -1 }
}
if (st >= 0) groups.push([st, rw - 1])
console.log('列空隙切出 ' + groups.length + ' 块: ' + JSON.stringify(groups.map(([a,b]) => [a, b-a+1])))
const S = 24
function norm(cell) {
  const out = new Float32Array(576)
  const sw = cell[1] - cell[0] + 1, sh = cell[3] - cell[2] + 1
  for (let dy = 0; dy < 20; dy++) {
    const sy0 = cell[2] + Math.floor(dy * sh / 20), sy1 = Math.max(sy0 + 1, cell[2] + Math.floor((dy + 1) * sh / 20))
    for (let dx = 0; dx < 20; dx++) {
      const sx0 = cell[0] + Math.floor(dx * sw / 20), sx1 = Math.max(sx0 + 1, cell[0] + Math.floor((dx + 1) * sw / 20))
      let acc = 0, n = 0
      for (let y = sy0; y < sy1; y++) for (let x = sx0; x < sx1; x++) { acc += g[y * rw + x]; n++ }
      out[(dy + 2) * S + (dx + 2)] = acc / Math.max(1, n) / 255
    }
  }
  return out
}
console.log('\n逐格识别（top3）:')
groups.forEach(([a, b], i) => {
  let bx0 = 1e9, bx1 = -1, byy0 = 1e9, byy1 = -1
  for (let y = by0; y <= by1; y++) for (let x = a; x <= b; x++) if (g[y * rw + x] > INK) { if (x < bx0) bx0 = x; if (x > bx1) bx1 = x; if (y < byy0) byy0 = y; if (y > byy1) byy1 = y }
  const lp = forwardLogProb(m, norm([bx0, bx1, byy0, byy1]))
  const arr = [...lp].map((v, k) => [k, v]).sort((p, q) => q[1] - p[1]).slice(0, 3)
  const expect = target[i] ?? '?'
  console.log('  第' + (i + 1) + '格 期望=' + expect + '  认出=' + arr.map(([k, v]) => m.chars[k] + '(' + v.toFixed(1) + ')').join(' '))
})
