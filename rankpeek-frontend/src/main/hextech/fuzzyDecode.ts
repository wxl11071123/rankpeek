/**
 * 模糊解码：在约束解码之上，允许「切分位数与名字字数对不上」和「个别字读错」。
 *
 * 为什么需要（实测的失败形态）：
 *   1. 切字估成 7 格、真名 6 字 —— 严格解码按 byLength 取候选，一个都取不到，整条废。
 *   2. 名字 7 字、某一格被切没了 —— scoreCells 里 cnt !== want 直接 continue，整条废。
 *   3. 单字误认（"最万用的瞄准镜" 读成 "最方用的喵准镜"）—— 严格解码其实能靠软打分纠正，
 *      但一旦总分掉到门槛以下就整条不显示。
 *
 * 做法：把"格子序列"与"名字字符序列"做带 gap 的动态规划对齐。
 *   - 多出来的格子 = 删除（gap），少掉的字符 = 插入（gap），每个 gap 记一次惩罚。
 *   - 只在 gap 数 <= maxGaps 时才算合法候选。
 *   - 分数仍按「匹配上的字数」归一化，单位与严格解码一致，所以原有的
 *     NAME_SCORE / LOOSE_SCORE / MARGIN 三个门槛可以原样复用。
 *
 * 产品红线不变：不满足门槛就不显示。模糊不是"随便猜一个"，是"把本该认出的名字救回来"。
 */

const SKIP_CHARS = new Set([
  '，', '。', '！', '？', '、', '；', '：', '…', '—', '·',
  '「', '」', '『', '』', '（', '）', '《', '》', ' ', '-', '_'
])

export interface AlignResult {
  /** 匹配上的字数 */
  matched: number
  /** 总 gap 数（插入 + 删除） */
  gaps: number
  /** 求和后的对数概率（含 gap 惩罚） */
  total: number
  /** total / matched，与严格解码同单位 */
  avg: number
}

/**
 * 单个候选名字与格子序列的对齐全过程。
 *
 * @param lpArr   每格的 log 概率向量；null 表示这一格没有墨迹
 * @param name    候选名字
 * @param charIndex 字 -> 下标
 * @param gapPenalty 每个 gap 的惩罚（负值）
 * @param maxGaps 允许的最大 gap 数
 */
export function alignName(
  lpArr: Array<Float32Array | null>,
  name: string,
  charIndex: Map<string, number>,
  gapPenalty: number,
  maxGaps: number
): AlignResult | null {
  const nc = lpArr.length
  if (nc === 0 || name.length === 0) return null

  // 参与对齐的字符（跳过标点/空格）：但位置必须保留，所以记下标
  const chars = name.split('')
  const nk = chars.length
  if (Math.abs(nc - nk) > maxGaps) return null

  const NEG = -1e9
  // dp[j] = 处理到当前格子为止、匹配到第 j 个字符时的最优 (total, gaps, matched)
  const total = new Float64Array(nk + 1).fill(NEG)
  const gaps = new Int32Array(nk + 1)
  const matched = new Int32Array(nk + 1)
  total[0] = 0

  for (let i = 0; i < nc; i++) {
    const lp = lpArr[i]
    const nextTotal = new Float64Array(nk + 1).fill(NEG)
    const nextGaps = new Int32Array(nk + 1)
    const nextMatched = new Int32Array(nk + 1)
    for (let j = 0; j <= nk; j++) {
      if (total[j] <= NEG) continue
      // ① 这一格当 gap（多出来的格子）
      {
        const g = gaps[j] + 1
        if (g <= maxGaps && total[j] + gapPenalty > nextTotal[j]) {
          nextTotal[j] = total[j] + gapPenalty
          nextGaps[j] = g
          nextMatched[j] = matched[j]
        }
      }
      // ② 这一格匹配下一个字符
      if (j < nk) {
        const ch = chars[j]
        const ci = charIndex.get(ch)
        const usable = lp && ci !== undefined
        if (SKIP_CHARS.has(ch)) {
          // 标点：不计分，但占位（对齐要正确推进）
          if (total[j] > nextTotal[j + 1]) {
            nextTotal[j + 1] = total[j]
            nextGaps[j + 1] = gaps[j]
            nextMatched[j + 1] = matched[j]
          }
        } else if (usable) {
          const v = total[j] + lp![ci!]
          if (v > nextTotal[j + 1]) {
            nextTotal[j + 1] = v
            nextGaps[j + 1] = gaps[j]
            nextMatched[j + 1] = matched[j] + 1
          }
        }
      }
    }
    total.set(nextTotal); gaps.set(nextGaps); matched.set(nextMatched)
  }

  // 收尾：名字里剩下的字符全部当 gap
  let best: AlignResult | null = null
  for (let j = 0; j <= nk; j++) {
    if (total[j] <= NEG) continue
    const rest = nk - j
    const g = gaps[j] + rest
    if (g > maxGaps) continue
    const t = total[j] + rest * gapPenalty
    const m = matched[j]
    if (m === 0) continue
    const avg = t / m
    if (!best || avg > best.avg) best = { matched: m, gaps: g, total: t, avg }
  }
  return best
}

export interface FuzzyScored {
  name: string
  avg: number
  second: number
  n: number
  gaps: number
  matched: number
}

/**
 * 在所有候选名字里做模糊打分，返回最优与次优的 avg。
 *
 * @param allNames 全量名字表（不按字数预筛，由 alignName 内部用 maxGaps 卡住）
 */
export function scoreFuzzy(
  lpArr: Array<Float32Array | null>,
  allNames: string[],
  charIndex: Map<string, number>,
  gapPenalty: number,
  maxGaps: number
): FuzzyScored | null {
  let best: FuzzyScored | null = null
  let runnerUp = -Infinity
  for (const nm of allNames) {
    const r = alignName(lpArr, nm, charIndex, gapPenalty, maxGaps)
    if (!r) continue
    if (!best || r.avg > best.avg) {
      if (best) runnerUp = Math.max(runnerUp, best.avg)
      best = { name: nm, avg: r.avg, second: 0, n: lpArr.length, gaps: r.gaps, matched: r.matched }
    } else if (r.avg > runnerUp) {
      runnerUp = r.avg
    }
  }
  if (best) best.second = runnerUp
  return best
}
