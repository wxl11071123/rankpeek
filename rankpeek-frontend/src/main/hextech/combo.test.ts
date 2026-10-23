import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, writeFileSync } from 'node:fs'
import { gzipSync } from 'node:zlib'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

import {
  championAugmentStats,
  estimateAugment,
  globalAugmentStats,
  setSnapshotCacheDir,
  warmUpCombo
} from './combo.ts'

/**
 * 面板显示口径的回归护栏（2026-10-18 数据口径审计）。
 *
 * 【为什么要这份测试】
 * 用户 2026-10-18 反馈"有些数据跟我的认知不一样，你确定现在的数据没有回退吗"，
 * 怀疑 1b0b701d（"胜率不再回退全局"）把某个口径改坏了。要回答"有没有回退"，
 * 光靠读代码不够 —— 得把**改动前后的契约**钉死成可执行断言，以后谁再动
 * buildAugmentStats / estimateAugment，这几条会立刻红。
 *
 * 【造一份合成快照而不是读真实 combo.bin】
 * 真实快照有 3.24M 局、路径还跟用户机器绑定，不能进测试。这里手工造一份
 * 最小快照（2 英雄 × 3 强化），每个数字都是**手算得出来的**，断言才不是自证。
 * 二进制格式与 build-snapshot.py 一致：8 字节魔数 + 4 字节头长 + JSON 头 + 紧排段。
 */

const CHAMPS = [1, 2]
const AUGS = [100, 200, 300]
const ITEMS = [1001, 1002]

interface SectionSpec {
  name: string
  dtype: '<u2' | '<u4'
  shape: number[]
  values: number[]
}

/**
 * 数据布局（手算基准）：
 *
 *   全局：aug100 n=43 wr=57% / aug200 n=25 wr=51% / aug300 n=0（没数据）
 *   英雄1：aug100 n=3  wr=60%（**不足 20，但仍要报真实值**）
 *          aug200 n=25 wr=50%（够 20，有名次）
 *          aug300 n=0（这个英雄没这格）
 *   英雄2：aug100 n=40 wr=55% / aug200 n=0 / aug300 n=0
 *   强化对 (aug200 → aug100) n=60 wr=65%
 *   组合格 (英雄1, aug200, aug100) n=15 wr=70%
 */
function snapshotSections(): SectionSpec[] {
  return [
    { name: 'augWr', dtype: '<u2', shape: [3], values: [5700, 5100, 0] },
    { name: 'augN', dtype: '<u4', shape: [3], values: [43, 25, 0] },
    { name: 'pairWr', dtype: '<u2', shape: [3, 3], values: [0, 0, 0, 6500, 0, 0, 0, 0, 0] },
    { name: 'pairN', dtype: '<u4', shape: [3, 3], values: [0, 0, 0, 60, 0, 0, 0, 0, 0] },
    { name: 'champAugWr', dtype: '<u2', shape: [2, 3], values: [6000, 5000, 0, 5500, 0, 0] },
    { name: 'champAugN', dtype: '<u4', shape: [2, 3], values: [3, 25, 0, 40, 0, 0] },
    { name: 'champWr', dtype: '<u2', shape: [2], values: [5200, 4800] },
    { name: 'champN', dtype: '<u4', shape: [2], values: [1000, 1000] },
    { name: 'itemWr', dtype: '<u2', shape: [2], values: [5100, 4900] },
    { name: 'itemN', dtype: '<u4', shape: [2], values: [500, 300] },
    { name: 'champItemWr', dtype: '<u2', shape: [2, 2], values: [5100, 4900, 5000, 5000] },
    { name: 'champItemN', dtype: '<u4', shape: [2, 2], values: [400, 200, 300, 100] },
    { name: 'augItemWr', dtype: '<u2', shape: [3, 2], values: [5000, 5000, 5000, 5000, 5000, 5000] },
    { name: 'augItemN', dtype: '<u4', shape: [3, 2], values: [100, 100, 100, 100, 100, 100] },
    // L3 只有一个格：英雄下标 0、强化1 下标 1、强化2 下标 0（键必须严格递增）
    { name: 'l3Champ', dtype: '<u2', shape: [1], values: [0] },
    { name: 'l3A1', dtype: '<u2', shape: [1], values: [1] },
    { name: 'l3A2', dtype: '<u2', shape: [1], values: [0] },
    { name: 'l3Wr', dtype: '<u2', shape: [1], values: [7000] },
    { name: 'l3N', dtype: '<u4', shape: [1], values: [15] }
  ]
}

/** 写一份合成 combo.bin 到临时目录，返回目录。 */
function writeSyntheticSnapshot(): string {
  const dir = mkdtempSync(join(tmpdir(), 'rp-combo-audit-'))
  const chunks: Buffer[] = []
  const sections: Array<{ name: string; dtype: string; shape: number[]; offset: number; bytes: number }> = []
  let written = 0
  for (const spec of snapshotSections()) {
    // 段起点必须 4 字节对齐：u32 视图不能建在奇数偏移上
    const pad = (4 - (written % 4)) % 4
    if (pad > 0) {
      chunks.push(Buffer.alloc(pad))
      written += pad
    }
    const width = spec.dtype === '<u2' ? 2 : 4
    const buf = Buffer.alloc(spec.values.length * width)
    spec.values.forEach((value, index) => {
      if (spec.dtype === '<u2') {
        buf.writeUInt16LE(value, index * 2)
      } else {
        buf.writeUInt32LE(value, index * 4)
      }
    })
    sections.push({ name: spec.name, dtype: spec.dtype, shape: spec.shape, offset: written, bytes: buf.length })
    chunks.push(buf)
    written += buf.length
  }
  const header = {
    games: 1000,
    generatedAt: 1700000000000,
    champs: CHAMPS,
    augs: AUGS,
    items: ITEMS,
    sections,
    versions: { '16.20.1': 1000 }
  }
  // JSON 头要补齐到 4 字节 —— 生成脚本和 parseSnapshot 都依赖这一点
  let json = JSON.stringify(header)
  while ((12 + Buffer.byteLength(json)) % 4 !== 0) {
    json += ' '
  }
  const head = Buffer.alloc(12)
  head.write('RPHT0001', 0, 'ascii')
  head.writeUInt32LE(Buffer.byteLength(json), 8)
  writeFileSync(join(dir, 'combo.bin'), gzipSync(Buffer.concat([head, Buffer.from(json, 'utf8'), ...chunks])))
  return dir
}

const dir = writeSyntheticSnapshot()
setSnapshotCacheDir(dir)
const status = warmUpCombo()

test('合成快照能被载入（保证下面几条断言跑在它上面，不是随包内置那份）', () => {
  assert.equal(status.loaded, true, status.message)
  assert.equal(status.games, 1000)
  assert.equal(status.augs, 3)
  assert.equal(status.champs, 2)
})

test('样本不足（3 < 20）也报真实胜率 —— 1b0b701d 的核心行为，不许改回 null', () => {
  const rows = championAugmentStats(1)
  const low = rows.find((row) => row.augmentId === 100)
  assert.ok(low)
  assert.equal(low.samples, 3)
  // 以前这里是 null，界面上就退回全局榜 —— 用户看到"阿克尚 × 面包和奶酪 56.81%"
  // 那种"别人的胜率"。现在必须给真实值 + 真实样本数，由玩家自己判断。
  assert.equal(low.winRate, 0.6)
  assert.equal(low.pickRate, 0.003)
})

test('名次与分母没有跟着放宽 —— "样本不足也报值"不该改变任何名次', () => {
  const rows = championAugmentStats(1)
  const low = rows.find((row) => row.augmentId === 100)
  const enough = rows.find((row) => row.augmentId === 200)
  assert.ok(low && enough)
  // 3 个样本不进榜：名次是"值得参考"的意思
  assert.equal(low.rank, null)
  assert.equal(enough.rank, 1)
  // ranked 的分母只数 samples >= MIN_SAMPLES.champAug(20) 的那些
  assert.equal(enough.ranked, 1)
  assert.equal(low.ranked, 1)
})

test('一场样本都没有时 winRate 必须是 null —— 面板靠它区分"这个英雄没数据"', () => {
  const rows = championAugmentStats(2)
  const empty = rows.find((row) => row.augmentId === 200)
  const other = rows.find((row) => row.augmentId === 100)
  assert.ok(empty && other)
  assert.equal(empty.samples, 0)
  assert.equal(empty.winRate, null)
  assert.equal(other.winRate, 0.55)
  // 全局榜里同一张牌是有数的 —— 这正是"回退全局"会发生的地方，
  // 面板必须自己认出"英雄这一格是空的"，不能把下面这个 0.51 当成该英雄的
  const global = globalAugmentStats().find((row) => row.augmentId === 200)
  assert.ok(global)
  assert.equal(global.winRate, 0.51)
})

test('estimateAugment：samples 取"最终主导那一层"，不是全局那一层', () => {
  const estimate = estimateAugment(1, 200, 100)
  assert.equal(estimate.level, 'combo')
  assert.equal(estimate.samples, 15)
  assert.equal(estimate.confident, true)
  // 手算收缩阶梯：全局 0.57
  //   → 强化对 shrink(0.65, 60, 0.57, K=40)   = (39 + 22.8) / 100      = 0.618
  //   → 英雄×强化 shrink(0.60, 3, 0.618, K=30) = (1.8 + 18.54) / 33     = 0.616363636…
  //   → 组合格 shrink(0.70, 15, 0.616363636…, K=20) = (10.5 + 12.327272…) / 35
  const expected = (15 * 0.7 + 20 * ((3 * 0.6 + 30 * ((60 * 0.65 + 40 * 0.57) / 100)) / 33)) / 35
  assert.ok(estimate.winRate !== null)
  assert.ok(Math.abs(estimate.winRate - expected) < 1e-12)
  assert.ok(Math.abs(estimate.winRate - 0.6522077922077922) < 1e-12)
})

test('estimateAugment：逐级回退要如实标 level，不能把粗层说成组合层', () => {
  // 没有"之前的强化"→ 只到英雄×当前
  const champOnly = estimateAugment(1, null, 200)
  assert.equal(champOnly.level, 'champAug')
  assert.equal(champOnly.samples, 25)

  // 英雄 2 在这张牌上有 40 个样本，且 (200 → 100) 那一对存在 → 主导层仍是英雄×当前
  const withPair = estimateAugment(2, 200, 100)
  assert.equal(withPair.level, 'champAug')
  assert.equal(withPair.samples, 40)
  assert.ok(withPair.winRate !== null)
  assert.ok(Math.abs(withPair.winRate - (40 * 0.55 + 30 * ((60 * 0.65 + 40 * 0.57) / 100)) / 70) < 1e-12)

  // 英雄不在快照里 → 只能退到全局，并如实标 global
  const unknown = estimateAugment(999, null, 100)
  assert.equal(unknown.level, 'global')
  assert.equal(unknown.samples, 43)
  assert.equal(unknown.winRate, 0.57)
})

test('全局榜：没数据的牌 winRate 为 null，名次分母 = 有值的张数', () => {
  const rows = globalAugmentStats()
  const first = rows.find((row) => row.augmentId === 100)
  const second = rows.find((row) => row.augmentId === 200)
  const none = rows.find((row) => row.augmentId === 300)
  assert.ok(first && second && none)
  assert.equal(first.winRate, 0.57)
  assert.equal(first.rank, 1)
  assert.equal(second.rank, 2)
  assert.equal(none.winRate, null)
  assert.equal(none.rank, null)
  assert.equal(first.ranked, 2)
})
