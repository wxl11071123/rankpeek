import { readFileSync, readdirSync } from 'node:fs'
import { join } from 'node:path'
import { slotFeatures, recognizeSlots } from '../../src/main/hextech/pipeline.ts'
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

const bg = [], ink = [], rel = [], uni = []
console.log('文件           bg     ink%   rel   uniform   认出')
for (const f of readdirSync(dir).filter((x) => x.endsWith('.bgra')).sort()) {
  const slots = slotsOf(f)
  const feats = slots.map((s) => {
    const g = new Uint8Array(s.width * s.height)
    for (let i = 0, p = 0; i < g.length; i++, p += 4) g[i] = s.data[p]
    return slotFeatures(g, s.width, s.height)
  })
  const bgs = feats.map((x) => x.bgMean)
  const u = Math.max(...bgs) - Math.min(...bgs)
  const r = recognizeSlots(model, slots, names)
  const names_ = r.slots.map((s) => s.name || '—').join('/')
  for (const x of feats) { bg.push(x.bgMean); ink.push(x.inkRatio * 100); rel.push(x.relBand) }
  uni.push(u)
  console.log(f.padEnd(13) + bg[bgs.length - 1].toFixed(1).padStart(6) + (feats[1].inkRatio * 100).toFixed(2).padStart(8) +
    feats[1].relBand.toFixed(2).padStart(7) + u.toFixed(1).padStart(8) + '   ' + names_)
}
const stat = (a) => ({ min: Math.min(...a), max: Math.max(...a), avg: a.reduce((s, x) => s + x, 0) / a.length })
const b = stat(bg), i = stat(ink), rl = stat(rel), u = stat(uni)
console.log('')
console.log('真牌实测范围（%d 张 × 3 槽）:', bg.length)
console.log('  bg       %.1f ~ %.1f   均值 %.1f        （现闸门: < 70）', b.min, b.max, b.avg)
console.log('  ink%%     %.2f ~ %.2f   均值 %.2f    （现闸门: 0.5 ~ 25）', i.min, i.max, i.avg)
console.log('  rel      %.2f ~ %.2f   均值 %.2f       （现闸门: 0.15 ~ 0.55）', rl.min, rl.max, rl.avg)
console.log('  uniform  %.1f ~ %.1f   均值 %.1f        （现闸门: < 25）', u.min, u.max, u.avg)
