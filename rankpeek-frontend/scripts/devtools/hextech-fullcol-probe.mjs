/**
 * 找出"贯穿整条高度的列"（= 卡框竖直发光边）。
 * 回答：棱彩卡的 relBand=1 到底是哪几列造成的？普通卡有没有这种列？
 *   node scripts/devtools/hextech-fullcol-probe.mjs <strip.bgra> [W] [H]
 */
import { readFileSync } from 'node:fs'
const file = process.argv[2]
const W = Number(process.argv[3] || 977), H = Number(process.argv[4] || 65)
const THRESH = 160
const strip = new Uint8Array(readFileSync(file))
console.log('== ' + file.split(/[\\/]/).pop() + '  ' + W + 'x' + H)
const cover = new Int32Array(W)
for (let x = 0; x < W; x++) { let c = 0; for (let y = 0; y < H; y++) if (strip[(y * W + x) * 4] > THRESH) c++; cover[x] = c }
const full = []
for (let x = 0; x < W; x++) if (cover[x] >= H * 0.9) full.push(x)
// 压成区间
const runs = []
let s = -1
for (let i = 0; i <= full.length; i++) {
  const v = i < full.length ? full[i] : -1
  if (s < 0) { if (v >= 0) s = v } else if (v !== full[i - 1] + 1) { runs.push([s, full[i - 1]]); s = v >= 0 ? v : -1 }
}
console.log('  贯穿列(>=90%行有墨) 共 ' + full.length + ' 列，区间: ' + (runs.length ? runs.map(r => r[0] + '-' + r[1] + '(w' + (r[1] - r[0] + 1) + ')').join(' ') : '无'))
for (const [x0, x1] of [[0, 250], [369, 618], [727, 977]]) {
  const inR = full.filter(x => x >= x0 && x < x1)
  console.log('  卡位[' + x0 + ',' + x1 + ') 内含贯穿列 ' + inR.length + ' 个' + (inR.length ? ' -> ' + inR[0] + '..' + inR[inR.length - 1] : ''))
}
// 每列覆盖率的最大值（非贯穿列里最高的），看阈值余量
const nonFull = []
for (let x = 0; x < W; x++) if (cover[x] < H * 0.9) nonFull.push(cover[x])
nonFull.sort((a, b) => b - a)
console.log('  非贯穿列覆盖率 Top8: ' + nonFull.slice(0, 8).join(' ') + '  (H=' + H + ', 90%门槛=' + (H * 0.9) + ')')
