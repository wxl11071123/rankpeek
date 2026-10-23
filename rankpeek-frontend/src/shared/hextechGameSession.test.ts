import test from 'node:test'
import assert from 'node:assert/strict'
import { createHextechGameSession } from './hextechGameSession.ts'

test('短局接着开新局也会换代，无需等待五分钟', () => {
  const session = createHextechGameSession()
  assert.equal(session.observe('100:创建时间甲'), true)
  const previous = session.revision
  assert.equal(session.observe('200:创建时间乙'), true)
  assert.equal(session.isCurrent(previous), false)
})

test('客户端阶段丢失与恢复，不清空同一游戏进程的记录', () => {
  const session = createHextechGameSession()
  session.observe('100:创建时间甲')
  const current = session.revision
  assert.equal(session.observe(null), false)
  assert.equal(session.observe('100:创建时间甲'), false)
  assert.equal(session.isCurrent(current), true)
})

test('PID 被重用时仍按创建时间区分新局', () => {
  const session = createHextechGameSession()
  session.observe('100:创建时间甲')
  assert.equal(session.observe('100:创建时间乙'), true)
})

test('上一局延迟返回的数据不能写入下一局', async () => {
  const session = createHextechGameSession()
  session.observe('100:创建时间甲')
  let release!: (value: string) => void
  const pending = new Promise<string>((resolve) => { release = resolve })
  const captured = session.revision
  let displayed = ''
  const request = pending.then((value) => {
    if (session.isCurrent(captured)) displayed = value
  })
  session.observe('200:创建时间乙')
  release('上一局的强化或推荐')
  await request
  assert.equal(displayed, '')
})
