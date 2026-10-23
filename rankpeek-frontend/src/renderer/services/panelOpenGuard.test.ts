import test from 'node:test'
import assert from 'node:assert/strict'
import {
  OPEN_GUARD_MAX_ATTEMPTS,
  createPanelOpenGuardState,
  guardPanelOpen
} from './panelOpenGuard.ts'

test('打团误弹防护：同一组连续两次才放行（第一次压掉）', () => {
  let state = createPanelOpenGuardState()
  const first = guardPanelOpen({ fullRead: true, panelVisible: false, signature: '1,2,3', state })
  assert.equal(first.allow, false, '第一次读到不能立刻开')
  state = first.state
  const second = guardPanelOpen({ fullRead: true, panelVisible: false, signature: '1,2,3', state })
  assert.equal(second.allow, true, '第二次读到同一组才开')
})

test('抖动帧永远不稳定时，连续 4 次满读也要放行（防永远不开）', () => {
  let state = createPanelOpenGuardState()
  const sigs = ['1,2,3', '1,2,4', '1,3,4', '2,3,4']
  let allowed = false
  for (const signature of sigs) {
    const result = guardPanelOpen({ fullRead: true, panelVisible: false, signature, state })
    state = result.state
    allowed = result.allow
  }
  assert.equal(allowed, true, '第 ' + OPEN_GUARD_MAX_ATTEMPTS + ' 次满读必须放行')
})

test('面板已经开着时不设门槛（重掷/刷新不受影响）', () => {
  const result = guardPanelOpen({
    fullRead: true,
    panelVisible: true,
    signature: '9,9,9',
    state: createPanelOpenGuardState()
  })
  assert.equal(result.allow, true)
})

test('读不满三张时计数清零（下一轮重新攒）', () => {
  const warmed = guardPanelOpen({
    fullRead: true,
    panelVisible: false,
    signature: '1,2,3',
    state: createPanelOpenGuardState()
  }).state
  assert.equal(warmed.streak, 1)
  const reset = guardPanelOpen({ fullRead: false, panelVisible: false, signature: '', state: warmed })
  assert.equal(reset.state.streak, 0)
  assert.equal(reset.state.attempts, 0)
})