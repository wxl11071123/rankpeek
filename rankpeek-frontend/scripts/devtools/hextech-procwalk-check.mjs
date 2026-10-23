/**
 * 进程枚举的完整性与耗时。
 *
 * 两个用途：
 *  1. 验证 isLeagueGameRunning() 依赖的 Toolhelp32 走查能不能枚举全 ——
 *     lcuReader.ts 里有一条注释说"某些环境下只能枚举到 27 个"，如果真那样，
 *     局内 LCU 掉了之后它就会漏掉游戏进程、识别停摆。
 *  2. 量它一次多少钱 —— **LCU 阶段掉了之后，这个走查是每次扫描都要跑的**
 *     （0.5s / 0.25s 一档），如果贵就得加缓存。
 *
 * 注意：这里重复了 lcuReader.ts 的常量（PE32_SIZE / 偏移 / 标志位）——
 * 这是**验证工具**，刻意独立实现，避免"用被测代码验证被测代码"。
 * 那边改了偏移的话这里要跟着改（会以上面的"枚举数明显偏少"报出来）。
 *
 *   node scripts/devtools/hextech-procwalk-check.mjs
 */
import koffi from 'koffi'
import { execFileSync } from 'node:child_process'

const PE32_SIZE = 304
const PE32_EXE_NAME_OFFSET = 44
const TH32CS_SNAPPROCESS = 0x2

const kernel32 = koffi.load('kernel32.dll')
const CreateToolhelp32Snapshot = kernel32.func('void * __stdcall CreateToolhelp32Snapshot(uint32_t flags, uint32_t pid)')
const Process32First = kernel32.func('int32_t __stdcall Process32First(void *h, void *pe)')
const Process32Next = kernel32.func('int32_t __stdcall Process32Next(void *h, void *pe)')
const CloseHandle = kernel32.func('int32_t __stdcall CloseHandle(void *h)')

function readFixedCString(buf, offset, max) {
  let end = offset
  const limit = offset + max
  while (end < limit && buf[end] !== 0) end++
  return buf.toString('latin1', offset, end)
}

function walk() {
  const snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
  if (!snapshot) return null
  const buffer = Buffer.alloc(PE32_SIZE)
  buffer.writeUInt32LE(PE32_SIZE, 0)
  const names = []
  if (Process32First(snapshot, buffer) !== 0) {
    do {
      const n = readFixedCString(buffer, PE32_EXE_NAME_OFFSET, 260)
      if (n) names.push(n)
      buffer.writeUInt32LE(PE32_SIZE, 0)
    } while (Process32Next(snapshot, buffer) !== 0)
  }
  CloseHandle(snapshot)
  return names
}

const names = walk()
if (!names) { console.log('FAIL 拿不到快照'); process.exit(1) }

let real = 0
try {
  const out = execFileSync('tasklist', ['/FO', 'CSV', '/NH'], { encoding: 'utf8', windowsHide: true, timeout: 8000 })
  real = out.split(/\r?\n/).filter((l) => l.trim()).length
} catch { /* 对照失败不影响下面的耗时测量 */ }

console.log('快照枚举到进程数 : ' + names.length + '   tasklist 对照 : ' + real)
const uniq = new Set(names.map((x) => x.toLowerCase()))
console.log('含 leagueclientux.exe : ' + (uniq.has('leagueclientux.exe') ? '是' : '否'))
console.log('含 electron.exe       : ' + (uniq.has('electron.exe') ? '是' : '否'))

for (let i = 0; i < 20; i++) walk()
const N = 300
const t0 = process.hrtime.bigint()
for (let i = 0; i < N; i++) walk()
const ms = Number(process.hrtime.bigint() - t0) / 1e6 / N
console.log('')
console.log('走查一次 ' + ms.toFixed(3) + ' ms')
console.log('  若 0.5s 一档每次都跑 : 占单核 ' + ((ms / 500) * 100).toFixed(2) + '%')
console.log('  若 0.25s 一档每次都跑: 占单核 ' + ((ms / 250) * 100).toFixed(2) + '%')
console.log(names.length < real * 0.8
  ? 'FAIL 枚举明显不全 —— isLeagueGameRunning() 会漏掉游戏进程'
  : 'OK 枚举是全的')
