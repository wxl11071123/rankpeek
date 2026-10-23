// 在合成卡片上跑管线，看哪些名字认不出来、失败原因是什么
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
let ok = 0
const fails = []
for (const c of meta.cases) {
  const strip = new Uint8Array(readFileSync(join(D, 'frames', c.file)))
  const slots = meta.regions.map(([x0, x1]) => {
    const w = x1 - x0
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
  const r = recognizeSlots(model, slots, names)
  const got0 = r.slots[0]
  const good = got0.name === c.expect[0]
  if (good) ok++
  const score = got0.score ?? null
  const second = got0.second ?? null
  const margin = score !== null && second !== null && Number.isFinite(second) ? (score - second).toFixed(2) : '-'
  console.log((good ? '  ok  ' : '  ERR ') + c.label.padEnd(14) + ' 认出=' + String(got0.name ?? '—').padEnd(14) +
    ' score=' + (score === null ? '-' : score.toFixed(2)) + '  次名=' + (second === null ? '-' : (Number.isFinite(second) ? second.toFixed(2) : '-inf')) + '  领先=' + margin)
  if (!good) fails.push({ label: c.label, got: got0.name, reason: got0.reason, score: got0.score, chars: got0.chars })
}
console.log('合成卡片：' + ok + '/' + meta.cases.length + ' 第 1 槽正确')
console.log('\n失败明细（名字 / 认出什么 / 原因 / 分数）：')
for (const f of fails) console.log('  ' + f.label.padEnd(14) + ' -> ' + String(f.got ?? '—').padEnd(14) + ' ' + (f.reason ?? 'low-score') + '  score=' + (f.score !== undefined ? f.score.toFixed(2) : '-') + ' chars=' + (f.chars ?? '-'))