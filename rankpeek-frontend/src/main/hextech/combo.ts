/**
 * 组合推荐 / 装备推荐：读快照 + 收缩估计。
 *
 * 快照由 build-snapshot.py 从采集库（1500 万条 10 人记录）算出来，落在
 * \`public/hextech-combo/combo.bin\`。它按「收缩估计阶梯」分四层存：
 *
 *   L0 全局强化胜率  ->  L1 强化对  ->  L2 英雄×强化  ->  L3 英雄×强化1×强化2
 *
 * **为什么必须分层、不能直接查 L3**：173×211×211 = 770 万个组合格里，
 * 只有 4.36% 有 >=10 样本。直接查表的话，玩家看到的牌大部分都"查无此格"。
 * 这里对每张牌按样本量在四层之间逐级回退（\`shrink\`），所以**每张牌都给得出数**，
 * 同时用 \`level\` 告诉面板"这个数有多硬"——有真组合数据时以组合为准，
 * 没有时退到英雄×强化甚至强化对。
 *
 * 快照是自描述二进制：8 字节魔数 + 4 字节头部长度 + JSON 头部 + 紧排的 u16 数组。
 * 数组全部按小端 u16 存，所以这里直接建 TypedArray 视图，**零拷贝**。
 *
 * **内存**：解压后的缓冲 4.17MB + L3 的二分查找键 1.55MB ≈ **5.7MB**，其余是视图（不额外占）。
 * A/B 实测（把 combo.bin 藏起来重启对比主进程 WorkingSet）：
 *   有快照 113.9 / 117.3 MB，无快照 112.7 / 107.8 MB
 * —— 差值 ~1~9MB、中心约 5MB，与计算吻合，但**单进程 RSS 采样噪声就有 ±5MB**，
 * 所以只能说"约 5MB 量级"，别把这两次采样当成 ±0.5MB 的精度。
 * 作为对照：换掉的 PaddleOCR 那条路是 +206MB。
 */
import { existsSync, readFileSync } from 'node:fs'
import { gunzipSync } from 'node:zlib'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'

/** 一张牌在这个英雄+已选强化下的估计。 */
export interface ComboEstimate {
  /** 收缩后的胜率，0~1；null = 完全没有数据（连全局都没有）。 */
  winRate: number | null
  /** 最硬那一层的样本数。 */
  samples: number
  /** 结论主要来自哪一层：combo > champAug > pair > global > none。 */
  level: ComboLevel
  /**
   * 有没有厚到可以给玩家看具体百分比。
   *
   * 注意：**数值照算、照排序**，只是不够厚的那些不显示数字 —— 玩家还是要靠它
   * 排出三张牌哪个更合适，但绝不能看到"某一格只有 3 个样本"的胜率当成事实。
   */
  confident: boolean
}

export type ComboLevel = 'combo' | 'champAug' | 'pair' | 'global' | 'none'

export interface ItemRecommendation {
  itemId: number
  winRate: number
  samples: number
  /** 相对该英雄通用出装的增益（正 = 这套强化更适合出它），单位是胜率差值。 */
  bonus: number
  /** 样本够不够显示具体百分比（不够就只排序、不报数字）。 */
  confident: boolean
  /** 选取率（该装备出现的玩家-背包记录占比）。只用于排序，不直接显示成"多少人出"。 */
  pickRate: number
  /** 排序分：胜率与选取率各自换全池百分位后按 60/40 加权。越大越靠前。 */
  score: number
}

export interface ComboStatus {
  loaded: boolean
  message?: string
  games?: number
  generatedAt?: number
  champs?: number
  augs?: number
  items?: number
  comboCells?: number
  /**
   * 这份快照覆盖的**游戏版本**，如 `"16.20"`（取自头部 `versions` 里最新的那个）。
   *
   * 为什么要单独给出来：海斗页原来显示的"数据版本"是 **aramgg 那个第三方包的版本**
   * （实测显示 16.19.3，而我们的数据是 16.20），玩家看到的和实际用的对不上。
   */
  patch?: string
  /** 快照实际从哪个文件读的（服务端下发缓存 vs 随包内置）。 */
  sourcePath?: string
}

/**
 * 从快照头部的 `versions` 里取最新的游戏版本，截到前两段（`16.20.824.8524` → `16.20`）。
 *
 * 按**数字分段**比较而不是字符串比较 —— `"16.9"` 与 `"16.10"` 用字符串比会排反。
 */
function latestPatch(versions: Record<string, number> | undefined): string | undefined {
  const keys = Object.keys(versions ?? {})
  if (keys.length === 0) {
    return undefined
  }
  const segments = (v: string) => v.split('.').map((n) => Number(n) || 0)
  let best = keys[0]
  for (const key of keys) {
    const a = segments(key)
    const b = segments(best)
    for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
      const diff = (a[i] ?? 0) - (b[i] ?? 0)
      if (diff !== 0) {
        if (diff > 0) best = key
        break
      }
    }
  }
  return segments(best).slice(0, 2).join('.')
}

/**
 * 每一层给玩家看具体百分比之前，至少要有的样本量。
 *
 * 为什么按层给而不是一个统一阈值：同一份"10 个样本"在不同层的可信度完全不同 ——
 * "英雄×强化1×强化2"的 10 个样本已经是这一格的全部家当，而"全局"那一层
 * 天生就有几十万。所以门槛要跟着层走，越接近具体组合越严格。
 */
const MIN_SAMPLES: Record<ComboLevel, number> = {
  combo: 10,
  champAug: 20,
  pair: 50,
  global: 0,
  none: 0
}

/** 收缩强度：先验权重。越大越保守（更依赖上一层）。 */
const K_PAIR = 40
const K_CHAMP_AUG = 30
const K_COMBO = 20
/** 装备的收缩强度比强化大得多：单件装备的胜率噪声本来就大。 */
const K_ITEM = 300
/**
 * 装备排序里胜率的权重（2026-10-20 用户定档：**胜率 30 / 选取率 70**）。
 *
 * 为什么选取率更重：核心装是"所有人都在买"，胜率必然贴着英雄平均；纯按胜率排会把核心装
 * 筛掉、只剩顺风局才买的小众装（亚索实测：推荐栏只剩死亡之舞/幻影之舞/振奋盔甲这类 5 件）。
 * 选取率负责"大家真的在出"，胜率负责"出了确实不亏"。
 */
const ITEM_WIN_WEIGHT = 0.3

/** 装备胜率的最低门槛（相对英雄自身胜率的差值）：低于"英雄胜率 - 2pp"的一律不进推荐。 */
const ITEM_WINRATE_FLOOR = 0.02

/** 单件装备至少要有的样本数（低于这个数不参与排序，避免小样本偶然值上榜）。 */
const ITEM_MIN_SAMPLES = 1000
/**
 * 出装池门槛：该装备在本英雄的**出装份额**低于这个数就不进推荐。
 *
 * 0.25% 是拿实机数据标定的（快照 v2、真实计数）：
 * 女枪出死亡之舞的份额是 **0.1613%**（样本 2753，出装记录总数 170 万）——
 * 0.2% 就能卡掉它，0.25% 留 1.55 倍余量。
 * 173 个英雄全跑过：平均推 11 件，只有 1 个英雄（拉克丝）会一件都推不出。
 *
 * **这个数字依赖快照是 u32 计数**：v1 把计数夹在 65535，份额被整体放大 ~5.6 倍，
 * 当时算出来的 0.282% 是失真值，按它定的 0.5% 会误伤一大半装备。
 */
const ITEM_POOL_MIN_SHARE = 0.0025
/** 装备的胜率/选取率池子（全池百分位用），载入快照时算一次。 */
let itemWinPool = new Float64Array(0)
let itemPickPool = new Float64Array(0)
let itemPickTotal = 0
/** 「强化×装备」的收缩强度。这一层格子比英雄×装备还稀，噪声更大。 */
const K_AUG_ITEM = 300
/** 强化对出装的半权重：强化带来的出装差异是"加成"，不该盖掉英雄本身的出装。 */
const AUG_ITEM_WEIGHT = 0.5
/** 「强化×装备」这一格至少要有多少样本，才算得出可靠的加成。 */
const AUG_ITEM_MIN_SAMPLES = 80

/**
 * 段数组：胜率段是 u16、计数段是 u32（快照 v2 起）。
 *
 * 计数为什么必须是 u32：u16 上限 65535，热门英雄的热门装备会被全部夹成同一个值 ——
 * 实测女枪前 6 件装备的"出装份额"都等于 6.72%，任何基于份额的门槛都建在截断值上。
 * 按下标取值两种类型一样用，所以合并成一个类型。
 */
type SectionArray = Uint16Array | Uint32Array

interface Snapshot {
  champs: number[]
  augs: number[]
  items: number[]
  augWr: SectionArray
  augN: SectionArray
  pairWr: SectionArray
  pairN: SectionArray
  champAugWr: SectionArray
  champAugN: SectionArray
  champWr: SectionArray
  champN: SectionArray
  itemWr: SectionArray
  itemN: SectionArray
  champItemWr: SectionArray
  champItemN: SectionArray
  augItemWr: SectionArray
  augItemN: SectionArray
  l3Key: Uint32Array
  l3Wr: SectionArray
  l3N: SectionArray
  games: number
  generatedAt: number
  /** 头部里按游戏版本分的局数，如 `{"16.20.824.8524": 1741523}`。 */
  versions?: Record<string, number>
  /** 从哪个文件读的。排查"服务端下发了但没生效"时看这一条。 */
  sourcePath?: string
}


/**
 * 服务端下发快照的本地缓存目录（由 `main.ts` 启动时设进来）。
 *
 * **放在查找列表最前面**：后端会把服务端发布的 `combo.bin` 拉到这里
 * （见 `HextechSelfDataService.refreshCombo`），所以它比随包内置的那份新。
 * 拿不到就自然回退到内置快照 —— 离线、首次运行、没配服务器地址都能用。
 */
let snapshotCacheDir: string | null = null

/** 设置下发快照的缓存目录。**必须在 `warmUpCombo()` 之前调用**（载入后会缓存，不再重读）。 */
export function setSnapshotCacheDir(dir: string | null): void {
  snapshotCacheDir = dir
}

function snapshotDirs(): string[] {
  const dirs: string[] = []
  if (snapshotCacheDir) {
    dirs.push(snapshotCacheDir)
  }
  if (process.resourcesPath) {
    dirs.push(join(process.resourcesPath, 'public', 'hextech-combo'))
  }
  try {
    const here = dirname(fileURLToPath(import.meta.url))
    dirs.push(join(here, '..', '..', '..', 'public', 'hextech-combo'))
    dirs.push(join(here, '..', '..', 'public', 'hextech-combo'))
  } catch {
    // import.meta.url 不可用时忽略
  }
  dirs.push(join(process.cwd(), 'public', 'hextech-combo'))
  return dirs
}

let snap: Snapshot | null = null
let augIndex = new Map<number, number>()
let champIndex = new Map<number, number>()
let loadError: string | null = null
let loadMs = 0

type SectionInfo = { name: string; dtype: string; shape: number[]; offset: number; bytes: number }

function parseSnapshot(file: string): Snapshot {
  const raw = gunzipSync(readFileSync(file))
  const buf = raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength) as ArrayBuffer
  const view = new DataView(buf)
  const magic = String.fromCharCode(...new Uint8Array(buf, 0, 8))
  if (magic !== 'RPHT0001') {
    throw new Error('快照魔数不对：' + magic)
  }
  const headerLength = view.getUint32(8, true)
  const header = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 12, headerLength))) as {
    games: number
    generatedAt: number
    champs: number[]
    augs: number[]
    items: number[]
    sections: SectionInfo[]
    /** 按游戏版本分的局数，如 `{"16.20.824.8524": 1741523}`。用来给玩家显示"数据版本"。 */
    versions?: Record<string, number>
  }
  const body = 12 + headerLength
  if (body % 4 !== 0) {
    throw new Error('快照头部没有对齐到 4 字节（body=' + body + '），生成脚本要给 JSON 头补齐')
  }
  const byName = new Map(header.sections.map((s) => [s.name, s]))
  const arr = (name: string): SectionArray => {
    const section = byName.get(name)
    if (!section) {
      throw new Error('快照缺段：' + name)
    }
    const length = section.shape.reduce((a, b) => a * b, 1)
    // 按段头声明的类型视图化，不写死 u16 —— v2 起计数段是 u32。
    if (section.dtype === '<u2') {
      return new Uint16Array(buf, body + section.offset, length)
    }
    if (section.dtype === '<u4') {
      return new Uint32Array(buf, body + section.offset, length)
    }
    throw new Error('段 ' + name + ' 类型不认识：' + section.dtype)
  }
  const NA = header.augs.length
  const l3Champ = arr('l3Champ')
  const l3A1 = arr('l3A1')
  const l3A2 = arr('l3A2')
  const l3Key = new Uint32Array(l3Champ.length)
  for (let i = 0; i < l3Champ.length; i++) {
    l3Key[i] = (l3Champ[i] * NA + l3A1[i]) * NA + l3A2[i]
  }
  return {
    champs: header.champs,
    augs: header.augs,
    items: header.items,
    augWr: arr('augWr'),
    augN: arr('augN'),
    pairWr: arr('pairWr'),
    pairN: arr('pairN'),
    champAugWr: arr('champAugWr'),
    champAugN: arr('champAugN'),
    champWr: arr('champWr'),
    champN: arr('champN'),
    itemWr: arr('itemWr'),
    itemN: arr('itemN'),
    champItemWr: arr('champItemWr'),
    champItemN: arr('champItemN'),
    augItemWr: arr('augItemWr'),
    augItemN: arr('augItemN'),
    l3Key,
    l3Wr: arr('l3Wr'),
    l3N: arr('l3N'),
    games: header.games,
    generatedAt: header.generatedAt,
    versions: header.versions,
    sourcePath: file
  }
}

/** 载入快照。失败不抛，只记 message —— 没有快照时面板降级成"只显示识别结果"。 */
export function warmUpCombo(): ComboStatus {
  if (snap) {
    return comboStatus()
  }
  const started = Date.now()
  for (const dir of snapshotDirs()) {
    const file = join(dir, 'combo.bin')
    if (!existsSync(file)) {
      continue
    }
    try {
      snap = parseSnapshot(file)
      augIndex = new Map(snap.augs.map((id, i) => [id, i]))
      champIndex = new Map(snap.champs.map((id, i) => [id, i]))
      buildItemPools()
      loadError = null
      loadMs = Date.now() - started
      return comboStatus()
    } catch (error) {
      loadError = String(error)
      snap = null
    }
  }
  if (!loadError) {
    loadError = '没找到 combo.bin（先跑 build-snapshot.py）'
  }
  loadMs = Date.now() - started
  return comboStatus()
}

/**
 * 算一次装备的胜率/选取率池子（全池百分位用）。
 *
 * 胜率池用**全局装备胜率**（itemWr），不是英雄专属 —— 池子回答的是
 * "这件装备在所有成品装里排第几"，所以基线必须是无条件的那一份。
 */
function buildItemPools(): void {
  if (!snap) {
    itemWinPool = new Float64Array(0)
    itemPickPool = new Float64Array(0)
    itemPickTotal = 0
    return
  }
  const NI = snap.items.length
  let total = 0
  for (let i = 0; i < NI; i++) {
    total += snap.itemN[i]
  }
  itemPickTotal = total
  const win: number[] = []
  const pick: number[] = []
  for (let i = 0; i < NI; i++) {
    if (snap.itemN[i] <= 0) {
      continue
    }
    win.push(snap.itemWr[i] / 10000)
    pick.push(total > 0 ? snap.itemN[i] / total : 0)
  }
  win.sort((a, b) => a - b)
  pick.sort((a, b) => a - b)
  itemWinPool = Float64Array.from(win)
  itemPickPool = Float64Array.from(pick)
}

export function comboStatus(): ComboStatus {
  if (!snap) {
    return { loaded: false, message: loadError ?? '未载入' }
  }
  return {
    loaded: true,
    games: snap.games,
    generatedAt: snap.generatedAt,
    champs: snap.champs.length,
    augs: snap.augs.length,
    items: snap.items.length,
    comboCells: snap.l3Key.length,
    patch: latestPatch(snap.versions),
    sourcePath: snap.sourcePath
  }
}

/** 载入耗时（ms），诊断用。 */
export function comboLoadMs(): number {
  return loadMs
}

/** 样本量加权的收缩：n 越大越信自己的值，越小越靠 prior。 */
function shrink(value: number, n: number, prior: number, k: number): number {
  return (n * value + k * prior) / (n + k)
}

function lowerBound(keys: Uint32Array, target: number): number {
  let lo = 0
  let hi = keys.length - 1
  while (lo <= hi) {
    const mid = (lo + hi) >> 1
    if (keys[mid] < target) {
      lo = mid + 1
    } else {
      hi = mid - 1
    }
  }
  return lo
}

const EMPTY: ComboEstimate = { winRate: null, samples: 0, level: 'none', confident: false }

/** 按"主导层"的样本量判定够不够厚。 */
function isConfident(level: ComboLevel, samples: number): boolean {
  if (level === 'none') {
    return false
  }
  return samples >= MIN_SAMPLES[level]
}

/**
 * 估计"某英雄 + 已选强化1 的情况下，选强化2 的胜率"。
 *
 * 逐级回退，每上一级都按样本量加权，所以数据越厚结论越硬；
 * 返回的 level 就是最终主导的那一层。
 */
/**
 * 一张强化的展示统计（**快照口径**）。
 *
 * 局内面板的一切数字都必须走这里，不再用后端那份第三方英雄矩阵 ——
 * 两个源混着显示时同一个格子会对不上：实测女枪×冰寒后端给 44.33%、
 * 我们自己的快照给 48.51%（8574 样本），于是横条的"普通"和"组合"自相矛盾。
 */
export interface AugmentStat {
  augmentId: number
  /**
   * 胜率（0~1）；一场样本都没有时才是 null。
   *
   * **样本不足也返回真实值**（用户 2026-10-17 明确要求）：以前样本 < 20 就置 null、
   * 界面上退回全局榜，结果横条把"所有英雄合计"的胜率当成该英雄的显示出来 ——
   * 实测用户看到"阿克尚 × 面包和奶酪 56.81%"（那是 14381 场的全局值），
   * 阿克尚自己只有 **3 场**，玩家会因此真的去选。
   * 现在把真实值和真实样本数一起给出去，由玩家自己按样本数判断可信度。
   * **名次（rank）仍然只排样本够的** —— 名次是"值得参考"的意思，样本太少排进去没意义。
   */
  winRate: number | null
  samples: number
  /** 选取率 = 该英雄选这张牌的记录数 / 该英雄总记录数；拿不到时 null。 */
  pickRate: number | null
  /** 在该英雄强化里的胜率名次（1 起）；样本不够时 null。 */
  rank: number | null
  /** 进榜的总数（rank 的分母）。 */
  ranked: number
}

function buildAugmentStats(
  ids: number[],
  countAt: (i: number) => number,
  winAt: (i: number) => number,
  total: number,
  minSamples: number
): AugmentStat[] {
  const rows: AugmentStat[] = ids.map((augmentId, i) => {
    const samples = countAt(i)
    return {
      augmentId,
      // 样本不足也报真实值（见 AugmentStat.winRate 的说明）
      winRate: samples > 0 ? winAt(i) / 10000 : null,
      samples,
      pickRate: total > 0 ? samples / total : null,
      rank: null,
      ranked: 0
    }
  })
  // **名次只排样本够的**：胜率现在样本不足也报真实值（给玩家看），
  // 但"排第几"是"值得参考"的意思 —— 拿 1 场样本去排第 3 名没有意义。
  const ranked = rows
    .filter((row) => row.winRate !== null && row.samples >= minSamples)
    .sort((a, b) => (b.winRate as number) - (a.winRate as number))
  ranked.forEach((row, index) => {
    row.rank = index + 1
  })
  for (const row of rows) {
    row.ranked = ranked.length
  }
  return rows
}

/** 某英雄全部强化的统计（快照口径）。英雄不在快照里就返回空数组。 */
export function championAugmentStats(
  championId: number,
  minSamples = MIN_SAMPLES.champAug
): AugmentStat[] {
  if (!snap) {
    return []
  }
  const ci = champIndex.get(championId)
  if (ci === undefined) {
    return []
  }
  const NA = snap.augs.length
  return buildAugmentStats(
    snap.augs,
    (i) => snap!.champAugN[ci * NA + i],
    (i) => snap!.champAugWr[ci * NA + i],
    snap.champN[ci],
    minSamples
  )
}

/** 全局强化榜（所有英雄合计）—— 英雄没数据时的兜底，同样是快照口径。 */
export function globalAugmentStats(minSamples = MIN_SAMPLES.global): AugmentStat[] {
  if (!snap) {
    return []
  }
  let total = 0
  for (let i = 0; i < snap.augN.length; i++) {
    total += snap.augN[i]
  }
  return buildAugmentStats(
    snap.augs,
    (i) => snap!.augN[i],
    (i) => snap!.augWr[i],
    total,
    minSamples
  )
}

export function estimateAugment(championId: number, aug1Id: number | null, aug2Id: number): ComboEstimate {
  if (!snap) {
    return EMPTY
  }
  const NA = snap.augs.length
  const i2 = augIndex.get(aug2Id)
  if (i2 === undefined) {
    return EMPTY
  }
  let value = snap.augWr[i2] / 10000
  // samples 是"最终主导那一层"的样本数，不是各层最大值 —— 否则全局的 88 万样本
  // 会被截成 65535，面板会把它显示成"这张牌有六万样本"，而实际组合格可能只有 12 个。
  let samples = snap.augN[i2]
  let level: ComboLevel = 'global'

  const i1 = aug1Id == null ? undefined : augIndex.get(aug1Id)
  if (i1 !== undefined) {
    const p = i1 * NA + i2
    const n = snap.pairN[p]
    if (n > 0) {
      value = shrink(snap.pairWr[p] / 10000, n, value, K_PAIR)
      samples = n
      level = 'pair'
    }
  }

  const ci = champIndex.get(championId)
  if (ci === undefined) {
    return { winRate: value, samples, level, confident: isConfident(level, samples) }
  }
  const p2 = ci * NA + i2
  const n2 = snap.champAugN[p2]
  if (n2 > 0) {
    value = shrink(snap.champAugWr[p2] / 10000, n2, value, K_CHAMP_AUG)
    samples = n2
    level = 'champAug'
  }
  if (i1 !== undefined) {
    const key = (ci * NA + i1) * NA + i2
    const pos = lowerBound(snap.l3Key, key)
    if (pos < snap.l3Key.length && snap.l3Key[pos] === key) {
      const n3 = snap.l3N[pos]
      if (n3 > 0) {
        value = shrink(snap.l3Wr[pos] / 10000, n3, value, K_COMBO)
        samples = n3
        level = 'combo'
      }
    }
  }
  return { winRate: value, samples, level, confident: isConfident(level, samples) }
}

/** 对一批候选强化做估计（面板要按这三张牌排序，所以一次算一组比逐张问省事）。 */
export function estimateAugments(
  championId: number,
  aug1Id: number | null,
  candidates: number[]
): ComboEstimate[] {
  return candidates.map((id) => estimateAugment(championId, aug1Id, id))
}

/**
 * 装备推荐：英雄×装备为主，叠上「已选强化 × 装备」的加成。
 *
 * 用例：玩家拿了"升级：耀光"之后，出耀光系装备的胜率会明显高于该英雄的平均出装 ——
 * 只按英雄推装备就完全看不出这件事。
 */
export function recommendItems(
  championId: number,
  pickedAugments: number[] = [],
  limit = 6,
  minShare = ITEM_POOL_MIN_SHARE
): ItemRecommendation[] {
  if (!snap) {
    return []
  }
  const NI = snap.items.length
  const ci = champIndex.get(championId)
  if (ci === undefined) {
    return []
  }
  const champBase = ci * NI
  // **出装池 = 该英雄出装份额 >= minShare 的装备。**
  //
  // 为什么用"份额"而不是绝对样本数：英雄热度差几十倍，绝对阈值对大热英雄形同虚设、
  // 对冷门英雄全灭。份额是尺度无关的。
  //
  // 为什么非要这个门槛：份额小的装备正是"优势局才买得起"的那一类 —— 实测女枪出
  // 死亡之舞只有 0.28% 份额，胜率却 53.25%（比英雄自身高 2.3pp），不卡掉它推荐栏
  // 第一位就是它。这不是样本不够，是**反向选择偏差**。
  let poolTotal = 0
  for (let i = 0; i < NI; i++) {
    poolTotal += snap.champItemN[champBase + i]
  }
  const rows = buildItemRows({ poolTotal, minShare, championId, pickedAugments })
  // 排序口径：胜率 30 / 选取率 70，两个都换成**候选池内百分位**再加权。
  //
  // 为什么不能用全池百分位：全池那套在热门英雄上会饱和（亚索那几件收缩胜率全部落在
  // 全池最高档，百分位都是 1.000，调权重根本换不了序）。池内百分位保证两列都真的参与排序。
  // 同分用样本多的在前，避免小样本偶然值靠前。
  const byWinRate = rows.map((row) => row.winRate).sort((a, b) => a - b)
  const byPickRate = rows.map((row) => row.pickRate).sort((a, b) => a - b)
  for (const row of rows) {
    row.score =
      ITEM_WIN_WEIGHT * percentileOfSorted(byWinRate, row.winRate) +
      (1 - ITEM_WIN_WEIGHT) * percentileOfSorted(byPickRate, row.pickRate)
  }
  rows.sort((a, b) => b.score - a.score || b.samples - a.samples)
  return rows.slice(0, limit)
}

/** 在已排序数组里取百分位（0~1）。 */
function percentileOfSorted(sorted: number[], value: number): number {
  if (!sorted.length) {
    return 0.5
  }
  let lo = 0
  let hi = sorted.length
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if (sorted[mid] < value) {
      lo = mid + 1
    } else {
      hi = mid
    }
  }
  return lo / sorted.length
}

/** 该英雄在快照里的整体胜率（0~1），没有数据返回 null。 */
export function championWinRate(championId: number): number | null {
  if (!snap) return null
  const ci = champIndex.get(championId)
  if (ci === undefined || snap.champN[ci] <= 0) return null
  return snap.champWr[ci] / 10000
}

/** 当前候选装备行（含两个百分位），给"权重调整"这类分析用。 */
export interface ItemWeightRow {
  itemId: number
  winRate: number
  samples: number
  bonus: number
  pickRate: number
  /** 收缩后胜率在全部成品装里的百分位（0~1）。 */
  winPct: number
  /** 全池选取率百分位（0~1）。 */
  pickPct: number
}

export function itemWeightTable(
  championId: number,
  pickedAugments: number[] = [],
  options: { minShare?: number; requireAbovePrior?: boolean } = {}
): ItemWeightRow[] {
  const minShare = options.minShare ?? ITEM_POOL_MIN_SHARE
  if (!snap) {
    return []
  }
  const ci = champIndex.get(championId)
  if (ci === undefined) {
    return []
  }
  const NI = snap.items.length
  const champBase = ci * NI
  let poolTotal = 0
  for (let i = 0; i < NI; i++) {
    poolTotal += snap.champItemN[champBase + i]
  }
  const rows = buildItemRows({
    poolTotal,
    minShare,
    championId,
    pickedAugments,
    requireAbovePrior: options.requireAbovePrior
  })
  return rows.map((row) => ({
    itemId: row.itemId,
    winRate: row.winRate,
    samples: row.samples,
    bonus: row.bonus,
    pickRate: row.pickRate,
    winPct: percentileOf(itemWinPool, row.winRate),
    pickPct: percentileOf(itemPickPool, row.pickRate)
  }))
}

function buildItemRows(args: {
  poolTotal: number
  minShare: number
  championId: number
  pickedAugments: number[]
  /** 只保留"胜率高于英雄自己"的装备（推荐栏要的真实标准）；分析时可以关掉看全池。 */
  requireAbovePrior?: boolean
}): ItemRecommendation[] {
  const { poolTotal, minShare } = args
  const ci = champIndex.get(args.championId)
  if (!snap || ci === undefined) {
    return []
  }
  const NI = snap.items.length
  const champBase = ci * NI
  const augIdx = args.pickedAugments
    .map((id) => augIndex.get(id))
    .filter((x): x is number => x !== undefined)
  const prior = snap.champN[ci] > 0 ? snap.champWr[ci] / 10000 : 0.5
  const out: ItemRecommendation[] = []
  for (let i = 0; i < NI; i++) {
    const n = snap.champItemN[champBase + i]
    if (n <= 0) {
      continue
    }
    if (poolTotal > 0 && n / poolTotal < minShare) {
      continue
    }
    // **必须收缩**：装备胜率噪声极大，不收缩的话 n=93 的 60% 会排到 n=24000 的 62% 前面，
    // 推荐栏会被小样本偶然值占满。
    const base = shrink(snap.champItemWr[champBase + i] / 10000, n, prior, K_ITEM)
    let bonus = 0
    let weight = 0
    for (const ai of augIdx) {
      const p = ai * NI + i
      const an = snap.augItemN[p]
      if (an < AUG_ITEM_MIN_SAMPLES) {
        continue
      }
      // **两边必须同一个口径**：base 已经是收缩过的，这里要是直接拿未收缩的
      // augItemWr 去减，差出来的就主要是噪声 —— 实测出现过 n=195 却报 +6.95pp 的加成。
      // 所以先把强化×装备那一格也收缩到 base 上，再取差。
      const augValue = shrink(snap.augItemWr[p] / 10000, an, base, K_AUG_ITEM)
      bonus += augValue - base
      weight += 1
    }
    const augBonus = weight > 0 ? (bonus / weight) * AUG_ITEM_WEIGHT : 0
    const winRate = Math.min(0.99, Math.max(0.01, base + augBonus))
    // **胜率门槛（2026-10-20 改）**：从"必须高于英雄自己"改成"不低于英雄 -2pp"。
    // 旧规则把核心装全筛掉了 —— 核心装人人买，胜率天然贴着英雄平均，不可能显著高于它。
    // requireAbovePrior 只留给分析脚本做对照，默认走地板值。
    if (args.requireAbovePrior === true && winRate <= prior) {
      continue
    }
    if (winRate < prior - ITEM_WINRATE_FLOOR) {
      continue
    }
    if (n < ITEM_MIN_SAMPLES) {
      continue
    }
    const pickRate = itemPickRate(i)
    out.push({
      itemId: snap.items[i],
      winRate,
      samples: n,
      bonus: augBonus,
      pickRate,
      score:
        ITEM_WIN_WEIGHT * percentileOf(itemWinPool, winRate) +
        (1 - ITEM_WIN_WEIGHT) * percentileOf(itemPickPool, pickRate),
      // 注意：这一条现在**永远是 true** —— 上面已经用 minSamples(默认 80) 过滤过，
      // 而 MIN_SAMPLES.pair 是 50，所以轮不到它显示"—"。留着是为了哪天调低 minSamples
      // 时不会静默地把薄样本当结论报出去；但别以为这条分支现在会走到。
      confident: n >= MIN_SAMPLES.pair
    })
  }
  return out
}

/**
 * 装备的选取率 = 该装备出现的玩家-背包记录数 / 所有记录数。
 *
 * 注意分母口径：itemN 数的是"结算时背包里有它"的记录数（每个玩家最多 6 格），
 * 不是"多少局里有它"。比例尺不影响百分位排名，所以对排序没有影响。
 */
function itemPickRate(i: number): number {
  if (!snap || !itemPickTotal) {
    return 0
  }
  return snap.itemN[i] / itemPickTotal
}

/** 百分位（在已排序的池子里）。池子为空时给 0.5，不偏向任何一件。 */
function percentileOf(sorted: Float64Array, value: number): number {
  if (!sorted.length || !Number.isFinite(value)) {
    return 0.5
  }
  let lo = 0
  let hi = sorted.length
  while (lo < hi) {
    const mid = (lo + hi) >> 1
    if (sorted[mid] < value) {
      lo = mid + 1
    } else {
      hi = mid
    }
  }
  return lo / sorted.length
}
