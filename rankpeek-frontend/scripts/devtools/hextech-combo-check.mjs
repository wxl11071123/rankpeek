import { comboStatus, estimateAugment, recommendItems, warmUpCombo, comboLoadMs } from '../../src/main/hextech/combo.ts'

const st = warmUpCombo()
console.log('状态', JSON.stringify(st), 'loadMs=' + comboLoadMs())
if (!st.loaded) {
  console.log('FAIL 快照没载入')
  process.exit(1)
}
// 拿几个真实 id：英雄榜里场次最多的那几个 + 样本最多的强化
const CH = st.champs
const AUG = st.augs
const champ = 22
const a1 = 1238   // 样本最多的强化之一
const candidates = [2083, 1038, 2052, 1072, 1379]
console.log('\n英雄=' + champ + ' 已选强化=' + a1)
for (const c of candidates) {
  const e = estimateAugment(champ, a1, c)
  console.log('  强化 ' + String(c).padStart(5) + '  胜率=' +
    (e.winRate === null ? '无' : (e.winRate * 100).toFixed(2) + '%') +
    '  样本=' + String(e.samples).padStart(6) + '  层=' + e.level)
}
console.log('\n同一批牌，但"没有已选强化1"（应该全部退到 champAug 或 global）:')
for (const c of candidates) {
  const e = estimateAugment(champ, null, c)
  console.log('  强化 ' + String(c).padStart(5) + '  胜率=' +
    (e.winRate === null ? '无' : (e.winRate * 100).toFixed(2) + '%') + '  层=' + e.level)
}
console.log('\n不存在的英雄（应该退到 pair/global，不崩）:', JSON.stringify(estimateAugment(99999, a1, 2083)))
console.log('不存在的强化（应该 none）:', JSON.stringify(estimateAugment(champ, a1, 65000)))
const items = recommendItems(champ, [a1], 6)
console.log('\n装备推荐（英雄=' + champ + '，已选强化=' + a1 + '）:')
for (const it of items) {
  console.log('  ' + String(it.itemId).padStart(6) + '  ' + (it.winRate * 100).toFixed(2) + '%  n=' +
    String(it.samples).padStart(6) + '  加成=' + (it.bonus * 100 >= 0 ? '+' : '') + (it.bonus * 100).toFixed(2) + 'pp')
}
const noAug = recommendItems(champ, [], 6)
console.log('同一英雄不带强化（应该只有很小的差异）:')
for (const it of noAug) console.log('  ' + String(it.itemId).padStart(6) + '  ' + (it.winRate * 100).toFixed(2) + '%  n=' + it.samples)
// 小样本抑制：必须能找到"confident=false"的真实格子，否则这个开关等于没接
let thinFound = 0
let thinSample = null
for (const champ of [550, 246, 163, 427, 897, 22, 21]) {
  for (const a1 of [1238, 2083, 1038, 1072, 1379, 1068]) {
    for (const a2 of [2141, 2046, 1996, 2091, 2089, 2119, 2157]) {
      const e = estimateAugment(champ, a1, a2)
      if (e.winRate !== null && !e.confident) {
        thinFound++
        if (!thinSample) thinSample = { champ, a1, a2, level: e.level, n: e.samples }
      }
    }
  }
}
console.log('\n小样本判定：命中 ' + thinFound + ' 个"样本不足"格' + (thinSample ? '  例: ' + JSON.stringify(thinSample) : ''))
if (thinFound === 0) {
  console.log('WARN 没找到样本不足的格子 —— 抑制开关可能没接上')
}

console.log('\nPASS')
