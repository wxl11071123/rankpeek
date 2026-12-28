//! 选人阶段快照（来自 /lol-champ-select/v1/session，工位1 产出，界面/贴片消费）。
//!
//! 只放跨模块契约；LCU 原始 camelCase 字段由 rp-client 解析层转换成这里的 snake_case。

use serde::{Deserialize, Serialize};

/// 选人会话快照。进入选人阶段时由连接层填充，离开选人（或断线）时清空。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChampSelectSnapshot {
    /// 本地玩家在会话中的 cell id。
    pub local_player_cell_id: i32,
    #[serde(default)]
    pub bench: Vec<u16>,
    pub my_team: Vec<ChampSelectPlayer>,
    pub their_team: Vec<ChampSelectPlayer>,
    pub bans: ChampSelectBans,
    /// LCU 的 actions 是二维数组，解析层拍平。
    pub actions: Vec<ChampSelectAction>,
    /// BAN_PICK / FINALIZATION / PLANNING / GAME_STARTING
    pub timer_phase: String,
    pub adjusted_time_left_ms: i64,
    /// 任一我方 pick action 正在进行。
    pub is_pick_in_progress: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChampSelectPlayer {
    pub cell_id: i32,
    pub champion_id: i32,
    pub champion_pick_intent: i32,
    pub assigned_position: String,
    pub team: i32,
    pub summoner_id: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChampSelectAction {
    pub id: i32,
    pub actor_cell_id: i32,
    pub champion_id: i32,
    /// pick / ban
    pub action_type: String,
    pub completed: bool,
    pub is_in_progress: bool,
    pub is_ally_action: bool,
    pub pick_turn: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChampSelectBans {
    pub my_team: Vec<i64>,
    pub their_team: Vec<i64>,
    pub num_bans: i32,
}
