import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'
const MODEL = join(process.cwd(), 'public', 'hextech-model')
const model = loadModel(MODEL)
const names = JSON.parse(readFileSync(join(MODEL, 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)
const D = 'D:/rankpeek-research/closed-source/2026-10-13/dsh-followup/exp/synth-cards'
const meta = JSON.parse(readFileSync(join(D, 'frames.json'), 'utf-8'))
const W = 978, H = 64
for (const label of ['邦！', '质变：混沌']) {
  const c = meta.cases.find((x) => x.label === label)
  const strip = new Uint8Array(readFileSync(join(D, 'frames', c.file)))
  const slots = meta.regions.map(([x0, x1]) => {
    const w = x1 - x0
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
  const r = recognizeSlots(model, slots, names)
  console.log(label + ' -> ' + JSON.stringify(r.slots.map((s) => ({ n: s.name, r: s.reason, g: s.gate }))))
}
