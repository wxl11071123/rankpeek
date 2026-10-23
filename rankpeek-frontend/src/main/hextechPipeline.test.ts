import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from './hextech/model.ts'
import { recognizeSlots, type SlotImage } from './hextech/pipeline.ts'

/**
 * 棱彩卡识别回归。
 *
 * 【这个测试防的是什么】
 * 棱彩/金色卡的卡框是**贯穿整条高度**的发光竖条。它会污染 `titleBand`：
 * 边框让每一行都有墨 → 整条高度被当成标题行 → `relBand=1` → 闸门
 * （要求 relBand ∈ [0.15,0.55]）判"这不是卡牌界面" → **三张卡一起被挡掉**。
 * 实机表现就是"开卡了，面板上一张都不显示"。
 *
 * 修法是在 `recognizeSlots` 里先把"覆盖率 >= 90% 条高"的列当边框清零。
 * 这里用**照实测参数造的合成图**锁住这个行为 —— 不需要真实截图也能回归。
 */

const W = 250
const H = 65
const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names: string[] = JSON.parse(
  readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')
).map((x: { name?: string }) => x.name).filter(Boolean)

/**
 * 造一张"卡位"图：深色卡底 + 标题带（第 30~47 行，占一半宽度）。
 *
 * 参数照**真实棱彩卡实测**：
 *   - 边框 19 列宽、**65/65 行**有墨（覆盖率 100%）
 *   - "文字"列只在 30~47 行有墨（**18/65 = 28%**）
 * 两者差 3.2 倍 —— 这就是 90% 门槛的余量来源。
 */
function slotImage(opts: { bg?: number; stripe?: boolean; stripeRows?: number } = {}): SlotImage {
  const bg = opts.bg ?? 20
  const data = new Uint8Array(W * H * 4)
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      let v = bg
      if (y >= 30 && y <= 47 && x >= 60 && x < 60 + W / 2) v = x % 7 < 3 ? 235 : bg
      if (opts.stripe && x >= 7 && x < 26 && y <= (opts.stripeRows ?? H - 1)) v = 240
      const i = (y * W + x) * 4
      data[i] = v
      data[i + 1] = v
      data[i + 2] = v
      data[i + 3] = 255
    }
  }
  return { width: W, height: H, data }
}

const reasons = (slots: SlotImage[]) => recognizeSlots(model, slots, names).slots.map((s) => s.reason)

test('普通卡（无竖直边框）：三张都过闸门', () => {
  const rs = reasons([slotImage(), slotImage(), slotImage()])
  // 造的是假文字，读不出名字是正常的（no-match/low-score）；
  // 这里只锁"闸门没把它当没卡"——那是 no-card。
  for (const r of rs) assert.notEqual(r, 'no-card')
})

test('棱彩卡（贯穿整条高度的边框）：仍然过闸门 —— 修复前这里是三张 no-card', () => {
  const rs = reasons([slotImage({ stripe: true }), slotImage(), slotImage()])
  for (const r of rs) assert.notEqual(r, 'no-card')
})

test('真实棱彩条带布局：边框落在槽 0 左侧和槽 2 右侧，两张都要过闸门', () => {
  const rs = reasons([slotImage({ stripe: true }), slotImage(), slotImage({ stripe: true })])
  for (const r of rs) assert.notEqual(r, 'no-card')
})

test('判据不是"永远当边框"：只覆盖 78% 条高的竖条不算边框（门槛是 90%）', () => {
  // 竖条到第 50 行（51/65 = 78%），加上 30~47 行的标题带 → 连续有墨段变成 0~47 = 74% 条高，
  // 仍然 > 0.55 → 闸门照旧判"不是卡牌界面"。这是**已知边界**，不是回归。
  const rs = reasons([slotImage({ stripe: true, stripeRows: 50 }), slotImage(), slotImage()])
  assert.equal(rs[0], 'no-card')
})

test('普通对局（背景亮）：三张一起被挡 —— 负样本防线不受影响', () => {
  const r = recognizeSlots(model, [slotImage({ bg: 120 }), slotImage({ bg: 120 }), slotImage({ bg: 120 })], names)
  assert.equal(r.filled, 0)
  assert.equal(r.full, false)
  assert.deepEqual(r.slots.map((s) => s.reason), ['no-card', 'no-card', 'no-card'])
})
