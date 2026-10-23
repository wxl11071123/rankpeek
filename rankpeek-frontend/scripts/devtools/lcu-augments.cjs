// 从 LCU 拉强化官方文案（token 只在内存里用，不打印）
const koffi = require('koffi')
const ntdll = koffi.load('ntdll.dll')
const kernel32 = koffi.load('kernel32.dll')
const https = require('node:https')
const OpenProcess = kernel32.func('void * __stdcall OpenProcess(uint32_t, int32_t, uint32_t)')
const CloseHandle = kernel32.func('int32_t __stdcall CloseHandle(void *h)')
const NtQueryInformationProcess = ntdll.func('int32_t __stdcall NtQueryInformationProcess(void *, int32_t, void *, uint32_t, void *)')
const Snap = kernel32.func('void * __stdcall CreateToolhelp32Snapshot(uint32_t, uint32_t)')
const P32First = kernel32.func('int32_t __stdcall Process32First(void *, void *)')
const P32Next = kernel32.func('int32_t __stdcall Process32Next(void *, void *)')

function readCmd(pid) {
  const h = OpenProcess(0x1000, 0, pid); if (!h) return null
  try {
    const buf = Buffer.alloc(8192); const ret = Buffer.alloc(4)
    const st = NtQueryInformationProcess(h, 60, buf, buf.length, ret)
    if (st !== 0 && st !== 0x80000005) return null
    const len = buf.readUInt16LE(0); if (!len) return null
    return buf.toString('utf16le', 16, Math.min(16 + len, buf.length))
  } finally { CloseHandle(h) }
}
function findLcu() {
  const snap = Snap(2, 0); const buf = Buffer.alloc(304); buf.writeUInt32LE(304, 0)
  if (P32First(snap, buf) !== 0) {
    do {
      const pid = buf.readUInt32LE(8)
      const name = buf.toString('latin1', 44, 44 + 260).split('\0')[0]
      if (pid && name.toLowerCase() === 'leagueclientux.exe') {
        const c = readCmd(pid)
        if (c) {
          const port = (c.match(/--app-port=(\d+)/) || [])[1]
          const token = (c.match(/--remoting-auth-token=([^\s"']+)/) || [])[1]
          if (port && token) { CloseHandle(snap); return { port, token } }
        }
      }
      buf.writeUInt32LE(304, 0)
    } while (P32Next(snap, buf) !== 0)
  }
  CloseHandle(snap); return null
}

function lcuGet(port, token, path) {
  return new Promise((resolve, reject) => {
    const auth = 'Basic ' + Buffer.from('riot:' + token).toString('base64')
    const req = https.request({ host: '127.0.0.1', port, path, method: 'GET',
      headers: { Authorization: auth }, rejectUnauthorized: false }, (res) => {
      const chunks = []
      res.on('data', (c) => chunks.push(c))
      res.on('end', () => {
        try { resolve(JSON.parse(Buffer.concat(chunks).toString('utf8'))) }
        catch (e) { reject(new Error('JSON 解析失败, HTTP ' + res.statusCode)) }
      })
    })
    req.on('error', reject)
    req.setTimeout(15000, () => req.destroy(new Error('timeout')))
    req.end()
  })
}

;(async () => {
  const lcu = findLcu()
  if (!lcu) { console.log('没找到 LCU（客户端没开？）'); process.exit(0) }
  console.log('LCU 端口已取到（token 不显示）')
  const data = await lcuGet(lcu.port, lcu.token, '/lol-game-data/assets/v1/cherry-augments.json')
  console.log('cherry-augments 条数:', data.length)
  const keys = Object.keys(data[0])
  console.log('可用字段:', keys.join(', '))
  const want = ['虚幻武器', '狂热者', '质变：棱彩阶', '坦克引擎']
  for (const a of data) {
    const nm = a.nameTRA || a.name || ''
    if (!want.includes(nm)) continue
    console.log('')
    console.log('=== ' + nm + ' (id ' + a.id + ') ===')
    for (const k of keys) {
      const v = a[k]
      if (typeof v === 'string' && v.length > 4 && /desc|Desc|tooltip|Tooltip/.test(k)) {
        console.log('  ' + k + ': ' + v.replace(/<[^>]+>/g, '').slice(0, 260))
      }
    }
  }
  process.exit(0)
})().catch((e) => { console.error('失败:', e.message); process.exit(1) })
