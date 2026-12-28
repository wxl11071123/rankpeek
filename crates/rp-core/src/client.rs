//! 客户端连接状态与账号快照（工位1 产出，界面只读）。

use serde::{Deserialize, Serialize};

use crate::champ_select::ChampSelectSnapshot;
use crate::game::GameflowPhase;

/// 连接状态机。重连时必须先回到 Disconnected/Connecting 并清理旧账号与阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Reconnecting,
}

impl ConnectionState {
    pub fn is_connected(self) -> bool {
        matches!(self, Self::Connected)
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Disconnected => "未连接",
            Self::Connecting => "连接中",
            Self::Connected => "已连接",
            Self::Reconnecting => "重连中",
        }
    }
}

/// 当前登录账号（来自 /lol-summoner/v1/current-summoner）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummonerInfo {
    pub display_name: String,
    pub level: u32,
    pub puuid: String,
    pub summoner_id: u64,
    /// 昵称（gameName；旧版标题栏/首页显示 gameName 或 displayName）。
    #[serde(default)]
    pub game_name: String,
    /// 昵称 tagLine。
    #[serde(default)]
    pub tag_line: String,
    /// 头像 id（/lol-game-data/assets/v1/profile-icons/{id}.jpg）。
    #[serde(default)]
    pub profile_icon_id: u32,
}

/// 段位信息（来自 /lol-ranked/v1/current-ranked-stats 与 /lol-league-session 相关接口）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RankedInfo {
    /// RANKED_SOLO_5x5 / RANKED_FLEX_SR 等。
    pub queue: String,
    /// IRON..CHALLENGER，未定级为空串。
    pub tier: String,
    /// IV/III/II/I，大师及以上为空串。
    pub division: String,
    pub league_points: i32,
    pub wins: u32,
    pub losses: u32,
}

/// 连接层对外唯一快照：界面读它，不再向 LCU 直接查询。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientSnapshot {
    pub state: ConnectionState,
    pub summoner: Option<SummonerInfo>,
    pub phase: GameflowPhase,
    pub last_error: Option<String>,
    pub updated_at_unix_ms: u64,
    /// 本轮重连已尝试次数（用于界面提示与测试）。
    pub connection_attempts: u32,
    /// 当前 LCU 进程 PID（诊断用，可空）。
    pub lcu_pid: Option<u32>,
    /// LCU 端口（诊断用；认证 token 绝不进入快照）。
    pub port: Option<u16>,
    /// 快照发布序号：每次发布自增，界面可据此跳过重复刷新。
    pub revision: u64,
    /// 当前队列 id（来自 gameflow session；海斗匹配 2400，国服自定义 3270）。
    pub queue_id: Option<i32>,
    #[serde(default)]
    pub game_mode: Option<String>,
    #[serde(default)]
    pub live_champion_id: Option<u16>,
    /// 选人阶段快照；非选人阶段为 None。
    pub champ_select: Option<ChampSelectSnapshot>,
    /// 段位列表（单双/灵活等）；未取到为空。
    #[serde(default)]
    pub ranked: Vec<RankedInfo>,
}

impl ClientSnapshot {
    /// A custom game may have a zero queue ID. Chinese custom lobbies sometimes
    /// omit gameMode during champion select and report only queue 3270.
    pub fn is_haidou(&self) -> bool {
        match self
            .game_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(mode) => mode.eq_ignore_ascii_case("KIWI"),
            None => matches!(self.queue_id, Some(2400 | 3270)),
        }
    }

    /// 断线时清空账号与阶段，避免界面残留旧状态（任务书要求的重连验收点）。
    pub fn clear_for_reconnect(&mut self) {
        self.summoner = None;
        self.phase = GameflowPhase::None;
        self.queue_id = None;
        self.game_mode = None;
        self.live_champion_id = None;
        self.champ_select = None;
        self.ranked.clear();
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    #[test]
    fn haidou_identity_follows_the_match() {
        for (queue, mode, expected) in [
            (Some(3270), None, true),
            (Some(3270), Some(""), true),
            (Some(2400), None, true),
            (Some(0), Some(" kiwi "), true),
            (None, Some("KIWI"), true),
            (Some(2400), Some("ARAM"), false),
            (Some(420), None, false),
            (Some(0), None, false),
            (None, None, false),
        ] {
            let mut s = ClientSnapshot {
                queue_id: queue,
                game_mode: mode.map(str::to_owned),
                ..Default::default()
            };
            assert_eq!(s.is_haidou(), expected);
            s.clear_for_reconnect();
            assert!(!s.is_haidou());
        }
    }
}
