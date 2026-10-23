/**
 * 拿用户实机截图里的条带跑真实识别管线 —— 这是第一份"真实棱彩牌"素材。
 *   node scripts/devtools/hextech-real-frame-check.mjs <strip.bgra>
 */
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'

const file = process.argv[2]
const W = 977, H = 65
const REGIONS = [[0, 250], [369, 618], [727, 977]]
const strip = new Uint8Array(readFileSync(file))
console.log('条带 ' + strip.length + ' 字节（应为 ' + W * H * 4 + '）')

const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names = JSON.parse(readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)
console.log('模型候选名 ' + names.length + ' 个')

const slots = REGIONS.map(([x0, x1]) => {
  const w = x1 - x0
  const data = new Uint8Array(w * H * 4)
  for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
  return { width: w, height: H, data }
})

const r = recognizeSlots(model, slots, names)
const expect = ['史上最大雪球', '战争交响乐', '尊我为王']
r.slots.forEach((s, i) => {
  const g = s.gate || {}
  console.log(
    '卡位' + i + ' 期望=' + expect[i].padEnd(8) +
    ' 得到=' + String(s.name || '—').padEnd(8) +
    ' 原因=' + String(s.reason || 'ok').padEnd(12) +
    ' score=' + (s.score === undefined ? '-' : s.score.toFixed(2)) +
    ' 亚军=' + (s.second === undefined ? '-' : s.second.toFixed(2)) +
    (s.bestGuess ? ' 本来会说=' + s.bestGuess : '') +
    ' | gate bg=' + String(g.bg) + ' ink=' + String(g.ink) + ' rel=' + String(g.rel) + ' pass=' + String(g.pass)
  )
})
console.log('full=' + r.full + ' filled=' + r.filled)
