/**
 * 海斗抓图小程序（独立跑，不用打包）。
 *
 * 用途：你打游戏的时候它自动把"抓取位置的原始图"按海克斯存下来，
 * 你只需要去文件夹里扫一眼，把进错文件夹的删掉或挪走。
 *
 * 规则（用户 2026-10-17 定）：
 *   - 三个卡位**分开存**，一个卡位一张牌
 *   - 用现有模型做**预识别**，识别出的名字就是文件夹名
 *   - 同一个海克斯**两分钟内**不再存第二张
 *   - 每个海克斯最多 **20** 张
 *   - 只存**标题**（用闸门算出来的标题带裁，上下各留 3 像素）
 *   - 没认出名字的**不存**
 *
 * 用法：node scripts/devtools/hextech-capture-dataset.mjs [输出目录]
 * 默认输出到 %APPDATA%\RankPeek\captures
 */
import { mkdirSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { deflateSync } from 'node:zlib'
import { GdiCapture } from './_capture-standalone.ts'
import { recognizeSlots, slotFeatures } from '../../src/main/hextech/pipeline.ts'
import { loadModel } from '../../src/main/hextech/model.ts'
import { readFileSync } from 'node:fs'

const OUT = process.argv[2] || join(process.env.APPDATA || '.', 'RankPeek', 'captures')
const POLL_MS = 500
const COOLDOWN_MS = 2 * 60 * 1000
const MAX_PER_AUG = 20
/** 每轮连拍几张：牌从展开到稳定大约一两秒，主循环 500ms 一次，5 张正好覆盖全过程。 */
const BURST = 5
const BAND_PAD = 3
const SCREEN_W = Number(process.argv[3] || 2560)
const SCREEN_H = Number(process.argv[4] || 1440)

const model = loadModel(process.cwd() + '/public/hextech-model')
const names = JSON.parse(readFileSync('public/hextech-model/names.json', 'utf-8')).map((x) => x.name).filter(Boolean)

/** 最小 PNG 编码器（8 位灰度）。 */
function pngGray(w, h, px) {
  const raw = Buffer.alloc((w + 1) * h)
  for (let y = 0; y < h; y++) {
    raw[y * (w + 1)] = 0
    px.copy(raw, y * (w + 1) + 1, y * w, (y + 1) * w)
  }
  const chunk = (type, data) => {
    const len = Buffer.alloc(4); len.writeUInt32BE(data.length)
    const body = Buffer.concat([Buffer.from(type, 'ascii'), data])
    const crc = Buffer.alloc(4); crc.writeUInt32BE(crc32(body) >>> 0)
    return Buffer.concat([len, body, crc])
  }
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4)
  ihdr[8] = 8; ihdr[9] = 0; ihdr[10] = 0; ihdr[11] = 0; ihdr[12] = 0
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr), chunk('IDAT', deflateSync(raw)), chunk('IEND', Buffer.alloc(0))
  ])
}
let CRC_T = null
function crc32(buf) {
  if (!CRC_T) {
    CRC_T = new Int32Array(256)
    for (let n = 0; n < 256; n++) { let c = n; for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1; CRC_T[n] = c }
  }
  let c = -1
  for (let i = 0; i < buf.length; i++) c = CRC_T[(c ^ buf[i]) & 0xff] ^ (c >>> 8)
  return c ^ -1
}

const lastSaved = new Map()
const counts = new Map()
/** name -> 这一轮还要连拍几张（>0 表示连拍进行中，此时不看冷却）。 */
const burstLeft = new Map()
mkdirSync(OUT, { recursive: true })

function save(slotName, gray, w, y0, y1) {
  const now = Date.now()
  const left = burstLeft.get(slotName) ?? 0
  if (left > 0) {
    // **连拍中：不看冷却。** 不然第 2 张就会被自己的冷却挡掉。
    burstLeft.set(slotName, left - 1)
  } else {
    if ((lastSaved.get(slotName) ?? 0) + COOLDOWN_MS > now) return false
    burstLeft.set(slotName, BURST - 1)
  }
  const n = counts.get(slotName) ?? (() => {
    const dir = join(OUT, slotName)
    try { return readdirSync(dir).length } catch { return 0 }
  })()
  if (n >= MAX_PER_AUG) return false
  const dir = join(OUT, slotName)
  mkdirSync(dir, { recursive: true })
  const bh = y1 - y0 + 1
  const px = Buffer.alloc(w * bh)
  for (let y = 0; y < bh; y++) px.set(gray.subarray((y0 + y) * w, (y0 + y + 1) * w), y * w)
  const stamp = new Date().toISOString().replace(/[:.]/g, '-')
  writeFileSync(join(dir, stamp + '.png'), pngGray(w, bh, px))
  lastSaved.set(slotName, now)
  counts.set(slotName, n + 1)
  return true
}

const cap = new GdiCapture(SCREEN_W, SCREEN_H)
console.log('输出目录: ' + OUT)
console.log('每 ' + POLL_MS + 'ms 扫一次，每轮连拍 ' + BURST + ' 张，冷却 ' + COOLDOWN_MS / 1000 + 's，上限 ' + MAX_PER_AUG + ' 张/海克斯')
console.log('Ctrl+C 停止')

let saved = 0
for (;;) {
  const t0 = Date.now()
  try {
    const slots = cap.sliceSlots(cap.grabStrip())
    const result = recognizeSlots(model, slots, names)
    if (result.filled === 3) {
      for (let i = 0; i < 3; i++) {
        const name = result.slots[i]?.name
        if (!name) continue
        const s = slots[i]
        const gray = new Uint8Array(s.width * s.height)
        for (let p = 0, q = 0; p < gray.length; p++, q += 4) gray[p] = s.data[q]
        const f = slotFeatures(gray, s.width, s.height)
        if (!f.band) continue
        const y0 = Math.max(0, f.band.y0 - BAND_PAD)
        const y1 = Math.min(s.height - 1, f.band.y1 + BAND_PAD)
        if (save(name, gray, s.width, y0, y1)) {
          saved++
          console.log('[' + new Date().toLocaleTimeString('zh-CN') + '] 存 ' + name + '  第 ' + counts.get(name) + ' 张')
        }
      }
    }
  } catch (e) {
    console.error('出错: ' + String(e))
  }
  const wait = POLL_MS - (Date.now() - t0)
  if (wait > 0) await new Promise((r) => setTimeout(r, wait))
}
