/**
 * 局内浮窗的显隐门控。
 *
 * 【2026-10-18 用户口述的规格 —— 以此为准，不要再自己发明】
 *   平常抓屏 **500ms** 一次；
 *   卡片出现之后 **250ms** 一次快跑 **10 秒**（有识别结果就刷新这 10 秒）；
 *   快跑中**连续两次没识别到**（≈500ms）→ **面板退出**。
 *
 * 所以判据就是**连续 miss 的次数**（MISS_GRACE = 2），不按时间算。
 *
 * 【我当天走的两段弯路，写在这里防止再犯】
 *   ① 先把宽限改成「按时间 1500ms」—— 250ms 快档下等于把宽限拉长，重掷后面板撤得慢；
 *   ② 又加了「闸门说屏幕上还有牌就不计 miss」—— 收牌动画期间墨迹还在，面板直接赖着不走
 *      （用户实测：选完牌卡 1~2 秒才退）。
 *   用户的原话就是「连续两次没识别到」，照做即可。
 */

/** 连续 miss 几次就清空浮窗。用户规格：**2 次**（250ms 快档 ≈ 500ms）。 */
export const MISS_GRACE = 2

/**
 * **还没点选**这一轮时，最多容忍多少帧「读不满三张」。
 *
 * 【为什么需要】2026-10-18 用户实测：「识别到三张卡了，我刷新其中一张，卡就退了」。
 * 单卡刷新的动画期间三张都读不到（实测 87/159 的 OCR 变化是全空），
 * 按「连续两次没识别到就退」这条规则，动画一超过 0.5 秒面板就没了 —— 但**牌还在选**，
 * 面板不该退。
 *
 * 而「选完牌/这一轮结束」也必须能退（那是用户要的）。两者都是「没识别到」，
 * 唯一可靠的区分就是：**这一轮点没点过牌**（点过了 = 选完了，严格两次就退）。
 *
 * 6 帧 × 250ms ≈ 1.5 秒，足够覆盖单卡刷新的动画。
 */
export const PARTIAL_TOLERANCE = 6

export interface OverlayGateState {
  /** 浮窗是不是应该显示。 */
  visible: boolean
  /** 连续「没读满三张」的次数 —— 判定只看它。 */
  missStreak: number
  /** 连续「读不满三张」的帧数（未点选时的容忍额度，见 PARTIAL_TOLERANCE）。 */
  partialStreak: number
  /** 当前展示的三张卡（按左/中/右卡位）。 */
  slots: Array<number | null>
  /** 上次「完整三卡」的组合指纹，用来避免同一组合重复通知。 */
  signature: string
}

export function createOverlayGateState(): OverlayGateState {
  return { visible: false, missStreak: 0, partialStreak: 0, slots: [null, null, null], signature: '' }
}

export function slotSignature(ids: Array<number | null>): string {
  return ids.map((id) => (id == null ? '-' : String(id))).join(',')
}

export interface OverlayGateDecision {
  state: OverlayGateState
  /** 这一轮是不是「新识别到完整三卡」（需要通知/弹窗）。 */
  opened: boolean
  /** 这一轮要不要清空浮窗。 */
  cleared: boolean
}

export interface OverlayGateOptions {
  /** 连续 miss 几次清空；默认 MISS_GRACE。测试里可以调。 */
  missGrace?: number
  /** 未点选时容忍多少帧读不满三张；默认 PARTIAL_TOLERANCE。 */
  partialTolerance?: number
  /** **这一轮点过牌了没有**（点过 = 选完了 → 不享受容忍，严格按 missGrace 退）。 */
  roundPicked?: boolean
}

/**
 * 右侧面板的显隐规则：**识别到三张 || 按住 TAB || 常驻**。
 *
 * ⚠️ 这里**不参与宽限**：TAB 是「人正按着」的即时输入，松开就是松开。
 */
export function isPanelVisible(detected: boolean, tabHeld: boolean, pinned: boolean): boolean {
  return detected || tabHeld || pinned
}

/**
 * 吃一轮 OCR 结果，吐出新的门控状态。纯函数：不读全局时间、不存全局状态。
 *
 * @param matched 本轮识别到的卡位结果（长度最多 3，未识别的卡位为 null）
 */
export function applyOverlayGate(
  previous: OverlayGateState,
  matched: Array<number | null>,
  options: OverlayGateOptions = {}
): OverlayGateDecision {
  const grace = options.missGrace ?? MISS_GRACE
  const tolerance = options.partialTolerance ?? PARTIAL_TOLERANCE
  const normalized: Array<number | null> = [0, 1, 2].map((index) => matched[index] ?? null)
  const found = normalized.filter((id) => id != null).length

  if (found < 3) {
    const partialStreak = previous.partialStreak + 1

    /*
     * 【未点选时的容忍】牌还在选（这一轮还没点过），只是这一帧读不满三张 ——
     * 单卡刷新的动画就是这样（实测占 OCR 变化的一半以上）。
     * 容忍额度没用完就**不记 miss、面板原样留着**，槽位保留上一轮的值。
     *
     * 点过牌之后不享受容忍（那是「选完了」，按 missGrace 严格退）。
     */
    const tolerated = previous.visible
      && options.roundPicked !== true
      && partialStreak <= tolerance

    if (tolerated) {
      const slots = previous.slots.map((id, index) => normalized[index] ?? id)

      return {
        state: { ...previous, partialStreak, slots },
        opened: false,
        cleared: false
      }
    }

    // 容忍额度用完 / 已经点选过 → 记一次 miss；连续 miss 到 grace 次就退出面板。
    const missStreak = previous.missStreak + 1
    const cleared = previous.visible && missStreak >= grace

    if (cleared) {
      return {
        state: { visible: false, missStreak: 0, partialStreak: 0, slots: [null, null, null], signature: '' },
        opened: false,
        cleared: true
      }
    }

    const slots = previous.visible
      ? previous.slots.map((id, index) => normalized[index] ?? id)
      : previous.slots

    return { state: { ...previous, missStreak, partialStreak, slots }, opened: false, cleared: false }
  }

  const signature = slotSignature(normalized)
  const opened = !previous.visible || signature !== previous.signature

  return {
    state: { visible: true, missStreak: 0, partialStreak: 0, slots: normalized, signature },
    opened,
    cleared: false
  }
}