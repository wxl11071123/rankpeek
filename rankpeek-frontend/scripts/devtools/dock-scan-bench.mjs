import koffi from 'koffi'
const user32 = koffi.load('user32.dll')
const RECT = koffi.struct('RECT', { left: 'int32', top: 'int32', right: 'int32', bottom: 'int32' })
const EnumWindowsProc = koffi.proto('bool __stdcall EnumWindowsProc(void *hwnd, intptr_t lParam)')
const EnumWindows = user32.func('bool __stdcall EnumWindows(EnumWindowsProc *cb, intptr_t lParam)')
const GetWindowRect = user32.func('bool __stdcall GetWindowRect(void *hwnd, _Out_ RECT *rect)')
const IsWindowVisible = user32.func('bool __stdcall IsWindowVisible(void *hwnd)')
const GetClassNameW = user32.func('int __stdcall GetClassNameW(void *hwnd, _Out_ uint16_t *buf, int max)')

const SHARED = Buffer.alloc(512)

function run(mode) {
  let scanned = 0, hits = 0
  const cb = koffi.register((hwnd) => {
    scanned++
    if (mode === 'visible-first' && !IsWindowVisible(hwnd)) return true
    const buf = mode === 'reuse-buffer' ? SHARED : Buffer.alloc(512)
    const n = GetClassNameW(hwnd, buf, 256)
    const cls = buf.toString('utf16le', 0, Math.max(0, n) * 2)
    if (cls === 'RCLIENT' || cls === 'RiotWindowClass') { hits++; const r = { left: 0, top: 0, right: 0, bottom: 0 }; GetWindowRect(hwnd, r) }
    return true
  }, koffi.pointer(EnumWindowsProc))
  EnumWindows(cb, 0)
  koffi.unregister(cb)
  return { scanned, hits }
}
for (const mode of ['current', 'reuse-buffer', 'visible-first']) {
  for (let i = 0; i < 20; i++) run(mode)   // 预热
  const t0 = process.hrtime.bigint()
  const N = 200
  let r = { scanned: 0, hits: 0 }
  for (let i = 0; i < N; i++) r = run(mode)
  const ms = Number(process.hrtime.bigint() - t0) / 1e6 / N
  console.log(mode, 'per-scan ms =', ms.toFixed(3), 'scanned=', r.scanned, 'classHits=', r.hits)
}
