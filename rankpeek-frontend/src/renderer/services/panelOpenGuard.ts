/**
 * 「新开面板」的稳定性门槛 —— 防打团误弹。
 *
 * 【为什么需要】2026-10-18 用户实测：打团时面板弹出来了。
 * 画面噪声同时骗过三个卡位、三个名字还都过了分数门槛
 * （score≥LOOSE_SCORE 且领先第二名 ≥MARGIN），于是三张齐 → 开面板 ✗。
 *
 * 打团噪声**不会连续两帧读出一模一样的三张**（技能特效一直在变），
 * 所以要求「连续两次读到同一组」；再留一个逃生口：连续 4 次满读仍不稳定就放行，
 * 避免真遇到抖动牌时面板永远不开。
 *
 * 只作用在**打开**这一侧：面板已经开着时（重掷/刷新）一律放行，不受影响。
 */

/** 连续满读多少次仍不稳定就放行（防「永远不开」）。 */
export const OPEN_GUARD_MAX_ATTEMPTS = 4

/** 连续两次读到同一组才放行。 */
export const OPEN_GUARD_STABLE_STREAK = 2

export interface PanelOpenGuardState {
  signature: string
  streak: number
  attempts: number
}

export function createPanelOpenGuardState(): PanelOpenGuardState {
  return { signature: '', streak: 0, attempts: 0 }
}

export interface PanelOpenGuardInput {
  /** 这一帧三个卡位是否都读出了名字。 */
  fullRead: boolean
  /** 面板当前是否已经显示（已显示就不设门槛）。 */
  panelVisible: boolean
  /** 这一帧的三张签名（按卡位顺序）。 */
  signature: string
  state: PanelOpenGuardState
}

export interface PanelOpenGuardResult {
  /** 这一帧允许开面板吗。false = 把这一帧的三张压掉、再等一帧。 */
  allow: boolean
  state: PanelOpenGuardState
}

export function guardPanelOpen(input: PanelOpenGuardInput): PanelOpenGuardResult {
  // 面板已经开着 / 没读满三张 → 不设门槛（读不满时把计数清零，下一轮重新攒）
  if (!input.fullRead) {
    return { allow: false, state: createPanelOpenGuardState() }
  }

  if (input.panelVisible) {
    return { allow: true, state: createPanelOpenGuardState() }
  }

  const streak = input.signature === input.state.signature ? input.state.streak + 1 : 1
  const attempts = input.state.attempts + 1
  const allow = streak >= OPEN_GUARD_STABLE_STREAK || attempts >= OPEN_GUARD_MAX_ATTEMPTS

  return { allow, state: { signature: input.signature, streak, attempts } }
}