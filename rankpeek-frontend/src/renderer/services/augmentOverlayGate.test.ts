import test from 'node:test'
import assert from 'node:assert/strict'
import {
  MISS_GRACE,
  PARTIAL_TOLERANCE,
  applyOverlayGate,
  createOverlayGateState,
  isPanelVisible,
  slotSignature
} from './augmentOverlayGate.ts'

/** 本轮认全的三张牌（实测出现过的组合）。 */
const THREE_CARDS = [2128, 2132, 2131]

function openedState() {
  return applyOverlayGate(createOverlayGateState(), THREE_CARDS).state
}

/**
 * 【用户 2026-10-18 口述的规格，以此为准】
 *   平常 500ms 一次；卡片出现后 250ms 快跑 10 秒（有结果就刷新）；
 *   快跑中**连续两次没识别到**（≈500ms）→ 面板退出。
 */
test('规格：连续两次没识别到就退出面板（已点选 = 选完了，严格退）', () => {
  const opened = openedState()
  assert.equal(opened.visible, true)

  // 第 1 次没识别到：面板留着（重掷动画就靠这一下不至于闪）
  const first = applyOverlayGate(opened, [null, null, null], { roundPicked: true })
  assert.equal(first.cleared, false, '第一次没识别到不许撤')
  assert.equal(first.state.visible, true)
  assert.equal(first.state.missStreak, 1)

  // 第 2 次没识别到：退出
  const second = applyOverlayGate(first.state, [null, null, null], { roundPicked: true })
  assert.equal(second.cleared, true, '连续两次没识别到必须退出')
  assert.equal(second.state.visible, false)
  assert.equal(second.state.missStreak, 0, '退出后计数归零，下一轮重新算')
})

test('规格：MISS_GRACE 就是 2（不要改成别的）', () => {
  assert.equal(MISS_GRACE, 2)
})

test('重掷：只空了一拍就又读到三张 —— 面板不撤（用户最初的抱怨）', () => {
  const opened = openedState()
  const miss = applyOverlayGate(opened, [null, null, null])
  assert.equal(miss.cleared, false)
  const rerolled = applyOverlayGate(miss.state, [2128, 1149, 2131])
  assert.equal(rerolled.cleared, false)
  assert.equal(rerolled.state.visible, true)
  assert.equal(rerolled.state.missStreak, 0, '重新读到三张就把 miss 清零')
})

test('已点选后只认出 1~2 张也算「没识别到」（不能靠部分识别续命）', () => {
  const opened = openedState()
  const one = applyOverlayGate(opened, [2128, null, null], { roundPicked: true })
  assert.equal(one.state.missStreak, 1)
  const two = applyOverlayGate(one.state, [null, 2132, null], { roundPicked: true })
  assert.equal(two.cleared, true, '两次没读满三张 → 退出')
})

test('没读满三张时保留上一轮结果（动画帧不至于闪成空面板）', () => {
  const opened = openedState()
  const partial = applyOverlayGate(opened, [2128, null, null])
  assert.deepEqual(partial.state.slots, [2128, 2132, 2131], '未读到的卡位保留原值')
  assert.equal(partial.opened, false)
})

test('面板没开时，miss 不会把它「清空」（cleared 只在开着的时候发生）', () => {
  let state = createOverlayGateState()
  for (let i = 0; i < 5; i += 1) {
    const decision = applyOverlayGate(state, [null, null, null])
    assert.equal(decision.cleared, false)
    state = decision.state
  }
})

test('同一组三张不重复通知（opened 只在组合变化时 true）', () => {
  const opened = openedState()
  assert.equal(opened.signature, slotSignature(THREE_CARDS))
  const again = applyOverlayGate(opened, THREE_CARDS)
  assert.equal(again.opened, false)
  const changed = applyOverlayGate(again.state, [2128, 2132, 1044])
  assert.equal(changed.opened, true, '组合变了要再通知一次')
})

test('missGrace 可配（测试/调参用），默认用 MISS_GRACE', () => {
  const opened = openedState()
  const once = applyOverlayGate(opened, [null, null, null], { missGrace: 1, roundPicked: true })
  assert.equal(once.cleared, true, 'grace=1 时一次就退')
  const stillThere = applyOverlayGate(opened, [null, null, null], { missGrace: 3, roundPicked: true })
  assert.equal(stillThere.cleared, false)
})

test('TAB 松开立刻隐藏；常驻不受影响（这条不参与宽限）', () => {
  assert.equal(isPanelVisible(false, false, false), false)
  assert.equal(isPanelVisible(false, true, false), true, '按住 TAB 就显示')
  assert.equal(isPanelVisible(false, false, true), true, '常驻一直显示')
})

test('slot signature is stable', () => {
  assert.equal(slotSignature([1, 2, 3]), '1,2,3')
  assert.equal(slotSignature([1, null, 3]), '1,-,3')
})

/**
 * 【用户 2026-10-18 实测】「识别到三张卡了，我刷新其中一张，卡就退了」。
 * 单卡刷新时三张都读不到，但**牌还在选** —— 面板不该退。
 * 区分靠「这一轮点过牌没有」：没点过 → 容忍 PARTIAL_TOLERANCE 帧；点过 → 严格两次就退。
 */
test('未点选时：刷新单张导致连续读不到，面板不撤（容忍额度内）', () => {
  const opened = openedState()
  let state = opened
  let cleared = false
  // 连续 5 帧读不到（超过 MISS_GRACE=2，但在容忍额度 6 之内）
  for (let i = 0; i < 5; i += 1) {
    const decision = applyOverlayGate(state, [null, null, null], { roundPicked: false })
    state = decision.state
    cleared = cleared || decision.cleared
  }
  assert.equal(cleared, false, '还在选牌（没点过）就不该撤面板')
  assert.equal(state.visible, true)
  // 新牌读出来 → 面板更新，计数清零
  const rerolled = applyOverlayGate(state, [9999, 2132, 2131], { roundPicked: false })
  assert.equal(rerolled.state.visible, true)
  assert.equal(rerolled.state.partialStreak, 0)
})

test('容忍额度用完仍然会退（不能无限容忍）', () => {
  const opened = openedState()
  let state = opened
  let clearedAt: number | null = null
  for (let i = 0; i < 40; i += 1) {
    const decision = applyOverlayGate(state, [null, null, null], { roundPicked: false })
    state = decision.state
    if (decision.cleared) {
      clearedAt = i
      break
    }
  }
  assert.ok(clearedAt !== null, '一直读不到必须能退')
  assert.ok((clearedAt as number) >= PARTIAL_TOLERANCE, '至少要容忍 PARTIAL_TOLERANCE 帧：' + String(clearedAt))
})

test('已经点选过：不享受容忍，连续两次读不到就退（用户规格）', () => {
  const opened = openedState()
  const first = applyOverlayGate(opened, [null, null, null], { roundPicked: true })
  assert.equal(first.cleared, false)
  const second = applyOverlayGate(first.state, [null, null, null], { roundPicked: true })
  assert.equal(second.cleared, true, '点过了就该严格按两次退')
})
