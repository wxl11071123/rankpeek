import * as http from 'http'
import { hasHextechModeInfo, shouldRunHextechOcr, type HextechModeInfo } from '../shared/hextechMode.ts'

/**
 * 局内检测的「眼睛」：主进程自己盯 LCU 游戏阶段 **+ 对局模式**。
 *
 * 参考项目（ARAMGG）就是这么做的 —— 自动截图服务由 gameflow 托管，
 * 只有 `InProgress` 才允许跑游戏内 OCR。放在主进程的好处是：
 * 不依赖任何窗口是否打开、不依赖渲染进程的 localStorage，进对局一定起得来。
 *
 * **2026-10-07 起加了模式门控**：以前只要 `InProgress` 就起贴片，排位 / 普通大乱斗
 * 也会跟着跑 OCR + 常驻抓屏（实测持续吃掉半个核）。现在还要 `shouldRunHextechOcr` 点头；
 * **模式信息拿不到时保守放行**（见 shared/hextechMode.ts），免得字段一缺失功能就静默失效。
 */
const IN_GAME_PHASES = ['InProgress', 'GameStart', 'Reconnect']
/** 选人阶段：参考项目 ARAMGG 在这时候弹「英雄详情」侧栏，我们弹同一个助手窗口。 */
const CHAMP_SELECT_PHASES = ['ChampSelect']

/** 阶段 + 对局模式（后端没给就是 null）。 */
export interface HextechPhaseInfo extends HextechModeInfo {
  phase: string | null
}

export interface HextechGameWatcherOptions {
  /** 后端地址，例如 http://127.0.0.1:8080 */
  backendBaseUrl: string
  /** 刚进对局（上升沿）。 */
  onInGame: () => void
  /** 离开对局（下降沿）。 */
  onLeaveGame: () => void
  /** 刚进选人（上升沿）：自动弹侧栏用。 */
  onChampSelect?: () => void
  intervalMs?: number
  /** 测试用：直接给阶段信息，不走 HTTP。 */
  fetchInfo?: () => Promise<HextechPhaseInfo | null>
  /**
   * 游戏主进程在不在跑（跟 LCU 无关的判据）。
   *
   * **窗口是这里开的**，而国服/WeGame 实测进对局约 75 秒后 LCU 的 gameflow session
   * 会掉成 None、阶段判据从此永远不成立 —— 没有这条兜底，那一刻起贴片窗口
   * 就再也起不来，后面的强化全错过（渲染层那份兜底救不了，窗口压根没开）。
   */
  isGameProcessRunning?: () => boolean
  logger?: Pick<Console, 'warn'>
}

export function isInGamePhase(phase: string | null | undefined): boolean {
  return IN_GAME_PHASES.includes(String(phase ?? ''))
}

export function isChampSelectPhase(phase: string | null | undefined): boolean {
  return CHAMP_SELECT_PHASES.includes(String(phase ?? ''))
}

/** 问后端要当前阶段 + 对局模式；失败按「不在对局」处理。 */
export function fetchPhaseInfo(backendBaseUrl: string, timeoutMs = 3000): Promise<HextechPhaseInfo | null> {
  return new Promise((resolve) => {
    let settled = false
    const done = (value: HextechPhaseInfo | null) => {
      if (!settled) {
        settled = true
        resolve(value)
      }
    }
    try {
      const request = http.get(backendBaseUrl + '/api/v1/hextech/phase', (response) => {
        let body = ''
        response.setEncoding('utf8')
        response.on('data', (chunk) => {
          body += chunk
        })
        response.on('end', () => {
          try {
            const data = JSON.parse(body)?.data ?? {}
            done({
              phase: data.phase ?? null,
              queueId: data.queueId ?? null,
              gameMode: data.gameMode ?? null
            })
          } catch {
            done(null)
          }
        })
      })
      request.setTimeout(timeoutMs, () => {
        request.destroy()
        done(null)
      })
      request.on('error', () => done(null))
    } catch {
      done(null)
    }
  })
}

/**
 * 盯着阶段变化，进出对局各回调一次（只在边沿触发，不会每轮都喊）。
 *
 * 对局 / 选人都要**同时**满足「阶段对」和「模式是海斗」才算数。
 */
export function startHextechGameWatcher(options: HextechGameWatcherOptions): () => void {
  const intervalMs = options.intervalMs ?? 5000
  const logger = options.logger ?? console
  // 调试用：RANKPEEK_FAKE_PHASE=InProgress 可以在没打游戏时验证整条链路
  const fakePhase = process.env.RANKPEEK_FAKE_PHASE
  const fetchInfo =
    options.fetchInfo ??
    (async (): Promise<HextechPhaseInfo | null> =>
      fakePhase
        ? { phase: fakePhase, queueId: null, gameMode: null }
        : await fetchPhaseInfo(options.backendBaseUrl))

  let inGame = false
  let champSelect = false
  let stopped = false
  let missingModeWarned = false
  /** 严格门控否掉的提示只打一次（同 missingModeWarned）。 */
  let strictBlockWarned = false
  /** 进程兜底生效的提示只打一次（同 missingModeWarned）。 */
  let processInGameWarned = false

  async function tick(): Promise<void> {
    if (stopped) {
      return
    }
    try {
      const info = await fetchInfo()
      const phase = info?.phase ?? null
      // 门控放行与否：拿不到模式信息时保守放行（true），确认不是海斗才 false
      const hextech = shouldRunHextechOcr(info)
      if (!hasHextechModeInfo(info) && isInGamePhase(phase) && !missingModeWarned) {
        missingModeWarned = true
        logger.warn(
          '[hextech-watcher] 后端没给 queueId/gameMode，模式门控这次失效（保守放行）。' +
            '确认 /api/v1/hextech/phase 的返回里有没有这两个字段。'
        )
      }
      // 诊断用：**拿到了模式、但确认不是海斗**时也要留一行。
      // 没有这行的话，实机遇到"面板不出现"，日志里一片空白 ——
      // 分不清是被门控否了、还是识别没跑、还是窗口没起。
      if (!hextech && hasHextechModeInfo(info) && !strictBlockWarned) {
        strictBlockWarned = true
        logger.warn(
          '[hextech-watcher] 模式门控否掉：phase=' + String(phase) +
            ' queueId=' + String(info?.queueId ?? '-') +
            ' gameMode=' + String(info?.gameMode ?? '-') +
            '（预期行为：非海斗对局不起面板）'
        )
      }
      // LCU 阶段不可用（掉成 None / 读不到）时，改用"游戏主进程在不在"兜底。
      // 判据只认游戏主进程本身：它只在真的进对局之后才存在，所以不会把大厅/选人算进来。
      const processInGame = !isInGamePhase(phase) && options.isGameProcessRunning?.() === true
      if (processInGame && !processInGameWarned) {
        processInGameWarned = true
        logger.warn(
          '[hextech-watcher] LCU 阶段不可用（phase=' + String(phase) + '），' +
            '改用「游戏主进程在不在」兜底起面板'
        )
      }
      const nowInGame = (isInGamePhase(phase) && hextech) || processInGame
      if (nowInGame !== inGame) {
        inGame = nowInGame
        if (nowInGame) {
          options.onInGame()
        } else {
          options.onLeaveGame()
        }
      }
      const nowChampSelect = isChampSelectPhase(phase) && hextech
      if (nowChampSelect !== champSelect) {
        champSelect = nowChampSelect
        if (nowChampSelect) {
          options.onChampSelect?.()
        }
      }
    } catch (error) {
      logger.warn('[hextech-watcher] phase check failed: ' + String(error))
    }
  }

  const timer = setInterval(() => void tick(), intervalMs)
  void tick()
  return () => {
    stopped = true
    clearInterval(timer)
  }
}
