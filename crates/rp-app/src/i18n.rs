//! 界面文案与本地化（简体中文 / English）。
//!
//! 所有可见文案集中在这里，页面代码通过 [`tr`]、[`connection_label`] 等取词；
//! 切换语言只影响界面显示，不影响数据、日志与数据源。
//!
//! 说明：`rp-core` 里的 `ConnectionState::label_zh` 是共享类型的权威中文映射，
//! 这里只补充英文，避免在界面层维护第二份中文状态表。

use rp_core::client::ConnectionState;
use rp_core::game::GameflowPhase;

use crate::data::{DemoScenario, SourceKind};

/// 界面语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    /// 简体中文。
    #[default]
    Zh,
    /// English。
    En,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::Zh, Lang::En];

    /// 在两种语言之间切换。
    pub fn toggle(self) -> Self {
        match self {
            Self::Zh => Self::En,
            Self::En => Self::Zh,
        }
    }

    /// 语言按钮上的标签（始终显示当前语言本身）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Zh => "中文",
            Self::En => "English",
        }
    }

    /// 语言按钮悬停提示：点了会切到另一种语言。
    pub fn switch_hint(self) -> &'static str {
        match self {
            Self::Zh => "切换到 English",
            Self::En => "Switch to 中文",
        }
    }

    /// BCP-47 语言代码，用于状态栏与诊断信息。
    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "zh-CN",
            Self::En => "en-US",
        }
    }

    /// 从持久化配置解析语言。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "zh" | "zh-cn" | "cn" | "chinese" => Some(Self::Zh),
            "en" | "en-us" | "english" => Some(Self::En),
            _ => None,
        }
    }
}

/// 取当前语言的静态文案。
pub fn tr(lang: Lang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Lang::Zh => zh,
        Lang::En => en,
    }
}

/// 连接状态文案。中文复用 `rp_core` 的权威映射。
pub fn connection_label(lang: Lang, state: ConnectionState) -> &'static str {
    match lang {
        Lang::Zh => state.label_zh(),
        Lang::En => match state {
            ConnectionState::Disconnected => "Disconnected",
            ConnectionState::Connecting => "Connecting",
            ConnectionState::Connected => "Connected",
            ConnectionState::Reconnecting => "Reconnecting",
        },
    }
}

/// 游戏阶段文案。英文使用 LCU 阶段的可读名称，未知阶段保留原始字符串。
pub fn phase_label(lang: Lang, phase: &GameflowPhase) -> String {
    match lang {
        Lang::Zh => phase.label_zh().to_owned(),
        Lang::En => match phase {
            GameflowPhase::None => "Idle",
            GameflowPhase::Lobby => "Lobby",
            GameflowPhase::Matchmaking => "Matchmaking",
            GameflowPhase::ReadyCheck => "Ready check",
            GameflowPhase::ChampSelect => "Champion select",
            GameflowPhase::GameStart => "Game starting",
            GameflowPhase::InProgress => "In game",
            GameflowPhase::Reconnect => "Reconnect",
            GameflowPhase::WaitingForStats => "Waiting for stats",
            GameflowPhase::PreEndOfGame => "Game ending",
            GameflowPhase::EndOfGame => "Game ended",
            GameflowPhase::TerminatedInError => "Terminated in error",
            GameflowPhase::Unknown(raw) => raw.as_str(),
        }
        .to_owned(),
    }
}

/// “最近更新”的相对时间文案。
pub fn relative_time(lang: Lang, elapsed_ms: u64) -> String {
    let secs = elapsed_ms / 1000;
    match lang {
        Lang::Zh => {
            if secs < 1 {
                "刚刚".to_owned()
            } else if secs < 60 {
                format!("{secs} 秒前")
            } else if secs < 3600 {
                format!("{} 分钟前", secs / 60)
            } else if secs < 86_400 {
                format!("{} 小时前", secs / 3600)
            } else {
                format!("{} 天前", secs / 86_400)
            }
        }
        Lang::En => {
            if secs < 1 {
                "just now".to_owned()
            } else if secs < 60 {
                format!("{secs}s ago")
            } else if secs < 3600 {
                format!("{}m ago", secs / 60)
            } else if secs < 86_400 {
                format!("{}h ago", secs / 3600)
            } else {
                format!("{}d ago", secs / 86_400)
            }
        }
    }
}

/// 数据源名称。
pub fn source_label(lang: Lang, kind: SourceKind) -> &'static str {
    match (lang, kind) {
        (Lang::Zh, SourceKind::Mock) => "演示（Mock）",
        (Lang::Zh, SourceKind::Lcu) => "LCU 客户端",
        (Lang::En, SourceKind::Mock) => "Demo (mock)",
        (Lang::En, SourceKind::Lcu) => "LCU client",
    }
}

/// 数据源说明。
pub fn source_note(lang: Lang, kind: SourceKind) -> &'static str {
    match (lang, kind) {
        (Lang::Zh, SourceKind::Mock) => {
            "Mock 数据源用于界面验收与演示，五种连接状态可手动切换；不访问真实客户端。"
        }
        (Lang::En, SourceKind::Mock) => {
            "The mock source is for UI acceptance and demos; five states are switchable and no real client is accessed."
        }
        (Lang::Zh, SourceKind::Lcu) => {
            "LCU 数据源复用工位1 的 rp-client（真实只读连接）。rp-client 尚未合入时显示未连接。"
        }
        (Lang::En, SourceKind::Lcu) => {
            "The LCU source consumes workstation 1's rp-client (read-only). It shows disconnected until rp-client lands."
        }
    }
}

/// Mock 演示状态名称。
pub fn scenario_label(lang: Lang, scenario: DemoScenario) -> &'static str {
    match (lang, scenario) {
        (Lang::Zh, DemoScenario::ClientClosed) => "客户端未开",
        (Lang::Zh, DemoScenario::Connecting) => "连接中",
        (Lang::Zh, DemoScenario::Connected) => "已连接",
        (Lang::Zh, DemoScenario::Reconnecting) => "重连中",
        (Lang::Zh, DemoScenario::DisconnectedAfterConnected) => "断线",
        (Lang::En, DemoScenario::ClientClosed) => "Client closed",
        (Lang::En, DemoScenario::Connecting) => "Connecting",
        (Lang::En, DemoScenario::Connected) => "Connected",
        (Lang::En, DemoScenario::Reconnecting) => "Reconnecting",
        (Lang::En, DemoScenario::DisconnectedAfterConnected) => "Disconnected",
    }
}

/// Mock 演示状态说明（也用于首页降级提示）。
pub fn scenario_hint(lang: Lang, scenario: DemoScenario) -> &'static str {
    match (lang, scenario) {
        (Lang::Zh, DemoScenario::ClientClosed) => "未检测到客户端；界面保持可用，可重试连接。",
        (Lang::Zh, DemoScenario::Connecting) => "正在建立连接，首次连接可能需要几秒。",
        (Lang::Zh, DemoScenario::Connected) => "账号与阶段实时更新。",
        (Lang::Zh, DemoScenario::Reconnecting) => "连接中断后自动重连，旧账号与阶段已清理。",
        (Lang::Zh, DemoScenario::DisconnectedAfterConnected) => {
            "已连接过的会话断开，需确认客户端仍在运行。"
        }
        (Lang::En, DemoScenario::ClientClosed) => {
            "No client detected; the app stays usable and can retry."
        }
        (Lang::En, DemoScenario::Connecting) => {
            "Establishing the connection; the first attempt may take a few seconds."
        }
        (Lang::En, DemoScenario::Connected) => "Account and phase update in real time.",
        (Lang::En, DemoScenario::Reconnecting) => {
            "Reconnecting after a drop; stale account and phase were cleared."
        }
        (Lang::En, DemoScenario::DisconnectedAfterConnected) => {
            "A previously connected session dropped; check that the client is still running."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_time_bilingual() {
        assert_eq!(relative_time(Lang::Zh, 0), "刚刚");
        assert_eq!(relative_time(Lang::Zh, 1_500), "1 秒前");
        assert_eq!(relative_time(Lang::Zh, 90_000), "1 分钟前");
        assert_eq!(relative_time(Lang::Zh, 7_200_000), "2 小时前");
        assert_eq!(relative_time(Lang::En, 0), "just now");
        assert_eq!(relative_time(Lang::En, 1_500), "1s ago");
        assert_eq!(relative_time(Lang::En, 90_000), "1m ago");
    }

    #[test]
    fn connection_and_phase_labels() {
        assert_eq!(
            connection_label(Lang::Zh, ConnectionState::Connected),
            "已连接"
        );
        assert_eq!(
            connection_label(Lang::En, ConnectionState::Reconnecting),
            "Reconnecting"
        );
        assert_eq!(phase_label(Lang::En, &GameflowPhase::InProgress), "In game");
        assert_eq!(phase_label(Lang::Zh, &GameflowPhase::ChampSelect), "选人中");
        assert_eq!(
            phase_label(Lang::En, &GameflowPhase::Unknown("Custom".to_owned())),
            "Custom"
        );
    }

    #[test]
    fn lang_parse_and_toggle() {
        assert_eq!(Lang::parse("EN"), Some(Lang::En));
        assert_eq!(Lang::parse("zh-CN"), Some(Lang::Zh));
        assert_eq!(Lang::parse("klingon"), None);
        assert_eq!(Lang::Zh.toggle(), Lang::En);
        assert_eq!(Lang::En.code(), "en-US");
    }
}
