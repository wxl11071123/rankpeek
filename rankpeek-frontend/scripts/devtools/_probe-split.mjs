import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { stripSignature, recognizeSlots } from '../../src/main/hextech/pipeline.ts'
import { loadModel } from '../../src/main/hextech/model.ts'

const W = 977, H = 65
const x0 = 0.246, x1 = 0.755
const toLocal = (r) => Math.round(((r - x0) / (x1 - x0)) * W)
const regions = [[0, toLocal(0.376)], [toLocal(0.438), toLocal(0.568)], [toLocal(0.625), toLocal(0.755)]]
const dir = process.argv[2]
const model = loadModel(process.cwd() + '/public/hextech-model')
const names = JSON.parse(readFileSync('public/hextech-model/names.json', 'utf-8')).map((x) => x.name).filter(Boolean)

function slotsOf(f) {
  const strip = new Uint8Array(readFileSync(join(dir, f)))
  return regions.map(([a, b]) => {
    const w = b - a
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + a) * 4, (y * W + b) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
}

const files = readdirSync(dir).filter((x) => x.endsWith('.bgra')).sort()
function bench(fn, reps) {
  const t = []
  for (let i = 0; i < reps; i++) { const a = performance.now(); fn(); t.push(performance.now() - a) }
  t.sort((x, y) => x - y)
  return t[Math.floor(t.length / 2)]
}

let segSum = 0, fullSum = 0, cellSum = 0, n = 0
for (const f of files) {
  const slots = slotsOf(f)
  const seg = bench(() => stripSignature(slots), 40)
  const full = bench(() => recognizeSlots(model, slots, names), 12)
  const r = recognizeSlots(model, slots, names)
  const cells = r.slots.reduce((s, x) => s + (x.name ? x.name.length : 0), 0)
  segSum += seg; fullSum += full; cellSum += cells; n++
  console.log(f.padEnd(12) + ' 切分=' + seg.toFixed(2) + 'ms  全流程=' + full.toFixed(1) + 'ms  分类=' + (full - seg).toFixed(1) + 'ms  格子数=' + cells)
}
console.log('')
console.log('平均: 切分 ' + (segSum / n).toFixed(2) + 'ms   全流程 ' + (fullSum / n).toFixed(1) + 'ms   分类 ' + ((fullSum - segSum) / n).toFixed(1) + 'ms')
console.log('平均格子数: ' + (cellSum / n).toFixed(1))
console.log('每个格子: ' + (((fullSum - segSum) / cellSum) * 1000).toFixed(0) + 'us')
console.log('每个格子 MACs = 215808  ->  实测速度 ' + ((215808 / (((fullSum - segSum) / cellSum) / 1000)) / 1e6).toFixed(1) + 'M MACs/s')
