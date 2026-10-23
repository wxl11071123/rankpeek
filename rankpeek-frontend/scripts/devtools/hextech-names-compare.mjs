// 对比候选名单规模对准确率的影响：211（数据驱动） vs 474（后端全量）
import { readFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from '../../src/main/hextech/model.ts'
import { recognizeSlots } from '../../src/main/hextech/pipeline.ts'

const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const bundled = JSON.parse(readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')).map((x) => x.name)
const D = 'D:/rankpeek-research/closed-source/2026-10-13/dsh-followup/hextech-recognizer/data'
const meta = JSON.parse(readFileSync(join(D, 'frames.json'), 'utf-8'))

// 从后端拿全量定义
let backend = []
try {
  // 渲染层推给主进程的就是这个接口（getHextechAugmentDefinitions），按名字去重
  const res = await fetch('http://127.0.0.1:8080/api/v1/hextech/augment-definitions')
  const body = await res.json()
  const rows = Array.isArray(body) ? body : (body?.data ?? [])
  backend = [...new Set(rows.map((r) => r?.name).filter(Boolean))]
  console.log('后端定义（去重后）名字数：' + backend.length)
} catch (e) {
  console.log('后端取定义失败：' + String(e).slice(0, 80))
}

const W = 978, H = 64
function slotsOf(file) {
  const strip = new Uint8Array(readFileSync(join(D, 'frames', file)))
  return meta.regions.map(([x0, x1]) => {
    const w = x1 - x0
    const data = new Uint8Array(w * H * 4)
    for (let y = 0; y < H; y++) data.set(strip.subarray((y * W + x0) * 4, (y * W + x1) * 4), y * w * 4)
    return { width: w, height: H, data }
  })
}
function run(names, label) {
  let pass = 0, fail = 0
  const detail = []
  for (const c of meta.cases) {
    const r = recognizeSlots(model, slotsOf(c.file), names)
    const got = r.slots.map((s) => s.name)
    if (c.expect && c.expect.some((n) => !names.includes(n))) { detail.push('SKIP ' + c.label); continue }
    const ok = c.expect ? (r.full && c.expect.every((n, i) => got[i] === n))
      : c.expect_notfull ? r.full === false : r.filled === 0
    ok ? pass++ : fail++
    if (!ok) detail.push('FAIL ' + c.label + ' -> ' + got.join('/'))
  }
  console.log(label.padEnd(28) + pass + '/' + (pass + fail) + '  ' + detail.join(' | '))
}
run(bundled, '候选 211（数据驱动）')
if (backend.length) run(backend, '候选 ' + backend.length + '（后端全量）')
console.log('\n模型输出字表：' + model.chars.length + ' 个字')
