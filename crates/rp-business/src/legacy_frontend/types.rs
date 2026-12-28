//! 旧前端 `types/api.ts` 中 RP 指数/趋势所需的数据类型子集（serde 宽松解析）。
//!
//! 只声明算法实际读取的字段；旧 JS 用 `toFiniteNumber` 只认 number，所以这里数值字段
//! 保持 `Option<f64>/Option<i64>`，由算法层统一做 `finite_or_none` 处理。
//! 未声明字段通过 `#[serde(flatten)]` 或忽略，不影响解析。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// 对局详情（`GameDetail`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameDetail {
    /// 对局 id。
    pub game_id: i64,
    /// 队列 id（RP 指数只认 420/440）。
    pub queue_id: i64,
    /// 对局时长（秒）。
    pub game_duration: i64,
    /// 对局创建时间（Unix 毫秒）。
    pub game_creation: i64,
    /// 参与者。
    pub participants: Vec<GameParticipant>,
}

/// 对局参与者（`GameParticipant`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameParticipant {
    /// participantId（1..10）。
    pub participant_id: u64,
    /// teamId（100 蓝 / 200 红）。
    pub team_id: u64,
    /// 英雄 id。
    pub champion_id: Option<i64>,
    /// 队伍位置（TOP/JUNGLE/MIDDLE/BOTTOM/UTILITY）。
    pub team_position: Option<String>,
    /// 个人位置。
    pub individual_position: Option<String>,
    /// 旧字段：选人位置。
    pub selected_position: Option<String>,
    /// 统计。
    pub stats: GameStats,
    /// 时间线位置信息。
    pub timeline: ParticipantTimeline,
}

/// 参与者统计（只声明算法读取的字段，其余忽略）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GameStats {
    /// 是否获胜。
    pub win: Option<bool>,
    /// 击杀。
    pub kills: Option<f64>,
    /// 死亡。
    pub deaths: Option<f64>,
    /// 助攻。
    pub assists: Option<f64>,
    /// 总补刀。
    pub total_minions_killed: Option<f64>,
    /// 野怪击杀。
    pub neutral_minions_killed: Option<f64>,
    /// 金币。
    pub gold_earned: Option<f64>,
    /// 对英雄伤害。
    pub total_damage_dealt_to_champions: Option<f64>,
    /// 承受伤害。
    pub total_damage_taken: Option<f64>,
    /// 视野分。
    pub vision_score: Option<f64>,
}

impl GameStats {
    /// 读取任意统计字段（与旧 JS `readParticipantStat` 同口径：缺失/非有限值 → 0，
    /// 且结果不小于 0）。
    pub fn stat(&self, key: &str) -> f64 {
        let value = match key {
            "win" => None,
            "kills" => self.kills,
            "deaths" => self.deaths,
            "assists" => self.assists,
            "totalMinionsKilled" => self.total_minions_killed,
            "neutralMinionsKilled" => self.neutral_minions_killed,
            "goldEarned" => self.gold_earned,
            "totalDamageDealtToChampions" => self.total_damage_dealt_to_champions,
            "totalDamageTaken" => self.total_damage_taken,
            "visionScore" => self.vision_score,
            _ => None,
        };
        value
            .filter(|value| value.is_finite())
            .map(|value| value.max(0.0))
            .unwrap_or(0.0)
    }
}

/// 参与者时间线位置（`GameParticipant.timeline`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ParticipantTimeline {
    /// 位置（TOP/JUNGLE/MIDDLE/BOTTOM…）。
    pub lane: Option<String>,
    /// 角色（SOLO/DUO_CARRY/DUO_SUPPORT…）。
    pub role: Option<String>,
    /// 队伍位置。
    pub team_position: Option<String>,
    /// 原始位置。
    pub raw_lane: Option<String>,
    /// 原始角色。
    pub raw_role: Option<String>,
}

/// 对局时间线（`MatchTimeline`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MatchTimeline {
    /// 根事件（优先于帧事件）。
    pub events: Vec<TimelineEvent>,
    /// 帧。
    pub frames: Vec<TimelineFrame>,
}

/// 时间线帧（`TimelineFrame`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimelineFrame {
    /// 时间戳（毫秒）。
    pub timestamp: Option<f64>,
    /// 参与者帧（key 为 participantId 字符串）。
    pub participant_frames: BTreeMap<String, ParticipantFrame>,
    /// 帧内事件。
    pub events: Vec<TimelineEvent>,
}

/// 参与者帧（`ParticipantFrame`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ParticipantFrame {
    /// participantId。
    pub participant_id: Option<u64>,
    /// 当前金币。
    pub current_gold: Option<f64>,
    /// 总金币。
    pub total_gold: Option<f64>,
    /// 等级。
    pub level: Option<f64>,
    /// 经验。
    pub xp: Option<f64>,
    /// 补刀。
    pub minions_killed: Option<f64>,
    /// 野怪击杀。
    pub jungle_minions_killed: Option<f64>,
}

/// 时间线事件（`TimelineEvent`）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimelineEvent {
    /// 事件类型（CHAMPION_KILL/ELITE_MONSTER_KILL/WARD_PLACED…）。
    #[serde(alias = "type")]
    pub event_type: Option<String>,
    /// 时间戳（毫秒）。
    pub timestamp: Option<f64>,
    /// 参与者 id（守卫放置者）。
    pub participant_id: Option<u64>,
    /// 击杀者 id。
    pub killer_id: Option<u64>,
    /// 受害者 id。
    pub victim_id: Option<u64>,
    /// 助攻者 id。
    pub assisting_participant_ids: Vec<u64>,
    /// 野怪类型。
    pub monster_type: Option<String>,
    /// 队伍 id。
    pub team_id: Option<u64>,
    /// 原始事件 JSON（旧 JS 从中读 monsterSubType/creatorId 兜底）。
    pub raw_event_json: Option<String>,
}
