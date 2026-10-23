import test from 'node:test'
import assert from 'node:assert/strict'
import {
  startHextechGameWatcher,
  isChampSelectPhase,
  isInGamePhase,
  type HextechPhaseInfo
} from './hextechGameWatcher.ts'

/** 用固定「阶段 + 模式」序列驱动 watcher，收集边沿事件。 */
async function runInfos(infos: Array<Partial<HextechPhaseInfo>>): Promise<string[]> {
  let index = 0
  const events: string[] = []
  const stop = startHextechGameWatcher({
    backendBaseUrl: 'http://127.0.0.1:1',
    fetchInfo: async () => {
      const next = infos[Math.min(index++, infos.length - 1)] ?? {}
      return { phase: next.phase ?? null, queueId: next.queueId ?? null, gameMode: next.gameMode ?? null }
    },
    intervalMs: 5,
    onInGame: () => events.push('in-game'),
    onLeaveGame: () => events.push('left-game'),
    onChampSelect: () => events.push('champ-select')
  })
  // 跑满一轮序列再多跑几拍，确认重复阶段不会再喊
  await new Promise((resolve) => setTimeout(resolve, 40 + infos.length * 12))
  stop()
  return events
}

/** 只给阶段（模式未知）：门控保守放行，行为应该和加门控之前完全一样。 */
function runPhases(phases: Array<string | null>): Promise<string[]> {
  return runInfos(phases.map((phase) => ({ phase })))
}

test('阶段判定：选人和对局分开', () => {
  assert.equal(isInGamePhase('InProgress'), true)
  assert.equal(isInGamePhase('ChampSelect'), false)
  assert.equal(isChampSelectPhase('ChampSelect'), true)
  assert.equal(isChampSelectPhase('InProgress'), false)
  assert.equal(isChampSelectPhase(null), false)
})

test('进选人弹侧栏、进对局弹贴片，各只喊一次', async () => {
  const events = await runPhases(['None', 'ChampSelect', 'ChampSelect', 'InProgress', 'InProgress', 'EndOfGame', 'ChampSelect'])
  assert.deepEqual(events, ['champ-select', 'in-game', 'left-game', 'champ-select'])
})

test('一直停在选人阶段不会反复弹', async () => {
  const events = await runPhases(['ChampSelect', 'ChampSelect', 'ChampSelect', 'ChampSelect'])
  assert.deepEqual(events, ['champ-select'])
})

test('海斗对局照常起贴片', async () => {
  const events = await runInfos([
    { phase: 'InProgress', queueId: 2400, gameMode: 'KIWI' },
    { phase: 'InProgress', queueId: 2400, gameMode: 'KIWI' }
  ])
  assert.deepEqual(events, ['in-game'])
})

test('自定义海斗（queueId=0，只有 gameMode）也要起贴片', async () => {
  const events = await runInfos([{ phase: 'InProgress', queueId: 0, gameMode: 'KIWI' }])
  assert.deepEqual(events, ['in-game'])
})

test('排位 / 普通大乱斗不起贴片（模式门控的核心收益）', async () => {
  const ranked = await runInfos([{ phase: 'InProgress', queueId: 420, gameMode: 'CLASSIC' }])
  assert.deepEqual(ranked, [])
  const aram = await runInfos([{ phase: 'InProgress', queueId: 450, gameMode: 'ARAM' }])
  assert.deepEqual(aram, [])
})

test('排位选人也不弹海斗侧栏', async () => {
  const events = await runInfos([{ phase: 'ChampSelect', queueId: 420, gameMode: 'CLASSIC' }])
  assert.deepEqual(events, [])
})

test('从海斗局切到排位局：先收贴片，不再起', async () => {
  const events = await runInfos([
    { phase: 'InProgress', queueId: 2400, gameMode: 'KIWI' },
    { phase: 'InProgress', queueId: 2400, gameMode: 'KIWI' },
    { phase: 'InProgress', queueId: 420, gameMode: 'CLASSIC' },
    { phase: 'InProgress', queueId: 420, gameMode: 'CLASSIC' }
  ])
  assert.deepEqual(events, ['in-game', 'left-game'])
})

/** 带「游戏主进程在不在」兜底的驱动。 */
async function runWithProcess(
  infos: Array<Partial<HextechPhaseInfo>>,
  isGameProcessRunning: () => boolean
): Promise<string[]> {
  let index = 0
  const events: string[] = []
  const stop = startHextechGameWatcher({
    backendBaseUrl: 'http://127.0.0.1:1',
    fetchInfo: async () => {
      const next = infos[Math.min(index++, infos.length - 1)] ?? {}
      return { phase: next.phase ?? null, queueId: next.queueId ?? null, gameMode: next.gameMode ?? null }
    },
    isGameProcessRunning,
    intervalMs: 5,
    onInGame: () => events.push('in-game'),
    onLeaveGame: () => events.push('left-game'),
    onChampSelect: () => events.push('champ-select')
  })
  await new Promise((resolve) => setTimeout(resolve, 40 + infos.length * 12))
  stop()
  return events
}

// 国服/WeGame 实测：进对局约 75 秒后 LCU 的 gameflow session 会掉成 None，
// 阶段判据从此永远不成立。窗口是 watcher 开的 —— 没有这条兜底，整局功能全没。
test('LCU 阶段掉成 None：靠「游戏主进程在不在」照样起贴片', async () => {
  const events = await runWithProcess([{ phase: 'None' }, { phase: 'None' }], () => true)
  assert.deepEqual(events, ['in-game'])
})

test('没有进程兜底时，阶段掉线保持原行为（不起贴片）', async () => {
  const events = await runWithProcess([{ phase: 'None' }, { phase: 'None' }], () => false)
  assert.deepEqual(events, [])
})

test('阶段正常时进程兜底不生效：排位局照样不起（模式门控没被绕开）', async () => {
  const events = await runWithProcess(
    [{ phase: 'InProgress', queueId: 420, gameMode: 'CLASSIC' }],
    () => true
  )
  assert.deepEqual(events, [])
})

test('游戏进程退出：兜底起的贴片要收掉', async () => {
  let running = true
  const events: string[] = []
  const stop = startHextechGameWatcher({
    backendBaseUrl: 'http://127.0.0.1:1',
    fetchInfo: async () => ({ phase: 'None', queueId: null, gameMode: null }),
    isGameProcessRunning: () => running,
    intervalMs: 5,
    onInGame: () => events.push('in-game'),
    onLeaveGame: () => events.push('left-game')
  })
  await new Promise((resolve) => setTimeout(resolve, 60))
  running = false
  await new Promise((resolve) => setTimeout(resolve, 60))
  stop()
  assert.deepEqual(events, ['in-game', 'left-game'])
})
