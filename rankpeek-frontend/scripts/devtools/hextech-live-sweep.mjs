/**
 * 实机截图扫掠 —— 回答一个具体问题：**这次改动有没有放进假阳性？**
 *
 * 拿 143 张实机海斗截图（1920x1080）的条带区域逐帧跑识别，
 * 统计"认出几张卡"。改动前后跑同一条命令，把两边的结果 diff：
 * 只有"原本被挡、现在被认出来"的帧才需要人工看一眼是不是真的开卡了。
 *
 *   node scripts/devtools/hextech-live-sweep.mjs <条带目录>
 */
import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'

const dir = process.argv[2] || 'D:/rankpeek-research/closed-source/2026-10-13/dsh-followup/exp/live-mayhem-strips'
const W = 978, H = 64
const REGIONS = [[0, 250], [369, 619], [728, 978]]
const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names = JSON.parse(readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)

const files = readdirSync(dir).filter((f) => f.endsWith('.bgra')).sort()
let full = 0, partial = 0, none = 0
const hits = []
for (const f of files) {
  const strip = new Uint8Array(readFileSync(join(dir, f)))
  const slots = REGIONS.map(([x0, x1]) => {
    const w = x1 - x0
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
  const r = recognizeSlots(model, slots, names)
  if (r.full) full++
  else if (r.filled > 0) partial++
  else none++
  if (r.filled > 0) hits.push(f.replace('.bgra', '') + '  filled=' + r.filled + '  ' + r.slots.map((s) => s.name || '—').join(' / '))
}
console.log('帧数=' + files.length + '  三张全认出=' + full + '  部分认出=' + partial + '  全空=' + none)
console.log('--- 认出过卡的帧 ---')
for (const h of hits) console.log('  ' + h)
