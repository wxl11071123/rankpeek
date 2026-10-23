import test from 'node:test'
import assert from 'node:assert/strict'

import { stripSignature, type SlotImage } from './pipeline.ts'

/**
 * 造一张卡位图：黑底 + 若干白色字块（列区间）。
 *
 * 字块高度只占 65 行里的 42 行 —— 低于 pipeline 里 `FRAME_COVER = 0.9` 的卡框判据，
 * 所以不会被当成"贯穿整高的发光边框"清掉（那套逻辑是给棱彩/金框卡用的）。
 */
function makeSlot(width: number, height: number, blocks: Array<[number, number]>): SlotImage {
  const data = new Uint8Array(width * height * 4)
  for (const [x0, x1] of blocks) {
    for (let y = 12; y < height - 12; y += 1) {
      for (let x = x0; x < x1; x += 1) {
        const p = (y * width + x) * 4
        data[p] = 255
        data[p + 1] = 255
        data[p + 2] = 255
        data[p + 3] = 255
      }
    }
  }
  return { width, height, data }
}

test('stripSignature：同一张图签名一样（缓存会命中，跳过贵的分类）', () => {
  const first = makeSlot(120, 65, [[20, 40], [50, 70], [80, 100]])
  const second = makeSlot(120, 65, [[20, 40], [50, 70], [80, 100]])
  assert.equal(stripSignature([first]), stripSignature([second]))
})

test('stripSignature：多一个字块签名就变（缓存不命中，重跑识别）', () => {
  const before = makeSlot(120, 65, [[20, 40], [50, 70], [80, 100]])
  const after = makeSlot(120, 65, [[20, 40], [50, 70], [80, 100], [102, 112]])
  assert.notEqual(stripSignature([before]), stripSignature([after]))
})

test('stripSignature：整条全黑（没牌）返回占位符，不抛异常', () => {
  const blank = makeSlot(120, 65, [])
  assert.equal(stripSignature([blank]), '-')
})

test('stripSignature：签名是按卡位拼的，位置不同就是不同签名', () => {
  const left = makeSlot(120, 65, [[10, 30]])
  const right = makeSlot(120, 65, [[80, 100]])
  assert.notEqual(stripSignature([left]), stripSignature([right]))
})

test('stripSignature：三个卡位任意一个变了，整条签名就变', () => {
  const a = makeSlot(120, 65, [[20, 40]])
  const b = makeSlot(120, 65, [[20, 40]])
  const c1 = makeSlot(120, 65, [[20, 40]])
  const c2 = makeSlot(120, 65, [[20, 40], [60, 80]])
  assert.notEqual(stripSignature([a, b, c1]), stripSignature([a, b, c2]))
})
