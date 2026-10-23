import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'fs'
import { tmpdir } from 'os'
import { join } from 'path'

import { dailyPingKey, loadOrCreateInstallId, sendDailyPing, utcDayKey } from './dailyPing.ts'

function tempDir(): string {
  return mkdtempSync(join(tmpdir(), 'rp-dailyping-'))
}

test('utcDayKey 按 UTC 分天，跨零点才换天', () => {
  assert.equal(utcDayKey(new Date('2026-10-13T23:59:59.999Z')), '2026-10-13')
  assert.equal(utcDayKey(new Date('2026-10-14T00:00:00.000Z')), '2026-10-14')
})

test('dailyPingKey 同输入同输出，且是 64 位十六进制', () => {
  const a = dailyPingKey('11111111-2222-3333-4444-555555555555', '2026-10-13')
  const b = dailyPingKey('11111111-2222-3333-4444-555555555555', '2026-10-13')
  assert.equal(a, b)
  assert.match(a, /^[0-9a-f]{64}$/)
})

test('dailyPingKey 换一天或换一个编号都会变成另一个值', () => {
  const id = '11111111-2222-3333-4444-555555555555'
  const base = dailyPingKey(id, '2026-10-13')
  assert.notEqual(base, dailyPingKey(id, '2026-10-14'))
  assert.notEqual(base, dailyPingKey('99999999-2222-3333-4444-555555555555', '2026-10-13'))
})

test('loadOrCreateInstallId 第一次生成并落盘，第二次读回同一个', () => {
  const dir = tempDir()
  try {
    const file = join(dir, 'install-id')
    const first = loadOrCreateInstallId(file)
    assert.match(first, /^[0-9a-f-]{36}$/i)
    assert.equal(readFileSync(file, 'utf8').trim(), first)
    assert.equal(loadOrCreateInstallId(file), first)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('loadOrCreateInstallId 遇到坏内容会换一个新的', () => {
  const dir = tempDir()
  try {
    const file = join(dir, 'install-id')
    writeFileSync(file, 'not-a-uuid\n', 'utf8')
    const created = loadOrCreateInstallId(file, () => 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee')
    assert.equal(created, 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee')
    assert.equal(readFileSync(file, 'utf8').trim(), created)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('loadOrCreateInstallId 写不进去也不抛，照样返回一个编号', () => {
  const dir = tempDir()
  try {
    const blocker = join(dir, 'blocker')
    writeFileSync(blocker, 'x', 'utf8')
    // 父路径是个文件：mkdirSync 必失败
    const created = loadOrCreateInstallId(join(blocker, 'install-id'), () => 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee')
    assert.equal(created, 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee')
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('sendDailyPing 拼出 d/k/v 三个参数，204 也算成功', async () => {
  const dir = tempDir()
  try {
    const urls: string[] = []
    const ok = await sendDailyPing({
      installIdFile: join(dir, 'install-id'),
      appVersion: '1.1.5',
      now: () => new Date('2026-10-13T10:00:00Z'),
      fetchImpl: (async (url: string) => {
        urls.push(url)
        return new Response(null, { status: 204 })
      }) as unknown as typeof fetch
    })

    assert.equal(ok, true)
    assert.equal(urls.length, 1)
    // 2026-10-22 起主路走 /hextech/ping（nginx 直出 204，不再经后端）
    assert.match(urls[0], /^https:\/\/origin\.rankpeek\.cn\/hextech\/ping\?d=2026-10-13&k=[0-9a-f]{64}&v=1\.1\.5$/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('同一天启动两次发的是同一个 k（服务端能去重）', async () => {
  const dir = tempDir()
  try {
    const urls: string[] = []
    const fetchImpl = (async (url: string) => {
      urls.push(url)
      return new Response(null, { status: 204 })
    }) as unknown as typeof fetch
    const base = {
      installIdFile: join(dir, 'install-id'),
      appVersion: '1.1.5',
      now: () => new Date('2026-10-13T10:00:00Z'),
      fetchImpl
    }
    await sendDailyPing(base)
    await sendDailyPing(base)
    assert.equal(urls[0], urls[1])
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('sendDailyPing 网络失败只返回 false，不抛异常', async () => {
  const dir = tempDir()
  try {
    const logs: string[] = []
    const ok = await sendDailyPing({
      installIdFile: join(dir, 'install-id'),
      appVersion: '1.1.5',
      log: (m) => logs.push(m),
      fetchImpl: (async () => {
        throw new Error('offline')
      }) as unknown as typeof fetch
    })
    assert.equal(ok, false)
    // 主路 + 兜底各失败一次，两条日志（2026-10-22 加兜底后行为变了）
    assert.equal(logs.length, 2)
    assert.match(logs[0], /日活上报失败（primary/)
    assert.match(logs[1], /日活上报失败（fallback/)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test('sendDailyPing 超时会自己掐断', async () => {
  const dir = tempDir()
  try {
    const ok = await sendDailyPing({
      installIdFile: join(dir, 'install-id'),
      appVersion: '1.1.5',
      timeoutMs: 20,
      fetchImpl: ((_url: string, init?: { signal?: AbortSignal }) =>
        new Promise((_resolve, reject) => {
          init?.signal?.addEventListener('abort', () => reject(new Error('aborted')))
        })) as unknown as typeof fetch
    })
    assert.equal(ok, false)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})
