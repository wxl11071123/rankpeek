/**
 * 识别管线微基准 —— 回答："新增的整列扫描让一轮多花多少毫秒？"
 *   node scripts/devtools/hextech-pipeline-bench.mjs [迭代数]
 */
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'

const N = Number(process.argv[2] || 300)
const R = 'D:/rankpeek-research/closed-source/2026-10-13/dsh-followup'
const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names = JSON.parse(readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)

function slotsFrom(file, W, H, regions) {
  const strip = new Uint8Array(readFileSync(file))
  return regions.map(([x0, x1]) => {
    const w = x1 - x0
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
}

const cases = [
  ['棱彩卡(有边框)', slotsFrom(R + '/real-strip.bgra', 977, 65, [[0, 250], [369, 618], [727, 977]])],
  ['普通卡(无边框)', slotsFrom(R + '/real-strip-lv3.bgra', 977, 65, [[0, 250], [369, 618], [727, 977]])],
  ['合成帧(无边框)', slotsFrom(R + '/exp/synth-cards/frames/synth_00.bgra', 978, 64, [[0, 250], [369, 619], [728, 978]])]
]

for (const [label, slots] of cases) {
  for (let i = 0; i < 50; i++) recognizeSlots(model, slots, names)   // 预热
  const ts = []
  for (let i = 0; i < N; i++) {
    const t = process.hrtime.bigint()
    recognizeSlots(model, slots, names)
    ts.push(Number(process.hrtime.bigint() - t) / 1e6)
  }
  ts.sort((a, b) => a - b)
  const p = (q) => ts[Math.min(ts.length - 1, Math.floor(ts.length * q))].toFixed(3)
  console.log(label.padEnd(18) + ' n=' + N + '  中位=' + p(0.5) + 'ms  p10=' + p(0.1) + '  p90=' + p(0.9) + '  min=' + ts[0].toFixed(3) + '  max=' + ts[ts.length - 1].toFixed(3))
}
