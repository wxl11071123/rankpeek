/**
 * Live Client Data API（**游戏自带**的只读本地接口）。
 *
 * 为什么需要它：**强化轮次是由等级决定的**（3/7/11/15 各一次），而等级只有这个接口能拿到。
 * 之前是靠"卡片消失又出现"猜轮次 —— 但**重随（reroll）会让卡片短暂消失**，
 * 面板就把同一轮当成新一轮、阶段白白往前推一格。
 * 实测症状：玩家还在 3 级，面板却提示"未点选 7 级"。
 *
 * 边界（和整个项目一致）：
 *   - **只读 HTTP**，不注入、不读游戏内存、不发送任何游戏输入
 *   - 地址是 127.0.0.1:2999，游戏自己起的本地服务
 *   - HTTPS + 自签证书，必须关掉证书校验，否则连不上
 *
 * 拿不到（不在对局 / 国服没开这个接口）就返回 null，调用方回退到原来的启发式。
 */
import { request } from 'node:https'

const LIVE_CLIENT_BASE = 'https://127.0.0.1:2999/liveclientdata'

/** 读当前玩家的等级。拿不到返回 null。 */
export function readLiveClientLevel(timeoutMs = 800): Promise<number | null> {
  return new Promise((resolve) => {
    let settled = false
    const done = (value: number | null): void => {
      if (!settled) {
        settled = true
        resolve(value)
      }
    }
    try {
      const req = request(
        LIVE_CLIENT_BASE + '/activeplayer',
        { method: 'GET', rejectUnauthorized: false, timeout: timeoutMs },
        (res) => {
          if (res.statusCode !== 200) {
            res.resume()
            done(null)
            return
          }
          let body = ''
          res.setEncoding('utf8')
          res.on('data', (chunk: string) => {
            body += chunk
          })
          res.on('end', () => {
            try {
              const level = (JSON.parse(body) as { level?: unknown })?.level
              done(typeof level === 'number' && Number.isFinite(level) ? level : null)
            } catch {
              done(null)
            }
          })
        }
      )
      req.on('timeout', () => {
        req.destroy()
        done(null)
      })
      req.on('error', () => done(null))
      req.end()
    } catch {
      done(null)
    }
  })
}
