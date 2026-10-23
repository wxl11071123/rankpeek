/**
 * 锁住「英雄 × 强化」那一格的展示口径（2026-10-18 用户实测的口径 bug）。
 *
 * 锁三件事：
 *   1. 0 样本的行**不许被过滤掉**（过滤掉就会静默回退全局榜）；
 *   2. 0 场写「样本太少」、**不给百分比**、scope 仍是 champion；
 *   3. 只有英雄还没识别出来才走全局，且徽标必须写「全局 · 排名 #N」。
 *
 * 用的都是审计里的真实数字（塔姆 × 踢踏舞 49.71% / 187951；斯莫德 × 炽烈黎明 49.29% / 57388；
 * 阿克尚 × 面包和奶酪 56.81% / 3 场），id 用占位 —— 口径与 id 无关。
 */
import test from 'node:test'
import assert from 'node:assert/strict'
import type { HextechAugmentDefinition, HextechAugmentStat } from '@/types/api'
import {
  FEW_SAMPLES_THRESHOLD,
  buildOverlayStatRows,
  formatOverlayGames,
  formatOverlayRate,
  hasOverlayRateData,
  overlaySampleLevel,
  overlaySlotBadge,
  overlaySlotBadgeClass,
  overlaySlotRateText,
  resolveOverlaySlot
} from './overlaySlotView.ts'
import type {
  OverlaySlotInfo,
  OverlaySlotLabels,
  OverlaySlotSources,
  OverlayStatRow
} from './overlaySlotView.ts'

const LABELS: OverlaySlotLabels = {
  sample: '样本',
  fewSample: '样本少',
  tooFewSample: '样本太少',
  gamesUnit: ' 场',
  scopeGlobal: '全局',
  rank: '排名'
}

/** 审计命中的牌（id 占位）。 */
const TAHM_TAPDANCE = 6101
const SMOLDER_DAWN = 6102
const AKSHAN_CHEESE = 6103
/** 一个数据很厚的对照牌（同屏别的卡就是这种）。 */
const THICK = 6104

function definition(augmentId: number, name: string, rarity = 'kGold'): HextechAugmentDefinition {
  return { augmentId, name, rarity }
}

/** 快照统计行：combo.ts 的口径 —— **0 场才是 winRate=null**，样本不足也照实给值。 */
function stat(
  augmentId: number,
  samples: number,
  winRate: number | null,
  pickRate: number | null = null,
  rank: number | null = null
): HextechAugmentStat {
  return { augmentId, winRate, samples, pickRate, rank, ranked: 0 }
}

/** 榜单行（buildOverlayStatRows 的产物形状），用于直接构造"这一格有多少场"。 */
function row(
  augmentId: number,
  name: string,
  numGames: string,
  winRate: string | null,
  pickRate: string | null = null,
  rank: string | null = null
): OverlayStatRow {
  return { augmentId, name, rarity: 'kGold', rank, winRate, pickRate, numGames }
}

const DEFINITIONS = [
  definition(TAHM_TAPDANCE, '踢踏舞'),
  definition(SMOLDER_DAWN, '炽烈黎明'),
  definition(AKSHAN_CHEESE, '面包和奶酪'),
  definition(THICK, '冰寒')
]

/** 本英雄矩阵：塔姆 / 斯莫德这两格 **0 场**（就是审计命中的那两张）。 */
const CHAMPION_ROWS = buildOverlayStatRows(
  [stat(TAHM_TAPDANCE, 0, null, 0), stat(SMOLDER_DAWN, 0, null, 0)],
  DEFINITIONS
)

/** 全局榜（所有英雄合计）：同一个 id 在这里数据很厚 —— 正是被误当成"本英雄胜率"的那份。 */
const GLOBAL_ROWS = buildOverlayStatRows(
  [
    stat(TAHM_TAPDANCE, 187951, 0.4971, 0.021, 37),
    stat(SMOLDER_DAWN, 57388, 0.4929, 0.014, 88),
    stat(AKSHAN_CHEESE, 14381, 0.5681, 0.02, 5)
  ],
  DEFINITIONS
)

function sources(overrides: Partial<OverlaySlotSources> = {}): OverlaySlotSources {
  return {
    hasChampionStats: true,
    championRows: CHAMPION_ROWS,
    globalRows: GLOBAL_ROWS,
    definitions: DEFINITIONS,
    ...overrides
  }
}

function slot(augmentId: number, input: OverlaySlotSources): OverlaySlotInfo {
  const info = resolveOverlaySlot(augmentId, input)
  assert.ok(info, '这一格应该有展示数据')
  return info
}

test('0 样本的行留在榜单里，不被 winRate !== null 过滤掉（根因第一段）', () => {
  const rows = buildOverlayStatRows(
    [stat(TAHM_TAPDANCE, 0, null, 0), stat(THICK, 5347, 0.4971, 0.08, 12)],
    DEFINITIONS
  )
  // 修复前这里是 1 —— 被丢掉的那一行会让整张卡回退全局榜
  assert.equal(rows.length, 2)
  assert.equal(rows[0].augmentId, TAHM_TAPDANCE)
  assert.equal(rows[0].winRate, null)
  assert.equal(rows[0].numGames, '0')
  // 行里存**小数**（0~1），与 combo.ts 的 AugmentStat、后端返回的 '0.5559' 一致；
  // 百分号只在 formatOverlayRate 里加一次（见下面"选取率不许放大 100 倍"那条）
  assert.equal(rows[1].winRate, '0.4971')
  assert.equal(rows[1].rank, '12')
  // 名字/稀有度仍然来自定义表
  assert.equal(rows[0].name, '踢踏舞')
  assert.equal(rows[0].rarity, 'kGold')
})

test('塔姆 × 踢踏舞（本英雄 0 场）：写「样本太少」、不给百分比、scope 仍是 champion', () => {
  const info = slot(TAHM_TAPDANCE, sources())
  assert.equal(info.scope, 'champion')
  assert.equal(info.winRate, null)
  assert.equal(info.pickRate, null)
  assert.equal(overlaySlotRateText(info, LABELS), '样本太少')
  // 关键断言：全局那个 49.71%（n=187951）一个字都不许出现
  assert.notEqual(overlaySlotRateText(info, LABELS), formatOverlayRate('49.71'))
  assert.equal(overlaySlotBadge(info, LABELS), '样本太少')
  assert.equal(overlaySlotBadgeClass(info), 'sample-none')
})

test('斯莫德 × 炽烈黎明（本英雄 0 场）：同上，绝不用全局的 49.29% 冒充', () => {
  const info = slot(SMOLDER_DAWN, sources())
  assert.equal(info.scope, 'champion')
  assert.equal(info.winRate, null)
  assert.equal(overlaySlotRateText(info, LABELS), '样本太少')
  assert.equal(overlaySlotBadge(info, LABELS), '样本太少')
})

test('本英雄 1~19 场：照实显示真实百分比，徽标显著写「样本少 · N 场」', () => {
  // 阿克尚 × 面包和奶酪：本英雄 3 场 56.81%，全局 14381 场 56.81% —— 有值就必须给值
  const info = slot(AKSHAN_CHEESE, sources({ championRows: [row(AKSHAN_CHEESE, '面包和奶酪', '3', '56.81', '0.02', null)] }))
  assert.equal(info.scope, 'champion')
  assert.equal(overlaySlotRateText(info, LABELS), '56.81%')
  assert.equal(overlaySlotBadge(info, LABELS), '样本少 · 3 场')
  assert.equal(overlaySlotBadgeClass(info), 'sample-few')
})

test('本英雄 >=20 场：正常显示真实值 + 「样本 · N 场」', () => {
  const info = slot(THICK, sources({ championRows: [row(THICK, '冰寒', '5347', '48.51', '0.08', '12')] }))
  assert.equal(info.scope, 'champion')
  assert.equal(overlaySlotRateText(info, LABELS), '48.51%')
  assert.equal(info.rank, '12')
  assert.equal(overlaySlotBadge(info, LABELS), '样本 · 5347 场')
  assert.equal(overlaySlotBadgeClass(info), '')
})

test('样本档位边界：19 场算「样本少」、20 场算够（阈值就是 combo.ts 的 MIN_SAMPLES.champAug）', () => {
  assert.equal(FEW_SAMPLES_THRESHOLD, 20)
  assert.equal(overlaySampleLevel('0'), 'none')
  assert.equal(overlaySampleLevel('1'), 'few')
  assert.equal(overlaySampleLevel('19'), 'few')
  assert.equal(overlaySampleLevel('20'), 'enough')
  assert.equal(overlaySampleLevel(null), 'none')
})

test('英雄还没识别出来才走全局，徽标写「全局 · 排名 #N」（锁住 winRank → rank 的字段名）', () => {
  const info = slot(TAHM_TAPDANCE, sources({ hasChampionStats: false, championRows: [] }))
  assert.equal(info.scope, 'global')
  assert.equal(info.winRate, '0.4971')
  assert.equal(overlaySlotRateText(info, LABELS), '49.71%')
  // 以前这里读的是 fromBoard.winRank（全局榜行没有这个字段）→ rank 恒 null → 只剩「—」
  assert.equal(info.rank, '37')
  assert.equal(overlaySlotBadge(info, LABELS), '全局 · 排名 #37')
  assert.equal(overlaySlotBadgeClass(info), 'scope-global')
})

test('全局榜没有名次时写「全局 · 样本 · N 场」，不写成「排名 #null」', () => {
  const info = slot(THICK, sources({
    hasChampionStats: false,
    championRows: [],
    globalRows: [row(THICK, '冰寒', '92000', '49.11', '0.05', null)]
  }))
  assert.equal(info.scope, 'global')
  assert.equal(overlaySlotBadge(info, LABELS), '全局 · 样本 · 9.2万 场')
})

test('全局榜这一格 0 场：写「全局 · 样本太少」，也不给百分比', () => {
  const info = slot(THICK, sources({
    hasChampionStats: false,
    championRows: [],
    globalRows: [row(THICK, '冰寒', '0', null, null, null)]
  }))
  assert.equal(info.scope, 'global')
  assert.equal(overlaySlotRateText(info, LABELS), '样本太少')
  assert.equal(overlaySlotBadge(info, LABELS), '全局 · 样本太少')
})

test('英雄已识别但矩阵里没有这一行：仍留在 champion 口径（0 场），不回退全局', () => {
  const info = slot(THICK, sources())
  assert.equal(info.scope, 'champion')
  assert.equal(info.winRate, null)
  assert.equal(info.numGames, '0')
  assert.equal(overlaySlotBadge(info, LABELS), '样本太少')
})

test('只有定义表、没有任何统计：scope=none，文案仍是「样本太少」而不是「—」', () => {
  const info = slot(THICK, sources({
    hasChampionStats: false,
    championRows: [],
    globalRows: [],
    definitions: [definition(THICK, '冰寒', 'kPrismatic')]
  }))
  assert.equal(info.scope, 'none')
  assert.equal(info.name, '冰寒')
  assert.equal(info.rarity, 'kPrismatic')
  assert.equal(overlaySlotRateText(info, LABELS), '样本太少')
  assert.equal(overlaySlotBadge(info, LABELS), '样本太少')
  assert.equal(overlaySlotBadgeClass(info), 'sample-none')
})

test('三处都没有这一行时返回 null（面板显示空位）', () => {
  assert.equal(resolveOverlaySlot(9999, sources()), null)
  assert.equal(resolveOverlaySlot(null, sources()), null)
})

test('formatOverlayGames：0 也要写出来，超过一万按万显示', () => {
  assert.equal(formatOverlayGames('0'), '0')
  assert.equal(formatOverlayGames('3'), '3')
  assert.equal(formatOverlayGames('5347'), '5347')
  assert.equal(formatOverlayGames('187951'), '18.8万')
  assert.equal(formatOverlayGames(null), null)
})

test('hasOverlayRateData：0 样本的行不算有数据（池子/去重挑 id 都靠它）', () => {
  assert.equal(hasOverlayRateData({ winRate: null }), false)
  assert.equal(hasOverlayRateData({ winRate: '' }), false)
  assert.equal(hasOverlayRateData({ winRate: '0.00' }), true)
  assert.equal(hasOverlayRateData({}), false)
})

test('选取率小于 1% 不许被放大 100 倍（行存小数、百分号只加一次）', () => {
  // 真实值 0.0067 = 0.67%。修复前：行里先被写成 '0.67'，格式化时又按"≤1 是小数"再 ×100
  // → 卡片上显示 67.00%，放大整整 100 倍（211 张牌分 3~4 个选项，小选取率很常见）。
  const rows = buildOverlayStatRows([stat(THICK, 5347, 0.4851, 0.0067, 12)], DEFINITIONS)
  assert.equal(rows[0].pickRate, '0.0067')
  assert.equal(rows[0].winRate, '0.4851')
  const info = slot(THICK, sources({ championRows: rows }))
  assert.equal(formatOverlayRate(info.pickRate), '0.67%')
  assert.notEqual(formatOverlayRate(info.pickRate), '67.00%')
  assert.equal(overlaySlotRateText(info, LABELS), '48.51%')
  // 顺带锁住"≥1% 的选取率没被这次改动影响"
  assert.equal(formatOverlayRate('0.0742'), '7.42%')
  assert.equal(formatOverlayRate('0.5559'), '55.59%')
})

test('整条链路（快照统计 → 榜单行 → 面板格 → 文案）：两张审计牌都不显示全局值', () => {
  const championRows = buildOverlayStatRows(
    [stat(TAHM_TAPDANCE, 0, null, 0), stat(SMOLDER_DAWN, 0, null, 0)],
    DEFINITIONS
  )
  const globalRows = buildOverlayStatRows(
    [stat(TAHM_TAPDANCE, 187951, 0.4971, 0.021, 37), stat(SMOLDER_DAWN, 57388, 0.4929, 0.014, 88)],
    DEFINITIONS
  )
  const input: OverlaySlotSources = { hasChampionStats: true, championRows, globalRows, definitions: DEFINITIONS }
  for (const [augmentId, globalRate] of [[TAHM_TAPDANCE, '49.71%'], [SMOLDER_DAWN, '49.29%']] as const) {
    const info = slot(augmentId, input)
    assert.equal(info.scope, 'champion')
    assert.equal(overlaySlotRateText(info, LABELS), '样本太少')
    assert.notEqual(overlaySlotRateText(info, LABELS), globalRate)
    assert.equal(overlaySlotBadge(info, LABELS), '样本太少')
  }
})
