/**
 * 联合回归网 —— 一条命令跑完四个语料，任何改动都只看这一张表。
 *
 * 【为什么需要它】
 * 闸门和切分是**耦合**的：`titleBand` 同时负责"找标题行"（给闸门算 relBand）
 * 和"切分"（给 readSlot 提供 y0..y1）。我前两次修棱彩卡都是单独测棱彩、
 * 单独测合成集，结果"棱彩修好了、合成集从 2 条失败变 27 条"要跑两遍才发现。
 * 这个脚本把四个语料绑在一次运行里，退化立刻可见。
 *
 * 【四个语料与"不许退化"基线】
 *   A 合成集 27 张（978x64）—— 基线 2 条失败（质变：混沌 / 升级：花晓之剑，
 *                              都是 low-score 模型混淆，**与闸门无关**）
 *   B 实局 3 + 负样本 7 + 老 fixture 1 —— 负样本必须被闸门挡掉（expect=null）
 *   C 棱彩卡真实条带 —— 目标 3/3（修复前 0/3：竖直发光边框把 relBand 顶到 1）
 *   D 普通卡真实条带 —— 基线 3/3
 *   E 金框卡真实条带（用户实机截图，照 app 采集几何）—— 目标 3/3
 *                        （修复前 2/3：金框把 inkBounds 撑宽，真名被 8 字名顶掉）
 *
 *   node scripts/devtools/hextech-regress.mjs
 */
import { readFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'

const R = 'D:/rankpeek-research/closed-source/2026-10-13/dsh-followup'
const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names = JSON.parse(readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)

const stripSlots = (strip, W, H, regions) => regions.map(([x0, x1]) => {
  const w = x1 - x0
  const data = new Uint8Array(w * H * 4)
  for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
  return { width: w, height: H, data }
})

/** 跑一个"目录 + frames.json"语料。expect=null 表示"必须被闸门挡掉"。 */
function runDir(dir, metaPath, W, H, label) {
  const meta = JSON.parse(readFileSync(metaPath, 'utf-8'))
  const regions = meta.regions
  const bad = []
  let n = 0
  for (const c of meta.cases) {
    const p = join(dir, c.file)
    if (!existsSync(p)) continue
    n++
    const r = recognizeSlots(model, stripSlots(new Uint8Array(readFileSync(p)), W, H, regions), names)
    const got = r.slots.map((s) => s.name)
    const exp = c.expect
    const ok = exp ? exp.every((x, i) => got[i] === x) : r.filled === 0
    if (!ok) bad.push({ label: c.label, exp, got, r })
  }
  return { name: label, total: n, bad }
}

function runStrip(file, W, H, regions, expect, label) {
  const strip = new Uint8Array(readFileSync(file))
  const r = recognizeSlots(model, stripSlots(strip, W, H, regions), names)
  const got = r.slots.map((s) => s.name)
  const ok = expect.every((x, i) => got[i] === x)
  return { name: label, total: expect.length, bad: ok ? [] : [{ label, exp: expect, got, r }] }
}

const suites = [
  runDir(R + '/exp/synth-cards/frames', R + '/exp/synth-cards/frames.json', 978, 64, 'A 合成集'),
  runDir(R + '/hextech-recognizer/data/frames', R + '/hextech-recognizer/data/frames.json', 978, 64, 'B 实局+负样本'),
  runStrip(R + '/real-strip.bgra', 977, 65, [[0, 250], [369, 618], [727, 977]], ['史上最大雪球', '战争交响乐', '尊我为王'], 'C 棱彩卡条带'),
  runStrip(R + '/real-strip-lv3.bgra', 977, 65, [[0, 250], [369, 618], [727, 977]], ['冰雪爆裂', '回力OK镖', '暴击律动'], 'D 普通卡条带'),
  // E 是**金框卡**：用用户实机截图的条带，几何完全照 app 的采集区（472,400,977,65）。
  // 抓到的 bug：卡片金框的灰度在 60~160 之间 → inkBounds 把它当墨 → head.x1 撑到条尾
  // → nEst 从 4 变 10 → 按 8 格切分正好匹配「哎哟，我的硬币！」，把真名「轻拍背部」顶掉。
  runStrip(R + '/user-shot-strip-appgeom.bgra', 977, 65, [[0, 250], [369, 618], [727, 977]], ['暴击律动', '罪恶快感', '轻拍背部'], 'E 金框卡条带(实机截图)')
]

console.log('=========== 联合回归 ===========')
for (const s of suites) {
  const tag = s.bad.length === 0 ? '全部通过' : s.bad.length + '/' + s.total + ' 条不符'
  console.log('\n【' + s.name + '】' + s.total + ' 条  ->  ' + tag)
  for (const b of s.bad) {
    console.log('  ✗ ' + b.label)
    console.log('     期望 ' + (b.exp ? b.exp.join(' / ') : '(应被闸门挡掉)'))
    console.log('     得到 ' + b.got.map((x) => x || '—').join(' / ') + '   full=' + b.r.full)
    b.r.slots.forEach((sl, i) => {
      const g = sl.gate || {}
      console.log('     卡位' + i + ' 原因=' + String(sl.reason || 'ok').padEnd(10) +
        ' 名字=' + String(sl.name || '—').padEnd(10) +
        ' score=' + (sl.score === undefined ? '-' : sl.score.toFixed(2)) +
        ' 亚军=' + (sl.second === undefined ? '-' : sl.second.toFixed(2)) +
        (sl.bestGuess ? ' 本来会说=' + sl.bestGuess : '') +
        (sl.gate ? ' | bg=' + g.bg + ' ink=' + g.ink + ' rel=' + g.rel + ' pass=' + g.pass + ' uniform=' + g.uniform : ''))
    })
  }
}
console.log('\n=========== 汇总 ===========')
console.log('A 合成集失败数 = ' + suites[0].bad.length + '   （基线 2）')
console.log('B 实局+负样本不符 = ' + suites[1].bad.length)
console.log('C 棱彩卡 = ' + (suites[2].bad.length ? '未通过' : '3/3 通过'))
console.log('D 普通卡 = ' + (suites[3].bad.length ? '未通过' : '3/3 通过'))
console.log('E 金框卡 = ' + (suites[4].bad.length ? '未通过' : '3/3 通过'))
