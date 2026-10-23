import test from 'node:test'
import assert from 'node:assert/strict'
import { EventEmitter } from 'node:events'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { closeLocalDatabase, initLocalDatabase } from './index.ts'

/**
 * 宿主进程不可用时**必须降级到进程内**，而不是让整个数据库用不了。
 *
 * 【为什么有这条测试】2026-10-18 真机验证发现：入口文件缺失时 utilityProcess.fork
 * **不会同步抛错** —— 子进程稍后 exit 1，重试 3 次后宿主被标记不可用，
 * 于是所有 db:* IPC 全部失败（实测 4 个 handler 报 "数据库宿主不可用"）。
 * 打包后一旦 asar 解包路径不对就是这个后果，用户端完全没有数据库。
 *
 * 这里用一个"一启动就退出"的假 fork 复现那个场景，断言：
 *   1. 调用**没有**抛错，而是走了进程内实现（数据真的写进去了）；
 *   2. 打了一条"已自动降级为进程内模式"的 warn，用户/我们排查时看得见。
 */
function createCrashingFork() {
  return () => {
    const child = new EventEmitter() as unknown as {
      kill: () => void
      postMessage: () => void
      on: (event: string, listener: (...args: unknown[]) => void) => void
    }

    child.kill = () => undefined
    child.postMessage = () => undefined
    // 立刻"崩"：模拟入口文件不存在时 utilityProcess 的行为
    setImmediate(() => (child as unknown as EventEmitter).emit('exit', 1))

    return child as never
  }
}

test('宿主进程不可用时自动降级为进程内，数据库仍然可用', async () => {
  const directory = mkdtempSync(join(tmpdir(), 'rankpeek-db-fallback-'))
  const warnings: string[] = []
  const logger = {
    info: () => undefined,
    warn: (message: string) => {
      warnings.push(message)
    },
    error: () => undefined
  }

  const database = initLocalDatabase({
    mode: 'host-process',
    userDataPath: directory,
    logger,
    hostFork: createCrashingFork()
  })

  try {
    // 远程模式下方法返回 Promise（Proxy 转发）；宿主不可用 → 应该降级并真的写进去
    const written = await (database.accounts.upsertAccount as unknown as (input: unknown) => Promise<unknown>)({
      region: 'HN1',
      puuid: 'fallback-puuid',
      gameName: 'FallbackTest',
      tagLine: '0001',
      displayName: 'FallbackTest#0001'
    })

    assert.ok(written, '降级后 upsertAccount 应该返回真实结果')

    const accounts = await (database.accounts.listAccounts as unknown as () => Promise<unknown[]>)()

    assert.equal(accounts.length, 1, '降级后数据应该真的写进了进程内数据库')
    assert.ok(
      warnings.some((message) => message.includes('已自动降级为进程内模式')),
      '必须打一条明确的降级 warn：' + JSON.stringify(warnings)
    )
  } finally {
    closeLocalDatabase()
    rmSync(directory, { recursive: true, force: true })
  }
})
