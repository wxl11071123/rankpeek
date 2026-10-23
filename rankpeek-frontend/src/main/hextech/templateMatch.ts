/**
 * 强化名模板匹配。
 *
 * 为什么不用分类器：同一个强化在游戏里每次渲染都是**同一张图**（实测同名两张真实截图
 * 之间 IoU 0.98~1.00）。所以识别这件事不需要模型——把 211 个名字按游戏真实字体
 * 渲染成模板，直接比对就够，而且天然带"都不像就不说话"的能力。
 *
 * 字体来源：游戏资源包 UI.wad.client 里搜到 FZDaHei-B02（方正大黑），
 * 用其商用版本按 21px、字距 0 渲染，与真实截图逐像素 IoU 0.907~0.978。
 *
 * 与 pipeline.ts 的关系：这是一条**独立通道**，不改变 recognizeSlots 的既有行为。
 */

/** 归一化画布：高度固定，宽度足够容纳最长的名字（10 字）不被截断。 */
export const TPL_CH = 32
export const TPL_CW = 420
/** 二值化门槛，与 pipeline.ts 的 THRESH 一致。 */
export const TPL_THRESH = 160
/** 墨迹像素少于此数视为空帧，直接拒绝。 */
export const TPL_MIN_INK = 25
/** 查询帧的水平缩放搜索：补偿抓图行高估错造成的宽高比失真。 */
export const TPL_SCALES = [0.72, 0.8, 0.88, 0.94, 1.0, 1.06, 1.12, 1.2, 1.3]

export interface GrayStrip {
  data: Uint8Array
  width: number
  height: number
}

export interface TemplateBank {
  names: string[]
  /** 每个名字一条已归一化的向量（长度 TPL_CH * TPL_CW）。 */
  vectors: Float32Array[]
  /** 每个模板归一化后的墨迹宽度（以画布高度为 1 的单位）。用于**剪枝**：
   *  真实帧的墨迹宽度与正确模板相差不会太远，据此把 211 个候选砍到几十个。 */
  widths: Float32Array
  /** 每个模板非零列的区间 [lo, hi)：点积只需在交集上算，能省掉一大半乘法。 */
  lo: Int32Array
  hi: Int32Array
  ch: number
  cw: number
}

export interface TemplateHit {
  name: string
  score: number
  second: number
  /** score - second：越小越不确定，调用方用它对"说不说"做取舍。 */
  margin: number
  /** 命中的缩放档位。 */
  scale: number
}

/**
 * 把任意高度的抓图裁成 25 行、按墨迹带垂直居中。
 *
 * 抓图工具的卡位矩形是逐帧估的，历史数据里出现过 18~65 行的高度差；
 * 直接从 (0,0) 贴到 250x25 会把 65 行那种截掉一半。
 */
export function cropToStrip(img: GrayStrip, targetH = 25, targetW = 250): GrayStrip {
  const { data, width, height } = img
  if (height === targetH && width === targetW) return img

  // 一次扫描同时拿到「墨迹行的上下界」和「墨迹列的左右界」——
  // 垂直方向按墨迹带居中裁，水平方向也按墨迹中心居中裁。
  //
  // 为什么水平也要居中：实时链路的卡位宽度随屏幕分辨率变（1920 屏约 250px，
  // 2560 屏约 333px），从 x=0 硬裁 250 会把右边的字切掉。居中裁则只要不切到墨迹，
  // 后续按墨迹框归一化的结果就与分辨率无关。
  let bx0 = width
  let bx1 = -1
  let y0 = -1
  let y1 = -1
  for (let y = 0; y < height; y++) {
    const base = y * width
    let any = false
    for (let x = 0; x < width; x++) {
      if (data[base + x] > TPL_THRESH) {
        any = true
        if (x < bx0) bx0 = x
        if (x > bx1) bx1 = x
      }
    }
    if (any) { if (y0 < 0) y0 = y; y1 = y }
  }
  if (y0 < 0) { y0 = 0; y1 = 0; bx0 = 0; bx1 = 0 }

  const cy = (y0 + y1) >> 1
  let sy0 = cy - (targetH >> 1)
  if (sy0 + targetH > height) sy0 = height - targetH
  if (sy0 < 0) sy0 = 0

  const cx = bx1 >= bx0 ? (bx0 + bx1) >> 1 : width >> 1
  let sx0 = cx - (targetW >> 1)
  if (sx0 + targetW > width) sx0 = width - targetW
  if (sx0 < 0) sx0 = 0

  const out = new Uint8Array(targetW * targetH)
  const copyH = Math.min(targetH, height - sy0)
  const copyW = Math.min(targetW, width - sx0)
  for (let y = 0; y < copyH; y++) {
    const src = (sy0 + y) * width + sx0
    out.set(data.subarray(src, src + copyW), y * targetW)
  }
  return { data: out, width: targetW, height: targetH }
}

/** 双线性缩放单通道到 (dw, dh)。 */
function resizeNearest(src: Uint8Array, sw: number, sh: number, dw: number, dh: number): Float32Array {
  const out = new Float32Array(dw * dh)
  for (let y = 0; y < dh; y++) {
    const sy = Math.min(sh - 1, Math.floor(((y + 0.5) * sh) / dh))
    for (let x = 0; x < dw; x++) {
      const sx = Math.min(sw - 1, Math.floor(((x + 0.5) * sw) / dw))
      out[y * dw + x] = src[sy * sw + sx]
    }
  }
  return out
}

/**
 * 墨迹框归一化：裁到墨迹外框 → 按高度缩放到 TPL_CH → 水平居中放进 TPL_CW → L2 归一化。
 *
 * 按高度（而不是同时按宽高）缩放，是为了保住"名字越长越宽"这个判别信息——
 * 同时按宽高归一化会让「属性叠属性！」和「属性叠属性叠属性！」变成同一个东西。
 */
export function stripVector(strip: GrayStrip, xscale = 1, ch = TPL_CH, cw = TPL_CW): Float32Array | null {
  return stripVectorEx(strip, xscale, ch, cw)?.v ?? null
}

/** 同 stripVector，但同时给出归一化后的墨迹宽度与列区间（剪枝与点积用）。 */
function stripVectorEx(strip: GrayStrip, xscale: number, ch: number, cw: number):
  { v: Float32Array; nw: number; lo: number; hi: number } | null {
  const { data, width, height } = strip
  let bx0 = width
  let bx1 = -1
  let by0 = height
  let by1 = -1
  let ink = 0
  for (let y = 0; y < height; y++) {
    const base = y * width
    for (let x = 0; x < width; x++) {
      if (data[base + x] > TPL_THRESH) {
        ink++
        if (x < bx0) bx0 = x
        if (x > bx1) bx1 = x
        if (y < by0) by0 = y
        if (y > by1) by1 = y
      }
    }
  }
  if (ink < TPL_MIN_INK || bx1 < 0) return null

  const sw = bx1 - bx0 + 1
  const sh = by1 - by0 + 1
  const sub = new Uint8Array(sw * sh)
  for (let y = 0; y < sh; y++) {
    for (let x = 0; x < sw; x++) sub[y * sw + x] = data[(by0 + y) * width + (bx0 + x)]
  }

  let nw = Math.round((sw * ch) / sh * xscale)
  if (nw < 1) nw = 1
  if (nw > cw) nw = cw
  const scaled = resizeNearest(sub, sw, sh, nw, ch)

  const out = new Float32Array(ch * cw)
  const x0 = (cw - nw) >> 1
  for (let y = 0; y < ch; y++) out.set(scaled.subarray(y * nw, y * nw + nw), y * cw + x0)

  let norm = 0
  for (let i = 0; i < out.length; i++) norm += out[i] * out[i]
  norm = Math.sqrt(norm)
  if (norm < 1e-6) return null
  for (let i = 0; i < out.length; i++) out[i] /= norm
  return { v: out, nw, lo: x0, hi: x0 + nw }
}

/**
 * 从打包好的二进制（每张 250x25 的 uint8）建立模板库。
 * 向量在加载时算一次，之后每帧只做点积。
 */
export function loadTemplateBank(bin: Uint8Array, names: string[], w = 250, h = 25): TemplateBank {
  const per = w * h
  if (bin.length < per * names.length) {
    throw new Error('模板二进制长度不足: ' + bin.length + ' < ' + per * names.length)
  }
  const vectors: Float32Array[] = []
  const kept: string[] = []
  const widths: number[] = []
  const los: number[] = []
  const his: number[] = []
  for (let i = 0; i < names.length; i++) {
    const slice = bin.subarray(i * per, (i + 1) * per)
    const r = stripVectorEx({ data: slice, width: w, height: h }, 1, TPL_CH, TPL_CW)
    if (!r) continue
    vectors.push(r.v)
    widths.push(r.nw)
    los.push(r.lo)
    his.push(r.hi)
    kept.push(names[i])
  }
  return {
    names: kept, vectors, widths: Float32Array.from(widths),
    lo: Int32Array.from(los), hi: Int32Array.from(his), ch: TPL_CH, cw: TPL_CW,
  }
}

/** 只算两向量非零列交集的点积（区间外两边至少有一个是 0，跳过不影响结果）。 */
function dotRange(a: Float32Array, b: Float32Array, cw: number, ch: number, c0: number, c1: number): number {
  let s = 0
  for (let r = 0; r < ch; r++) {
    const base = r * cw
    for (let c = c0; c < c1; c++) s += a[base + c] * b[base + c]
  }
  return s
}

/** 静帧复用的签名：只做投影，不跑分类（与 pipeline.stripSignature 同思路）。 */
export function stripSignature(img: GrayStrip): string {
  const { data, width, height } = img
  let x0 = -1
  let x1 = -1
  let sum = 0
  for (let x = 0; x < width; x++) {
    let any = false
    for (let y = 0; y < height; y++) {
      const v = data[y * width + x]
      if (v > TPL_THRESH) { any = true; sum = (sum * 31 + v) | 0 }
    }
    if (any) { if (x0 < 0) x0 = x; x1 = x }
  }
  return x0 + ':' + x1 + ':' + sum
}

/**
 * 匹配的**生成器版本**：每算完一档缩放让出一次，由调用方决定跑完还是分片跑。
 *
 * 这是唯一实现 —— matchStrip / matchStripAsync 都走它，所以分片不会改变识别结果。
 */
export function* matchStripGen(
  img: GrayStrip,
  bank: TemplateBank,
  opts: { scales?: number[] } = {}
): Generator<void, TemplateHit | null, void> {
  const strip = cropToStrip(img)
  const scales = opts.scales ?? TPL_SCALES
  const n = bank.vectors.length
  const best = new Float32Array(n).fill(-Infinity)
  const bestScale = new Float32Array(n).fill(1)

  for (const s of scales) {
    const ex = stripVectorEx(strip, s, bank.ch, bank.cw)
    if (!ex) continue
    const q = ex.v
    const tol = Math.max(6, ex.nw * 0.22)
    for (let i = 0; i < n; i++) {
      // 宽度剪枝：墨迹宽度差太远的模板不可能是正确答案
      if (Math.abs(bank.widths[i] - ex.nw) > tol) continue
      const c0 = Math.max(ex.lo, bank.lo[i])
      const c1 = Math.min(ex.hi, bank.hi[i])
      if (c1 <= c0) continue
      const v = dotRange(q, bank.vectors[i], bank.cw, bank.ch, c0, c1)
      if (v > best[i]) { best[i] = v; bestScale[i] = s }
    }
    yield
  }

  let i1 = -1
  let s1 = -Infinity
  let s2 = -Infinity
  for (let i = 0; i < n; i++) {
    const v = best[i]
    if (v > s1) { s2 = s1; s1 = v; i1 = i } else if (v > s2) { s2 = v }
  }
  if (i1 < 0) return null
  return {
    name: bank.names[i1],
    score: s1,
    second: s2,
    margin: s1 - s2,
    scale: bestScale[i1],
  }
}

/** 同步版：脚本、测试、离线评测用。 */
export function matchStrip(img: GrayStrip, bank: TemplateBank, opts: { scales?: number[] } = {}): TemplateHit | null {
  const gen = matchStripGen(img, bank, opts)
  let step = gen.next()
  while (!step.done) step = gen.next()
  return step.value
}

/**
 * 分片版：主进程用。每 CHUNK_MS 毫秒让出一次事件循环，单次占用不超过一档缩放的时间，
 * 不会像同步版那样一口气堵住 20ms。
 */
export async function matchStripAsync(
  img: GrayStrip,
  bank: TemplateBank,
  opts: { scales?: number[]; chunkMs?: number } = {}
): Promise<TemplateHit | null> {
  const chunkMs = opts.chunkMs ?? 1
  const gen = matchStripGen(img, bank, opts)
  let step = gen.next()
  let sliceStart = Date.now()
  while (!step.done) {
    if (Date.now() - sliceStart >= chunkMs) {
      await new Promise<void>((r) => setImmediate(r))
      sliceStart = Date.now()
    }
    step = gen.next()
  }
  return step.value
}

/**
 * 带静帧复用的匹配器：面板静止期间（同一卡片显示好几秒）不会重复计算。
 *
 * 这是实际使用时省 CPU 的主要手段 —— 常驻场景下每帧的匹配次数远低于画面刷新次数。
 */
export class CachedTemplateMatcher {
  private readonly bank: TemplateBank
  private lastSig = ''
  private lastHit: TemplateHit | null = null

  constructor(bank: TemplateBank) {
    this.bank = bank
  }

  /** 同步版（脚本/测试）。 */
  match(img: GrayStrip): TemplateHit | null {
    const sig = stripSignature(img)
    if (sig === this.lastSig) return this.lastHit
    const hit = matchStrip(img, this.bank)
    this.lastSig = sig
    this.lastHit = hit
    return hit
  }

  /** 分片版（主进程）：帧没变时直接返回上次结果，一次 await 都不做。 */
  async matchAsync(img: GrayStrip, chunkMs = 1): Promise<TemplateHit | null> {
    const sig = stripSignature(img)
    if (sig === this.lastSig) return this.lastHit
    const hit = await matchStripAsync(img, this.bank, { chunkMs })
    this.lastSig = sig
    this.lastHit = hit
    return hit
  }

  reset(): void {
    this.lastSig = ''
    this.lastHit = null
  }
}