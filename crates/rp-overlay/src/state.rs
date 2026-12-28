//! overlay 状态机（纯逻辑，可单测）。
//!
//! 对外状态固定为 5 个（任务书）：隐藏 / 选人 / 局内三卡 / 局内四卡 / TAB 显示。
//! 其中 TAB 显示是**临时态**：按住 TAB 时由 `tab_held` 派生，松开后回到 base 状态。
//!
//! 可见性规则（与旧版 hextechOverlay.ts 的 stripActive/panelOpenGuard 对齐）：
//! - `Hidden` 永不显示；
//! - 选人面板由 `auto_visible`（进选人自动弹出）或 `pinned`（常驻）决定；
//! - 局内面板：TAB 按住（且 TAB 全局开关打开）→ `TabPeek`；
//!   否则 `auto_visible` / `pinned` 决定是否显示三卡或四卡布局；
//! - `tab_enabled = false` 时 TAB 完全不参与可见性（全局开关）。

use rp_core::client::ClientSnapshot;
use rp_core::game::GameflowPhase;

/// 对外可见的 overlay 状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum OverlayState {
    /// 隐藏（不显示窗口，可被 TAB/状态驱动重新唤出）。
    #[default]
    Hidden,
    /// 选人阶段 BP 面板。
    ChampSelect,
    /// 局内三卡（海斗三选一）。
    InGameThree,
    /// 局内四卡（音乐大师四选一）。
    InGameFour,
    /// TAB 按住临时显示（沿用最近一次局内布局，带 TAB 角标）。
    TabPeek,
}

impl OverlayState {
    /// 全部状态（验收轮播用）。
    pub const ALL: [Self; 5] = [
        Self::Hidden,
        Self::ChampSelect,
        Self::InGameThree,
        Self::InGameFour,
        Self::TabPeek,
    ];

    /// 是否显示窗口。
    pub fn is_visible(self) -> bool {
        !matches!(self, Self::Hidden)
    }

    /// 是否属于局内布局（三卡/四卡/TAB 预览）。
    pub fn is_in_game(self) -> bool {
        matches!(self, Self::InGameThree | Self::InGameFour | Self::TabPeek)
    }

    /// 该状态对应的卡牌数量（TAB 预览返回 None，表示沿用最近局内布局）。
    pub fn card_count(self) -> Option<usize> {
        match self {
            Self::InGameThree => Some(3),
            Self::InGameFour => Some(4),
            _ => None,
        }
    }

    /// 中文名（日志/界面）。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Hidden => "隐藏",
            Self::ChampSelect => "选人 BP",
            Self::InGameThree => "局内三卡",
            Self::InGameFour => "局内四卡",
            Self::TabPeek => "TAB 显示",
        }
    }

    /// 命令行名称。
    pub fn as_cli(self) -> &'static str {
        match self {
            Self::Hidden => "hidden",
            Self::ChampSelect => "champ-select",
            Self::InGameThree => "ingame3",
            Self::InGameFour => "ingame4",
            Self::TabPeek => "tab",
        }
    }

    /// 解析命令行名称（宽松匹配）。
    pub fn parse(text: &str) -> Option<Self> {
        let normalized = text.trim().to_ascii_lowercase().replace('_', "-");
        match normalized.as_str() {
            "hidden" | "hide" | "off" => Some(Self::Hidden),
            "champ-select" | "champselect" | "champ" | "select" | "bp" => Some(Self::ChampSelect),
            "ingame3" | "in-game-3" | "in-game-three" | "three" | "3" | "ingame" => {
                Some(Self::InGameThree)
            }
            "ingame4" | "in-game-4" | "in-game-four" | "four" | "4" => Some(Self::InGameFour),
            "tab" | "tab-peek" | "peek" => Some(Self::TabPeek),
            _ => None,
        }
    }

    /// 循环顺序（F7）：隐藏 → 选人 → 三卡 → 四卡 → 隐藏。
    fn next_base(self) -> Self {
        match self {
            Self::Hidden => Self::ChampSelect,
            Self::ChampSelect => Self::InGameThree,
            Self::InGameThree => Self::InGameFour,
            Self::InGameFour | Self::TabPeek => Self::Hidden,
        }
    }
}

/// overlay 行为开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayFlags {
    /// 常驻（忽略 auto_visible，局内一直显示）。
    pub pinned: bool,
    /// TAB 功能全局开关（false = TAB 不参与可见性）。
    pub tab_enabled: bool,
    /// 可交互（false = 点透）。
    pub interactive: bool,
    /// 自动显示（进选人/进局自动弹出；false 时需 TAB 或常驻）。
    pub auto_visible: bool,
}

impl Default for OverlayFlags {
    fn default() -> Self {
        Self {
            pinned: false,
            tab_enabled: true,
            interactive: false,
            auto_visible: true,
        }
    }
}

impl OverlayFlags {
    /// JSON（日志/验收）。
    pub fn to_json(self) -> String {
        format!(
            "{{\"pinned\":{},\"tab_enabled\":{},\"interactive\":{},\"auto_visible\":{}}}",
            self.pinned, self.tab_enabled, self.interactive, self.auto_visible
        )
    }
}

/// overlay 状态机。
#[derive(Debug, Clone)]
pub struct OverlayController {
    base: OverlayState,
    last_in_game: OverlayState,
    flags: OverlayFlags,
    tab_held: bool,
}

impl OverlayController {
    /// 以初始 base 状态与开关创建。
    pub fn new(base: OverlayState, flags: OverlayFlags) -> Self {
        let base = if base == OverlayState::TabPeek {
            OverlayState::Hidden
        } else {
            base
        };
        let last_in_game = if base.is_in_game() {
            base
        } else {
            OverlayState::InGameThree
        };
        Self {
            base,
            last_in_game,
            flags,
            tab_held: false,
        }
    }

    /// 当前 base 状态（不含 TAB 临时态）。
    pub fn base(&self) -> OverlayState {
        self.base
    }

    /// 行为开关。
    pub fn flags(&self) -> OverlayFlags {
        self.flags
    }

    /// TAB 是否按住。
    pub fn tab_held(&self) -> bool {
        self.tab_held
    }

    /// 设置 base 状态（TabPeek 会被归一化为最近一次局内布局）。返回是否变化。
    pub fn set_base(&mut self, state: OverlayState) -> bool {
        let state = match state {
            OverlayState::TabPeek => self.last_in_game,
            other => other,
        };
        if state.is_in_game() {
            self.last_in_game = state;
        }
        if self.base == state {
            return false;
        }
        self.base = state;
        true
    }

    /// F7：循环 base 状态。
    pub fn cycle_base(&mut self) -> OverlayState {
        let next = self.base.next_base();
        self.set_base(next);
        self.base
    }

    /// 整体替换开关。返回是否变化。
    pub fn set_flags(&mut self, flags: OverlayFlags) -> bool {
        if self.flags == flags {
            return false;
        }
        self.flags = flags;
        true
    }

    /// 设置可交互/点透。
    pub fn set_interactive(&mut self, interactive: bool) -> bool {
        if self.flags.interactive == interactive {
            return false;
        }
        self.flags.interactive = interactive;
        true
    }

    /// F8：切换可交互/点透。
    pub fn toggle_interactive(&mut self) -> bool {
        self.flags.interactive = !self.flags.interactive;
        self.flags.interactive
    }

    /// F9：切换常驻。
    pub fn toggle_pinned(&mut self) -> bool {
        self.flags.pinned = !self.flags.pinned;
        self.flags.pinned
    }

    /// F10：切换 TAB 全局开关。
    pub fn toggle_tab_enabled(&mut self) -> bool {
        self.flags.tab_enabled = !self.flags.tab_enabled;
        self.flags.tab_enabled
    }

    /// F11：切换自动显示。
    pub fn toggle_auto_visible(&mut self) -> bool {
        self.flags.auto_visible = !self.flags.auto_visible;
        self.flags.auto_visible
    }

    /// 设置 TAB 按住状态。返回是否变化。
    pub fn set_tab_held(&mut self, held: bool) -> bool {
        if self.tab_held == held {
            return false;
        }
        self.tab_held = held;
        true
    }

    /// 计算当前实际应显示的状态。
    pub fn effective(&self) -> OverlayState {
        match self.base {
            OverlayState::Hidden | OverlayState::TabPeek => OverlayState::Hidden,
            OverlayState::ChampSelect => {
                if self.flags.auto_visible || self.flags.pinned {
                    OverlayState::ChampSelect
                } else {
                    OverlayState::Hidden
                }
            }
            OverlayState::InGameThree | OverlayState::InGameFour => {
                if self.flags.tab_enabled && self.tab_held {
                    OverlayState::TabPeek
                } else if self.flags.auto_visible || self.flags.pinned {
                    self.base
                } else {
                    OverlayState::Hidden
                }
            }
        }
    }

    /// 当前是否应显示窗口。
    pub fn visible(&self) -> bool {
        self.effective().is_visible()
    }

    /// 当前应渲染的卡牌数量（TAB 预览沿用最近局内布局）。
    pub fn effective_cards(&self) -> Option<usize> {
        match self.effective() {
            OverlayState::InGameThree => Some(3),
            OverlayState::InGameFour => Some(4),
            OverlayState::TabPeek => self.last_in_game.card_count(),
            _ => None,
        }
    }

    /// 由 LCU 阶段驱动 base 状态（进局/退局自动切换）。
    pub fn apply_phase(&mut self, phase: GameflowPhase) -> bool {
        let next = Self::phase_state(phase.clone());
        // 局内保持当前三/四卡布局，不因阶段抖动重置。
        let next = if next.is_in_game() && self.base.is_in_game() {
            self.base
        } else {
            next
        };
        self.set_base(next)
    }

    /// 由 rp-client 快照驱动（阶段 + 断线清空）。
    pub fn apply_client(&mut self, snapshot: &ClientSnapshot) -> bool {
        if !snapshot.state.is_connected() {
            // 断开/重连：先隐藏，避免残留旧对局面板。
            return self.set_base(OverlayState::Hidden);
        }
        self.apply_phase(snapshot.phase.clone())
    }

    /// LCU 阶段 → overlay base 状态。
    pub fn phase_state(phase: GameflowPhase) -> OverlayState {
        match phase {
            GameflowPhase::ChampSelect => OverlayState::ChampSelect,
            GameflowPhase::GameStart | GameflowPhase::InProgress | GameflowPhase::Reconnect => {
                OverlayState::InGameThree
            }
            _ => OverlayState::Hidden,
        }
    }

    /// TAB 状态摘要（界面提示/日志）。
    pub fn tab_status_zh(&self) -> String {
        if !self.flags.tab_enabled {
            return "TAB 已全局关闭".to_string();
        }
        if self.tab_held {
            "TAB 按住中".to_string()
        } else {
            "TAB 待按".to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn controller(base: OverlayState, flags: OverlayFlags) -> OverlayController {
        OverlayController::new(base, flags)
    }

    #[test]
    fn default_flags_show_in_game() {
        let controller = controller(OverlayState::InGameThree, OverlayFlags::default());
        assert_eq!(controller.effective(), OverlayState::InGameThree);
        assert!(controller.visible());
    }

    #[test]
    fn hidden_base_never_shows() {
        let mut controller = controller(OverlayState::Hidden, OverlayFlags::default());
        controller.set_tab_held(true);
        assert_eq!(controller.effective(), OverlayState::Hidden);
        assert!(!controller.visible());
    }

    #[test]
    fn auto_visible_off_hides_until_tab() {
        let flags = OverlayFlags {
            auto_visible: false,
            ..OverlayFlags::default()
        };
        let mut controller = controller(OverlayState::InGameThree, flags);
        assert_eq!(controller.effective(), OverlayState::Hidden);
        controller.set_tab_held(true);
        assert_eq!(controller.effective(), OverlayState::TabPeek);
        controller.set_tab_held(false);
        assert_eq!(controller.effective(), OverlayState::Hidden);
    }

    #[test]
    fn tab_global_switch_disables_peek() {
        let flags = OverlayFlags {
            auto_visible: false,
            tab_enabled: false,
            ..OverlayFlags::default()
        };
        let mut controller = controller(OverlayState::InGameThree, flags);
        controller.set_tab_held(true);
        assert_eq!(controller.effective(), OverlayState::Hidden);
    }

    #[test]
    fn pinned_keeps_in_game_visible() {
        let flags = OverlayFlags {
            auto_visible: false,
            pinned: true,
            ..OverlayFlags::default()
        };
        let mut controller = controller(OverlayState::InGameFour, flags);
        assert_eq!(controller.effective(), OverlayState::InGameFour);
        controller.set_tab_held(true);
        assert_eq!(controller.effective(), OverlayState::TabPeek);
        controller.set_tab_held(false);
        assert_eq!(controller.effective(), OverlayState::InGameFour);
    }

    #[test]
    fn champ_select_not_affected_by_tab() {
        let mut controller = controller(OverlayState::ChampSelect, OverlayFlags::default());
        controller.set_tab_held(true);
        assert_eq!(controller.effective(), OverlayState::ChampSelect);
    }

    #[test]
    fn cycle_order_is_stable() {
        let mut controller = controller(OverlayState::Hidden, OverlayFlags::default());
        assert_eq!(controller.cycle_base(), OverlayState::ChampSelect);
        assert_eq!(controller.cycle_base(), OverlayState::InGameThree);
        assert_eq!(controller.cycle_base(), OverlayState::InGameFour);
        assert_eq!(controller.cycle_base(), OverlayState::Hidden);
    }

    #[test]
    fn tab_peek_keeps_last_in_game_layout() {
        let mut controller = controller(OverlayState::InGameFour, OverlayFlags::default());
        controller.set_tab_held(true);
        assert_eq!(controller.effective(), OverlayState::TabPeek);
        assert_eq!(controller.effective_cards(), Some(4));
    }

    #[test]
    fn set_base_normalizes_tab_peek() {
        let mut controller = controller(OverlayState::InGameThree, OverlayFlags::default());
        controller.set_base(OverlayState::TabPeek);
        assert_eq!(controller.base(), OverlayState::InGameThree);
    }

    #[test]
    fn phase_drives_state() {
        let mut controller = controller(OverlayState::Hidden, OverlayFlags::default());
        assert!(controller.apply_phase(GameflowPhase::ChampSelect));
        assert_eq!(controller.base(), OverlayState::ChampSelect);
        assert!(controller.apply_phase(GameflowPhase::InProgress));
        assert_eq!(controller.base(), OverlayState::InGameThree);
        // 四卡布局在局内阶段抖动时保持不变。
        controller.set_base(OverlayState::InGameFour);
        controller.apply_phase(GameflowPhase::Reconnect);
        assert_eq!(controller.base(), OverlayState::InGameFour);
        assert!(controller.apply_phase(GameflowPhase::EndOfGame));
        assert_eq!(controller.base(), OverlayState::Hidden);
    }

    #[test]
    fn disconnect_hides_overlay() {
        let mut controller = controller(OverlayState::InGameThree, OverlayFlags::default());
        let snapshot = ClientSnapshot {
            state: rp_core::client::ConnectionState::Disconnected,
            phase: GameflowPhase::InProgress,
            ..ClientSnapshot::default()
        };
        assert!(controller.apply_client(&snapshot));
        assert_eq!(controller.base(), OverlayState::Hidden);
    }

    #[test]
    fn parse_cli_names() {
        assert_eq!(
            OverlayState::parse("ingame3"),
            Some(OverlayState::InGameThree)
        );
        assert_eq!(
            OverlayState::parse("in-game-4"),
            Some(OverlayState::InGameFour)
        );
        assert_eq!(
            OverlayState::parse("champ-select"),
            Some(OverlayState::ChampSelect)
        );
        assert_eq!(OverlayState::parse("TAB"), Some(OverlayState::TabPeek));
        assert_eq!(OverlayState::parse("nonsense"), None);
    }
}
