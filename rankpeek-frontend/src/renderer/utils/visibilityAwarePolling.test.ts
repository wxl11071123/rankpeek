import test from 'node:test'
import assert from 'node:assert/strict'
import {
  createVisibilityAwarePolling,
  type PollingEnvironment
} from './visibilityAwarePolling.ts'

function createFakeEnvironment() {
  let hidden = false
  let intervalCallback: (() => void) | null = null
  let startedIntervals = 0
  let clearedIntervals = 0
  let visibilityListeners: Array<() => void> = []

  const environment: PollingEnvironment = {
    isHidden: () => hidden,
    addVisibilityChangeListener: (listener) => {
      visibilityListeners = [...visibilityListeners, listener]
    },
    removeVisibilityChangeListener: (listener) => {
      visibilityListeners = visibilityListeners.filter(candidate => candidate !== listener)
    },
    setInterval: (callback) => {
      startedIntervals += 1
      intervalCallback = callback
      return 1 as unknown as ReturnType<typeof setInterval>
    },
    clearInterval: () => {
      clearedIntervals += 1
    }
  }

  return {
    environment,
    setHidden: (next: boolean) => {
      hidden = next
    },
    tick: () => {
      intervalCallback?.()
    },
    emitVisibilityChange: () => {
      for (const listener of visibilityListeners) {
        listener()
      }
    },
    get startedIntervals() {
      return startedIntervals
    },
    get clearedIntervals() {
      return clearedIntervals
    },
    get visibilityListenerCount() {
      return visibilityListeners.length
    }
  }
}

test('visibility-aware polling pauses while hidden and catches up immediately when visible', () => {
  const fake = createFakeEnvironment()
  let runs = 0
  const polling = createVisibilityAwarePolling(() => {
    runs += 1
  }, 15_000, fake.environment)

  polling.start()
  polling.start()
  assert.equal(fake.startedIntervals, 1, '重复 start() 不能叠出第二个定时器')
  assert.equal(fake.visibilityListenerCount, 1)

  fake.tick()
  assert.equal(runs, 1)

  fake.setHidden(true)
  fake.tick()
  assert.equal(runs, 1, '窗口不可见时不发包')

  fake.setHidden(false)
  fake.emitVisibilityChange()
  assert.equal(runs, 2, '回到前台先补一次')
  fake.tick()
  assert.equal(runs, 3)

  polling.stop()
  assert.equal(fake.clearedIntervals, 1)
  assert.equal(fake.visibilityListenerCount, 0)
})

test('manual poke refreshes immediately only while the window is visible', () => {
  const fake = createFakeEnvironment()
  let runs = 0
  const polling = createVisibilityAwarePolling(() => {
    runs += 1
  }, 30_000, fake.environment)

  polling.poke()
  assert.equal(runs, 1, '可见时手动刷新立刻执行')

  fake.setHidden(true)
  polling.poke()
  assert.equal(runs, 1, '隐藏时手动刷新也不发包')
})
