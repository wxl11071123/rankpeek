import { execFileSync } from 'node:child_process'

/**
 * 找到 LCU（LeagueClientUx）的端口与 remoting token。
 *
 * ## 发现顺序（从便宜到贵，命中即返回）
 *
 * | 步骤 | 手段 | 实测成本 |
 * |---|---|---|
 * | 1 | 缓存里的 pid，一次 OpenProcess | ~0.1 ms |
 * | 2 | **Toolhelp 快照按名字找 LeagueClientUx，读命令行**（主路径） | **12~13 ms** |
 * | 3 | TCP 监听表（备用，LCU 不一定在表里） | 1.1 ms |
 * | 4 | 同步 spawn tasklist，两步都空时才用 | 50~150 ms |
 *
 * 客户端关着时的稳态开销 = 步骤 1 落空 + 2 + 3 ≈ **12.5ms / 每 3 秒**（约 0.4% 单核），
 * 没有任何百毫秒级毛刺。旧实现在同样场景下是 150~230ms 的阻塞，且会反复重试。
 *
 * ## 为什么不再逐 PID 扫描
 * 旧实现从 65535 倒着往下，对每个 PID 做 OpenProcess + NtQueryInformationProcess，
 * 最多 6.5 万次同步系统调用。客户端一关、缓存 PID 失效，就会掉进这条兜底路径：
 * 单次同步阻塞主进程 150~230ms，且按 3s/6s/12s 反复重试 —— 用户体感是"关游戏时电脑卡"。
 * 更麻烦的是对全系统进程连开几万个句柄，这个行为模式在反作弊眼里等同于"扫描其他进程"。
 *
 * TCP 监听表在语义上正好替代它：LCU 必然持有监听套接字，而监听表是内核给的，
 * 进程被 ACE 隐藏也躲不开。代价从 15 万毫秒级降到个位数毫秒，句柄数从 6.5 万降到几十。
 */

export interface LcuAuthInfo {
  port: string
  token: string
  pid: number | null
}

const PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
const TH32CS_SNAPPROCESS = 0x2
const PROCESS_COMMAND_LINE_INFORMATION = 60
const MAX_PATH = 260
const LCU_PROCESS_NAME = 'LeagueClientUx.exe'

let koffi: any = null
let ntdll: any = null
let kernel32: any = null
let _OpenProcess: any = null
let _NtQueryInformationProcess: any = null
let _CloseHandle: any = null
let _GetProcessTimes: any = null
let _CreateToolhelp32Snapshot: any = null
let _Process32First: any = null
let _Process32Next: any = null
let _RtlMoveMemory: any = null
let _GetExtendedTcpTable: any = null
let _PROCESSENTRY32: any = null
let _initialized = false
let _initError: string | null = null

function ensureInitialized(): boolean {
  if (_initialized) return koffi !== null
  _initialized = true
  try {
    koffi = require('koffi')
    ntdll = koffi.load('ntdll.dll')
    kernel32 = koffi.load('kernel32.dll')

    const HANDLE = koffi.pointer('HANDLE', koffi.opaque())

    _OpenProcess = kernel32.func(
      'HANDLE __stdcall OpenProcess(uint32_t access, int32_t inherit, uint32_t pid)'
    )
    _NtQueryInformationProcess = ntdll.func(
      'int32_t __stdcall NtQueryInformationProcess(void *handle, int32_t cls, void *buf, uint32_t len, _Inout_ uint32_t *retLen)'
    )
    _CloseHandle = kernel32.func('int32_t __stdcall CloseHandle(void *h)')
    _GetProcessTimes = kernel32.func(
      'int32_t __stdcall GetProcessTimes(void *h, _Out_ void *created, _Out_ void *exited, _Out_ void *kernel, _Out_ void *user)'
    )
    _CreateToolhelp32Snapshot = kernel32.func(
      'HANDLE __stdcall CreateToolhelp32Snapshot(uint32_t flags, uint32_t pid)'
    )

    _PROCESSENTRY32 = koffi.struct('PROCESSENTRY32', {
      dwSize: 'uint32_t',
      cntUsage: 'uint32_t',
      th32ProcessID: 'uint32_t',
      th32DefaultHeapID: 'uintptr_t',
      th32ModuleID: 'uint32_t',
      cntThreads: 'uint32_t',
      th32ParentProcessID: 'uint32_t',
      pcPriClassBase: 'int32_t',
      dwFlags: 'uint32_t',
      szExeFile: koffi.array('char', MAX_PATH)
    })

    // 注意：这里刻意用 void* + Buffer 手动解析，而不是 koffi 的 struct 绑定。
    // 原因：koffi 的 struct 回写会让 Process32Next 提前失败（早期表现为只枚举到 27 个进程）。
    // Buffer 方式在 Node 18 / Node 24 / Electron 28 上实测都稳定（394 个进程、LCU 可见）。
    _Process32First = kernel32.func(
      'int32_t __stdcall Process32First(void *h, void *pe)'
    )
    _Process32Next = kernel32.func(
      'int32_t __stdcall Process32Next(void *h, void *pe)'
    )
    _RtlMoveMemory = kernel32.func(
      'void __stdcall RtlMoveMemory(_Out_ void *dest, _In_ const void *src, size_t len)'
    )

    // TCP 监听表：内核直接给出「哪个 PID 在监听哪个端口」，一次调用拿到全部，
    // 用它替代逐 PID 扫 6.5 万次 OpenProcess（原来那条路会同步卡主进程 150~230ms）。
    const iphlpapi = koffi.load('iphlpapi.dll')
    _GetExtendedTcpTable = iphlpapi.func(
      'uint32_t __stdcall GetExtendedTcpTable(void *pTcpTable, _Inout_ uint32_t *pdwSize, int32_t bOrder, uint32_t ulAf, int32_t tableClass, uint32_t reserved)'
    )

    return true
  } catch (e: any) {
    _initError = e?.message || String(e)
    console.error(`[lcuReader] koffi init failed: ${_initError}`)
    return false
  }
}

/** PROCESSENTRY32 的字段偏移（x64，ANSI 版本，sizeof = 304）。 */
const PE32_SIZE = 304
const PE32_PROCESS_ID_OFFSET = 8
const PE32_EXE_NAME_OFFSET = 44
const PE32_EXE_NAME_LENGTH = 260

/**
 * 备用 PID 来源：tasklist。
 *
 * 历史注记：早期注释说「Electron 28 自带的 Node 18 上快照只能枚举到 27 个进程」。
 * **2026-10-19 在真实 Electron 28 / Node 18.18.2 上复测：快照能枚举 394 个进程，
 * LeagueClientUx.exe 正常可见，命令行可读。** 当时的问题其实是 koffi 的 struct 回写
 * （改成 Buffer 手动解析后已修好），注释没跟着更新。所以 tasklist 现在只是兜底的兜底。
 */
function findLcuProcessIdsViaTasklist(): number[] {
  try {
    const output = execFileSync(
      'tasklist',
      ['/FI', 'IMAGENAME eq ' + LCU_PROCESS_NAME, '/FO', 'CSV', '/NH'],
      { encoding: 'utf8', windowsHide: true, timeout: 5000 }
    )
    const pids: number[] = []
    for (const line of output.split(/\r?\n/)) {
      const match = line.match(/^"LeagueClientUx\.exe","(\d+)"/i)
      if (match) {
        pids.push(Number(match[1]))
      }
    }
    return pids
  } catch {
    return []
  }
}

function findLcuProcessIds(): number[] {
  const viaSnapshot = findLcuProcessIdsViaSnapshot()
  if (viaSnapshot.length > 0) {
    return viaSnapshot
  }
  return findLcuProcessIdsViaTasklist()
}

const GAME_PROCESS_NAME = 'League of Legends.exe'

/**
 * 游戏主进程是否在跑。
 *
 * 为什么需要它：**国服/WeGame 环境下 LCU 会在对局中途把 gameflow session 掉成 None**
 * （实测进游戏约 75 秒后 `/lol-gameflow/v1/session` 直接 404、phase 变成 None）。
 * 只看 LCU 阶段的话，那一刻起就再也不会去识别，后面几次强化全错过。
 * 进程存在性是跟 LCU 无关的判据，正好用来兜底。
 */
/**
 * 进程枚举结果的缓存时长。
 *
 * 为什么必须缓存：**对局中途 LCU 把阶段掉成 None 之后，这个判断是每次扫描都要调的**
 * （渲染层 0.5s / 0.25s 一档）。走一遍全部进程约 **11~13ms**，每次都跑等于白烧
 * 2~5% 单核 —— 而"游戏在不在跑"这个事实秒级刷新完全够用。
 *
 * （具体数字随机器上的进程数变：11ms 是 420 个进程时测的，449 个进程时是 12.5ms。
 * 想知道当前值就跑 `npm run hextech:procwalk`，它会直接报两档的占用。）
 */
const GAME_RUNNING_TTL_MS = 1000
let gameRunningCache: { at: number; pid: number | null; key: string | null } | null = null
let gameProcessGeneration = 0

export function isLeagueGameRunning(): boolean {
  return getLeagueGameSessionKey() !== null
}

/** 只查询 PID 与进程创建时间，不读取游戏内存；与存在性检查共享一秒缓存。 */
export function getLeagueGameSessionKey(): string | null {
  const now = Date.now()
  if (gameRunningCache && now - gameRunningCache.at < GAME_RUNNING_TTL_MS) {
    return gameRunningCache.key
  }
  const pid = scanForGameProcess()
  let key: string | null = null
  if (pid !== null) {
    const created = readProcessCreationTime(pid)
    // 创建时间查询被拒绝时，同一 PID 沿用原身份；观察到退出后再启动则换代。
    key = gameRunningCache?.pid === pid
      ? gameRunningCache.key
      : `${pid}:${created ?? '枚举代次' + (++gameProcessGeneration)}`
    // 能拿到创建时间时也检测 PID 在两次轮询间被重用。
    if (created !== null && !key?.includes('枚举代次')) key = `${pid}:${created}`
  }
  gameRunningCache = { at: now, pid, key }
  return key
}

function readProcessCreationTime(pid: number): string | null {
  const handle = _OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
  if (!handle) return null
  try {
    const created = Buffer.alloc(8)
    const scratch = Buffer.alloc(24)
    return _GetProcessTimes(handle, created, scratch.subarray(0, 8), scratch.subarray(8, 16), scratch.subarray(16, 24))
      ? created.readBigUInt64LE().toString()
      : null
  } finally {
    _CloseHandle(handle)
  }
}

function scanForGameProcess(): number | null {
  if (!ensureInitialized()) {
    return null
  }
  const snapshot = _CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
  if (!snapshot) {
    return null
  }
  try {
    const buffer = Buffer.alloc(PE32_SIZE)
    buffer.writeUInt32LE(PE32_SIZE, 0)
    if (_Process32First(snapshot, buffer) !== 0) {
      do {
        const exeName = readFixedCString(buffer, PE32_EXE_NAME_OFFSET, PE32_EXE_NAME_LENGTH)
        if (exeName && exeName.toLowerCase() === GAME_PROCESS_NAME.toLowerCase()) {
          return buffer.readUInt32LE(PE32_PROCESS_ID_OFFSET)
        }
        buffer.writeUInt32LE(PE32_SIZE, 0)
      } while (_Process32Next(snapshot, buffer) !== 0)
    }
  } finally {
    _CloseHandle(snapshot)
  }
  return null
}

function findLcuProcessIdsViaSnapshot(): number[] {
  if (!ensureInitialized()) return []
  const pids: number[] = []
  const snapshot = _CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
  if (!snapshot) return pids

  try {
    const buffer = Buffer.alloc(PE32_SIZE)
    buffer.writeUInt32LE(PE32_SIZE, 0)

    if (_Process32First(snapshot, buffer) !== 0) {
      do {
        const processId = buffer.readUInt32LE(PE32_PROCESS_ID_OFFSET)
        const exeName = readFixedCString(buffer, PE32_EXE_NAME_OFFSET, PE32_EXE_NAME_LENGTH)
        if (exeName && exeName.toLowerCase() === LCU_PROCESS_NAME.toLowerCase()) {
          pids.push(processId)
        }
        buffer.writeUInt32LE(PE32_SIZE, 0)
      } while (_Process32Next(snapshot, buffer) !== 0)
    }
  } finally {
    _CloseHandle(snapshot)
  }
  return pids
}

/** 从定长 char 数组里读 C 字符串。 */
function readFixedCString(buffer: Buffer, offset: number, maxLength: number): string {
  const end = Math.min(offset + maxLength, buffer.length)
  let zero = -1
  for (let index = offset; index < end; index += 1) {
    if (buffer[index] === 0) {
      zero = index
      break
    }
  }
  return buffer.toString('latin1', offset, zero === -1 ? end : zero)
}

function readCString(arr: any): string {
  if (typeof arr === 'string') return arr
  if (Buffer.isBuffer(arr)) {
    const zero = arr.indexOf(0)
    return arr.toString('latin1', 0, zero === -1 ? arr.length : zero)
  }
  if (Array.isArray(arr)) {
    let s = ''
    for (const b of arr) {
      if (b === 0) break
      s += String.fromCharCode(b)
    }
    return s
  }
  return ''
}

function getProcessCommandLine(pid: number): string | null {
  if (!ensureInitialized()) return null

  const handle = _OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
  if (!handle) return null

  try {
    let buf = Buffer.alloc(8192)
    const retLen = [0]
    let status = _NtQueryInformationProcess(
      handle,
      PROCESS_COMMAND_LINE_INFORMATION,
      buf,
      buf.length,
      retLen
    )

    if (status !== 0 && status !== 0x80000005) {
      return null
    }

    if (retLen[0] > buf.length) {
      buf = Buffer.alloc(retLen[0])
      status = _NtQueryInformationProcess(
        handle,
        PROCESS_COMMAND_LINE_INFORMATION,
        buf,
        buf.length,
        retLen
      )
      if (status !== 0) return null
    }

    const length = buf.readUInt16LE(0)
    if (length === 0) return null

    const bufferPtr = buf.readBigUInt64LE(8)
    if (bufferPtr === 0n) {
      const end = Math.min(16 + length, buf.length)
      return buf.toString('utf16le', 16, end)
    }

    const dst = Buffer.alloc(length)
    try {
      _RtlMoveMemory(dst, bufferPtr, length)
    } catch {
      const end = Math.min(16 + length, buf.length)
      return buf.toString('utf16le', 16, end)
    }
    return dst.toString('utf16le')
  } finally {
    _CloseHandle(handle)
  }
}

function extractAuthInfo(commandLine: string): LcuAuthInfo | null {
  if (!commandLine) return null
  const portMatch = commandLine.match(/--app-port=(\d+)/)
  const tokenMatch = commandLine.match(/--remoting-auth-token=([^\s"']+)/)
  if (!portMatch || !tokenMatch) return null
  return {
    port: portMatch[1],
    token: tokenMatch[1],
    pid: null
  }
}

/** 已找到的 LCU 进程（同一次客户端会话内 pid 不变，缓存起来避免反复扫描）。 */
let cachedLcuPid: number | null = null

/** GetExtendedTcpTable 的常量。 */
const AF_INET = 2
const AF_INET6 = 23
const TCP_TABLE_OWNER_PID_LISTENER = 3
/** MIB_TCPROW_OWNER_PID / MIB_TCP6ROW_OWNER_PID 的行宽与 dwOwningPid 偏移。 */
const TCP4_ROW = 24
const TCP4_PID_OFF = 20
const TCP6_ROW = 56
const TCP6_PID_OFF = 52

/**
 * 列出所有**正在监听**的 TCP 端口对应的 PID（IPv4 + IPv6）。
 *
 * 为什么是它：国服 ACE 会把 LeagueClientUx 从进程列表里隐藏（Toolhelp 快照看不到），
 * 但 LCU 一定有个监听套接字在跑，否则客户端自己都连不上。监听表是内核直接给的，
 * 隐藏进程也躲不开。一次系统调用拿到几十个 PID，取代原来「倒着扫 6.5 万个 PID」——
 * 那条路的实测代价是同步阻塞 150~230ms，现在降到 1~3ms，也不再对全系统进程开句柄。
 */
/** 从 GetExtendedTcpTable 的输出里取 PID（纯函数，方便单测）。 */
export function parseTcpOwnerTable(buf: Buffer, rowSize: number, pidOff: number): number[] {
  if (buf.length < 4) return []
  const count = buf.readUInt32LE(0)
  const out: number[] = []
  for (let i = 0; i < count; i++) {
    const off = 4 + i * rowSize
    if (off + rowSize > buf.length) break
    const pid = buf.readUInt32LE(off + pidOff)
    if (pid > 0) out.push(pid)
  }
  return out
}

function listListeningPids(): number[] {
  if (!ensureInitialized()) return []
  const pids = new Set<number>()
  const families: Array<[number, number, number]> = [
    [AF_INET, TCP4_ROW, TCP4_PID_OFF],
    [AF_INET6, TCP6_ROW, TCP6_PID_OFF],
  ]
  for (const [af, rowSize, pidOff] of families) {
    try {
      const size = [0]
      const probe = _GetExtendedTcpTable(null, size, 0, af, TCP_TABLE_OWNER_PID_LISTENER, 0)
      // 122 = ERROR_INSUFFICIENT_BUFFER，正常预期；size 已被写回所需字节数
      if (probe !== 122 && probe !== 0) continue
      if (!size[0] || size[0] > 8 * 1024 * 1024) continue
      const buf = Buffer.alloc(size[0])
      const rc = _GetExtendedTcpTable(buf, size, 0, af, TCP_TABLE_OWNER_PID_LISTENER, 0)
      if (rc !== 0) continue
      for (const pid of parseTcpOwnerTable(buf, rowSize, pidOff)) pids.add(pid)
    } catch {
      // 单个地址族失败不影响另一个
    }
  }
  return [...pids]
}

/** 在监听端口的 PID 里找带 --remoting-auth-token 的那个。 */
function findAuthByTcpOwners(listeners: number[] = listListeningPids()): LcuAuthInfo | null {
  for (const pid of listeners) {
    const commandLine = getProcessCommandLine(pid)
    if (!commandLine || !commandLine.includes('--remoting-auth-token')) continue
    const auth = extractAuthInfo(commandLine)
    if (auth) {
      auth.pid = pid
      return auth
    }
  }
  return null
}

/**
 * 失败退避：只用来**限制最贵的那一步**（同步 spawn tasklist）。
 *
 * 历史教训：原来这里守的是一段「倒着扫 6.5 万个 PID」的兜底，客户端一关就要同步
 * 阻塞主进程 150~230ms，而且按 3s/6s/12s 反复重试 —— 用户体感就是"关游戏时电脑卡住"。
 * 现在那条路已经被 TCP 监听表取代，退避只是给 tasklist 兜底收个口。
 *
 * 缓存命中与 TCP 监听表都不受退避影响：它们足够便宜，每轮都可以跑，
 * 所以客户端一启动通常 3 秒内就能接上，而不是等退避到期。
 */
const AUTH_RETRY_BASE_MS = 30000
// 30s → 120s：客户端一天里大部分时间是关着的，30 秒一次白扫没必要。
// 120 秒的代价只是"打开客户端后最多 2 分钟才接上后端"，而用户看到的是账号信息晚一点出来。
const AUTH_RETRY_MAX_MS = 300000

/** 第 streak 次连续失败之后该等多久（streak 从 1 开始）。抽成纯函数好写单测。 */
export function authRetryDelayMs(streak: number): number {
  const n = Number.isFinite(streak) && streak > 1 ? Math.floor(streak) : 1
  return Math.min(AUTH_RETRY_MAX_MS, AUTH_RETRY_BASE_MS * 2 ** Math.min(n - 1, 8))
}

let authFailureStreak = 0
/** 下次允许走「贵路径」的时间点；退避期内只跑几毫秒的 Toolhelp 快照。 */
let authNextExpensiveAt = 0

function noteAuthFound(pid: number | null): void {
  cachedLcuPid = pid
  authFailureStreak = 0
  authNextExpensiveAt = 0
}

function noteAuthMissing(): void {
  authFailureStreak += 1
  authNextExpensiveAt = Date.now() + authRetryDelayMs(authFailureStreak)
}

export function getLcuAuthInfo(): LcuAuthInfo | null {
  if (!ensureInitialized()) return null

  // 1) 先试缓存里的 pid（乐观路径：零成本，且不受退避影响）
  if (cachedLcuPid !== null) {
    const cached = extractAuthInfo(getProcessCommandLine(cachedLcuPid) ?? '')
    if (cached) {
      cached.pid = cachedLcuPid
      noteAuthFound(cachedLcuPid)
      return cached
    }
    cachedLcuPid = null
  }

  // 2) **主路径：进程表按名字找 LeagueClientUx.exe，读它的命令行**（约 12ms）。
  //
  //    2026-10-19 实测（国服/WeGame，客户端开着）：LeagueClientUx.exe 就在 Toolhelp 快照里，
  //    命令行可读，--app-port / --remoting-auth-token 都在。16 个 League* 进程全部可读。
  const lcuPids = findLcuProcessIdsViaSnapshot()
  for (const pid of lcuPids) {
    const auth = extractAuthInfo(getProcessCommandLine(pid) ?? '')
    if (auth) {
      auth.pid = pid
      noteAuthFound(pid)
      return auth
    }
  }

  // 3) 备用：TCP 监听表。
  //
  //    **实测 LCU 并不总是出现在监听表里**（同一次采样：LeagueClientUx 不在，
  //    LeagueClient.exe / RiotClientServices.exe 在），所以它只能当备用，不能当主路径。
  //    留着它的价值是：万一将来进程名变了或进程表被隐藏，只要还在监听就还能捞回来。
  const listeners = listListeningPids()
  const viaTcp = findAuthByTcpOwners(listeners)
  if (viaTcp) {
    noteAuthFound(viaTcp.pid)
    return viaTcp
  }

  // 4) 最后兜底：同步 spawn tasklist（50~150ms）。
  //
  // **只在监听表本身都拿不到时才走**（说明这台机器上 GetExtendedTcpTable 不可用）。
  // 监听表能拿到却没有任何进程带 token，那只可能是客户端没开 —— 这时再 spawn tasklist
  // 纯属白烧，客户端关着时每秒都会撞上。这一条是"关游戏后电脑卡"的最后一段残渣。
  if (lcuPids.length === 0 && listeners.length === 0 && Date.now() >= authNextExpensiveAt) {
    for (const pid of findLcuProcessIdsViaTasklist()) {
      const auth = extractAuthInfo(getProcessCommandLine(pid) ?? '')
      if (auth) {
        auth.pid = pid
        noteAuthFound(pid)
        return auth
      }
    }
  }

  noteAuthMissing()
  return null
}

export function isLcuReaderAvailable(): boolean {
  return ensureInitialized()
}

/** 诊断信息：LCU 凭据读不到时，用这个看卡在哪一步。 */
export interface LcuReaderDiagnostics {
  available: boolean
  initError: string | null
  pids: number[]
  /** 监听端口的进程数（TCP 监听表）。这是现在的主路径。 */
  tcpListeners: number
  commandLineLength: number
  commandLineError: string | null
  authFound: boolean
}

export function diagnoseLcuReader(): LcuReaderDiagnostics {
  const available = ensureInitialized()
  const diagnostics: LcuReaderDiagnostics = {
    available,
    initError: _initError,
    pids: [],
    tcpListeners: 0,
    commandLineLength: -1,
    commandLineError: null,
    authFound: false
  }
  if (!available) {
    return diagnostics
  }
  diagnostics.tcpListeners = listListeningPids().length
  const viaTcp = findAuthByTcpOwners()
  if (viaTcp) {
    diagnostics.authFound = true
    diagnostics.commandLineError = null
    diagnostics.pids = viaTcp.pid === null ? [] : [viaTcp.pid]
    return diagnostics
  }
  diagnostics.pids = findLcuProcessIds()
  if (diagnostics.pids.length === 0) {
    diagnostics.commandLineError = '进程列表被隐藏（ACE），TCP 监听表里也没找到带 token 的进程'
    return diagnostics
  }
  for (const pid of diagnostics.pids) {
    const commandLine = getProcessCommandLine(pid)
    if (!commandLine) {
      diagnostics.commandLineError = 'OpenProcess 或 NtQueryInformationProcess 失败（进程受保护/权限不足）'
      continue
    }
    diagnostics.commandLineLength = commandLine.length
    diagnostics.commandLineError = null
    if (extractAuthInfo(commandLine)) {
      diagnostics.authFound = true
      break
    }
  }
  return diagnostics
}