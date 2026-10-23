/**
 * 局内面板「英雄 × 强化」那一格的展示口径（纯函数，从 OverlayView.vue 抽出来）。
 *
 * 【为什么抽出来】2026-10-18 数据审计确认的口径 bug：英雄 × 强化那一格 **0 样本**时，
 * 卡片显示的是「所有英雄合计」的全局胜率，但既不标「全局」、样本徽标还是「—」——
 * 玩家会以为那就是自己英雄的胜率。实测（用户 2026-10-18 那局 78 张上过屏的牌里 6 张命中）：
 *   塔姆 × 踢踏舞     面板 49.71% = 全局原始值（n=187951），塔姆这一格 0 场
 *   斯莫德 × 炽烈黎明 面板 49.29% = 全局原始值（n=57388），该英雄该格 0 场
 * 同一屏别的卡写着「样本 · 5347 场」，这几张只有「—」却给了一个像模像样的百分比。
 *
 * 根因链三段（都在 OverlayView.vue，本模块就是它们的纯函数化）：
 *   1. combo.ts 的 championAugmentStats 对 0 样本格返回 winRate=null（**这是对的，不动它**）；
 *   2. statsToRows 按 winRate !== null 过滤 → 这一行被丢掉 → slotRow 找不到本英雄行
 *      → 回退全局榜 → 胜率/选取率整套换成全局值，scope 变成 global；
 *   3. 徽标读 fromBoard.winRank，而全局榜行实际字段叫 rank → 恒 undefined
 *      → rank 恒 null → 只剩「—」，「全局」字样永远打不出来。
 *
 * 现在的口径（用户 2026-10-18 原话：「样本太少就应该大方显示样本太少」）：
 *   0 场      → 不显示百分比，直接写「样本太少」（也不用「—」敷衍），scope 仍是 champion
 *   1~19 场   → 照实显示真实百分比（1b0b701d 起就是这么做的，别回退），徽标显著写「样本少 · N 场」
 *   >=20 场   → 正常显示「样本 · N 场」
 *   英雄还没识别出来（没有本英雄矩阵）→ 才允许显示全局值，徽标必须写明「全局」
 *
 * 这里只做纯函数：不读 ref、不读全局时间、不碰 i18n（文案从 labels 进来），
 * 所以 node --test 能直接锁住口径（写在 SFC 里够不着）。
 */
import type {
  HextechAugmentDefinition,
  HextechAugmentStat,
  HextechChampionAugmentRow
} from '@/types/api'

/**
 * 「样本少」的分界线：**20 场**。
 *
 * 依据（复用代码里已有的 20，不另造一个数）：
 * - combo.ts 的 `MIN_SAMPLES.champAug = 20` —— 英雄 × 强化这一层的名次榜就是按
 *   `samples >= 20` 才给排名的（"不到 20 场不值得参考"）。徽标跟它对齐，界面口径才一致：
 *   玩家看到「样本少 · 3 场」时，那张牌本来也不会出现在名次榜里。
 * - 1b0b701d（2026-10-17）起，样本不足也**照实显示真实胜率**（不再置 null 退回全局），
 *   所以 1~19 场必须有百分比 + 一个显眼的「样本少」提示，两者缺一不可。
 */
export const FEW_SAMPLES_THRESHOLD = 20

/**
 * 一行统计（榜单行）里本模块用得到的字段 —— 结构化最小集。
 *
 * 刻意不写成 HextechChampionAugmentRow：那是接口类型，测试里造一行要填满 14 个字段；
 * 这里只要求真正会被读到的字段，HextechChampionAugmentRow 结构上直接兼容。
 */
export interface OverlayStatRow {
  augmentId: number
  name: string | null
  rarity: string | null
  rank: string | null
  winRate: number | string | null
  pickRate: number | string | null
  numGames: string | null
}

/**
 * 这一格的数据口径。
 * - champion：本英雄矩阵（含 0 样本 —— 那时值是 null，但口径仍然是本英雄）
 * - global  ：**所有英雄合计**的全局榜（只有英雄还没识别出来时才允许）
 * - none    ：只有定义表（名字/稀有度），没有任何统计
 */
export type OverlaySlotScope = 'champion' | 'global' | 'none'

/**
 * 样本档位（用户 2026-10-18 定的三档）。
 * - none  ：0 场 —— 不显示百分比，写「样本太少」
 * - few   ：1~19 场 —— 显示真实百分比 + 「样本少 · N 场」
 * - enough：>=20 场 —— 「样本 · N 场」
 */
export type OverlaySampleLevel = 'none' | 'few' | 'enough'

/** 局内面板里展示一条强化需要的最小字段（英雄矩阵和全局榜单都能映射过来）。 */
export interface OverlaySlotInfo {
  augmentId: number
  name: string
  /** kSilver / kGold / kPrismatic —— 卡片描边按稀有度上色（跟参考项目一样）。 */
  rarity: string | null
  tier: string | null
  rank: string | null
  winRate: number | string | null
  pickRate: number | string | null
  /** 样本局数（面板徽标上的「样本 · N 场」）。 */
  numGames: string | null
  scope: OverlaySlotScope
}

export interface OverlaySlotSources {
  /**
   * 本英雄的强化矩阵**是否可用**（英雄已识别、且快照里有这个英雄）。
   *
   * false = 英雄还没识别出来 → 才允许走全局兜底。
   * ⚠️ 不要用「本英雄这一格有没有样本」来代替它 —— 那正是这次要修的 bug。
   */
  hasChampionStats: boolean
  championRows: OverlayStatRow[]
  globalRows: OverlayStatRow[]
  definitions: HextechAugmentDefinition[]
}

/** 徽标 / 数值文案（从 i18n 进来，测试里传固定中文）。 */
export interface OverlaySlotLabels {
  /** 「样本」 */
  sample: string
  /** 「样本少」 */
  fewSample: string
  /** 「样本太少」 */
  tooFewSample: string
  /** 「 场」（含前导空格） */
  gamesUnit: string
  /** 「全局」 */
  scopeGlobal: string
  /** 「排名」 */
  rank: string
}

/**
 * 快照统计 → 榜单行。
 *
 * 名字和稀有度取自**强化定义**（LCU 资源，是标签不是统计），其余全部来自快照。
 * T 级**故意留空**：那是第三方矩阵的口径，换成快照后没有对应物，用户也说没用，去掉了。
 *
 * ⚠️ **不要按 `winRate !== null` 过滤**（2026-10-18 修的就是这一段）：
 * 0 样本的行一旦被丢掉，{@link resolveOverlaySlot} 就找不到本英雄那一行，
 * 于是整张卡回退全局榜 —— 显示的是「所有英雄合计」的胜率，而且徽标还是「—」。
 * 0 样本的行必须留在榜里（只是值是 null），面板才能老实写「样本太少」。
 */
export function buildOverlayStatRows(
  stats: HextechAugmentStat[],
  definitions: HextechAugmentDefinition[]
): HextechChampionAugmentRow[] {
  const byId = new Map(definitions.map((d) => [d.augmentId, d]))
  return stats.map((s) => {
    const def = byId.get(s.augmentId)
    return {
      augmentId: s.augmentId,
      name: def?.name ?? '#' + s.augmentId,
      rarity: def?.rarity ?? null,
      iconPath: null,
      tier: null,
      rank: s.rank === null ? null : String(s.rank),
      total: null,
      // ⚠️ **行里存小数（0~1），不要在这里 ×100 变成百分数。**
      //
      // 这里原来写的是 (s.winRate * 100).toFixed(2)，于是行里是 '55.59' 这种百分数字符串；
      // 而 formatOverlayRate 的规则是"≤1 当小数、>1 当已是百分数" —— 两条口径叠在一起就出错了：
      //   **选取率 0.67% 先被写成 '0.67'，再被判成小数、又 ×100 → 显示 67.00%（放大 100 倍）**。
      // 同一张卡的胜率因为通常 >1 才没露馅（0.67 那种小选取率很常见：211 张牌分 3~4 个选项）。
      // 现在统一成"行 = 小数、格式化只做一次"，与 combo.ts 的 AugmentStat 和后端返回的
      // '0.5559' 完全一致；toFixed(4) 保留到 0.01% 精度。
      pickRate: s.pickRate === null ? null : s.pickRate.toFixed(4),
      winRate: s.winRate === null ? null : s.winRate.toFixed(4),
      numGames: String(s.samples),
      winRateRegion: null,
      selfWinRate: null,
      selfGames: null
    }
  })
}

/**
 * 这一行有没有**真的胜率数据**。
 *
 * 0 样本的行现在是留在榜里的（winRate = null），"在榜里"和"有数据"是两件事 ——
 * 算百分位池子、按名字去重挑 id 这些地方要的是后者。
 */
export function hasOverlayRateData(row: { winRate?: number | string | null }): boolean {
  return row.winRate !== null && row.winRate !== undefined && row.winRate !== ''
}

/** 样本档位判定（阈值见 {@link FEW_SAMPLES_THRESHOLD}）。 */
export function overlaySampleLevel(numGames: string | null): OverlaySampleLevel {
  const samples = overlaySampleCount(numGames)
  if (samples === null || samples <= 0) {
    return 'none'
  }
  return samples < FEW_SAMPLES_THRESHOLD ? 'few' : 'enough'
}

/** '5347' / '9.2万' / '' → 数字；拿不到就是 null（**0 是有效值，不能当成 null**）。 */
export function overlaySampleCount(numGames: string | null): number | null {
  if (numGames === null || numGames === '') {
    return null
  }
  const numeric = Number.parseInt(String(numGames).replace(/[^0-9]/g, ''), 10)
  return Number.isFinite(numeric) ? numeric : null
}

/**
 * 查一个强化的展示数据。
 *
 * **0 样本不回退全局**（用户 2026-10-17 / 2026-10-18 两次明确要求）。
 *
 * 以前英雄层这一格 0 样本就整张卡改用全局榜，注释还写着"不混着来"——
 * 它确实没混，**但也没告诉玩家现在显示的是全局**。实测：用户看到
 * 「阿克尚 × 面包和奶酪 56.81%」，那其实是**所有英雄合计**（14381 场）的胜率，
 * 阿克尚自己只有 **3 场**；2026-10-18 又看到「塔姆 × 踢踏舞 49.71%」（全局 n=187951，
 * 塔姆这一格 0 场）。玩家会因此真的去选这张牌。
 *
 * 现在：本英雄这一格有矩阵就一律走本英雄 —— 有样本照实显示真实值 + 真实样本数，
 * 0 样本就写「样本太少」（{@link overlaySlotRateText}），
 * 让玩家自己判断可信度 —— 这比替他判断"样本不足所以给看全局"更诚实。
 *
 * 只有"英雄还没识别出来"（{@link OverlaySlotSources.hasChampionStats} = false）时才走全局，
 * 并且由 scope + 徽标明确标注「全局」。
 */
export function resolveOverlaySlot(
  augmentId: number | null,
  sources: OverlaySlotSources
): OverlaySlotInfo | null {
  if (augmentId === null) {
    return null
  }
  const { hasChampionStats, championRows, globalRows, definitions } = sources
  const fromChampion = hasChampionStats
    ? championRows.find((row) => row.augmentId === augmentId)
    : undefined
  // ⚠️ 全局榜**只在英雄还没识别出来时**才是数据源。
  // 命中本英雄、但这一格 0 样本时绝不回退 —— 那是"所有英雄合计"的胜率。
  const fromBoard = hasChampionStats
    ? undefined
    : globalRows.find((row) => row.augmentId === augmentId)
  const fromDefinitions = definitions.find((row) => row.augmentId === augmentId)
  if (!fromChampion && !fromBoard && !fromDefinitions) {
    return null
  }
  const stat = fromChampion ?? fromBoard
  const hasData = stat !== undefined && hasOverlayRateData(stat)
  return {
    augmentId,
    name: fromChampion?.name || fromBoard?.name || fromDefinitions?.name || '#' + augmentId,
    rarity: fromChampion?.rarity ?? fromBoard?.rarity ?? fromDefinitions?.rarity ?? null,
    // T 级已去掉（第三方口径，快照里没有对应物）
    tier: null,
    // 全局榜的字段名是 **rank**。以前这里写成 fromBoard.winRank ——
    // 而全局榜是 buildOverlayStatRows 产出的 HextechChampionAugmentRow，根本没有 winRank 字段，
    // 于是恒 undefined、rank 恒 null、「全局 · 排名 #N」永远打不出来，只剩「—」。
    rank: fromChampion ? fromChampion.rank ?? null : fromBoard?.rank ?? null,
    // 0 样本 → null → 面板写「样本太少」（绝不拿全局值来填）
    winRate: hasData && stat ? stat.winRate : null,
    pickRate: hasData && stat ? stat.pickRate ?? null : null,
    // 本英雄口径下样本数**必须给出来**（0 也要写出来），否则玩家看不出这一格是空的。
    // 矩阵里没有这一行 = 我们这边一场都没有 = 0。
    numGames: hasChampionStats ? fromChampion?.numGames ?? '0' : fromBoard?.numGames ?? null,
    scope: hasChampionStats ? 'champion' : fromBoard ? 'global' : 'none'
  }
}

/** 「9.2万」——样本局数，超过一万按万显示；**0 也要返回 '0'**（0 样本必须写在徽标上）。 */
export function formatOverlayGames(value: string | null): string | null {
  const numeric = overlaySampleCount(value)
  if (numeric === null) {
    return null
  }
  if (numeric >= 10000) {
    return (numeric / 10000).toFixed(1) + '万'
  }
  return String(numeric)
}

/**
 * 胜率 / 选取率那一格显示什么。
 *
 * **0 样本一律「样本太少」，绝不给百分比**（用户原话：「样本太少就应该大方显示样本太少」）——
 * 以前这里显示的是**全局**胜率（49.71% 这种），玩家完全看不出那不是自己英雄的数据。
 * 1~19 场照实给真实百分比（1b0b701d 的既定行为，不回退）。
 */
export function overlaySlotRateText(info: OverlaySlotInfo, labels: OverlaySlotLabels): string {
  return overlaySampleLevel(info.numGames) === 'none'
    ? labels.tooFewSample
    : formatOverlayRate(info.winRate)
}

/**
 * 面板底部的小徽标：这一格的数据是**哪个口径**、有多少样本。
 *
 * 之前这里对胜率最高的那张写「推荐」、其余写「规模」，但数字是同一个东西（样本局数），
 * 看着像两种指标。现在统一写样本量，「推荐」由卡片上角那枚金色「最优先」徽标负责。
 *
 * 2026-10-18 起三档 + 口径（**必须一眼看出来**，这是用户困惑的根源）：
 *   0 场    → 「样本太少」（不再退化成「—」）
 *   1~19 场 → 「样本少 · 3 场」（显著标出样本少）
 *   >=20 场 → 「样本 · 5347 场」
 *   全局口径以上三档都带「全局 · 」前缀；有名次时写「全局 · 排名 #N」。
 */
export function overlaySlotBadge(info: OverlaySlotInfo, labels: OverlaySlotLabels): string {
  const level = overlaySampleLevel(info.numGames)
  const sampleText =
    level === 'none'
      ? labels.tooFewSample
      : (level === 'few' ? labels.fewSample : labels.sample) +
        ' · ' +
        (formatOverlayGames(info.numGames) ?? '0') +
        labels.gamesUnit
  if (info.scope === 'global') {
    return info.rank
      ? labels.scopeGlobal + ' · ' + labels.rank + ' #' + info.rank
      : labels.scopeGlobal + ' · ' + sampleText
  }
  return sampleText
}

/**
 * 徽标的视觉分类：全局口径换一个色调、样本少/没有样本各压一个色 ——
 * 一眼就能分清"这是我这个英雄的数据"还是"所有人的数据"，以及这个数字可不可信。
 */
export function overlaySlotBadgeClass(info: OverlaySlotInfo): string {
  if (info.scope === 'global') {
    return 'scope-global'
  }
  const level = overlaySampleLevel(info.numGames)
  if (level === 'few') {
    return 'sample-few'
  }
  return level === 'none' ? 'sample-none' : ''
}

/**
 * 面板上的百分比：拿不到值就是「—」。
 *
 * 0~1 视为小数比例（快照给的是 0~1），其余按已经是百分数处理（榜单行里是 '49.71' 这种字符串）。
 * ⚠️ 0 样本那一格**不该走到这里** —— 它由 {@link overlaySlotRateText} 写成「样本太少」，
 * 显示 0.00% 等于报了一个假数据。
 */
export function formatOverlayRate(value: number | string | null | undefined): string {
  const numeric = overlayRateNumber(value)
  if (!Number.isFinite(numeric)) {
    return '—'
  }
  return (numeric <= 1 ? numeric * 100 : numeric).toFixed(2) + '%'
}

function overlayRateNumber(value: number | string | null | undefined): number {
  if (value === null || value === undefined || value === '') {
    return Number.NEGATIVE_INFINITY
  }
  const numeric = typeof value === 'number' ? value : Number.parseFloat(value)
  return Number.isFinite(numeric) ? numeric : Number.NEGATIVE_INFINITY
}
