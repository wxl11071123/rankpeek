import test from 'node:test'
import assert from 'node:assert/strict'
import { isProcessElevated, startTabKeyWatcher } from './hextechTabReader.ts'

/**
 * 这一组锁的是**降级契约**：非管理员运行时，TAB 唤出必须安静地关掉 ——
 * 不抛错、不弹 UAC、不影响面板的其它显示来源（识别到牌 / 常驻）。
 *
 * 【为什么"提权那条路"不在这里测】
 * 测试进程通常不是管理员，而"提权才读得到游戏内 TAB"正是这个功能的全部前提 ——
 * 所以真正要测的是**非提权时的行为**：安静降级。提权路径靠实机验收。
 *
 * 【为什么不能"运行中提权"】那要弹 UAC，而它只能发生在"进对局那一刻"，
 * 会把游戏切出前台 —— 比功能缺失严重得多。见 hextechTabReader.ts 的说明。
 */

test('权限判定不抛错，且同一次运行内稳定（有缓存）', () => {
  const first = isProcessElevated()
  assert.equal(typeof first, 'boolean')
  assert.equal(isProcessElevated(), first)
})

test('非管理员运行时：标记不可用、不上报状态、stop 可重复调用', (t) => {
  if (isProcessElevated()) {
    t.skip('当前测试进程是提权的，测不到降级路径')
    return
  }
  const watcher = startTabKeyWatcher(() => {
    assert.fail('不可用时不该上报任何状态')
  })
  assert.equal(watcher.available, false)
  assert.equal(watcher.reason, 'not-elevated')
  watcher.stop()
  watcher.stop()
})
