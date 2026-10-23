import { app } from 'electron'
import { compareVersions } from 'compare-versions'

/**
 * 更新清单的多个源，**先快后慢**。
 *
 * 2026-10-19 实测：Cloudflare 分给 `api.rankpeek.cn` 的两个 IP（104.21.95.220 /
 * 172.67.148.172）在国内被限速到几 KB/s（同一台机器、同一时刻：R2 公开域名
 * `*.r2.dev` 能跑 1MB/s，同一个 worker 换个 CF IP 访问也有 160KB/s）。
 *
 * 所以：先试 r2.dev（快），失败或超时再退 `api.rankpeek.cn`（慢但一直能通）。
 * r2.dev 是 Cloudflare 的开发域名、不保证生产 SLA，**老源不能删**。
 */
const MANIFEST_URLS = [
  'https://pub-e49be182fd3c42a1ba282bbe200bd7eb.r2.dev/latest.yml',
  'https://api.rankpeek.cn/download/latest.yml'
]
const DOWNLOAD_BASE = 'https://api.rankpeek.cn/download/'
const MANIFEST_TIMEOUT_MS = 8000

export interface UpdateInfo {
  version: string
  /** 主下载地址（清单里 mirrors 的第一项，没有就退回 api 下载目录）。 */
  url: string
  /** 备用下载地址，按优先级排好；下载器会依次尝试、失败自动切换。 */
  mirrors: string[]
}

const VERSION_RE = /^version:\s*(.+)$/m
const URL_RE = /^(?:path| {2}url):\s*(.+)$/m

/** 顺序拉清单：任何一个源拿到有效内容就返回。 */
async function fetchManifest(): Promise<string | null> {
  for (const url of MANIFEST_URLS) {
    try {
      const res = await fetch(url, { signal: AbortSignal.timeout(MANIFEST_TIMEOUT_MS) })
      if (!res.ok) continue
      const text = await res.text()
      if (text && VERSION_RE.test(text)) return text
    } catch {
      // 这个源不可用，试下一个
    }
  }
  return null
}

/** 解析清单里自定义的 mirrors 段（每行一个 URL）。 */
function parseMirrors(yml: string): string[] {
  const mirrors: string[] = []
  const lines = yml.split(/\r?\n/)
  let inMirrors = false
  for (const line of lines) {
    if (/^mirrors:\s*$/.test(line)) {
      inMirrors = true
      continue
    }
    if (!inMirrors) continue
    const match = /^\s*-\s*(\S+)\s*$/.exec(line)
    if (match) {
      mirrors.push(match[1])
      continue
    }
    if (line.trim()) break
  }
  return mirrors
}

export async function checkForUpdate(): Promise<UpdateInfo | null> {
  try {
    const yml = await fetchManifest()
    if (!yml) return null

    const versionMatch = VERSION_RE.exec(yml)
    const urlMatch = URL_RE.exec(yml)
    if (!versionMatch || !urlMatch) return null

    const remoteVersion = versionMatch[1].trim()
    const localVersion = app.getVersion()
    if (compareVersions(remoteVersion, localVersion) <= 0) return null

    const fileName = urlMatch[1].trim()
    const fromApi = DOWNLOAD_BASE + encodeURIComponent(fileName).replace(/%20/g, '%20')
    // 清单里给了 mirrors 就用它们（先快后慢），否则至少还有 api 那条老路
    const mirrors = parseMirrors(yml)
    const urls = mirrors.length > 0 ? mirrors : [fromApi]
    if (!urls.includes(fromApi)) urls.push(fromApi)

    return {
      version: remoteVersion,
      url: urls[0],
      mirrors: urls
    }
  } catch {
    return null
  }
}
