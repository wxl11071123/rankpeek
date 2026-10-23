import test from 'node:test'
import assert from 'node:assert/strict'
import {
  HEXTECH_GAME_MODE,
  HEXTECH_QUEUE_ID,
  HEXTECH_QUEUE_ID_CUSTOM_CN,
  hasHextechModeInfo,
  isHextechMode,
  shouldRunHextechOcr
} from './hextechMode.ts'

test('常量口径固定（改了要同步 docs 里的决策）', () => {
  assert.equal(HEXTECH_GAME_MODE, 'KIWI')
  assert.equal(HEXTECH_QUEUE_ID, 2400)
  assert.equal(HEXTECH_QUEUE_ID_CUSTOM_CN, 3270)
})

// 国服自定义海斗：gameMode 不下发 + queueId=3270（用户实机日志 2026-10-14 23:53）。
// 这两个判据以前同时落空 —— 贴片窗口起不来、整局一条 [ocr] 都没有。
test('国服自定义海斗 queueId=3270（gameMode 不下发）也算海斗', () => {
  assert.equal(isHextechMode({ queueId: 3270, gameMode: null }), true)
  assert.equal(isHextechMode({ queueId: 3270, gameMode: '' }), true)
  assert.equal(isHextechMode({ queueId: 3270 }), true)
  assert.equal(shouldRunHextechOcr({ queueId: 3270, gameMode: null }), true)
  // 别的自定义对局不受影响：gameMode 说不是就听 gameMode，queueId 不认识就否
  assert.equal(isHextechMode({ queueId: 3270, gameMode: 'CLASSIC' }), false)
  assert.equal(isHextechMode({ queueId: 3140, gameMode: null }), false)
})

test('gameMode=KIWI 就是海斗，自定义房 queueId=0 也算', () => {
  assert.equal(isHextechMode({ queueId: 0, gameMode: 'KIWI' }), true)
  assert.equal(isHextechMode({ queueId: 2400, gameMode: 'KIWI' }), true)
  assert.equal(isHextechMode({ gameMode: 'kiwi' }), true)
  assert.equal(isHextechMode({ gameMode: '  KiWi  ' }), true)
})

test('其他模式一律不是海斗', () => {
  assert.equal(isHextechMode({ queueId: 450, gameMode: 'ARAM' }), false)
  assert.equal(isHextechMode({ queueId: 420, gameMode: 'CLASSIC' }), false)
  assert.equal(isHextechMode({ queueId: 1700, gameMode: 'KIWI' }), true)
  // gameMode 优先于 queueId：queueId 看着像海斗但 gameMode 说不是，就听 gameMode
  assert.equal(isHextechMode({ queueId: 2400, gameMode: 'ARAM' }), false)
})

test('gameMode 缺失时退回 queueId', () => {
  assert.equal(isHextechMode({ queueId: 2400 }), true)
  assert.equal(isHextechMode({ queueId: 2400, gameMode: null }), true)
  assert.equal(isHextechMode({ queueId: 0 }), false)
  assert.equal(isHextechMode({ queueId: 450 }), false)
  assert.equal(isHextechMode({}), false)
  assert.equal(isHextechMode(null), false)
  assert.equal(isHextechMode(undefined), false)
})

test('hasHextechModeInfo 区分「不知道」和「知道不是」', () => {
  assert.equal(hasHextechModeInfo({ gameMode: 'ARAM' }), true)
  assert.equal(hasHextechModeInfo({ queueId: 450 }), true)
  assert.equal(hasHextechModeInfo({ queueId: 0, gameMode: '' }), false)
  assert.equal(hasHextechModeInfo({ queueId: null, gameMode: null }), false)
  assert.equal(hasHextechModeInfo({}), false)
  assert.equal(hasHextechModeInfo(null), false)
})

test('拿不到模式信息时保守放行，拿到就严格判定', () => {
  assert.equal(shouldRunHextechOcr(null), true)
  assert.equal(shouldRunHextechOcr({}), true)
  assert.equal(shouldRunHextechOcr({ queueId: null, gameMode: null }), true)
  assert.equal(shouldRunHextechOcr({ queueId: 0, gameMode: '' }), true)
  assert.equal(shouldRunHextechOcr({ gameMode: 'KIWI' }), true)
  assert.equal(shouldRunHextechOcr({ gameMode: 'ARAM' }), false)
  assert.equal(shouldRunHextechOcr({ queueId: 420, gameMode: 'CLASSIC' }), false)
})
