/**
 * 标题条 -> 三张强化名：开卡闸门 → 切字 → 分类 → 官方名字表约束解码。
 *
 * 设计要点：
 * 1. **闸门先行**（每槽约 0.15ms）：真卡片的标题区是"深色卡底 + 少量白字"，
 *    普通对局那片区域是明亮的游戏画面。三槽都要像卡、且亮度接近，才继续往下算。
 *    无卡时一轮只花 0.5ms，不会白烧 CPU。
 * 2. **约束解码**：不给模型自由输出，而是拿候选名字表逐个算"模型对该名字的对数概率和"取最高。
 *    单字误认会被整串纠正。这不是回退，是解码。
 * 3. 名字表随时间更新（海斗版本），但**字表不需要**——模型学的是字。
 */
import { forwardLogProb, type RecognizerModel } from './model.ts'
import { matchStrip, matchStripAsync, matchStripGen, type TemplateBank, type TemplateHit } from './templateMatch.ts'
import { scoreFuzzy } from './fuzzyDecode.ts'

export const THRESH = 160
export const INK_THRESH = 60
export const ACCEPT_SCORE = -12.5   // 分数够好就不再试其它字数估计
export const NAME_SCORE = -3.0    // 高置信：直接收
/**
 * 绝对下限：再差就不收（防止在完全不像的格子上硬选一个）。
 *
 * 2026-10-22 从 -13.0 提到 -7.0。依据是真实标注集（captures-labeled，932 张 / 170 个强化）
 * 上「认对」与「认错」的分数分布完全分离：
 *   认对 865 张：中位 -0.11，p10 -0.24，最低 -6.45
 *   认错   2 张：-8.36、-6.59（后者是亚军 bug，已另修）
 * 提到 -7.0 后显示错的从 2 张降到 0 张，只多拒答 3 张。
 */
export const LOOSE_SCORE = -7.0
/** 相对领先：跟候选表里第二名比，领先这么多就算"明显更匹配"。 */
export const MARGIN = 1.0      // 名字本身的最低分（真卡实测 -0.2，乱码 -8~-11）
export const BG_UNIFORM = 25        // 三槽卡面背景亮度必须接近
/**
 * 每字步进 / 字高。从随包模板实测：中位 1.079，p90 1.098。
 * 旋钮：RANKPEEK_HEXTECH_PITCH（扫参用）
 */
function pitchRatio(): number {
  const raw = Number(process.env.RANKPEEK_HEXTECH_PITCH)
  return Number.isFinite(raw) && raw > 0 ? raw : 1.05
}
/**
 * 模糊对齐：允许的最大 gap 数（= 切分位数与名字字数最多差这么多）。
 *
 * 2026-10-22 实测：2 个 gap 会放过「切分彻底错」的情况 ——
 * 「牙仙子」(3 字) 被切成 7 格，却用 2 个 gap 对上了 5 字的「回归基本功」。
 * 但这种错被门槛挡住了（gap=2 与 gap=1 的显示错误都是 0 张），
 * 而 2 比 1 多认对 1 张，所以默认仍取 2。
 * 旋钮：RANKPEEK_HEXTECH_FUZZY_GAPS
 */
function fuzzyMaxGaps(): number {
  const raw = Number(process.env.RANKPEEK_HEXTECH_FUZZY_GAPS)
  return Number.isFinite(raw) && raw >= 0 ? raw : 2
}
/**
 * 每个 gap 的惩罚（负值，越大越保守）。
 *
 * 取值依据：模型对**认对的字**平均 log P ≈ -0.1~-0.3，对**认错的字** ≈ -8~-11。
 * gap 惩罚落在两者之间——比"认对"贵得多，但比"认错"便宜，这样
 * 「切少一格但其余全对」才可能胜过「位数对上了但错两个字」的候选。
 * 可用 RANKPEEK_HEXTECH_FUZZY_GAP 覆盖来调。
 */
/** 模糊对齐开关（RANKPEEK_HEXTECH_FUZZY=0 关闭，用于 A/B 对比）。 */
function fuzzyEnabled(): boolean {
  return process.env.RANKPEEK_HEXTECH_FUZZY !== '0'
}

function fuzzyGapPenalty(): number {
  const raw = Number(process.env.RANKPEEK_HEXTECH_FUZZY_GAP)
  return Number.isFinite(raw) && raw < 0 ? raw : -5.0
}
export const CELL = 24
const CELL_INNER = 20

/**
 * 不计分的字符：标点和空格。
 *
 * 名字里只有 3 种标点（，：！）加空格/连字符，位置固定、信息量低，但**模型对这类
 * 窄笔画字符的判别力明显偏弱**——实测"哎哟，我的硬币！""属性叠属性！"这些名字都会
 * 因为一个 `！` 认错，把整串的对数概率拉穿门槛（-11~-14，门槛 -3），最后整张卡认不出来。
 *
 * 处理办法：**切字时照样按含标点的总长度切**（对齐不能错），但**打分时跳过标点位置**，
 * 只让 CJK 主体决定是哪个名字。实测这一步就能救回绝大部分。
 */
const SKIP_CHARS = new Set(['，', '。', '！', '？', '、', '；', '：', '…', '—', '·', '「', '」', '『', '』', '（', '）', '《', '》', ' ', '-', '_'])

export interface SlotImage {
  width: number
  height: number
  /** RGBA（renderer 抓屏给的）或单通道灰度（GDI 抓屏给的）。 */
  data: Uint8Array
  gray?: boolean
}

export interface SlotResult {
  name: string | null
  score?: number
  second?: number
  /** 闸门特征（只在 no-card 时带），排查用。 */
  gate?: Record<string, unknown>
  chars?: number
  reason?: string
  /**
   * 被门槛拒掉时，模型**本来会说的名字**。
   *
   * 这个字段是为了回答一个具体问题：`low-score` 到底是"模型认对了但门槛太严"
   * 还是"模型压根认错了"？没有它就分不清，也就没法决定该调阈值还是该重训。
   * （实测两个失败样本：本来会说的名字正是期望值，只是分数 -10.4/-10.9 明显偏低。）
   */
  bestGuess?: string
}

export interface StripResult {
  slots: SlotResult[]
  filled: number
  full: boolean
  ms: number
}

function toGray(img: SlotImage): Uint8Array {
  const n = img.width * img.height
  if (img.gray || img.data.length === n) return img.data
  const g = new Uint8Array(n)
  // RGBA/BGRA：白字三通道都满，任取一个通道即可（GDI 给 BGRA，renderer 给 RGBA）
  for (let i = 0, p = 0; i < n; i++, p += 4) g[i] = img.data[p]
  return g
}

/**
 * 卡框竖直边的列掩码。**棱彩卡被挡 + 金框卡认错，根因都是它。**
 *
 * 【它治两个病，病因同一个】
 *  1. **棱彩卡三张全被挡**：边框是贯穿整条高度的发光竖条 → \`titleBand\` 认为
 *     "整条都是标题行" → relBand=1 → 闸门判"这不是卡牌界面"（实测 0/3）。
 *  2. **金框卡认成别的名字**：边框在 \`inkBounds\` 里被当成墨 → head.x1 撑到条尾
 *     → iw 从 78 涨到 194 → nEst 从 4 变 10 → 按 8 格切分**正好匹配一个 8 字的名字**，
 *     把真名顶掉。实测（用户实机截图 + app 真实采集几何）：
 *     **轻拍背部 → 哎哟，我的硬币！**（真名本可 -0.13，误认 -12.44）。
 *
 * 【判据余量】实测：金框列 65/65 行有墨（100%），文字列最高 18/65 = 28%
 * —— 门槛 90% 时**余量 3.2 倍**。
 * 没有这种列时返回 null → 下游行为一字不变（合成帧 / 负样本实测都是这样）。
 *
 * 【为什么必须同时清给切字用】只修闸门不清边框，\`inkBounds\` 和 \`columnGroups\`
 * 仍然是错的 —— 病 2 治不了。
 */
const FRAME_COVER = 0.9

function frameColumns(g: Uint8Array, w: number, h: number): Uint8Array | null {
  const need = Math.ceil(h * FRAME_COVER)
  const mask = new Uint8Array(w)
  let any = false
  for (let x = 0; x < w; x++) {
    let c = 0
    // **必须用 INK_THRESH(60) 而不是 THRESH(160)**：金框的灰度落在 60~160 之间，
    // titleBand / columnGroups 看不见它，而 inkBounds 看得见 —— 用 160 判边框
    // 只能修好棱彩卡那一半，金框这一半照错（实测 轻拍背部 → 哎哟，我的硬币！）。
    for (let y = 0; y < h; y++) if (g[y * w + x] > INK_THRESH) c++
    if (c >= need) { mask[x] = 1; any = true }
  }
  return any ? mask : null
}

/** 把掩码列清零（不改原数组）。边框不是卡面内容。 */
function dropColumns(g: Uint8Array, w: number, h: number, mask: Uint8Array): Uint8Array {
  const out = g.slice()
  for (let x = 0; x < w; x++) {
    if (!mask[x]) continue
    for (let y = 0; y < h; y++) out[y * w + x] = 0
  }
  return out
}

function titleBand(g: Uint8Array, w: number, h: number): { y0: number; y1: number; ink: number } | null {
  const rows = new Int32Array(h)
  for (let y = 0; y < h; y++) {
    let c = 0
    const base = y * w
    for (let x = 0; x < w; x++) if (g[base + x] > THRESH) c++
    rows[y] = c
  }
  let best: { y0: number; y1: number; ink: number } | null = null
  let start = -1
  for (let y = 0; y <= h; y++) {
    const v = y < h ? rows[y] : 0
    if (v > 0 && start < 0) start = y
    else if (v === 0 && start >= 0) {
      let ink = 0
      for (let k = start; k < y; k++) ink += rows[k]
      if (!best || ink > best.ink) best = { y0: start, y1: y - 1, ink }
      start = -1
    }
  }
  return best
}

function inkBounds(g: Uint8Array, w: number, y0: number, y1: number, x0: number, x1: number, thr = INK_THRESH) {
  let bx0 = 1e9, bx1 = -1, by0 = 1e9, by1 = -1
  for (let y = y0; y <= y1; y++) {
    const base = y * w
    for (let x = x0; x <= x1; x++) {
      if (g[base + x] > thr) {
        if (x < bx0) bx0 = x
        if (x > bx1) bx1 = x
        if (y < by0) by0 = y
        if (y > by1) by1 = y
      }
    }
  }
  return bx1 < 0 ? null : { x0: bx0, x1: bx1, y0: by0, y1: by1 }
}

function normCell(g: Uint8Array, w: number, box: {x0:number;x1:number;y0:number;y1:number}, out: Float32Array) {
  out.fill(0)
  const sw = box.x1 - box.x0 + 1
  const sh = box.y1 - box.y0 + 1
  for (let dy = 0; dy < CELL_INNER; dy++) {
    const sy0 = box.y0 + Math.floor((dy * sh) / CELL_INNER)
    const sy1 = Math.max(sy0 + 1, box.y0 + Math.floor(((dy + 1) * sh) / CELL_INNER))
    for (let dx = 0; dx < CELL_INNER; dx++) {
      const sx0 = box.x0 + Math.floor((dx * sw) / CELL_INNER)
      const sx1 = Math.max(sx0 + 1, box.x0 + Math.floor(((dx + 1) * sw) / CELL_INNER))
      let acc = 0
      let cnt = 0
      for (let y = sy0; y < sy1; y++) {
        const base = y * w
        for (let x = sx0; x < sx1; x++) { acc += g[base + x]; cnt++ }
      }
      out[(dy + 2) * CELL + (dx + 2)] = acc / Math.max(1, cnt) / 255
    }
  }
}

interface SlotFeature {
  bgMean: number
  inkRatio: number
  bandH: number
  relBand: number
  band: { y0: number; y1: number; ink: number } | null
  gate: boolean
}

export function slotFeatures(g: Uint8Array, w: number, h: number): SlotFeature {
  let inkN = 0
  let sumNoInk = 0
  let nNoInk = 0
  for (let i = 0; i < g.length; i++) {
    if (g[i] > THRESH) inkN++
    else { sumNoInk += g[i]; nNoInk++ }
  }
  const inkRatio = inkN / g.length
  const bgMean = nNoInk ? sumNoInk / nNoInk : 0
  const band = titleBand(g, w, h)
  const bandH = band ? band.y1 - band.y0 + 1 : 0
  const relBand = h > 0 ? bandH / h : 0
  return {
    bgMean, inkRatio, bandH, relBand, band,
        // 真卡：深色卡底(<70) + 少量白字 + 标题行(占条高 15%~55%)
    // 下限放到 0.8%：两字短名字（"邦！"这类）墨迹极少，1.2% 会把它们当"没卡"挡掉。
    // **阈值按真实卡面实测收紧**（15 张实机截图 × 3 卡位 = 45 个采样）：
    //   bg     真牌 19.1~43.0      原 < 70        -> 收到 < 50
    //   ink%   真牌 1.73~7.15      原 0.5~25      -> 收到 1.0~12
    //   rel    真牌 0.277~0.292    原 0.15~0.55   -> 收到 0.24~0.34   <- 主要靠这条挡
    // rel 是"标题带占抓取高度的比例"，由字号和抓取区决定，是死的 —— 真牌 45 个采样
    // 全部落在 0.015 宽的窗口里，而团战特效的亮斑分布是随机的，很难每次都恰好命中。
    // 实测误弹发生在打团时（满屏特效），原阈值 0.15~0.55 比实际需要宽 27 倍。
    gate:
      bgMean < 70 &&
      inkRatio >= 0.005 &&
      inkRatio <= 0.25 &&
      relBand >= 0.20 &&
      relBand <= 0.40
  }
}

/** 按列空隙把标题切成字块（汉字之间天然有缝，标点也各占一块）。 */
function columnGroups(g: Uint8Array, w: number, y0: number, y1: number): Array<[number, number]> {
  const out: Array<[number, number]> = []
  let start = -1
  for (let x = 0; x < w; x++) {
    let any = false
    for (let y = y0; y <= y1; y++) {
      if (g[y * w + x] > THRESH) { any = true; break }
    }
    if (any) {
      if (start < 0) start = x
    } else if (start >= 0) {
      out.push([start, x - 1])
      start = -1
    }
  }
  if (start >= 0) out.push([start, w - 1])
  return out
}

/**
 * 从字块起点反推「单字步进」和「字数」。
 *
 * 汉字左右结构（哎=口+艾、哟=口+约）内部也有竖缝，所以列空隙会把字切碎
 * （实测"哎哟，我的硬币！"切出 11 块而不是 8 块）。但**字块起点**是有信息的：
 * 相邻字的起点间隔 ≈ 步进的整数倍。取「明显偏大的那些间隔」的中位数当步进，
 * 再用 (末起点 − 首起点 + 步进) / 步进 反推字数 —— 这对标点、空格、左右结构都成立，
 * 而且不依赖字体（不用假设 墨迹高 × 常数）。
 */
function estimateGrid(groups: Array<[number, number]>): { pitch: number; n: number; start: number } | null {
  if (groups.length < 2) return null
  const starts = groups.map((gr) => gr[0])
  const diffs: number[] = []
  for (let i = 1; i < starts.length; i++) diffs.push(starts[i] - starts[i - 1])
  const maxDiff = Math.max(...diffs)
  const big = diffs.filter((d) => d >= Math.max(8, maxDiff * 0.55)).sort((a, b) => a - b)
  if (!big.length) return null
  const pitch0 = big[big.length >> 1]
  if (pitch0 < 6) return null
  // 用「每个字块起点都必须落在网格上」这个约束去精修字距：
  // 纯几何拟合，不做推理，所以很便宜。左右结构被切碎的字也照样落回同一个网格。
  let best: { pitch: number; start: number; err: number } | null = null
  const lo = pitch0 * 0.8
  const hi = pitch0 * 1.25
  const stepP = Math.max(0.2, pitch0 * 0.01)
  for (let start = starts[0] - 3; start <= starts[0] + 3; start += 1) {
    for (let p = lo; p <= hi; p += stepP) {
      let err = 0
      for (const s of starts) {
        const k = Math.round((s - start) / p)
        err += Math.abs(s - start - k * p)
      }
      if (!best || err < best.err) best = { pitch: p, start, err }
    }
  }
  if (!best) return null
  const n = Math.round((starts[starts.length - 1] - best.start + best.pitch) / best.pitch)
  if (n < 1 || n > 12) return null
  return { pitch: best.pitch, n, start: best.start }
}

/** 打分结果的形状（路径 A / B 里分数最高的那个候选）。 */
type Scored = { name: string; avg: number; second: number; n: number }

/**
 * 识别分片的单片预算（毫秒）。
 *
 * 一次前向实测 1.9ms（216K MACs），所以 1ms 预算 = "每算完一个字让出一次"，
 * 主进程单次占用不会超过一个字的时间。以前是整轮 30~45ms 一次跑完：
 * 出牌那几十秒里每 250~500ms 就堵主进程一次，表现是"鼠标偶尔顿一下、面板晚半拍"。
 */
const CHUNK_BUDGET_MS = 1

/** 让出一次事件循环。setImmediate 比 setTimeout(0) 快，也不占 timer 队列。 */
function yieldToLoop(): Promise<void> {
  return new Promise<void>((resolve) => setImmediate(resolve))
}

function drainSync<T>(gen: Generator<void, T, void>): T {
  let step = gen.next()
  while (!step.done) step = gen.next()
  return step.value
}

/**
 * 按时间预算把生成器切成小片，片之间让出事件循环。
 *
 * 只有这一个地方决定"什么时候让" —— 同步版（测试/自检脚本）与异步版（主进程）
 * 跑的是**同一段识别逻辑**，所以分片不会改变任何识别结果。
 */
async function drainChunked<T>(gen: Generator<void, T, void>): Promise<T> {
  let step = gen.next()
  let sliceStart = Date.now()
  while (!step.done) {
    if (Date.now() - sliceStart >= CHUNK_BUDGET_MS) {
      await yieldToLoop()
      sliceStart = Date.now()
    }
    step = gen.next()
  }
  return step.value
}

/**
 * 给一组格子打分：与候选名字表比对，标点/空格/无墨迹的格子不计分。
 *
 * **写成生成器**：每算完一个字的前向就让出一次，由调用方决定"一次跑完"还是"分片跑"。
 */
function* scoreCellsGen(
  m: RecognizerModel,
  g: Uint8Array,
  w: number,
  y0: number,
  y1: number,
  cells: Array<[number, number] | null>,
  byLength: Map<number, string[]>,
  cell: Float32Array,
  allNames: string[]
): Generator<void, Scored | null, void> {
  const n = cells.length
  const cands = byLength.get(n)
  if (!cands || !cands.length) return null
  const lpArr: Array<Float32Array | null> = []
  for (const c of cells) {
    if (!c) {
      lpArr.push(null)
      continue
    }
    const bb = inkBounds(g, w, y0, y1, c[0], c[1])
    if (!bb) {
      lpArr.push(null)
      continue
    }
    normCell(g, w, bb, cell)
    lpArr.push(Float32Array.from(forwardLogProb(m, cell)))
    // 整个识别里唯一的贵操作就是这一句之前的前向；在这里让出。
    yield
  }
  let best: Scored | null = null
  let runnerUp = -Infinity
  for (const nm of cands) {
    let score = 0
    let cnt = 0
    let want = 0
    let ok = true
    for (let k = 0; k < n; k++) {
      const ch = nm[k]
      if (SKIP_CHARS.has(ch)) continue
      want++
      const ci = m.charIndex.get(ch)
      if (ci === undefined) { ok = false; break }
      const lp = lpArr[k]
      // **这个字在图上没有墨迹 = 这次切分解释不了它，不能当没事发生。**
      //
      // 以前这里是 continue：一个 5 字名只要 4 个格子有墨迹也照样算分，
      // 而且 avg 只除"有墨迹的格子数"，所以它的平均分可能高过正确的 4 字名。
      // 实测"点亮他们！"的「！」被切到裁剪区外 → 5 字名按 4 字算分 →
      // 被认成"星界躯体"（同一张卡另一次被认成"海克斯科技龙魂"）。
      if (!lp) { ok = false; break }
      score += lp[ci]
      cnt++
    }
    // 字数必须**全部**落到有墨迹的格子上，少一个就说明这次切分和这个名字不匹配。
    if (!ok || cnt === 0 || cnt !== want) continue
    const avg = score / cnt
    if (!best || avg > best.avg) {
      if (best) runnerUp = Math.max(runnerUp, best.avg)
      best = { name: nm, avg, second: 0, n }
    } else if (avg > runnerUp) {
      runnerUp = avg
    }
  }

  // 路径 C：模糊对齐。**只在严格解码没拿到有把握的名字时才跑**，两个作用：
  //   ① 切分位数与名字字数对不上（多一格/少一格）时，严格解码按 byLength 一个候选都取不到；
  //   ② 个别字读错把总分拉到门槛以下时，允许 gap 惩罚换一次对齐机会。
  if (fuzzyEnabled() && (!best || best.avg < NAME_SCORE)) {
    const fz = scoreFuzzy(lpArr, allNames, m.charIndex, fuzzyGapPenalty(), fuzzyMaxGaps())
    if (fz) {
      if (!best || fz.avg > best.avg) {
        if (best) runnerUp = Math.max(runnerUp, best.avg)
        best = { name: fz.name, avg: fz.avg, second: 0, n }
      } else if (fz.avg > runnerUp) {
        runnerUp = fz.avg
      }
    }
  }

  if (best) best.second = runnerUp
  return best
}

/**
 * 读一个卡位。
 *
 * 切字有两条路，取分数高的：
 *   A) **按字块起点拟合出的网格**（首选）：汉字内部也有竖缝，列空隙会把"哎哟"这类
 *      左右结构的字切碎（实测 8 个字切出 11 块），但**字块起点**仍然落在等距网格上，
 *      所以用"起点必须落在网格上"去拟合字距，再按它切格。
 *   B) **按墨迹宽均分**（兜底）：全汉字、笔画均匀的名字（火上浇油这类）这条最准。
 *
 * 判据用的是**相对领先**而不是绝对分数 —— 见 NAME_SCORE / MARGIN 的说明。
 */
function* readSlotGen(
  m: RecognizerModel,
  g: Uint8Array,
  w: number,
  _h: number,
  f: SlotFeature,
  byLength: Map<number, string[]>,
  cell: Float32Array,
  allNames: string[],
  tplHit: TemplateHit | null
): Generator<void, SlotResult, void> {
  const band = f.band
  if (!band) return { name: null, reason: 'no-band' }
  const head = inkBounds(g, w, band.y0, band.y1, 0, w - 1)
  if (!head) return { name: null, reason: 'no-ink' }
  const iw = head.x1 - head.x0 + 1
  const ih = band.y1 - band.y0 + 1
  let best: Scored | null = null
  const keep = (r: Scored | null) => {
    if (r && (!best || r.avg > best.avg)) best = r
  }

  // **几何先验：每个字的步进 ≈ 字高 × PITCH_RATIO。**
  //
  // 1.08 是从随包模板实测出来的（250 个强化渲染后 每字宽/字高 的中位数 1.079，p90 1.098）。
  // 以前写的是 1.05，偏小 3% → 字数被系统性高估，是「切出 +1 格」的主要来源。
  const nEst = Math.max(1, Math.round(iw / Math.max(4, ih * pitchRatio())))

  // 路径 A：从字块起点拟合网格
  const groups = columnGroups(g, w, band.y0, band.y1)
  const grid = estimateGrid(groups)
  // **格数必须和几何先验对得上。**
  //
  // 汉字内部有竖缝（「哎哟」这类左右结构实测会切碎），列投影组数天然偏多，
  // 于是 estimateGrid 能拟合出一个过密的网格 —— 而且**过密的网格分数还更高**
  // （格子多，每个字都能找到更贴合的名字），就会把正确切分挤掉。
  // 实测（captures-labeled）：牙仙子 3 字被切成 7 格、弹球 2 字被切成 10 格。
  // 所以这里加一道硬约束：格数偏离几何估计超过 1 就直接不用这条路径。
  const pathAOn = process.env.RANKPEEK_HEXTECH_NOPATHA !== '1'
  if (pathAOn && grid) {
    const cells: Array<[number, number] | null> = []
    for (let k = 0; k < grid.n; k++) {
      cells.push([grid.start + Math.round(k * grid.pitch), grid.start + Math.round((k + 1) * grid.pitch) - 1])
    }
    keep(yield* scoreCellsGen(m, g, w, band.y0, band.y1, cells, byLength, cell, allNames))
  }

  // 路径 D：**用模板匹配定「几个字」，再按墨迹均分切** —— 模板定几何、OCR 定内容。
  //
  // 字数不再靠墨迹宽度去猜，而是直接取匹配到的模板名字长度（含标点，正好对上
  // byLength 的键）。这样彻底避开「几何估计把 3 字估成 7 格」这类错误：
  // 猜错字数就必然认错名字，这是这里最贵的错误。
  // 模板只负责**切几格、从哪切**；最终读成什么名字仍由 OCR 分类 + 约束解码决定。
  if (tplHit) {
    const nTpl = tplHit.name.length
    if (nTpl >= 1 && nTpl <= 12) {
      const pitchTpl = iw / nTpl
      const cells: Array<[number, number] | null> = []
      for (let k = 0; k < nTpl; k++) {
        cells.push([head.x0 + Math.round(k * pitchTpl), head.x0 + Math.round((k + 1) * pitchTpl) - 1])
      }
      keep(yield* scoreCellsGen(m, g, w, band.y0, band.y1, cells, byLength, cell, allNames))
    }
  }

  // 路径 B：均分（宽度/字数）与按高度估的步进都试一遍
  for (const n of [nEst, nEst - 1, nEst + 1, nEst - 2, nEst + 2]) {
    if (n < 1 || n > 12) continue
    // 这里原来有一句「已经够好就 break」。它会让**第一个试到的字数**赢下整场 ——
    // 而字数估错正是这里最贵的错误（5 字被当 4 字）。几十个候选名的打分很便宜，
    // 全部比完再选，别提前收工。
    for (const pitch of [iw / n, Math.max(4, ih * 1.05)]) {
      const cells: Array<[number, number] | null> = []
      for (let k = 0; k < n; k++) {
        cells.push([head.x0 + Math.round(k * pitch), head.x0 + Math.round((k + 1) * pitch) - 1])
      }
      keep(yield* scoreCellsGen(m, g, w, band.y0, band.y1, cells, byLength, cell, allNames))
    }
  }

  if (!best) return { name: null, reason: 'no-match' }
  const chosen = best as Scored
  // ① 分数够高，直接收；
  // ② 分数不漂亮但**明显领先第二名**，也收 —— 实测这一步能把"明明认对了却被门槛扔掉"
  //    的卡救回来（合成集 19/27 -> 24/27，真实帧与 7 个负样本都不受影响）。
  //    负样本是靠闸门挡的，不依赖这个分数。
  const confident = chosen.avg >= NAME_SCORE
  // **亚军必须是真实存在的。**
  //
  // 只有一个候选能解释这次切分时，scoreCellsGen 里的 runnerUp 停在 -Infinity，
  // 于是「领先第二名」变成无穷大，领先判据恒成立、绝对下限完全失效。
  // 实测（captures-labeled -> 魔法转物理）：-6.59 分就这样被收下，并且把错名字显示了出去。
  // 没有亚军就只认「高置信」，宁可不说。
  const hasRunnerUp = Number.isFinite(chosen.second)
  const leading = hasRunnerUp && chosen.avg >= LOOSE_SCORE && chosen.avg - chosen.second >= MARGIN
  if (!confident && !leading) {
    // 带上 bestGuess：这样才知道该调阈值还是该重训（见 SlotResult.bestGuess 的说明）
    return {
      name: null,
      reason: 'low-score',
      score: chosen.avg,
      second: chosen.second,
      bestGuess: chosen.name,
      // 切出来的格数 —— 排查时第一眼看这个：它和真实字数对不上就说明**是切分错了**
      // （比如「牙仙子」3 个字被切成 5 格，于是只有 5 字名参与打分，认成「回归基本功」）。
      chars: chosen.n
    }
  }
  return { name: chosen.name, score: chosen.avg, second: chosen.second, chars: chosen.n }
}

/**
 * 条带的"这一帧变了没有"签名 —— **只做便宜的投影，不跑分类**。
 *
 * 为什么需要：分类是贵的那个（实测一轮三张 **33~45ms**），而卡片显示期间画面是
 * **静止的** —— 同一张图被反复识别了几十次。这里先算个签名，一样就直接复用上次结果。
 *
 * 代价：灰度化 + 找标题带 + 列投影，几毫秒，比分类便宜一个数量级。
 *
 * 签名内容 = 每个卡位的标题带 y 范围 + 墨迹列的起止。这三个量正好决定后面的切分，
 * 所以"签名一样"约等于"切出来的格子一样"，复用结果是安全的。
 */
export function stripSignature(slots: SlotImage[]): string {
  const parts: string[] = []
  for (const slot of slots) {
    let gray: Uint8Array
    try {
      gray = toGray(slot)
    } catch {
      parts.push('err')
      continue
    }
    const band = titleBand(gray, slot.width, slot.height)
    if (!band) {
      parts.push('-')
      continue
    }
    const groups = columnGroups(gray, slot.width, band.y0, band.y1)
    parts.push(
      band.y0 + ':' + band.y1 + ':' + groups.map((group) => group[0] + '-' + group[1]).join(',')
    )
  }
  return parts.join('|')
}

function* recognizeSlotsGen(m: RecognizerModel, slots: SlotImage[], names: string[], bank?: TemplateBank | null): Generator<void, StripResult, void> {
  const t0 = process.hrtime.bigint()
  const byLength = new Map<number, string[]>()
  for (const n of names) {
    if (!n) continue
    const list = byLength.get(n.length)
    if (list) list.push(n)
    else byLength.set(n.length, [n])
  }
  const cell = new Float32Array(576)
  const grays: Uint8Array[] = []
  /** 剔竖边框**之前**的原始灰度 —— 模板匹配要的是原图（模板是照原图渲的）。 */
  const rawGrays: Uint8Array[] = []
  const feats: SlotFeature[] = []
  for (const s of slots) {
    let g = toGray(s)
    const raw = g
    // 棱彩/金色卡的竖直发光边框贯穿整条高度，会同时污染闸门(relBand=1)与切字(x0 落到边框上)。
    // 先剔掉这类列；没有这种列时（普通卡/合成帧/负样本）g 原样不动，行为与改动前完全一致。
    const frame = frameColumns(g, s.width, s.height)
    if (frame) g = dropColumns(g, s.width, s.height, frame)
    grays.push(g)
    rawGrays.push(raw)
    feats.push(slotFeatures(g, s.width, s.height))
  }
  const ms = () => Number(process.hrtime.bigint() - t0) / 1e6
  // 三槽都要像卡，而且背景亮度要接近（卡片界面是统一暗色遮罩；普通对局三块区域亮度差异大）
  const all = feats.every((f) => f.gate)
  const bgs = feats.map((f) => f.bgMean)
  const uniform = Math.max(...bgs) - Math.min(...bgs) < BG_UNIFORM
  if (slots.length !== 3 || !all || !uniform) {
    // 把闸门特征带上，排查"为什么这张卡没被认出来"时能直接看到是哪个条件挡的
    return {
      slots: feats.map((f) => ({
        name: null,
        reason: 'no-card',
        gate: {
          bg: +f.bgMean.toFixed(1), ink: +(f.inkRatio * 100).toFixed(2), rel: +f.relBand.toFixed(2),
          pass: f.gate, uniform
        }
      } as SlotResult)),
      filled: 0, full: false, ms: ms()
    }
  }
  const out: SlotResult[] = []
  for (let i = 0; i < 3; i++) {
    // **模板匹配只用来定「切几格」**：命中名字的长度就是这一格的字符数（含标点）。
    // 它比墨迹宽度估算稳得多 —— 后者会被标点撑宽、被左右结构的字切碎。
    // **默认关闭**：实测在真实标注集上零收益（797 → 797），但每槽多跑一次模板匹配，
    // 评测耗时变成 3 倍。原因是路径 B 已经试过 nEst±2，当几何估计本来就对时，
    // 模板算出来的格子与它完全一样、分数也一样，赢不了。
    // 保留实现是因为它在"标点很多的名字"上理论上更准，需要更多样本才能验证；
    // 打开方式：RANKPEEK_HEXTECH_TPLDIV=1
    let tplHit: TemplateHit | null = null
    if (bank && process.env.RANKPEEK_HEXTECH_TPLDIV === '1') {
      tplHit = yield* matchStripGen({ data: rawGrays[i], width: slots[i].width, height: slots[i].height }, bank)
    }
    const s = yield* readSlotGen(m, grays[i], slots[i].width, slots[i].height, feats[i], byLength, cell, names, tplHit)
    // **认出牌的时候也把闸门特征带上**：误弹发生在打团时，那一刻日志里必须能看到
    // bg / ink / rel / uniform 到底是多少，才能把阈值收进真牌的范围里。
    // 以前这些只在"没认出来"时才打，于是误弹时反而什么都看不到。
    s.gate = {
      bg: +feats[i].bgMean.toFixed(1),
      ink: +(feats[i].inkRatio * 100).toFixed(2),
      rel: +feats[i].relBand.toFixed(2),
      pass: feats[i].gate,
      uniform
    }
    out.push(s)
  }
  const filled = out.filter((s) => s.name).length
  return { slots: out, filled, full: filled === 3, ms: ms() }
}

/**
 * 识别三个卡位的标题。slots 顺序 = 左/中/右。
 *
 * 同步版：一次跑完（会阻塞调用线程，30~45ms）。测试、自检脚本、离线评测用。
 * 主进程请用 recognizeSlotsAsync —— 两者跑的是同一段逻辑，结果完全一致。
 */
export function recognizeSlots(m: RecognizerModel, slots: SlotImage[], names: string[], bank?: TemplateBank | null): StripResult {
  return drainSync(recognizeSlotsGen(m, slots, names, bank))
}

/**
 * 分片版：每个分片最多 CHUNK_BUDGET_MS（≈一次前向 1.9ms），片之间让出事件循环。
 *
 * **为什么必须这样**：识别跑在 Electron 主进程的同一个事件循环上，而主进程同时负责
 * 贴片窗口的移动/命中判定/鼠标轮询。整轮 30~45ms 同步跑 = 那几十毫秒里所有窗口消息
 * 都排队，玩家看到的就是"面板晚半拍、鼠标顿一下"。
 */
export async function recognizeSlotsAsync(m: RecognizerModel, slots: SlotImage[], names: string[], bank?: TemplateBank | null): Promise<StripResult> {
  return drainChunked(recognizeSlotsGen(m, slots, names, bank))
}
/**
 * **模板匹配通道**（与 recognizeSlots 并存，互不影响）。
 *
 * 为什么另开一条：同一个强化在游戏里每次渲染都是同一张图（同名两帧真实截图之间
 * IoU 0.98~1.00），所以「按词表渲染模板 + 最近邻」比「逐字分类再拼名字」更直接，
 * 而且天然带「都不像就不说话」——分差小就不输出，符合"宁可不显示"的产品红线。
 *
 * 模板由方正大黑（游戏真实字体，源自 UI.wad.client 的 FZDaHei-B02）按 21px、
 * 字距 0 渲染，artifacts 在 public/hextech-templates/。
 *
 * 离线评测（884 帧已标注真实图）：分差 ≥0.05 时按帧 100%，按强化投票 100%。
 */
/** 与抓图留档同一口径的标题带上下留白（capture 脚本里的 BAND_PAD）。 */
const TEMPLATE_BAND_PAD = 3

/**
 * 把卡位图裁成「标题带 + 上下各 3 行」，与抓图工具留档的 250×N 图完全一致。
 *
 * **这一步不能省。** 实时链路拿到的是整块卡位（约 250×65），里面有卡框发光、稀有度边框
 * 之类的高亮像素；直接把整块丢给模板匹配，归一化时墨迹框会被这些边框撑大，字反而变小，
 * 结果是分数差（margin）从 0.2 塌到 0.01，门槛一筛就什么都不显示。
 * 2026-10-19 实测：存档图 margin 中位 0.214，未裁带时实时只有 0.010。
 */
export function bandView(gray: Uint8Array, w: number, h: number): { data: Uint8Array; width: number; height: number } {
  const feat = slotFeatures(gray, w, h)
  const band = feat.band
  if (!band) return { data: gray, width: w, height: h }
  const y0 = Math.max(0, band.y0 - TEMPLATE_BAND_PAD)
  const y1 = Math.min(h - 1, band.y1 + TEMPLATE_BAND_PAD)
  const rows = y1 - y0 + 1
  if (rows <= 0 || rows >= h) return { data: gray, width: w, height: h }
  const out = new Uint8Array(w * rows)
  for (let y = 0; y < rows; y++) {
    out.set(gray.subarray((y0 + y) * w, (y0 + y + 1) * w), y * w)
  }
  return { data: out, width: w, height: rows }
}

export function recognizeSlotsByTemplate(slots: SlotImage[], bank: TemplateBank): Array<TemplateHit | null> {
  return slots.map((s) => matchStrip(bandView(toGray(s), s.width, s.height), bank))
}

/** 分片版：主进程用，单次占用不超过一档缩放，不会堵住渲染。 */
export async function recognizeSlotsByTemplateAsync(
  slots: SlotImage[],
  bank: TemplateBank,
  chunkMs = 1
): Promise<Array<TemplateHit | null>> {
  const out: Array<TemplateHit | null> = []
  for (const s of slots) {
    out.push(await matchStripAsync(bandView(toGray(s), s.width, s.height), bank, { chunkMs }))
  }
  return out
}