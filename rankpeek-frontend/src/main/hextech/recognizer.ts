/**
 * 海斗强化识别的门面：抓屏 + 极小分类器 + 官方名字表约束解码。
 *
 * 这一层替代原来的 PaddleOCR 路径（src/main/hextechOcr.ts + hextechScreenStream.ts）：
 *   - 模型 0.85MB（原来 21MB），加载 2ms（原来 989ms），一轮三张 5ms（原来 179ms）
 *   - 进程内存增量 ~4MB（原来 ~206MB）
 *   - **零 GPU**：按需 GDI 抓一小块，不再有常驻桌面视频流
 *
 * 对外只暴露"当前屏幕上是哪三张卡"。往后的匹配、门控、浮窗都沿用原有实现，
 * 所以这里的返回值语义与 OcrOutcome 对齐：textsBySlot[i] = [识别到的名字]。
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  recognizeSlots,
  recognizeSlotsAsync,
  stripSignature,
  type SlotImage,
  type SlotResult,
  type StripResult
} from './pipeline.ts'
import { loadModel, type RecognizerModel } from './model.ts'
import { GdiCapture } from './capture.ts'

export interface RecognizerOutcome {
  available: boolean
  screenWidth?: number
  screenHeight?: number
  /** 按卡位（左/中/右）的候选文本；识别不到就是空数组。 */
  textsBySlot: string[][]
  /** 展平后的文本（与 OcrOutcome 对齐）。 */
  texts: string[]
  /** 三张是否都认出来了。 */
  full: boolean
  elapsedMs: number
  timing: { captureMs: number; inferMs: number }
  message?: string
  slots?: SlotResult[]
  /** 这一帧是不是直接复用了上次结果（画面没变）。 */
  cached?: boolean
}

/**
 * 光标位置（屏幕绝对坐标）—— 由主进程注入。
 *
 * 为什么不直接 import electron 的 screen：这个模块被纯 Node 的测试直接引用，
 * 一 import electron 就炸。跟 watcher 的 isGameProcessRunning 是同一个套路。
 */
let cursorGetter: (() => { x: number; y: number } | null) | null = null

export function setCursorGetter(fn: (() => { x: number; y: number } | null) | null): void {
  cursorGetter = fn
}

/**
 * 外部帧源（Windows Graphics Capture 路径）。
 *
 * 【为什么要换掉 GDI BitBlt】
 * BitBlt 读屏**会强制 GPU 管线同步** —— 显卡必须把当前帧画完、再从显存拷回内存。
 * 平时 GPU 空载，2~11ms 就同步完了；但打团/放大型特效技能时 GPU 队列里堆着几百个
 * 绘制任务，一次强制同步要排空整条队列（实测单帧最高 **104ms**）→ 游戏主循环停 100ms+
 * → 音频引擎（Wwise）错过更新周期 → **画面冻结 + 声音卡断同时发生**。
 * 声音跟着一起断是决定性证据：网络卡顿只会画面抽，声音是本地实时合成的。
 *
 * 【为什么帧要从外面送进来】
 * WGC 要用 getDisplayMedia / ImageCapture，那些只有渲染进程有（主进程没有 DOM）。
 * 所以抓屏搬到渲染进程，异步抽帧、按需裁三个卡位，通过 IPC 送过来；这里只负责识别。
 *
 * 返回 null 时回退到原来的 GDI 路径（没接帧源 / 渲染进程还没准备好）。
 */
let frameProvider: (() => Array<{ width: number; height: number; data: Uint8Array }> | null) | null = null

export function setFrameProvider(
  fn: (() => Array<{ width: number; height: number; data: Uint8Array }> | null) | null
): void {
  frameProvider = fn
}

/**
 * 光标是不是压在抓屏那一条上。
 *
 * **为什么压着就不能认**：鼠标停在卡片上时卡片会进 hover 态（放大 / 描边 / 高亮），
 * 标题的位置和像素跟着变，切分整体偏移 → 误识别。实测"重掷之后鼠标停在识别区上"
 * 就是这么读错的 —— 而且同一张卡能读出两个不同的错名字（hover 态下切分不稳）。
 * 取不到光标位置时按"不在"处理（宁可多认，不可漏认）。
 */
function cursorInStrip(cap: GdiCapture): boolean {
  const p = cursorGetter?.()
  if (!p) {
    return false
  }
  const s = cap.geom.strip
  return p.x >= s.x && p.x < s.x + s.width && p.y >= s.y && p.y < s.y + s.height
}

/** 随包模型目录：打包后在 resources/public/hextech-model。 */
function modelDirs(): string[] {
  const dirs: string[] = []
  if (process.resourcesPath) dirs.push(join(process.resourcesPath, 'public', 'hextech-model'))
  try {
    const here = dirname(fileURLToPath(import.meta.url))
    dirs.push(join(here, '..', '..', '..', 'public', 'hextech-model'))
    dirs.push(join(here, '..', '..', 'public', 'hextech-model'))
  } catch {
    // import.meta.url 不可用时忽略
  }
  dirs.push(join(process.cwd(), 'public', 'hextech-model'))
  return dirs
}

function resolveModelDir(): string | null {
  for (const dir of modelDirs()) {
    if (existsSync(join(dir, 'W1.f32')) && existsSync(join(dir, 'chars.json'))) return dir
  }
  return null
}

/**
 * 识别引擎：**只走自训练字分类器（OCR）这一条路，不再有模板匹配**。
 *
 * 2026-10-22 切换理由：
 *   · 模板库的覆盖面 = 名字表，每次加强化都要重新渲染模板；字分类器只要字表里有字就能读。
 *   · 4.0 一次加了 35 个新强化，模板方案要靠重新生成，OCR 方案只需补字表（548 -> 599）。
 *   · 真实抓图 280 帧考试：新模型 97.9% 帧准确 / 0 次自信读错 / 逐强化 55/55 全对。
 *
 * **没有任何回退**：模型加载失败时这一帧直接判为不可用（available=false），
 * 渲染层保留上一次读数 —— "宁可不显示，也不显示错的"。
 *
 * 门槛旋钮（都在 pipeline.ts）：NAME_SCORE / LOOSE_SCORE / MARGIN，
 * 以及模糊对齐的 RANKPEEK_HEXTECH_FUZZY_GAP / RANKPEEK_HEXTECH_FUZZY。
 */
let model: RecognizerModel | null = null
let modelError: string | null = null
let modelLoaded = false

function ensureModel(): RecognizerModel | null {
  if (modelLoaded) return model
  modelLoaded = true
  try {
    const dir = resolveModelDir()
    if (!dir) {
      modelError = '找不到模型目录（public/hextech-model）'
      return null
    }
    model = loadModel(dir)
    return model
  } catch (error) {
    modelError = String(error)
    return null
  }
}

let names: string[] = []
/**
 * **随包内置**的名字表（names.json，按当前游戏版本校对过）。
 *
 * 后端下发的名字表只能往上加、不能把它替换掉 —— 2026-10-22 实机事故：
 * 客户端数据包还停在 16.20（211 个强化），后端把候选表整体覆盖成 211，
 * 于是 4.0 新增的五杀乐队（重型/力量/鞭刺）从候选表里消失，三张牌全认不出来。
 * 随包名单是非降级基线，后端名单是"还能多认几个"的增量。
 */
let packagedNames: string[] = []
let loadError: string | null = null
let loadMs = 0
let capture: GdiCapture | null = null
let captureError: string | null = null
let lastElapsedMs = 0
let calls = 0
/** 因为"光标压在识别区上"被跳过的帧数（诊断用）。 */
let skipped = 0
/** 因为"画面没变"直接复用上次结果的帧数（诊断用）。 */
let cacheHits = 0

/** 性能遥测累计值（跟着日活上报走）。 */
let perfScans = 0
let perfCaptureSum = 0
let perfInferSum = 0
let perfInferMax = 0

/**
 * 一行性能摘要 —— **用玩家自己的机器说话，不需要任何人配合测试**。
 *
 * cap=抓屏均值ms、avg=识别均值ms、max=最慢一次、hit=缓存命中帧数。
 * 只有计数和毫秒，不含任何内容/账号/路径/对局信息。
 */
export function recognizerPerfSummary(): string {
  if (perfScans === 0) return ''
  return (
    'n=' + perfScans +
    ',hit=' + cacheHits +
    ',cap=' + Math.round(perfCaptureSum / perfScans) +
    ',avg=' + Math.round(perfInferSum / perfScans) +
    ',max=' + Math.round(perfInferMax)
  )
}

/**
 * 上一帧的墨迹签名 + 识别结果。
 *
 * **为什么要缓存**：卡片显示期间画面是**静止的** —— 同一张图会被反复识别几十次，
 * 而分类一次要 **33~45ms**（实测）。以前这里有过一份"标题区域指纹缓存"，随 PaddleOCR
 * 一起删掉了，理由写的是"新方案一轮三张只要 5ms" —— **那个前提是错的**（实测 33~45ms），
 * 于是出牌那几十秒里每 0.25~0.5 秒就阻塞主进程一次，表现就是"有时候突然卡顿一下"。
 */
let cachedSignature: string | null = null
let cachedResult: StripResult | null = null

/** 载入随包模板库。可以在 App 启动时调，几毫秒的事，不需要"预热"那套逻辑。 */
export function warmUp(): { ok: boolean; message?: string; loadMs: number; names: number } {
  if (model) return { ok: true, loadMs, names: names.length }
  const started = Date.now()
  const m = ensureModel()
  loadMs = Date.now() - started
  if (!m) {
    loadError = modelError ?? 'OCR 模型不可用'
    return { ok: false, message: loadError, loadMs, names: 0 }
  }
  // 候选名字表默认取模型目录里的 names.json；后端下发名单时用 setCandidateNames 覆盖。
  if (names.length === 0) {
    try {
      const dir = resolveModelDir()
      if (dir) {
        const list = JSON.parse(readFileSync(join(dir, 'names.json'), 'utf-8')) as Array<{ id: number; name: string }>
        names = [...new Set(list.map((x) => String(x.name ?? '').trim()).filter(Boolean))]
        packagedNames = names
      }
    } catch {
      // names.json 读不到就用空表，交给上层 setCandidateNames
    }
  }
  console.log('[hextech] 识别引擎 = ocr（自训练字分类器） 字表 %d 个 / 候选名 %d 个', m.chars.length, names.length)
  return { ok: true, loadMs, names: names.length }
}

/**
 * 用后端给的强化定义更新候选名字表（按版本走）。
 * 名字里出现模型字表没有的汉字时会被解码跳过——不影响其它名字。
 */
export function setCandidateNames(next: string[]): number {
  const clean = [...new Set(next.map((n) => String(n ?? '').trim()).filter(Boolean))]
  if (clean.length === 0) return names.length
  // **合并，不是覆盖**：随包名单（packagedNames）是基线，后端名单只做增量。
  // 覆盖方向错了会把新版本的强化从候选表里抹掉 —— 见 packagedNames 的注释。
  names = [...new Set([...packagedNames, ...clean])]
  return names.length
}

export function candidateNames(): string[] {
  return names
}

function ensureCapture(): GdiCapture | null {
  if (capture) return capture
  if (captureError) return null
  try {
    // 这里必须懒 require、不能静态 import：这个模块会被 scripts/devtools 下的 Node
    // 自检脚本直接跑（不是 Electron），静态 import electron 在那边会炸（实测过）。
    // 代价是 ESLint 的 no-var-requires 会报一条 —— 这是有意的，不改。
    const { screen } = require('electron') as { screen: { getPrimaryDisplay: () => { size: { width: number; height: number }; scaleFactor: number } } }
    const display = screen.getPrimaryDisplay()
    const width = Math.round(display.size.width * display.scaleFactor)
    const height = Math.round(display.size.height * display.scaleFactor)
    capture = new GdiCapture(width, height)
    return capture
  } catch (error) {
    captureError = String(error)
    return null
  }
}

/**
 * 诊断用的条带留档（**默认关闭**）。
 *
 * 为什么需要：识别偶尔会漏一张（合成集上 27 条里有 2 条），而**事后再想要那一帧就没了** ——
 * 之前那条路（每轮弹面板就整屏截图 + PNG 编码 + 同步写盘）正是因为太贵才被删掉的。
 * 这里做成另外一件事：只留**已经抓到手的那 954x65 原始条带**（memcpy 一次、254KB），
 * 而且必须显式开环境变量才生效：
 *
 *     RANKPEEK_HEXTECH_DUMP=1
 *
 * 产出目录：%TEMP%\rankpeek-hextech-dump\
 *   <时间戳>.bgra  978x64 的原始条带（BGRA，自上而下）
 *   <时间戳>.json  这一次的识别结果（每个卡位认出了什么、门控诊断）
 *
 * 限流：最多 400 个文件、两次之间至少 1.5 秒 —— 不会在整局里疯狂写盘。
 */
const DUMP_ENABLED = process.env.RANKPEEK_HEXTECH_DUMP === '1'
const DUMP_DIR = join(tmpdir(), 'rankpeek-hextech-dump')
const DUMP_MAX_FILES = 400
const DUMP_MIN_GAP_MS = 1500
let dumpCount = 0
let lastDumpAt = 0

function maybeDumpStrip(strip: Buffer, cap: GdiCapture, result: StripResult): void {
  if (!DUMP_ENABLED || dumpCount >= DUMP_MAX_FILES) {
    return
  }
  // **只留"没认全"的帧**。三张都认出来是正常情况，记下来只会把 400 个名额占满；
  // 真正要查的是"这一轮少了一张" —— 那时才需要原始像素 + 门控数值。
  if (result.full) {
    return
  }
  const now = Date.now()
  if (now - lastDumpAt < DUMP_MIN_GAP_MS) {
    return
  }
  lastDumpAt = now
  dumpCount++
  try {
    mkdirSync(DUMP_DIR, { recursive: true })
    const stamp = new Date().toISOString().replace(/[:.]/g, '-')
    writeFileSync(join(DUMP_DIR, stamp + '.bgra'), strip)
    writeFileSync(
      join(DUMP_DIR, stamp + '.json'),
      JSON.stringify(
        {
          strip: cap.geom.strip,
          regions: cap.geom.regions,
          screen: { width: cap.geom.screenWidth, height: cap.geom.screenHeight },
          // 字段名要和 SlotResult 对上（之前这里写的 s.avg / s.rarity 根本不存在，
          // 是补上主进程类型检查后才发现的 —— 运行时不报错，但留档里永远是 undefined）
          slots: result.slots.map((s) => ({
            name: s.name, score: s.score, second: s.second, reason: s.reason,
            gate: s.gate, bestGuess: s.bestGuess
          })),
          full: result.full,
          filled: result.filled
        },
        null,
        1
      )
    )
  } catch {
    // 留档失败绝不影响识别
  }
}

interface FramePrep {
  ok: true
  cap: GdiCapture
  slots: SlotImage[]
  strip: Buffer
  captureMs: number
}

type FrameSkip = { ok: false; outcome: RecognizerOutcome }

/**
 * 抓帧前置检查：模型、抓帧通道、光标位置。任一步不满足就返回"这一帧不可用"。
 *
 * 抽出来是为了让同步版和分片版**共用同一套判定** —— 判定逻辑只有一份，
 * 两个入口不会出现"一个认一个不认"的偏差。
 */
function prepareFrame(started: number): FramePrep | FrameSkip {
  const skip = (message: string): FrameSkip => ({
    ok: false,
    outcome: {
      available: false, textsBySlot: [[], [], []], texts: [], full: false,
      elapsedMs: Date.now() - started, timing: { captureMs: 0, inferMs: 0 }, message
    }
  })
  if (!model && !warmUp().ok) return skip(loadError ?? 'OCR 模型不可用')
  const cap = ensureCapture()
  if (!cap || !cap.available) return skip(captureError ?? '抓屏不可用')
  // **鼠标压在卡片上 → 这一帧直接不认。**
  //
  // 返回 available=false 而不是"没认到三张"：渲染层收到 available=false 会**原样保留**
  // 上一次的读数（scanCandidates 里那个分支直接 return，不碰面板也不碰已记录的牌），
  // 所以面板不会闪、更不会被 hover 期间那个错读数覆盖掉。
  if (cursorInStrip(cap)) {
    skipped++
    return skip('光标在识别区内（卡片悬停态），这一帧跳过')
  }
  const t0 = Date.now()
  /*
   * **只用外部帧源（WGC），不再回退 GDI。**
   *
   * 用户 2026-10-18 指出：回退等于"悄悄降级到会卡的模式"，等于没修 ——
   * 朋友的机器上一旦回退，就又回到打团卡 104ms 的状态，而他根本不会知道。
   *
   * 所以拿不到帧时**明确返回这一帧不可用**：渲染层收到 available=false 会原样保留
   * 上一次的读数，面板不闪也不会用陈旧画面，而不是偷偷切回 GDI 继续卡。
   * 只有一种情况会走到这里：应用刚启动、渲染进程还没把屏幕流接上（几秒）。
   */
  const external = frameProvider ? frameProvider() : null
  if (!external || external.length !== 3) return skip('抓帧通道还没就绪（WGC 未连接），这一帧跳过')
  const slots = external.map((s) => ({
    width: s.width,
    height: s.height,
    data: Buffer.from(s.data.buffer, s.data.byteOffset, s.data.byteLength)
  })) as SlotImage[]
  return { ok: true, cap, slots, strip: slots[0].data as Buffer, captureMs: Date.now() - t0 }
}

/** 把一次识别结果整理成对外形状（遥测累计、结果缓存、诊断留档都在这里）。 */
function assemble(
  prep: FramePrep,
  signature: string,
  result: StripResult,
  cacheHit: boolean,
  inferMs: number,
  started: number
): RecognizerOutcome {
  if (cacheHit) {
    cacheHits++
  } else {
    cachedSignature = signature
    cachedResult = result
  }
  perfScans++
  perfCaptureSum += prep.captureMs
  perfInferSum += inferMs
  if (inferMs > perfInferMax) perfInferMax = inferMs
  maybeDumpStrip(prep.strip, prep.cap, result)
  const textsBySlot = result.slots.map((s) => (s.name ? [s.name] : []))
  const texts = textsBySlot.flat()
  calls++
  lastElapsedMs = Date.now() - started
  return {
    available: true, textsBySlot, texts, full: result.full,
    elapsedMs: lastElapsedMs, timing: { captureMs: prep.captureMs, inferMs }, slots: result.slots,
    screenWidth: prep.cap.geom.screenWidth, screenHeight: prep.cap.geom.screenHeight,
    cached: cacheHit
  }
}

/**
 * 抓一帧并识别（**同步版，会阻塞调用线程 30~45ms**）。
 *
 * 只给非主进程的场合用：离线自检脚本、单测。主进程必须用 recognizeNowAsync。
 */
export function recognizeNow(): RecognizerOutcome {
  const started = Date.now()
  let captureMs = 0
  let inferMs = 0
  try {
    const prep = prepareFrame(started)
    if (!prep.ok) return prep.outcome
    captureMs = prep.captureMs
    const t1 = Date.now()
    // **画面没变就复用上次结果**：签名只做投影（几毫秒），比分类便宜一个数量级。
    // 签名一样 ⇒ 标题带和墨迹列都一样 ⇒ 切出来的格子一样 ⇒ 结果必然一样。
    const signature = stripSignature(prep.slots)
    const cacheHit = signature === cachedSignature && cachedResult !== null
    let result: StripResult
    if (cacheHit) {
      result = cachedResult as StripResult
    } else {
      const t2 = Date.now()
      const m = ensureModel()
      if (!m) {
        return {
          available: false, textsBySlot: [[], [], []], texts: [], full: false,
          elapsedMs: Date.now() - started,
          timing: { captureMs, inferMs: Date.now() - t1 },
          message: modelError ?? 'OCR 模型不可用'
        }
      }
      result = recognizeSlots(m, prep.slots, names)
      result.ms = Date.now() - t2
    }
    inferMs = Date.now() - t1
    return assemble(prep, signature, result, cacheHit, inferMs, started)
  } catch (error) {
    return {
      available: false, textsBySlot: [[], [], []], texts: [], full: false,
      elapsedMs: Date.now() - started, timing: { captureMs, inferMs }, message: String(error)
    }
  }
}

/**
 * 抓一帧并识别（**分片版，主进程用**）。
 *
 * 与 recognizeNow 唯一的区别：换成 recognizeSlotsAsync —— 每算一段
 * 就让出一次事件循环，避免整轮匹配（三张约 30~40ms）一次性占住主线程。
 * 画面没变时（缓存命中）两条路径完全一致：都不做分类，4~9ms 返回。
 */
export async function recognizeNowAsync(): Promise<RecognizerOutcome> {
  const started = Date.now()
  let captureMs = 0
  let inferMs = 0
  try {
    const prep = prepareFrame(started)
    if (!prep.ok) return prep.outcome
    captureMs = prep.captureMs
    const t1 = Date.now()
    const signature = stripSignature(prep.slots)
    const cacheHit = signature === cachedSignature && cachedResult !== null
    let result: StripResult
    if (cacheHit) {
      result = cachedResult as StripResult
    } else {
      const t2 = Date.now()
      const m = ensureModel()
      if (!m) {
        return {
          available: false, textsBySlot: [[], [], []], texts: [], full: false,
          elapsedMs: Date.now() - started,
          timing: { captureMs, inferMs: Date.now() - t1 },
          message: modelError ?? 'OCR 模型不可用'
        }
      }
      result = await recognizeSlotsAsync(m, prep.slots, names)
      result.ms = Date.now() - t2
    }
    inferMs = Date.now() - t1
    return assemble(prep, signature, result, cacheHit, inferMs, started)
  } catch (error) {
    return {
      available: false, textsBySlot: [[], [], []], texts: [], full: false,
      elapsedMs: Date.now() - started, timing: { captureMs, inferMs }, message: String(error)
    }
  }
}

export function recognizerStatus(): Record<string, unknown> {
  return {
    engine: 'ocr',
    modelReady: model !== null,
    modelChars: model?.chars.length ?? 0,
    modelError,
    loadMs,
    names: names.length,
    captureReady: capture !== null && capture.available,
    captureError,
    loadError,
    calls,
    lastElapsedMs,
    /** 因为"光标压在识别区上（卡片悬停态）"被跳过的帧数。 */
    skipped,
    /** 因为"画面没变"直接复用上次结果的帧数。 */
    cacheHits,
    geom: capture?.geom ?? null
  }
}

export function disposeRecognizer(): void {
  capture?.dispose()
  capture = null
}
