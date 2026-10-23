/**
 * TAB 态（纯函数 —— 主进程与测试共用同一份口径）。
 *
 * 【语义（用户 2026-10-14 明确）：**按下就展示，松开就消失。没有尾巴、没有延迟。**】
 *
 * 这里曾经按实测建议加过一条 2 秒"可点尾巴"：游戏内日志显示点击发生在松手
 * **1.1 秒之后**（`TAB 松开 14.720` → `左键=true 15.839`），所以当时建议松手后再留
 * 2 秒可见可点。**用户否掉了** —— 交互就该是"按住 TAB 期间看、期间点"，不该有残留。
 *
 * 所以这里**只有一个布尔值**：TAB 按着 = 面板出现，松开 = 面板消失。
 * 没有第二个状态、没有宽限期、没有"active 但没 held"这种中间态 ——
 * 冗余状态正是以后被"顺手优化"出 bug 的地方。
 *
 * 唯一的延迟来自主进程 50ms 的轮询间隔（人感觉不出来）。
 */

export interface HextechTabStep {
  /** TAB 是不是按着。**这就是"面板该不该出现"本身。** */
  held: boolean
  /** 和上一拍相比变了没。变了才需要打日志 + 推 IPC（不然每 50ms 刷一次）。 */
  changed: boolean
}

/** 推进一步（主进程每 50ms 调一次）。 */
export function stepHextechTab(prevHeld: boolean, held: boolean): HextechTabStep {
  return { held, changed: held !== prevHeld }
}
