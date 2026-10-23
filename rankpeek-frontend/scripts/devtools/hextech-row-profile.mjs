/**
 * 行/列墨迹剖面 —— 回答一个具体问题：**棱彩卡为什么 relBand=1？**
 *
 * 把每个卡位的"每一行有多少个墨迹像素"打出来（压缩成区间），
 * 以及"最左/最右若干列各有多少墨迹"（看竖直发光边框的贡献）。
 *
 *   node scripts/devtools/hextech-row-profile.mjs <strip.bgra> [W] [H]
 */
import { readFileSync } from 'node:fs'

const file = process.argv[2]
const W = Number(process.argv[3] || 977)
const H = Number(process.argv[4] || 65)
const REGIONS = [[0, 250], [369, 618], [727, 977]]
const THRESH = 160

const strip = new Uint8Array(readFileSync(file))
if (strip.length !== W * H * 4) { console.error('大小不符: ' + strip.length + ' 应为 ' + (W * H * 4)); process.exit(2) }

for (let si = 0; si < REGIONS.length; si++) {
  const [x0, x1] = REGIONS[si]
  const w = x1 - x0
  const rows = new Int32Array(H)
  for (let y = 0; y < H; y++) {
    let c = 0
    for (let x = x0; x < x1; x++) if (strip[(y * W + x) * 4] > THRESH) c++
    rows[y] = c
  }
  // 非零行区间
  const runs = []
  let s = -1
  for (let y = 0; y <= H; y++) {
    const v = y < H ? rows[y] : 0
    if (v > 0 && s < 0) s = y
    else if (v === 0 && s >= 0) { let ink = 0; for (let k = s; k < y; k++) ink += rows[k]; runs.push({ y0: s, y1: y - 1, h: y - s, ink }); s = -1 }
  }
  runs.sort((a, b) => b.ink - a.ink)
  console.log('=== 卡位' + si + '  宽' + w + ' 高' + H)
  console.log('  非零行区间（按墨迹量降序）: ' + runs.map((r) => '[' + r.y0 + '-' + r.y1 + '] h=' + r.h + ' ink=' + r.ink).join('  '))
  // 每行的墨迹数（一行一个数字，空格分隔，长行折行）
  let line = '  行墨迹:'
  for (let y = 0; y < H; y++) line += (y % 16 === 0 ? '\n    y' + String(y).padStart(2) + ': ' : ' ') + String(rows[y]).padStart(3)
  console.log(line)
  // 列剖面：最左/最右各 8 列的墨迹总数
  const colInk = (cx) => { let c = 0; for (let y = 0; y < H; y++) if (strip[(y * W + cx) * 4] > THRESH) c++; return c }
  const left = [], right = []
  for (let k = 0; k < 8; k++) { left.push(colInk(x0 + k)); right.push(colInk(x1 - 1 - k)) }
  console.log('  最左8列墨迹(由外向内): ' + left.join(' ') + '   最右8列(由外向内): ' + right.join(' '))
}
