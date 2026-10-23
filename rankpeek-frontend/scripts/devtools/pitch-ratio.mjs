
import { readFileSync } from 'node:fs'
const dir = 'public/hextech-templates'
const manifest = JSON.parse(readFileSync(dir + '/manifest.json', 'utf-8'))
const bin = new Uint8Array(readFileSync(dir + '/templates.bin'))
const W = manifest.width, H = manifest.height, N = manifest.names.length
console.log('模板:', N, '张', W + 'x' + H)
const ratios = []
const weird = []
for (let i = 0; i < N; i++) {
  const off = i * W * H
  let x0 = W, x1 = -1, y0 = H, y1 = -1
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
    if (bin[off + y * W + x] > 60) { if (x < x0) x0 = x; if (x > x1) x1 = x; if (y < y0) y0 = y; if (y > y1) y1 = y }
  }
  if (x1 < 0) continue
  const iw = x1 - x0 + 1, ih = y1 - y0 + 1
  const n = manifest.names[i].replace(/[\s，。！？、；：…—·「」『』（）《》]/g, '').length
  if (n === 0) continue
  ratios.push(iw / n / ih)
  if (iw / n / ih < 0.85 || iw / n / ih > 1.3) weird.push([manifest.names[i], n, iw, ih, (iw/n/ih).toFixed(3)])
}
ratios.sort((a,b)=>a-b)
const q = p => ratios[Math.min(ratios.length-1, Math.floor(ratios.length*p))]
console.log('每字宽度 / 字高（即真实字距比）:')
console.log('  min', ratios[0].toFixed(3), ' p10', q(0.1).toFixed(3), ' 中位', q(0.5).toFixed(3), ' p90', q(0.9).toFixed(3), ' max', ratios[ratios.length-1].toFixed(3))
console.log('  均值', (ratios.reduce((a,b)=>a+b,0)/ratios.length).toFixed(3))
console.log('\n代码里用的是 --max(4, ih*1.05)-- 即 1.05')
console.log('\n偏离 0.85~1.3 的:', weird.length)
for (const w of weird.slice(0,10)) console.log('  ', w.join('  '))
