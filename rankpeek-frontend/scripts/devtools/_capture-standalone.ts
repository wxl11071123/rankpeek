import koffiModule from 'koffi'
/**
 * 按需抓屏：koffi 调 GDI，**完全不碰 GPU / DXGI**。
 *
 * 为什么不用 Electron 的 desktopCapturer / getUserMedia：那条路是"常驻桌面视频流"，
 * 走 DXGI 桌面复制 + GPU 合成，实测会把显卡一直压着，在部分机器上会导致画面异常、
 * 甚至游戏崩溃退出。而这里只在需要的时候抓一小块（合并三条标题条 978x64），
 * 一次约 6ms，纯 CPU。
 *
 * 另外它天然规避了那个老坑：独占全屏下 DXGI 抓屏会断（日志里的 0x887A0026），
 * 抓屏流冻在最后一帧、把上一波三选一的画面当成现在的。GDI 在无边框/窗口模式下
 * 也是"当前这一帧"，不会给你旧画面。独占全屏下 GDI 抓不到（全黑），那时闸门会
 * 判成"没卡"，行为是安全的（面板不显示），只是功能不可用。
 */
export interface CaptureGeom {
  /** 合并后的整条抓取区（屏幕绝对坐标）。 */
  strip: { x: number; y: number; width: number; height: number }
  /** 三条卡位在条内的局部 x 起止。 */
  regions: Array<[number, number]>
  screenWidth: number
  screenHeight: number
}

/** 三条标题条的并集（与 renderer 的 augmentRegionPolicy 同一套相对坐标）。 */
export function geomForScreen(screenWidth: number, screenHeight: number): CaptureGeom {
  const x0 = 0.246
  const x1 = 0.755
  const y0 = 0.370
  const y1 = 0.430
  const stripX = Math.round(x0 * screenWidth)
  const stripY = Math.round(y0 * screenHeight)
  const stripW = Math.max(8, Math.round((x1 - x0) * screenWidth))
  const stripH = Math.max(8, Math.round((y1 - y0) * screenHeight))
  const toLocal = (rel: number) => Math.round(((rel - x0) / (x1 - x0)) * stripW)
  return {
    strip: { x: stripX, y: stripY, width: stripW, height: stripH },
    regions: [
      [0, toLocal(0.246 + 0.130)],
      [toLocal(0.438), toLocal(0.438 + 0.130)],
      [toLocal(0.625), toLocal(0.625 + 0.130)]
    ],
    screenWidth,
    screenHeight
  }
}

const SRCCOPY = 0x00cc0020

export class GdiCapture {
  private koffi: any = null
  private hdcScreen: any = null
  private hdcMem: any = null
  private hbm: any = null
  private bitsPtr: any = null
  private buffer: Buffer | null = null
  private memcpy: any = null
  private gdi32: any = null
  readonly geom: CaptureGeom

  constructor(screenWidth: number, screenHeight: number) {
    this.geom = geomForScreen(screenWidth, screenHeight)
    this.init()
  }

  get available(): boolean {
    return this.buffer !== null
  }

  private init(): void {
    const { strip } = this.geom
    // 与 leagueWindow.ts 一致：主进程构建里 koffi 是原生模块，走裸 require
    this.koffi = koffiModule
    const k = this.koffi
    const user32 = k.load('user32.dll')
    const gdi32 = k.load('gdi32.dll')
    const msvcrt = k.load('msvcrt.dll')
    this.gdi32 = gdi32
    const BITMAPINFOHEADER = k.struct('BITMAPINFOHEADER', {
      biSize: 'uint32', biWidth: 'int32', biHeight: 'int32', biPlanes: 'uint16', biBitCount: 'uint16',
      biCompression: 'uint32', biSizeImage: 'uint32', biXPelsPerMeter: 'int32', biYPelsPerMeter: 'int32',
      biClrUsed: 'uint32', biClrImportant: 'uint32'
    })
    const BITMAPINFO = k.struct('BITMAPINFO', {
      bmiHeader: BITMAPINFOHEADER, bmiColors: k.array('uint32', 3)
    })
    const GetDC = user32.func('void * __stdcall GetDC(void *hwnd)')
    const CreateCompatibleDC = gdi32.func('void * __stdcall CreateCompatibleDC(void *hdc)')
    const SelectObject = gdi32.func('void * __stdcall SelectObject(void *hdc, void *obj)')
    const BitBlt = gdi32.func('int __stdcall BitBlt(void *dst, int x, int y, int w, int h, void *src, int sx, int sy, uint32 rop)')
    const CreateDIBSection = gdi32.func(
      'void * __stdcall CreateDIBSection(void *hdc, BITMAPINFO *bmi, uint32 usage, _Out_ void **ppvBits, void *hSection, uint32 offset)'
    )
    this.memcpy = msvcrt.func('void * __stdcall memcpy(void *dst, void *src, size_t n)')

    this.hdcScreen = GetDC(null)
    this.hdcMem = CreateCompatibleDC(this.hdcScreen)
    const bi: any = { bmiHeader: {}, bmiColors: [0, 0, 0] }
    bi.bmiHeader.biSize = k.sizeof(BITMAPINFOHEADER)
    bi.bmiHeader.biWidth = strip.width
    bi.bmiHeader.biHeight = -strip.height // 负高度 = 自上而下
    bi.bmiHeader.biPlanes = 1
    bi.bmiHeader.biBitCount = 32
    bi.bmiHeader.biCompression = 0
    const outBits: any[] = [null]
    this.hbm = CreateDIBSection(this.hdcScreen, bi, 0, outBits, null, 0)
    if (!this.hbm || !outBits[0]) {
      throw new Error('CreateDIBSection 失败')
    }
    SelectObject(this.hdcMem, this.hbm)
    this.bitsPtr = outBits[0]
    this.bitblt = BitBlt
    this.buffer = Buffer.allocUnsafe(strip.width * strip.height * 4)
  }

  private bitblt: any = null

  /** 抓一帧，返回整条（BGRA，自上而下）。缓冲区复用，不要长期持有。 */
  grabStrip(): Buffer {
    if (!this.buffer) throw new Error('抓屏不可用')
    const { strip } = this.geom
    const ok = this.bitblt(this.hdcMem, 0, 0, strip.width, strip.height, this.hdcScreen, strip.x, strip.y, SRCCOPY)
    if (!ok) throw new Error('BitBlt 失败')
    this.memcpy(this.buffer, this.bitsPtr, this.buffer.length)
    return this.buffer
  }

  /** 整条切成三条卡位，返回各自的紧凑 BGRA 缓冲。 */
  sliceSlots(strip: Buffer): Array<{ width: number; height: number; data: Uint8Array }> {
    const { regions, strip: s } = this.geom
    const out: Array<{ width: number; height: number; data: Uint8Array }> = []
    for (const [x0, x1] of regions) {
      const w = Math.max(1, x1 - x0)
      const data = new Uint8Array(w * s.height * 4)
      for (let y = 0; y < s.height; y++) {
        const src = (y * s.width + x0) * 4
        data.set(strip.subarray(src, src + w * 4), y * w * 4)
      }
      out.push({ width: w, height: s.height, data })
    }
    return out
  }

  dispose(): void {
    try {
      if (this.hbm && this.gdi32) this.gdi32.func('int __stdcall DeleteObject(void *obj)')(this.hbm)
      if (this.hdcMem && this.gdi32) this.gdi32.func('int __stdcall DeleteDC(void *hdc)')(this.hdcMem)
      if (this.hdcScreen) this.koffi.load('user32.dll').func('int __stdcall ReleaseDC(void *hwnd, void *hdc)')(null, this.hdcScreen)
    } catch {
      // 清理失败不影响主流程
    }
    this.buffer = null
    this.hbm = null
    this.hdcMem = null
    this.hdcScreen = null
  }
}
