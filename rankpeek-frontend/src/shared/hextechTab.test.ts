import test from 'node:test'
import assert from 'node:assert/strict'
import { stepHextechTab } from './hextechTab.ts'

/**
 * 这一组用例锁的是**用户 2026-10-14 明确的一条语义**：
 *   「不能设置尾巴，TAB 按下就展示，松开就消失！」
 *
 * 曾经按实测建议加过 2 秒可点尾巴（日志显示点击发生在松手 1.1 秒之后），
 * 被否掉了。以后谁再想加宽限期，这里会红。
 */

test('没按 TAB → 面板不出现', () => {
  assert.equal(stepHextechTab(false, false).held, false)
})

test('按下 TAB → 面板出现', () => {
  assert.equal(stepHextechTab(false, true).held, true)
})

test('松开 TAB → 面板**立刻**消失，没有任何尾巴', () => {
  const step = stepHextechTab(true, false)
  assert.equal(step.held, false, '松开那一拍就必须是 false —— 加尾巴会让这条红')
})

test('状态里没有第二个字段可以承载"宽限期"', () => {
  const step = stepHextechTab(true, false)
  assert.deepEqual(Object.keys(step).sort(), ['changed', 'held'], '只有 held + changed；多出 active/tailUntil 之类就是在偷偷加尾巴')
})

test('changed 只在按下/松开的边沿为 true —— 否则每 50ms 会刷一次日志和 IPC', () => {
  assert.equal(stepHextechTab(false, true).changed, true, '按下是边沿')
  assert.equal(stepHextechTab(true, true).changed, false, '按住期间不该重复上报')
  assert.equal(stepHextechTab(true, false).changed, true, '松开是边沿')
  assert.equal(stepHextechTab(false, false).changed, false, '没按期间不该重复上报')
})

test('按住一整段时间再松开：中间不上报，松开那拍立刻失效', () => {
  let held = false
  let reports = 0
  for (const sample of [true, true, true, true, true, false, false, false]) {
    const step = stepHextechTab(held, sample)
    held = step.held
    if (step.changed) reports += 1
  }
  assert.equal(reports, 2, '整个序列只该有两次上报：按下、松开')
  assert.equal(held, false)
})
