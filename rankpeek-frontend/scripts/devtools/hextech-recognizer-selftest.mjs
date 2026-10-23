/**
 * 海斗识别自检（不需要进游戏）。
 *
 *   cd rankpeek-frontend && node scripts/devtools/hextech-recognizer-selftest.mjs
 *   node scripts/devtools/hextech-recognizer-selftest.mjs --frames <目录>   # 用真实对局帧验证
 *
 * 分两段：
 *   A) 模型 + 管线：用导出的真实对局帧（978x64 BGRA）跑完整链路，核对三张名字
 *   B) 抓屏：koffi/GDI 抓一帧，量耗时（不需要游戏，抓的是当前桌面）
 */
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createRequire } from 'node:module'

/**
 * 给 capture.ts 补一个 require。
 *
 * capture.ts 里是裸 `require('koffi')`（主进程构建里 koffi 是原生模块，必须走 CJS），
 * 而这个自检脚本是 .mjs，在纯 Node 下跑没有 `require` —— 于是 B) 段一直是一句
 * "抓屏失败：ReferenceError: require is not defined"，**从来没真正量过 GDI 抓屏**。
 *
 * 在 ESM 里给全局补一个 createRequire 出来的 require，capture.ts 就能照常工作，
 * 而且不用为了测试去改生产代码。
 */
globalThis.require = createRequire(import.meta.url)
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'
import { GdiCapture, geomForScreen } from '../../src/main/hextech/capture.ts'

const MODEL_DIR = join(process.cwd(), 'public', 'hextech-model')
if (!existsSync(MODEL_DIR)) {
  console.error('找不到模型目录：' + MODEL_DIR)
  process.exit(1)
}
const t0 = Date.now()
const model = loadModel(MODEL_DIR)
const loadMs = Date.now() - t0
const names = JSON.parse(readFileSync(join(MODEL_DIR, 'names.json'), 'utf-8')).map((x) => x.name).filter(Boolean)
console.log('模型：' + model.chars.length + ' 个字 / 候选名 ' + names.length + ' 个 / 载入 ' + loadMs + 'ms')

const argv = process.argv.slice(2)
const fi = argv.indexOf('--frames')
const framesDir = fi >= 0 ? argv[fi + 1] : null
let pass = 0
let fail = 0

if (framesDir && existsSync(framesDir)) {
  const cases = JSON.parse(readFileSync(join(framesDir, '..', 'frames.json'), 'utf-8'))
  const W = 978
  const H = 64
  const regions = cases.regions
  console.log('\n--- A) 真实对局帧 ---')
  for (const c of cases.cases) {
    const p = join(framesDir, c.file)
    if (!existsSync(p)) continue
    const strip = new Uint8Array(readFileSync(p))
    // 把整条切成三个卡位（与 GDI 抓屏后的处理一致）
    const slots = regions.map(([x0, x1]) => {
      const w = x1 - x0
      const data = new Uint8Array(w * H * 4)
      for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
      return { width: w, height: H, data }
    })
    const t = process.hrtime.bigint()
    const r = recognizeSlots(model, slots, names)
    const ms = Number(process.hrtime.bigint() - t) / 1e6
    const got = r.slots.map((s) => s.name)
    let verdict
    if (c.expect && c.expect.some((n) => !names.includes(n))) {
      verdict = 'SKIP'   // 期望里的名字不在本版本候选表里（老版本 fixture），无法识别是正确行为
    } else if (c.expect) {
      verdict = r.full && c.expect.every((n, i) => got[i] === n) ? 'PASS' : 'FAIL'
    } else if (c.expect_notfull) {
      verdict = r.full === false ? 'PASS' : 'FAIL'
    } else {
      verdict = r.filled === 0 ? 'PASS' : 'FAIL'
    }
    if (verdict === 'PASS') pass++
    else if (verdict === 'FAIL') fail++
    const want = c.expect ? c.expect.join('/') : (c.expect_notfull ? '非完整三卡' : '无卡')
    console.log('[' + verdict + '] ' + c.label.padEnd(20) + ' 期望 ' + want.padEnd(22) + ' 得到 ' + got.map((x) => x || '—').join('/') + '  (' + ms.toFixed(1) + 'ms)')
  }
  console.log('用例 ' + pass + '/' + (pass + fail) + '（SKIP 不计入）')
} else {
  console.log('\n（没给 --frames，跳过真实帧验证）')
}

console.log('\n--- B) GDI 抓屏 ---')
try {
  const geom = geomForScreen(1920, 1080)
  console.log('抓取区 ' + JSON.stringify(geom.strip) + '，三条 ' + JSON.stringify(geom.regions))
  const cap = new GdiCapture(1920, 1080)
  const strip = cap.grabStrip()
  let sum = 0
  for (let i = 0; i < strip.length; i += 4) sum += strip[i]
  console.log('抓一帧 ' + strip.length + ' 字节，灰度均值 ' + (sum / (strip.length / 4)).toFixed(1))
  for (let i = 0; i < 20; i++) cap.grabStrip()
  const N = 200
  const s = process.hrtime.bigint()
  for (let i = 0; i < N; i++) cap.grabStrip()
  const ms = Number(process.hrtime.bigint() - s) / 1e6 / N
  console.log('抓一次 ' + ms.toFixed(2) + ' ms -> 0.5s 轮询占单核 ' + ((ms / 500) * 100).toFixed(2) + '% | 0.25s 轮询 ' + ((ms / 250) * 100).toFixed(2) + '%')
  const slots = cap.sliceSlots(strip)
  const r = recognizeSlots(model, slots, names)
  console.log('对当前桌面识别结果：' + JSON.stringify(r.slots.map((x) => x.name)) + ' (' + r.ms.toFixed(1) + 'ms) —— 没进游戏时应为全空')
  cap.dispose()
} catch (error) {
  console.log('抓屏失败：%s', String(error))
}

process.exit(fail === 0 ? 0 : 1)
