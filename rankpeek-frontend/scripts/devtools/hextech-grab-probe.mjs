/**
 * 把应用抓屏路径（GdiCapture）实际拿到的条带存下来，用来和"屏幕上肉眼看到的"对照。
 *   node scripts/devtools/hextech-grab-probe.mjs
 */
import { writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
// capture.ts 里是裸 require('koffi')（生产构建需要），Node 直接跑要补一个 require
globalThis.require = createRequire(import.meta.url)
import { GdiCapture } from '../../src/main/hextech/capture.ts'

const cap = new GdiCapture()
if (!cap.available) {
  console.log('抓屏不可用: ' + cap.message)
  process.exit(1)
}
const strip = cap.grabStrip()
const geom = cap.geom
console.log('几何 ' + JSON.stringify(geom))
let sum = 0
for (let i = 0; i < strip.length; i += 4) sum += strip[i]
console.log('灰度均值 ' + (sum / (strip.length / 4)).toFixed(1) + '，字节 ' + strip.length)
writeFileSync('D:\\rankpeek-research\\closed-source\\2026-10-13\\dsh-followup\\grab-app.bgra', strip)
cap.dispose()
console.log('已写出 grab-app.bgra')
