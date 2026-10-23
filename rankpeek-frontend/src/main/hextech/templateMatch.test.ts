import test from 'node:test'
import assert from 'node:assert/strict'

import {
  TPL_CH,
  TPL_CW,
  TPL_SCALES,
  CachedTemplateMatcher,
  cropToStrip,
  loadTemplateBank,
  matchStrip,
  matchStripAsync,
  stripSignature,
  stripVector,
  type GrayStrip,
} from './templateMatch.ts'

/** 造一张灰度条：黑底 + 若干白色方块（模拟字块）。 */
function makeStrip(width: number, height: number, blocks: Array<[number, number, number, number]>, ink = 255): GrayStrip {
  const data = new Uint8Array(width * height)
  for (const [x0, y0, x1, y1] of blocks) {
    for (let y = y0; y <= y1; y++) {
      for (let x = x0; x <= x1; x++) data[y * width + x] = ink
    }
  }
  return { data, width, height }
}

test('cropToStrip 对 250x25 原样返回', () => {
  const s = makeStrip(250, 25, [[10, 5, 40, 20]])
  assert.equal(cropToStrip(s), s)
})

test('cropToStrip 对高图按墨迹带居中裁 25 行', () => {
  // 65 高的图，字带在 y=28..46
  const s = makeStrip(250, 65, [[10, 28, 40, 46]])
  const out = cropToStrip(s)
  assert.equal(out.height, 25)
  assert.equal(out.width, 250)
  // 原图 y=28..46 的墨迹必须还在裁出来的图里
  let ink = 0
  for (let y = 0; y < out.height; y++) {
    for (let x = 0; x < out.width; x++) if (out.data[y * out.width + x] > 160) ink++
  }
  assert.ok(ink > 0, '裁完不能把字裁掉')
})

test('stripVector：空图返回 null，有墨迹则 L2 归一化', () => {
  const empty = makeStrip(250, 25, [])
  assert.equal(stripVector(empty), null)

  const s = makeStrip(250, 25, [[60, 5, 80, 20], [90, 5, 110, 20]])
  const v = stripVector(s)
  assert.ok(v)
  assert.equal(v!.length, TPL_CH * TPL_CW)
  let sum = 0
  for (let i = 0; i < v!.length; i++) sum += v![i] * v![i]
  assert.ok(Math.abs(sum - 1) < 1e-4, 'L2 范数应为 1，实际 ' + sum)
})

test('stripVector：墨迹极少视为空帧', () => {
  const s = makeStrip(250, 25, [[100, 10, 103, 12]])   // 只有 12 个像素
  assert.equal(stripVector(s), null)
})

test('loadTemplateBank：字节不足要报错', () => {
  const names = ['甲', '乙']
  assert.throws(() => loadTemplateBank(new Uint8Array(10), names, 250, 25))
})

test('matchStrip：两字块查询命中两字模板，不命中三字模板', () => {
  const twoA = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  const twoB = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  const three = makeStrip(250, 25, [[60, 4, 78, 21], [82, 4, 100, 21], [104, 4, 122, 21]])

  const names = ['两字甲', '两字乙', '三字丙']
  const bin = new Uint8Array(250 * 25 * 3)
  bin.set(twoA.data, 0)
  bin.set(twoB.data, 250 * 25)
  bin.set(three.data, 250 * 25 * 2)

  const bank = loadTemplateBank(bin, names, 250, 25)
  assert.equal(bank.vectors.length, 3)

  const query = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  const hit = matchStrip(query, bank)
  assert.ok(hit)
  assert.equal(hit!.name, '两字甲')
  assert.ok(hit!.score > 0.99, '同形应当几乎满分，实际 ' + hit!.score)
})

test('matchStrip：空帧返回 null', () => {
  const bin = new Uint8Array(250 * 25)
  bin.set(makeStrip(250, 25, [[70, 4, 88, 21]]).data, 0)
  const bank = loadTemplateBank(bin, ['甲'], 250, 25)
  assert.equal(matchStrip(makeStrip(250, 25, []), bank), null)
})

test('缩放档位覆盖压扁/拉伸的常见范围', () => {
  assert.ok(TPL_SCALES[0] <= 0.75, '要能处理被压扁（宽高比偏大）的帧')
  assert.ok(TPL_SCALES[TPL_SCALES.length - 1] >= 1.25, '要能处理被拉伸的帧')
})
function makeBank() {
  const two = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  const three = makeStrip(250, 25, [[60, 4, 78, 21], [82, 4, 100, 21], [104, 4, 122, 21]])
  const bin = new Uint8Array(250 * 25 * 2)
  bin.set(two.data, 0)
  bin.set(three.data, 250 * 25)
  return loadTemplateBank(bin, ['两字甲', '三字丙'], 250, 25)
}

test('matchStripAsync 与同步版结果一致（分片不改变结果）', async () => {
  const bank = makeBank()
  const q = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  const a = matchStrip(q, bank)
  const b = await matchStripAsync(q, bank, { chunkMs: 0 })
  assert.deepEqual(b, a)
})

test('分片版确实会让出事件循环', async () => {
  const bank = makeBank()
  const q = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  let yielded = false
  const timer = setTimeout(() => { yielded = true }, 0)
  await matchStripAsync(q, bank, { chunkMs: 0 })
  await new Promise((r) => setTimeout(r, 1))
  clearTimeout(timer)
  assert.equal(yielded, true)
})

test('stripSignature：同样的图签名相同，不同的图签名不同', () => {
  const a = makeStrip(250, 25, [[70, 4, 88, 21]])
  const b = makeStrip(250, 25, [[70, 4, 88, 21]])
  const c = makeStrip(250, 25, [[60, 4, 78, 21]])
  assert.equal(stripSignature(a), stripSignature(b))
  assert.notEqual(stripSignature(a), stripSignature(c))
})

test('CachedTemplateMatcher：静帧复用，换帧才重算', () => {
  const bank = makeBank()
  const q = makeStrip(250, 25, [[70, 4, 88, 21], [92, 4, 110, 21]])
  const m = new CachedTemplateMatcher(bank)
  const first = m.match(q)
  const again = m.match({ data: q.data.slice(), width: q.width, height: q.height })
  assert.deepEqual(again, first)
  assert.equal(again!.name, '两字甲')

  m.reset()
  const other = makeStrip(250, 25, [[60, 4, 78, 21], [82, 4, 100, 21], [104, 4, 122, 21]])
  assert.equal(m.match(other)!.name, '三字丙')
})
