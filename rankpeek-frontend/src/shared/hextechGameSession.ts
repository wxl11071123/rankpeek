/** 以游戏进程的一次启动区分对局；阶段暂时丢失不代表开了新局。 */
export function createHextechGameSession() {
  let key: string | null = null
  let revision = 0
  return {
    observe(next: string | null): boolean {
      // 暂时枚举不到进程时保留当前记录，等到真实的新启动再清空。
      if (!next || next === key) return false
      key = next
      revision++
      return true
    },
    get revision(): number { return revision },
    isCurrent(captured: number): boolean { return captured === revision }
  }
}
