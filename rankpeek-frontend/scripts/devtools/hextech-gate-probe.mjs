/**
 * 验证"模式门控否掉"时确实会留日志（之前是完全静默的）。
 *
 * 用注入的 fetchInfo 造三种情形：海斗 / 非海斗 / 模式缺失。
 *
 *   node scripts/devtools/hextech-gate-probe.mjs
 */
import { startHextechGameWatcher } from '../../src/main/hextechGameWatcher.ts'

const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

async function run(label, info) {
  const logs = []
  let opened = 0
  const stop = startHextechGameWatcher({
    backendBaseUrl: 'http://127.0.0.1:1',
    intervalMs: 20,
    fetchInfo: async () => info,
    onInGame: () => { opened++ },
    onLeaveGame: () => {},
    logger: { warn: (m) => logs.push(String(m)) }
  })
  await sleep(160)
  stop()
  console.log('[' + label + '] phase=' + String(info.phase) + ' queueId=' + String(info.queueId) + ' gameMode=' + String(info.gameMode))
  console.log('   起面板次数 = ' + opened)
  for (const l of logs) console.log('   日志: ' + l.slice(0, 130))
  if (!logs.length) console.log('   日志: （无）')
}

await run('海斗', { phase: 'InProgress', queueId: 2400, gameMode: 'KIWI' })
await run('非海斗', { phase: 'InProgress', queueId: 450, gameMode: 'CLASSIC' })
await run('模式缺失', { phase: 'InProgress', queueId: null, gameMode: null })
