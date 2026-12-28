//! 游戏阶段（来自 /lol-gameflow/v1/gameflow-phase）。

use serde::{Deserialize, Serialize};

/// LCU 返回的阶段字符串。未知值保留原始字符串，便于对拍与排错。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GameflowPhase {
    #[default]
    None,
    Lobby,
    Matchmaking,
    ReadyCheck,
    ChampSelect,
    GameStart,
    InProgress,
    Reconnect,
    WaitingForStats,
    PreEndOfGame,
    EndOfGame,
    TerminatedInError,
    Unknown(String),
}

impl GameflowPhase {
    pub fn from_lcu(raw: &str) -> Self {
        match raw {
            "None" => Self::None,
            "Lobby" => Self::Lobby,
            "Matchmaking" => Self::Matchmaking,
            "ReadyCheck" => Self::ReadyCheck,
            "ChampSelect" => Self::ChampSelect,
            "GameStart" => Self::GameStart,
            "InProgress" => Self::InProgress,
            "Reconnect" => Self::Reconnect,
            "WaitingForStats" => Self::WaitingForStats,
            "PreEndOfGame" => Self::PreEndOfGame,
            "EndOfGame" => Self::EndOfGame,
            "TerminatedInError" => Self::TerminatedInError,
            other => Self::Unknown(other.to_string()),
        }
    }

    pub fn as_lcu(&self) -> &str {
        match self {
            Self::None => "None",
            Self::Lobby => "Lobby",
            Self::Matchmaking => "Matchmaking",
            Self::ReadyCheck => "ReadyCheck",
            Self::ChampSelect => "ChampSelect",
            Self::GameStart => "GameStart",
            Self::InProgress => "InProgress",
            Self::Reconnect => "Reconnect",
            Self::WaitingForStats => "WaitingForStats",
            Self::PreEndOfGame => "PreEndOfGame",
            Self::EndOfGame => "EndOfGame",
            Self::TerminatedInError => "TerminatedInError",
            Self::Unknown(raw) => raw,
        }
    }

    pub fn label_zh(&self) -> &str {
        match self {
            Self::None => "空闲",
            Self::Lobby => "房间中",
            Self::Matchmaking => "匹配中",
            Self::ReadyCheck => "确认对局",
            Self::ChampSelect => "选人中",
            Self::GameStart => "游戏启动",
            Self::InProgress => "对局中",
            Self::Reconnect => "重连对局",
            Self::WaitingForStats => "结算中",
            Self::PreEndOfGame => "对局结束",
            Self::EndOfGame => "结算完成",
            Self::TerminatedInError => "异常终止",
            Self::Unknown(raw) => raw,
        }
    }
}

impl std::fmt::Display for GameflowPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_lcu())
    }
}
