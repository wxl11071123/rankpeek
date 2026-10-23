import { createHash, randomUUID } from 'crypto'
import { mkdirSync, readFileSync, writeFileSync } from 'fs'
import { dirname } from 'path'

/**
 * 匿名日活探针。
 *
 * 想知道的只有一件事：今天有多少台机器打开了 RankPeek。做法：
 *
 *   1. 首次运行时生成一个随机编号，存在本机。它跟硬件、账号、LCU 全都没有关系，
 *      重装系统/换机器就是另一个编号，也读不出任何关于这台机器的信息。
 *   2. 每次启动只发一次 GET，带的是 sha256(编号 + 当天日期)。
 *   3. 服务端只留「日期 + 哈希 + 版本」，不记 IP、不记 UA。
 *
 * 哈希里带了日期，所以同一个编号每天算出来的值都不一样 —— 服务端就算把一整年的
 * 记录摆在一起，也没法把两天的行对上是同一台机器，更没法反推出编号。
 *
 * 发不出去就算了：不重试、不提示、不写进任何用户能看到的界面。
 */

// 2026-10-20 改：改用裸 IP 直连。
// 原因（实测）：https://origin.rankpeek.cn/api/v1/ping 会被 Cloudflare 边缘直接回 204，
// 请求根本没有回源到我们自己的 nginx —— 客户端日志显示 status=204，但服务端 ping.log 里一条都没有。
// 同一个域名下 /hextech/ 路径完全正常（数据下载一直走这条路），只有 /api/ 被吃掉。
// 数据下载本来就用的裸 IP（见 endpoints.properties 的 hextech.data-base-url），
// 这条路已经用几万次请求证明 100% 可达，所以 ping 也走它。
export const DAILY_PING_URL = 'https://origin.rankpeek.cn/hextech/ping'

/**
 * 兜底地址（裸 IP）。
 *
 * 2026-10-22 实测：三条路都能到服务器——
 *   ① https://origin.rankpeek.cn/hextech/ping   （TLS，和数据同一条路）
 *   ② https://origin.rankpeek.cn/api/v1/ping    （老路径，Cloudflare 时通时不通）
 *   ③ http://your-ingest-host/hextech/ping          （裸 IP，绕开 Cloudflare）
 * 主路走域名（不怕换 IP、有 TLS），失败再打裸 IP。
 */
export const DAILY_PING_URL_FALLBACK = 'http://your-ingest-host/hextech/ping'

/** 按 UTC 分天，返回 YYYY-MM-DD。客户端和服务端用同一个字符串，避免跨时区把一个人算成两个。 */
export function utcDayKey(date: Date = new Date()): string {
  return date.toISOString().slice(0, 10)
}

/** 上报值 = sha256(编号 | 日期)。 */
export function dailyPingKey(installId: string, day: string): string {
  return createHash('sha256').update(installId + '|' + day).digest('hex')
}

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

/**
 * 读本机编号，没有就生成一个。
 *
 * 文件内容不是合法 UUID 时也重新生成 —— 宁可当天算成一个新用户，也不要拿着一个
 * 坏值一直上报。写不进去也照样返回，只是下次启动会换一个新编号。
 */
export function loadOrCreateInstallId(filePath: string, makeId: () => string = randomUUID): string {
  try {
    const existing = readFileSync(filePath, 'utf8').trim()
    if (UUID_RE.test(existing)) return existing
  } catch {
    // 文件不存在/读不动：当没有
  }

  const created = makeId()
  try {
    mkdirSync(dirname(filePath), { recursive: true })
    writeFileSync(filePath, created + '\n', { encoding: 'utf8' })
  } catch {
    // 落不了盘也继续用这一次的编号
  }
  return created
}

export interface DailyPingOptions {
  /** 本机编号文件，一般放 {userData}/install-id。 */
  installIdFile: string
  appVersion: string
  url?: string
  timeoutMs?: number
  fetchImpl?: typeof fetch
  now?: () => Date
  makeId?: () => string
  log?: (message: string) => void
  /**
   * 一行性能摘要（识别次数/缓存命中/抓屏与识别耗时）。
   *
   * 为什么跟着日活走：判断"是不是我们拖慢了游戏"必须要有**玩家机器上的真实数字**，
   * 而**不该让玩家去翻日志、更不该让玩家配合测试**。玩家正常玩一天，这一行自己就回来了。
   * 只有计数和毫秒，不含任何内容、账号、路径、对局信息。
   */
  perf?: string
}

/** 发一次就不管了。永远不抛异常，返回值只用来写日志。 */
export async function sendDailyPing(options: DailyPingOptions): Promise<boolean> {
  const day = utcDayKey(options.now ? options.now() : new Date())
  const installId = loadOrCreateInstallId(options.installIdFile, options.makeId)
  const query =
    '?d=' + day +
    '&k=' + dailyPingKey(installId, day) +
    '&v=' + encodeURIComponent(options.appVersion) +
    (options.perf ? '&p=' + encodeURIComponent(options.perf) : '')

  const fetchImpl = options.fetchImpl ?? fetch
  // 显式传了 url 就只打那一个（测试用）；否则主路 + 兜底依次试。
  const urls = options.url ? [options.url] : [DAILY_PING_URL, DAILY_PING_URL_FALLBACK]

  for (let i = 0; i < urls.length; i++) {
    const label = i === 0 ? 'primary' : 'fallback'
    const controller = new AbortController()
    const timer = setTimeout(() => controller.abort(), options.timeoutMs ?? 6000)
    try {
      const response = await fetchImpl(urls[i] + query, { method: 'GET', signal: controller.signal })
      options.log?.('[ping] 日活上报 status=' + response.status + ' (' + label + ')')
      if (response.ok) return true
    } catch (error) {
      options.log?.('[ping] 日活上报失败（' + label + '，忽略）: ' + String(error))
    } finally {
      clearTimeout(timer)
    }
  }
  return false
}
