import { bandView } from '../../src/main/hextech/pipeline.ts'

// 造一个"实时卡位"：250x65，上下有亮边框，中间 25..43 行是文字
const W = 250, H = 65
const g = new Uint8Array(W * H)
for (let y = 0; y < H; y++) {
  for (let x = 0; x < W; x++) {
    if (y <= 2 || y >= H - 3) g[y*W+x] = 210            // 发光边框
    else if (y >= 25 && y <= 43) g[y*W+x] = (x % 20 < 12) ? 240 : 8   // 文字带
    else g[y*W+x] = 6
  }
}
const bv = bandView(g, W, H)
console.log('原始 %dx%d  ->  裁带后 %dx%d', W, H, bv.width, bv.height)
let firstInk = -1, lastInk = -1, border = 0
for (let y = 0; y < bv.height; y++) {
  for (let x = 0; x < bv.width; x++) {
    const v = bv.data[y*bv.width+x]
    if (v > 160) { if (firstInk < 0) firstInk = y; lastInk = y }
    if (v >= 180 && v <= 220) border++
  }
}
console.log('裁带后：墨迹行 %d..%d，边框色像素 %d 个（应为 0）', firstInk, lastInk, border)
console.log('结论: %s', (border === 0 && firstInk >= 0) ? '边框已剔除，只留文字带' : '仍有问题')
