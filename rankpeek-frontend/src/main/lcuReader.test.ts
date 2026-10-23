import test from 'node:test'
import assert from 'node:assert/strict'
import { authRetryDelayMs, parseTcpOwnerTable } from './lcuReader.ts'

test('退避曲线：30s → 60s → 120s → 240s → 300s 封顶', () => {
  assert.equal(authRetryDelayMs(1), 30000)
  assert.equal(authRetryDelayMs(2), 60000)
  assert.equal(authRetryDelayMs(3), 120000)
  assert.equal(authRetryDelayMs(4), 240000)
  assert.equal(authRetryDelayMs(5), 300000)
  assert.equal(authRetryDelayMs(50), 300000)
})

test('异常输入不炸，按第一次算', () => {
  assert.equal(authRetryDelayMs(0), 30000)
  assert.equal(authRetryDelayMs(-3), 30000)
  assert.equal(authRetryDelayMs(Number.NaN), 30000)
  assert.equal(authRetryDelayMs(Number.POSITIVE_INFINITY), 30000)
  assert.equal(authRetryDelayMs(2.7), 60000)
})

test('退避单调不减、且永远不超过上限', () => {
  let prev = 0
  for (let i = 1; i <= 30; i += 1) {
    const value = authRetryDelayMs(i)
    assert.ok(value >= prev, '第 ' + i + ' 次退避 ' + value + ' 不该小于 ' + prev)
    assert.ok(value <= 300000, '第 ' + i + ' 次退避 ' + value + ' 超过了上限')
    prev = value
  }
})
test('TCP 监听表解析：按行宽与 PID 偏移取出 PID', () => {
  const rowSize = 24
  const pidOff = 20
  const buf = Buffer.alloc(4 + rowSize * 3)
  buf.writeUInt32LE(3, 0)
  for (let i = 0; i < 3; i++) buf.writeUInt32LE(1000 + i, 4 + i * rowSize + pidOff)
  assert.deepEqual(parseTcpOwnerTable(buf, rowSize, pidOff), [1000, 1001, 1002])
})

test('TCP 监听表解析：PID 为 0 的条目跳过（系统空闲连接）', () => {
  const buf = Buffer.alloc(4 + 24 * 2)
  buf.writeUInt32LE(2, 0)
  buf.writeUInt32LE(0, 4 + 20)
  buf.writeUInt32LE(4242, 4 + 24 + 20)
  assert.deepEqual(parseTcpOwnerTable(buf, 24, 20), [4242])
})

test('TCP 监听表解析：表头声明条数超过实际长度时只读有效部分，不越界', () => {
  const buf = Buffer.alloc(4 + 24)          // 实际只装了 1 行
  buf.writeUInt32LE(99, 0)                  // 却声称有 99 条
  buf.writeUInt32LE(777, 4 + 20)
  assert.deepEqual(parseTcpOwnerTable(buf, 24, 20), [777])
})

test('TCP 监听表解析：空/过短缓冲返回空数组', () => {
  assert.deepEqual(parseTcpOwnerTable(Buffer.alloc(0), 24, 20), [])
  assert.deepEqual(parseTcpOwnerTable(Buffer.alloc(2), 24, 20), [])
})

test('IPv6 行宽与偏移也能解析（56 字节 / 偏移 52）', () => {
  const buf = Buffer.alloc(4 + 56 * 2)
  buf.writeUInt32LE(2, 0)
  buf.writeUInt32LE(5555, 4 + 52)
  buf.writeUInt32LE(6666, 4 + 56 + 52)
  assert.deepEqual(parseTcpOwnerTable(buf, 56, 52), [5555, 6666])
})