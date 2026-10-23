/**
 * 组合推荐的"有用率"：面板上有多少比例真的给得出可信百分比，以及那个数来自哪一层。
 *
 *   node scripts/devtools/hextech-combo-coverage.mjs [抽样数，默认 120000]
 *
 * ── 抽样方法说明（这里踩过一次，别退回第 1 版）──
 *
 * 第 1 版把 (英雄, 已选强化1, 候选强化2) 三个维度**各自独立**抽样，于是会抽到
 * "这个强化1配那个强化2"根本没同时出现过的组合 —— 偏悲观。
 * 真实场景里，候选牌是在"这个英雄 + 这个已选强化1"的条件下出现的，
 * 所以这里改成：
 *   (英雄, 强化1) 按 champAugN 加权（真实的联合出现频次）
 *   强化2 按 pairN[强化1][强化2] 加权（给定强化1 的条件分布）
 */
import { readFileSync } from 'node:fs'
import { gunzipSync } from 'node:zlib'
import { estimateAugment, warmUpCombo } from '../../src/main/hextech/combo.ts'

const N = Number(process.argv[2]) || 120000

const raw = gunzipSync(readFileSync('public/hextech-combo/combo.bin'))
const buf = raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength)
const headerLen = new DataView(buf).getUint32(8, true)
const header = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 12, headerLen)))
const body = 12 + headerLen
const sec = new Map(header.sections.map((s) => [s.name, s]))
const u16 = (name) => {
  const s = sec.get(name)
  return new Uint16Array(buf, body + s.offset, s.shape.reduce((a, b) => a * b, 1))
}
const NA = header.augs.length
const champAugN = u16('champAugN')   // (NC, NA)
const pairN = u16('pairN')           // (NA, NA)
warmUpCombo()

// 累积分布，用二分做加权抽样
function cdf(weights) {
  const c = new Float64Array(weights.length)
  let s = 0
  for (let i = 0; i < weights.length; i++) { s += weights[i]; c[i] = s }
  return { c, total: s }
}
function pick(c, total) {
  const r = Math.random() * total
  let lo = 0, hi = c.length - 1
  while (lo < hi) { const mid = (lo + hi) >> 1; if (c[mid] < r) lo = mid + 1; else hi = mid }
  return lo
}

const caCdf = cdf(champAugN)
const pairCdfs = new Map()
const pairCdf = (a1) => {
  let e = pairCdfs.get(a1)
  if (!e) {
    const row = pairN.subarray(a1 * NA, a1 * NA + NA)
    e = cdf(row)
    pairCdfs.set(a1, e)
  }
  return e
}

let confident = 0, thin = 0, none = 0
const byLevel = {}
for (let i = 0; i < N; i++) {
  const flat = pick(caCdf.c, caCdf.total)
  const champ = header.champs[Math.floor(flat / NA)]
  const a1 = header.augs[flat % NA]
  const pc = pairCdf(header.augs.indexOf(a1))
  const a2 = header.augs[pick(pc.c, pc.total)]
  const e = estimateAugment(champ, a1, a2)
  if (e.winRate === null) none++
  else if (e.confident) { confident++; byLevel[e.level] = (byLevel[e.level] ?? 0) + 1 }
  else thin++
}
const pct = (x) => (100 * x / N).toFixed(1) + '%'
console.log('抽样场景 ' + N + ' 个（(英雄,强化1) 按 champAugN、(强化2) 按 pairN 条件分布）')
console.log('  能给出可信百分比 : ' + confident + '  ' + pct(confident))
console.log('  有值但样本不足   : ' + thin + '  ' + pct(thin))
console.log('  完全没数据       : ' + none + '  ' + pct(none))
for (const [k, v] of Object.entries(byLevel).sort((a, b) => b[1] - a[1])) {
  console.log('    ' + k.padEnd(10) + ' ' + String(v).padStart(6) + '  (' + (100 * v / confident).toFixed(1) + '% of 可信)')
}
