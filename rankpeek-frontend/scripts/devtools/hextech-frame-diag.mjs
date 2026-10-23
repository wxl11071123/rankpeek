/**
 * 把合成帧跑一遍，**打印每个卡位的诊断**（不是只打印 PASS/FAIL）。
 *
 * 目的：搞清楚那两条失败到底是"门控把它当没卡挡掉了"（阈值问题，可调）
 * 还是"认成了别的名字/认不出"（模型问题，要重训）。
 *
 *   node scripts/devtools/hextech-frame-diag.mjs <frames 目录>
 */
import { readFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'

const framesDir = process.argv[2]
if (!framesDir || !existsSync(framesDir)) {
  console.error('用法: node scripts/devtools/hextech-frame-diag.mjs <frames 目录>')
  process.exit(2)
}
const META = JSON.parse(readFileSync(join(framesDir, '..', 'frames.json'), 'utf-8'))
const W = 978
const H = 64
const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names = JSON.parse(readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)

for (const c of META.cases) {
  const p = join(framesDir, c.file)
  if (!existsSync(p)) continue
  const strip = new Uint8Array(readFileSync(p))
  const slots = META.regions.map(([x0, x1]) => {
    const w = x1 - x0
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
  const r = recognizeSlots(model, slots, names)
  const got = r.slots.map((s) => s.name)
  const ok = c.expect && c.expect.every((n, i) => got[i] === n)
  if (ok) continue                       // 只打印失败的
  console.log('=== ' + c.label + '   期望 ' + (c.expect || []).join(' / '))
  r.slots.forEach((s, i) => {
    const want = c.expect ? c.expect[i] : ''
    const g = s.gate || {}
    console.log('  卡位' + i + '  期望=' + String(want).padEnd(12) +
      ' 得到=' + String(s.name || '—').padEnd(12) +
      ' 原因=' + String(s.reason || 'ok').padEnd(12) +
      ' score=' + (s.score === undefined ? '-' : s.score.toFixed(2)) +
      ' 亚军=' + (s.second === undefined ? '-' : s.second.toFixed(2)) +
      ' 领先=' + (s.score !== undefined && s.second !== undefined ? (s.score - s.second).toFixed(2) : '-') +
      (s.bestGuess ? ' 本来会说=' + s.bestGuess : '') +
      ' | gate bg=' + String(g.bg) + ' ink=' + String(g.ink) + ' rel=' + String(g.rel) + ' pass=' + String(g.pass))
  })
}
