import test from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { loadModel } from './hextech/model.ts'
import { recognizeSlots, recognizeSlotsAsync, type SlotImage } from './hextech/pipeline.ts'

/**
 * 识别分片（P0-1）的回归。
 *
 * 【防的是什么】
 * 识别跑在 Electron 主进程的事件循环上。整轮同步 30~45ms 会让贴片窗口的移动、
 * 命中判定、鼠标轮询全部排队 —— 玩家看到的是"面板晚半拍、鼠标顿一下"。
 * 分片后单次占用应该只剩一次前向的时间（约 2ms）。
 *
 * 这里锁两件事：
 *   1) 分片版与同步版**结果完全一致**（分片只改"什么时候让出"，不改任何判定）；
 *   2) 分片版的单次事件循环占用远小于整轮耗时。
 */

const W = 250
const H = 65
const model = loadModel(join(process.cwd(), 'public', 'hextech-model'))
const names: string[] = JSON.parse(
  readFileSync(join(process.cwd(), 'public', 'hextech-model', 'names.json'), 'utf-8')
).map((x: { name?: string }) => x.name).filter(Boolean)

/** 造一张卡位图：深色底 + 标题带里画"字"（笔画让切分与分类都真的跑起来）。 */
function slotImage(seed: number, bg = 22): SlotImage {
  const data = new Uint8Array(W * H * 4)
  for (let y = 0; y < H; y++) {
    for (let x = 0; x < W; x++) {
      let v = bg
      if (y >= 30 && y <= 47 && x >= 55 && x < 55 + 140) {
        const cell = Math.floor((x - 55) / 20)
        const inner = (x - 55) % 20
        if (inner > 2 && inner < 16 && (cell + seed) % 3 !== 0) v = 235
      }
      const i = (y * W + x) * 4
      data[i] = v
      data[i + 1] = v
      data[i + 2] = v
      data[i + 3] = 255
    }
  }
  return { width: W, height: H, data }
}

const strips = [
  [slotImage(0), slotImage(1), slotImage(2)],
  [slotImage(3), slotImage(0), slotImage(5)],
  [slotImage(7, 30), slotImage(2, 26), slotImage(9, 34)]
]

test('分片版与同步版识别结果完全一致', async () => {
  for (const strip of strips) {
    const sync = recognizeSlots(model, strip, names)
    const asyncResult = await recognizeSlotsAsync(model, strip, names)
    assert.deepEqual(asyncResult.slots, sync.slots)
    assert.equal(asyncResult.full, sync.full)
    assert.equal(asyncResult.filled, sync.filled)
  }
})

/** 量一段代码跑动期间，事件循环被同步占用的最大时长。 */
async function maxBlockMs(run: () => Promise<void>): Promise<number> {
  let maxBlock = 0
  let last = process.hrtime.bigint()
  let running = true
  let beats = 0
  const beat = () => {
    if (!running) return
    const now = process.hrtime.bigint()
    if (beats > 0) maxBlock = Math.max(maxBlock, Number(now - last) / 1e6)
    beats++
    last = now
    setImmediate(beat)
  }
  setImmediate(beat)
  await new Promise((resolve) => setImmediate(resolve))
  await run()
  await new Promise((resolve) => setImmediate(resolve))
  running = false
  return maxBlock
}

test('分片版不会长时间独占事件循环（同步版会）', async () => {
  const syncBlock = await maxBlockMs(async () => {
    for (const strip of strips) {
      recognizeSlots(model, strip, names)
      await new Promise((resolve) => setImmediate(resolve))
    }
  })
  const asyncBlock = await maxBlockMs(async () => {
    for (const strip of strips) {
      await recognizeSlotsAsync(model, strip, names)
      await new Promise((resolve) => setImmediate(resolve))
    }
  })

  // 阈值说明：真机真实帧用 npm run hextech:block 量到的是 2~3ms；
  // 这里是合成图（字更多、分配更多），而且跑在 node:test 里，GC 与测试框架都会占时间，
  // 所以留到 25ms。回归成"整轮同步"时这里会飙到几十上百毫秒，余量足够。
  assert.ok(
    asyncBlock < 25,
    '分片版单次事件循环占用 ' + asyncBlock.toFixed(1) + 'ms 过大（同步版是 ' + syncBlock.toFixed(1) + 'ms）'
  )
  // 相对判据：分片版必须比同步版好一个量级，这条不受机器快慢影响
  assert.ok(
    asyncBlock < syncBlock / 3,
    '分片版应当远小于同步版（sync=' + syncBlock.toFixed(1) + 'ms async=' + asyncBlock.toFixed(1) + 'ms）'
  )
})
