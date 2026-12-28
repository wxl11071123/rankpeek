//! RP 指数（旧 `renderer/services/matchRpIndex.ts` 的逐行移植，打包 chunk
//! `matchRpIndex-B9tsDtam.js` 为对拍基准）。
//!
//! 输入：`MatchTimeline`（逐分钟帧 + 事件）与 `GameDetail`（10 名参与者）；
//! 输出：每名玩家的逐分钟 0~10 分序列、终局分、趋势标签，以及模型不可用原因。
//!
//! 移植原则：**运算顺序、比较符号、舍入方式与旧 JS 完全一致**，用 Node 跑旧打包 chunk
//! 生成的 golden 逐值对拍（容差 1e-9）。旧 JS 用 `toFiniteNumber` 只认 number，
//! 因此所有字段先转 `Option<f64>` 再参与计算。
//!
//! 关键口径（与旧版一致，不要"优化"）：
//! - 只有排位队列 420/440 计算 RP 指数；
//! - 开局（minute=0）固定 5 分；缺帧的分钟也记 5 分；
//! - 标题标签只给 `trendLabelParticipantId` 指定的人；
//! - 低有效参与惩罚在末尾整体按进度 ramp 扣分。

use std::collections::BTreeMap;

use serde::Serialize;

use super::lane::{normalize_position, resolve_participant_lane, ParticipantLane};
use super::types::{
    GameDetail, GameParticipant, MatchTimeline, ParticipantFrame, TimelineEvent, TimelineFrame,
};

/// 旧版 14 个趋势标签（顺序与文案是 UI 契约）。
pub const RP_TREND_LABELS: [&str; 14] = [
    "一路压着打到结束",
    "队伍节奏发动机",
    "关键阶段站出来接管",
    "为团队节奏做了牺牲",
    "后程发力越打越猛",
    "逆风里一直在撑",
    "稳稳当当不掉线",
    "过山车式发挥",
    "前面打得好，后面没续上",
    "整局被压得很难展开",
    "这局个人表现很顶",
    "人打得不差，局没站到这边",
    "启动慢，但后面找回来了",
    "被打下去还能再抬回来",
];

const BLUE_TEAM_ID: u64 = 100;
const RED_TEAM_ID: u64 = 200;
const RANKED_QUEUE_IDS: [i64; 2] = [420, 440];
const MIN_RP_GAME_MINUTES: u32 = 10;
const RECENT_EVENT_WINDOW_MS: f64 = 60_000.0;
const OBJECTIVE_PRE_WINDOW_MS: f64 = 60_000.0;
const OBJECTIVE_POST_WINDOW_MS: f64 = 45_000.0;
const VOIDGRUB_GROUP_WINDOW_MS: f64 = 90_000.0;
const GROWTH_COMPONENT_WEIGHT: f64 = 1.45;
const COMBAT_COMPONENT_WEIGHT: f64 = 2.65;
const RESOURCE_COMPONENT_WEIGHT: f64 = 1.05;
const VISION_COMPONENT_WEIGHT: f64 = 0.65;
const RESPONSIBILITY_COMPONENT_WEIGHT: f64 = 1.35;
const GROWTH_MATCHUP_SHARE: f64 = 0.2;
const GROWTH_TEAM_SHARE: f64 = 0.55;
const GROWTH_PACE_SHARE: f64 = 0.25;
const TEAM_SHARE_DEADZONE: f64 = 0.03;
const TEAM_GOLD_SHARE_TOLERANCE: f64 = 0.08;
const TEAM_CS_SHARE_TOLERANCE: f64 = 0.1;
const LOW_EFFECTIVE_PARTICIPATION_MAX_PENALTY: f64 = 1.8;
const TREND_PHASE_NOISE: f64 = 0.45;
const TREND_DIRECTION_DELTA: f64 = 0.9;
const TREND_REVERSAL_DELTA: f64 = 1.0;
const TREND_REVERSAL_PHASE_RANGE: f64 = 1.5;

/// 旧版 `LANE_GROWTH_BASELINES`。
#[derive(Debug, Clone, Copy)]
struct GrowthBaseline {
    gold_per_minute: f64,
    cs_per_minute: f64,
    level_per_minute: f64,
}

/// 旧版 `LANE_TEAM_EXPECTATIONS`。
#[derive(Debug, Clone, Copy)]
struct LaneTeamExpectation {
    gold_share: f64,
    cs_share: f64,
    death_share: f64,
    kp: f64,
}

fn growth_baseline(lane: ParticipantLane) -> GrowthBaseline {
    match lane {
        ParticipantLane::Top => GrowthBaseline {
            gold_per_minute: 385.0,
            cs_per_minute: 6.8,
            level_per_minute: 0.47,
        },
        ParticipantLane::Jungle => GrowthBaseline {
            gold_per_minute: 365.0,
            cs_per_minute: 5.6,
            level_per_minute: 0.46,
        },
        ParticipantLane::Middle => GrowthBaseline {
            gold_per_minute: 395.0,
            cs_per_minute: 7.0,
            level_per_minute: 0.49,
        },
        ParticipantLane::Bottom => GrowthBaseline {
            gold_per_minute: 395.0,
            cs_per_minute: 7.2,
            level_per_minute: 0.46,
        },
        ParticipantLane::Support => GrowthBaseline {
            gold_per_minute: 270.0,
            cs_per_minute: 1.1,
            level_per_minute: 0.4,
        },
    }
}

fn lane_expectation(lane: ParticipantLane) -> LaneTeamExpectation {
    match lane {
        ParticipantLane::Top => LaneTeamExpectation {
            gold_share: 0.21,
            cs_share: 0.24,
            death_share: 0.2,
            kp: 0.42,
        },
        ParticipantLane::Jungle => LaneTeamExpectation {
            gold_share: 0.19,
            cs_share: 0.17,
            death_share: 0.21,
            kp: 0.58,
        },
        ParticipantLane::Middle => LaneTeamExpectation {
            gold_share: 0.22,
            cs_share: 0.25,
            death_share: 0.18,
            kp: 0.5,
        },
        ParticipantLane::Bottom => LaneTeamExpectation {
            gold_share: 0.24,
            cs_share: 0.28,
            death_share: 0.18,
            kp: 0.48,
        },
        ParticipantLane::Support => LaneTeamExpectation {
            gold_share: 0.14,
            cs_share: 0.06,
            death_share: 0.23,
            kp: 0.6,
        },
    }
}

/// 模型不可用原因（与旧 JS 字符串一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RpIndexUnavailableReason {
    /// 非排位队列。
    NotRanked,
    /// 缺对局详情。
    MissingDetail,
    /// 缺时间线。
    MissingTimeline,
    /// 对局短于 10 分钟。
    ShortGame,
    /// 分路配对不完整（不是 5 对 5）。
    IncompleteMatchups,
}

impl RpIndexUnavailableReason {
    /// 旧 JS 字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotRanked => "not_ranked",
            Self::MissingDetail => "missing_detail",
            Self::MissingTimeline => "missing_timeline",
            Self::ShortGame => "short_game",
            Self::IncompleteMatchups => "incomplete_matchups",
        }
    }
}

/// 逐分钟得分点。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpIndexPoint {
    /// 第几分钟（0 起）。
    pub minute: u32,
    /// 时间戳（毫秒）。
    pub timestamp: f64,
    /// 分数（0~10，1 位小数）。
    pub score: f64,
}

/// 单个玩家的 RP 指数。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RpPlayerIndex {
    /// participantId。
    pub participant_id: u64,
    /// teamId。
    pub team_id: u64,
    /// 分路。
    pub lane: ParticipantLane,
    /// 英雄 id。
    pub champion_id: Option<i64>,
    /// 胜负。
    pub win: Option<bool>,
    /// 终局分。
    pub final_score: f64,
    /// 趋势标签（只给指定玩家）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trend_label: Option<String>,
    /// 逐分钟分数。
    pub points: Vec<RpIndexPoint>,
}

/// RP 指数模型结果。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MatchRpIndexModel {
    /// 可计算。
    Ready {
        /// 最大完整分钟。
        #[serde(rename = "maxMinute")]
        max_minute: u32,
        /// 10 名玩家（胜方优先、按分路、participantId 排序）。
        players: Vec<RpPlayerIndex>,
    },
    /// 不可用（附原因；空玩家列表与旧响应一致）。
    Unavailable {
        /// 原因。
        reason: RpIndexUnavailableReason,
        /// 固定为空。
        players: Vec<RpPlayerIndex>,
    },
}

/// 计算选项。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MatchRpIndexOptions {
    /// 需要生成趋势标签的 participantId（旧版为当前账号）。
    pub trend_label_participant_id: Option<u64>,
}

/// 旧 `createMatchRpIndexModel`。
pub fn create_match_rp_index_model(
    timeline: Option<&MatchTimeline>,
    game_detail: Option<&GameDetail>,
    options: MatchRpIndexOptions,
) -> MatchRpIndexModel {
    let Some(game_detail) = game_detail else {
        return unavailable(RpIndexUnavailableReason::MissingDetail);
    };
    if game_detail.participants.is_empty() {
        return unavailable(RpIndexUnavailableReason::MissingDetail);
    }
    if !RANKED_QUEUE_IDS.contains(&game_detail.queue_id) {
        return unavailable(RpIndexUnavailableReason::NotRanked);
    }

    let frames = sorted_frames(timeline);
    if frames.is_empty() {
        return unavailable(RpIndexUnavailableReason::MissingTimeline);
    }

    let max_minute = get_max_complete_minute(timeline, game_detail);
    if max_minute < MIN_RP_GAME_MINUTES {
        return unavailable(RpIndexUnavailableReason::ShortGame);
    }

    let lane_pairs = create_lane_pairs(&game_detail.participants);
    if lane_pairs.len() != ParticipantLane::ORDER.len() {
        return unavailable(RpIndexUnavailableReason::IncompleteMatchups);
    }

    let mut participants_by_id: BTreeMap<u64, &GameParticipant> = BTreeMap::new();
    for participant in &game_detail.participants {
        participants_by_id.insert(participant.participant_id, participant);
    }

    let mut paired_participants: Vec<&GameParticipant> = Vec::with_capacity(10);
    for pair in &lane_pairs {
        paired_participants.push(pair.blue);
        paired_participants.push(pair.red);
    }
    let unique: std::collections::BTreeSet<u64> = paired_participants
        .iter()
        .map(|participant| participant.participant_id)
        .collect();
    if unique.len() != 10 {
        return unavailable(RpIndexUnavailableReason::IncompleteMatchups);
    }

    let events = timeline_events(timeline);
    let objective_groups = create_objective_groups(&events, &participants_by_id);
    let trend_label_participant_id = options.trend_label_participant_id;

    let mut players: Vec<RpPlayerIndex> = Vec::with_capacity(10);
    for participant in &paired_participants {
        let Some(opponent) = find_lane_opponent(participant, &lane_pairs) else {
            continue;
        };
        let Some(lane) = resolve_participant_lane(participant) else {
            continue;
        };
        if let Some(player) = create_player_index(
            participant,
            opponent,
            lane,
            max_minute,
            &frames,
            &events,
            &objective_groups,
            &participants_by_id,
            trend_label_participant_id,
        ) {
            players.push(player);
        }
    }
    players.sort_by(compare_rp_players);

    if players.len() != 10 {
        return unavailable(RpIndexUnavailableReason::IncompleteMatchups);
    }
    MatchRpIndexModel::Ready {
        max_minute,
        players,
    }
}

/// 旧 `formatRpScore`（保留，UI 展示用）。
pub fn format_rp_score(score: Option<f64>) -> String {
    match score.filter(|value| value.is_finite()) {
        Some(value) => format!("{value:.1}"),
        None => "--".to_string(),
    }
}

fn unavailable(reason: RpIndexUnavailableReason) -> MatchRpIndexModel {
    MatchRpIndexModel::Unavailable {
        reason,
        players: Vec::new(),
    }
}

struct LanePair<'a> {
    blue: &'a GameParticipant,
    red: &'a GameParticipant,
}

fn create_lane_pairs(participants: &[GameParticipant]) -> Vec<LanePair<'_>> {
    let mut pairs = Vec::with_capacity(ParticipantLane::ORDER.len());
    for lane in ParticipantLane::ORDER {
        let blue = participants.iter().find(|participant| {
            participant.team_id == BLUE_TEAM_ID
                && resolve_participant_lane(participant) == Some(lane)
        });
        let red = participants.iter().find(|participant| {
            participant.team_id == RED_TEAM_ID
                && resolve_participant_lane(participant) == Some(lane)
        });
        if let (Some(blue), Some(red)) = (blue, red) {
            pairs.push(LanePair { blue, red });
        }
    }
    pairs
}

fn find_lane_opponent<'a>(
    participant: &'a GameParticipant,
    lane_pairs: &[LanePair<'a>],
) -> Option<&'a GameParticipant> {
    for pair in lane_pairs {
        if pair.blue.participant_id == participant.participant_id {
            return Some(pair.red);
        }
        if pair.red.participant_id == participant.participant_id {
            return Some(pair.blue);
        }
    }
    None
}

fn compare_rp_players(left: &RpPlayerIndex, right: &RpPlayerIndex) -> std::cmp::Ordering {
    let left_win_rank = if left.win == Some(true) { 0 } else { 1 };
    let right_win_rank = if right.win == Some(true) { 0 } else { 1 };
    if left_win_rank != right_win_rank {
        return left_win_rank.cmp(&right_win_rank);
    }
    let lane_diff = left.lane.order_index().cmp(&right.lane.order_index());
    if lane_diff != std::cmp::Ordering::Equal {
        return lane_diff;
    }
    left.participant_id.cmp(&right.participant_id)
}

#[allow(clippy::too_many_arguments)]
fn create_player_index(
    participant: &GameParticipant,
    opponent: &GameParticipant,
    lane: ParticipantLane,
    max_minute: u32,
    frames: &[&TimelineFrame],
    events: &[&TimelineEvent],
    objective_groups: &[ObjectiveGroup],
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
    trend_label_participant_id: Option<u64>,
) -> Option<RpPlayerIndex> {
    let participant_id = participant.participant_id;
    let opponent_id = opponent.participant_id;
    let team_id = participant.team_id;

    let mut points: Vec<RpIndexPoint> = Vec::with_capacity(max_minute as usize + 1);
    for minute in 0..=max_minute {
        let timestamp = minute as f64 * 60_000.0;
        if minute == 0 {
            points.push(RpIndexPoint {
                minute,
                timestamp,
                score: 5.0,
            });
            continue;
        }
        let Some(frame) = find_previous_frame(frames, timestamp) else {
            points.push(RpIndexPoint {
                minute,
                timestamp,
                score: 5.0,
            });
            continue;
        };
        let score = calculate_minute_score(MinuteScoreParams {
            minute,
            timestamp,
            frame,
            lane,
            participant_id,
            opponent_id,
            events,
            objective_groups,
            participants_by_id,
        });
        points.push(RpIndexPoint {
            minute,
            timestamp,
            score,
        });
    }

    let penalty =
        calculate_low_effective_participation_penalty(participant, lane, participants_by_id);
    let adjusted_points = apply_low_effective_participation_penalty(points, penalty, max_minute);
    let final_score = adjusted_points
        .last()
        .map(|point| point.score)
        .unwrap_or(5.0);
    let trend_label = if trend_label_participant_id == Some(participant_id) {
        Some(create_rp_trend_label(
            &adjusted_points,
            participant.stats.win,
        ))
    } else {
        None
    };

    Some(RpPlayerIndex {
        participant_id,
        team_id,
        lane,
        champion_id: positive_integer(participant.champion_id),
        win: participant.stats.win,
        final_score,
        trend_label,
        points: adjusted_points,
    })
}

fn positive_integer(value: Option<i64>) -> Option<i64> {
    value.filter(|value| *value > 0)
}

#[derive(Clone, Copy)]
struct MinuteScoreParams<'a> {
    minute: u32,
    timestamp: f64,
    frame: &'a TimelineFrame,
    lane: ParticipantLane,
    participant_id: u64,
    opponent_id: u64,
    events: &'a [&'a TimelineEvent],
    objective_groups: &'a [ObjectiveGroup],
    participants_by_id: &'a BTreeMap<u64, &'a GameParticipant>,
}

fn calculate_minute_score(params: MinuteScoreParams<'_>) -> f64 {
    let participant_frame = find_participant_frame(params.frame, params.participant_id);
    let opponent_frame = find_participant_frame(params.frame, params.opponent_id);
    let participant_stats = create_participant_minute_stats(
        params.participant_id,
        params.timestamp,
        params.events,
        params.objective_groups,
        params.participants_by_id,
    );
    let opponent_stats = create_participant_minute_stats(
        params.opponent_id,
        params.timestamp,
        params.events,
        params.objective_groups,
        params.participants_by_id,
    );
    let growth = calculate_growth_component(
        params.minute,
        params.lane,
        participant_frame,
        opponent_frame,
        params.frame,
        params.participant_id,
        params.participants_by_id,
    );
    let combat = calculate_combat_component(params.minute, &participant_stats, &opponent_stats);
    let resource = calculate_resource_component(params.minute, &participant_stats, &opponent_stats);
    let vision = calculate_vision_component(params.minute, &participant_stats, &opponent_stats);
    let responsibility =
        calculate_responsibility_penalty(params.minute, params.lane, &participant_stats);
    round_score(clamp(
        5.0 + growth + combat + resource + vision - responsibility,
        0.0,
        10.0,
    ))
}

fn calculate_growth_component(
    minute: u32,
    lane: ParticipantLane,
    participant_frame: Option<&ParticipantFrame>,
    opponent_frame: Option<&ParticipantFrame>,
    frame: &TimelineFrame,
    participant_id: u64,
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) -> f64 {
    let participant_gold = participant_frame.and_then(|frame| finite(frame.total_gold));
    let opponent_gold = opponent_frame.and_then(|frame| finite(frame.total_gold));
    let participant_level = participant_frame.and_then(|frame| finite(frame.level));
    let opponent_level = opponent_frame.and_then(|frame| finite(frame.level));
    let participant_cs = read_frame_cs(participant_frame);
    let opponent_cs = read_frame_cs(opponent_frame);
    let minute_f = minute as f64;

    let gold_norm = match (participant_gold, opponent_gold) {
        (Some(participant_gold), Some(opponent_gold)) => clamp(
            (participant_gold - opponent_gold) / (550.0 + minute_f * 115.0),
            -1.0,
            1.0,
        ),
        _ => 0.0,
    };
    let cs_norm = match (participant_cs, opponent_cs) {
        (Some(participant_cs), Some(opponent_cs)) => clamp(
            (participant_cs - opponent_cs) / (8.0 + minute_f * 1.15),
            -1.0,
            1.0,
        ),
        _ => 0.0,
    };
    let level_norm = match (participant_level, opponent_level) {
        (Some(participant_level), Some(opponent_level)) => clamp(
            (participant_level - opponent_level) / (1.0 + minute_f / 16.0).max(1.0),
            -1.0,
            1.0,
        ),
        _ => 0.0,
    };
    let matchup_norm = clamp(
        gold_norm * 0.55 + cs_norm * 0.25 + level_norm * 0.2,
        -1.0,
        1.0,
    );
    let pace_norm = calculate_growth_pace_norm(
        minute,
        lane,
        participant_gold,
        participant_cs,
        participant_level,
    );
    let team_share_norm =
        calculate_team_share_growth_norm(frame, participant_id, lane, participants_by_id);

    GROWTH_COMPONENT_WEIGHT
        * clamp(
            matchup_norm * GROWTH_MATCHUP_SHARE
                + team_share_norm * GROWTH_TEAM_SHARE
                + pace_norm * GROWTH_PACE_SHARE,
            -1.0,
            1.0,
        )
}

fn calculate_growth_pace_norm(
    minute: u32,
    lane: ParticipantLane,
    gold: Option<f64>,
    cs: Option<f64>,
    level: Option<f64>,
) -> f64 {
    let baseline = growth_baseline(lane);
    let minute_f = minute as f64;
    let expected_gold = 500.0 + baseline.gold_per_minute * minute_f;
    let expected_cs = baseline.cs_per_minute * minute_f;
    let expected_level = (1.0 + baseline.level_per_minute * minute_f).min(18.0);
    let gold_pace = match gold {
        Some(gold) => clamp(
            (gold - expected_gold) / (650.0 + minute_f * 85.0),
            -1.0,
            1.0,
        ),
        None => 0.0,
    };
    let cs_pace = match cs {
        Some(cs) => clamp((cs - expected_cs) / (8.0 + minute_f * 0.85), -1.0, 1.0),
        None => 0.0,
    };
    let level_pace = match level {
        Some(level) => clamp(
            (level - expected_level) / (1.0 + minute_f / 18.0).max(1.0),
            -1.0,
            1.0,
        ),
        None => 0.0,
    };
    clamp(gold_pace * 0.5 + cs_pace * 0.3 + level_pace * 0.2, 0.0, 1.0)
}

fn calculate_team_share_growth_norm(
    frame: &TimelineFrame,
    participant_id: u64,
    lane: ParticipantLane,
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) -> f64 {
    let Some(participant) = participants_by_id.get(&participant_id) else {
        return 0.0;
    };
    let participant_team_id = participant.team_id;
    let participant_frame = find_participant_frame(frame, participant_id);
    let participant_gold = participant_frame.and_then(|frame| finite(frame.total_gold));
    let participant_cs = read_frame_cs(participant_frame);
    let Some(participant_gold) = participant_gold else {
        return 0.0;
    };

    let mut team_gold = 0.0;
    let mut team_cs = 0.0;
    for teammate in participants_by_id.values() {
        if teammate.team_id != participant_team_id {
            continue;
        }
        let teammate_frame = find_participant_frame(frame, teammate.participant_id);
        team_gold += finite(teammate_frame.and_then(|frame| frame.total_gold))
            .unwrap_or(0.0)
            .max(0.0);
        team_cs += read_frame_cs(teammate_frame).unwrap_or(0.0).max(0.0);
    }

    if team_gold <= 0.0 {
        return 0.0;
    }

    let expectation = lane_expectation(lane);
    let gold_share = participant_gold / team_gold;
    let gold_norm = normalize_share_delta(
        gold_share - expectation.gold_share,
        TEAM_GOLD_SHARE_TOLERANCE,
    );
    let mut cs_norm = 0.0;
    if let Some(participant_cs) = participant_cs {
        if team_cs > 0.0 {
            cs_norm = normalize_share_delta(
                participant_cs / team_cs - expectation.cs_share,
                TEAM_CS_SHARE_TOLERANCE,
            );
        }
    }
    if lane == ParticipantLane::Support && cs_norm > 0.0 {
        cs_norm = 0.0;
    }
    let share_norm = clamp(gold_norm * 0.65 + cs_norm * 0.35, -1.0, 1.0);
    if lane == ParticipantLane::Support && share_norm > 0.0 {
        return 0.0;
    }
    share_norm
}

fn calculate_combat_component(
    minute: u32,
    participant_stats: &ParticipantMinuteStats,
    opponent_stats: &ParticipantMinuteStats,
) -> f64 {
    let participant_kp = if participant_stats.team_kills > 0.0 {
        Some((participant_stats.kills + participant_stats.assists) / participant_stats.team_kills)
    } else {
        None
    };
    let opponent_kp = if opponent_stats.team_kills > 0.0 {
        Some((opponent_stats.kills + opponent_stats.assists) / opponent_stats.team_kills)
    } else {
        None
    };
    let kp_norm = match (participant_kp, opponent_kp) {
        (Some(participant_kp), Some(opponent_kp)) => clamp(participant_kp - opponent_kp, -1.0, 1.0),
        _ => 0.0,
    };
    let minute_f = minute as f64;
    let death_norm = clamp(
        (opponent_stats.deaths - participant_stats.deaths) / (minute_f / 7.0).max(1.0),
        -1.0,
        1.0,
    );
    let recent_norm = clamp(
        (participant_stats.recent_combat - opponent_stats.recent_combat) / 2.0,
        -1.0,
        1.0,
    );
    let matchup_norm = clamp(
        kp_norm * 0.4 + death_norm * 0.35 + recent_norm * 0.25,
        -1.0,
        1.0,
    );
    let own_kp_norm = match participant_kp {
        Some(kp) => clamp((kp - 0.45) / 0.35, -1.0, 1.0),
        None => 0.0,
    };
    let expected_deaths = 0.4 + minute_f * 0.12;
    let has_combat_signal = participant_stats.team_kills > 0.0
        || participant_stats.kills > 0.0
        || participant_stats.assists > 0.0
        || participant_stats.deaths > 0.0
        || participant_stats.recent_combat != 0.0;
    let own_death_norm = if has_combat_signal {
        clamp(
            (expected_deaths - participant_stats.deaths) / expected_deaths.max(1.0),
            -1.0,
            1.0,
        )
    } else {
        0.0
    };
    let own_recent_norm = clamp(participant_stats.recent_combat / 1.6, -1.0, 1.0);
    let own_impact_norm = clamp(
        own_kp_norm * 0.45 + own_death_norm * 0.25 + own_recent_norm * 0.3,
        -1.0,
        1.0,
    );
    COMBAT_COMPONENT_WEIGHT * clamp(matchup_norm * 0.2 + own_impact_norm * 0.8, -1.0, 1.0)
}

fn calculate_responsibility_penalty(
    minute: u32,
    lane: ParticipantLane,
    participant_stats: &ParticipantMinuteStats,
) -> f64 {
    if participant_stats.deaths <= 0.0 {
        return 0.0;
    }
    let expectation = lane_expectation(lane);
    let team_death_share = if participant_stats.team_deaths > 0.0 {
        participant_stats.deaths / participant_stats.team_deaths
    } else {
        0.0
    };
    let death_share_norm = if participant_stats.team_deaths >= 3.0 {
        clamp(
            (team_death_share - expectation.death_share)
                / (0.45 - expectation.death_share).max(0.08),
            0.0,
            1.0,
        )
    } else {
        0.0
    };
    let expected_deaths = participant_stats.team_deaths * expectation.death_share;
    let excess_death_norm = if participant_stats.team_deaths >= 3.0 {
        clamp(
            (participant_stats.deaths - expected_deaths - 1.0)
                / (participant_stats.team_deaths * 0.18).max(1.0),
            0.0,
            1.0,
        )
    } else {
        0.0
    };
    let participant_kp = if participant_stats.team_kills > 0.0 {
        Some((participant_stats.kills + participant_stats.assists) / participant_stats.team_kills)
    } else {
        None
    };
    let team_fight_pace = participant_stats.team_kills / (minute as f64 / 5.0).max(1.0);
    let kp_expectation = expectation.kp
        * if team_fight_pace < 1.0 {
            0.85
        } else if team_fight_pace > 2.0 {
            1.05
        } else {
            1.0
        };
    let low_kp_norm = match participant_kp {
        Some(kp) if participant_stats.team_kills >= 4.0 => {
            clamp((kp_expectation - kp) / kp_expectation.max(0.1), 0.0, 1.0)
        }
        _ => 0.0,
    };
    let objective_death_norm = clamp(participant_stats.objective_deaths / 1.3, 0.0, 1.0);
    let compound_norm = if participant_stats.deaths >= 5.0 && low_kp_norm > 0.5 {
        0.15
    } else {
        0.0
    };
    let burden_norm = clamp(
        death_share_norm * 0.48
            + excess_death_norm * 0.24
            + low_kp_norm * 0.18
            + objective_death_norm * 0.1
            + compound_norm,
        0.0,
        1.0,
    );
    RESPONSIBILITY_COMPONENT_WEIGHT * burden_norm
}

fn calculate_resource_component(
    minute: u32,
    participant_stats: &ParticipantMinuteStats,
    opponent_stats: &ParticipantMinuteStats,
) -> f64 {
    let threshold = (0.5 + minute as f64 * 0.08).max(1.2);
    let matchup_norm = clamp(
        (participant_stats.resource - opponent_stats.resource) / threshold,
        -1.0,
        1.0,
    );
    let own_impact_norm = clamp(participant_stats.resource / threshold, -1.0, 1.0);
    RESOURCE_COMPONENT_WEIGHT * clamp(matchup_norm * 0.1 + own_impact_norm * 0.9, -1.0, 1.0)
}

fn calculate_vision_component(
    minute: u32,
    participant_stats: &ParticipantMinuteStats,
    opponent_stats: &ParticipantMinuteStats,
) -> f64 {
    let threshold = 1.0 + minute as f64 * 0.12;
    let matchup_norm = clamp(
        (participant_stats.vision - opponent_stats.vision) / threshold,
        -1.0,
        1.0,
    );
    let own_impact_norm = clamp(participant_stats.vision / threshold, 0.0, 1.0);
    VISION_COMPONENT_WEIGHT * clamp(matchup_norm * 0.15 + own_impact_norm * 0.85, -1.0, 1.0)
}

#[derive(Debug, Clone, Copy, Default)]
struct ParticipantMinuteStats {
    participant_id: u64,
    kills: f64,
    assists: f64,
    deaths: f64,
    team_kills: f64,
    team_deaths: f64,
    recent_combat: f64,
    vision: f64,
    resource: f64,
    objective_deaths: f64,
}

fn create_participant_minute_stats(
    participant_id: u64,
    timestamp: f64,
    events: &[&TimelineEvent],
    objective_groups: &[ObjectiveGroup],
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) -> ParticipantMinuteStats {
    let participant_team_id = participants_by_id.get(&participant_id).map(|p| p.team_id);
    let mut stats = ParticipantMinuteStats {
        participant_id,
        ..ParticipantMinuteStats::default()
    };
    for event in events {
        let event_timestamp = read_timestamp_event(event);
        if event_timestamp > timestamp {
            break;
        }
        let event_type = normalize_event_text(event.event_type.as_deref());
        if event_type == "CHAMPION_KILL" {
            apply_champion_kill_stats(
                &mut stats,
                event,
                event_timestamp,
                timestamp,
                participant_team_id,
                participants_by_id,
            );
        } else if event_type == "WARD_PLACED"
            && read_ward_creator_id(event) == Some(participant_id as f64)
        {
            stats.vision += 0.12;
        } else if event_type == "WARD_KILL" && event.killer_id == Some(participant_id) {
            stats.vision += 0.18;
        }
    }
    apply_objective_stats(&mut stats, timestamp, events, objective_groups);
    stats
}

fn apply_champion_kill_stats(
    stats: &mut ParticipantMinuteStats,
    event: &TimelineEvent,
    event_timestamp: f64,
    timestamp: f64,
    participant_team_id: Option<u64>,
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) {
    let killer_id = event.killer_id;
    let victim_id = event.victim_id;
    let assisting_participant_ids = read_assisting_participant_ids(event);
    let killer_team_id = killer_id
        .and_then(|id| participants_by_id.get(&id))
        .map(|participant| participant.team_id);
    let victim_team_id = victim_id
        .and_then(|id| participants_by_id.get(&id))
        .map(|participant| participant.team_id);
    let is_recent = timestamp - event_timestamp <= RECENT_EVENT_WINDOW_MS;

    if let (Some(participant_team_id), Some(killer_team_id)) = (participant_team_id, killer_team_id)
    {
        if killer_team_id == participant_team_id {
            stats.team_kills += 1.0;
        }
    }
    if let (Some(participant_team_id), Some(victim_team_id)) = (participant_team_id, victim_team_id)
    {
        if victim_team_id == participant_team_id {
            stats.team_deaths += 1.0;
        }
    }
    if killer_id == Some(stats.participant_id) {
        stats.kills += 1.0;
        if is_recent {
            stats.recent_combat += 1.0;
        }
    }
    if assisting_participant_ids.contains(&(stats.participant_id as f64)) {
        stats.assists += 1.0;
        if is_recent {
            stats.recent_combat += 0.55;
        }
    }
    if victim_id == Some(stats.participant_id) {
        stats.deaths += 1.0;
        if is_recent {
            stats.recent_combat -= 0.85;
        }
    }
}

fn apply_objective_stats(
    stats: &mut ParticipantMinuteStats,
    timestamp: f64,
    events: &[&TimelineEvent],
    objective_groups: &[ObjectiveGroup],
) {
    for group in objective_groups {
        if timestamp < group.start_timestamp {
            continue;
        }
        let window_start = group.start_timestamp - OBJECTIVE_PRE_WINDOW_MS;
        let window_end = timestamp.min(group.end_timestamp + OBJECTIVE_POST_WINDOW_MS);
        for index in &group.events {
            let objective_event = events[*index];
            if read_timestamp_event(objective_event) > timestamp {
                continue;
            }
            let killer_id = objective_event.killer_id;
            let assists = read_assisting_participant_ids(objective_event);
            if killer_id == Some(stats.participant_id) {
                stats.resource += group.weight;
            }
            if assists.contains(&(stats.participant_id as f64)) {
                stats.resource += group.weight * 0.6;
            }
        }
        for event in events {
            let event_timestamp = read_timestamp_event(event);
            if event_timestamp < window_start || event_timestamp > window_end {
                continue;
            }
            let event_type = normalize_event_text(event.event_type.as_deref());
            if event_type == "CHAMPION_KILL" {
                let killer_id = event.killer_id;
                let victim_id = event.victim_id;
                let assists = read_assisting_participant_ids(event);
                if killer_id == Some(stats.participant_id) {
                    stats.resource += group.weight * 0.25;
                }
                if assists.contains(&(stats.participant_id as f64)) {
                    stats.resource += group.weight * 0.15;
                }
                if victim_id == Some(stats.participant_id) {
                    stats.resource -= group.weight * 0.3;
                    stats.objective_deaths += group.weight;
                }
            } else if event_type == "WARD_PLACED"
                && read_ward_creator_id(event) == Some(stats.participant_id as f64)
            {
                stats.vision += group.weight * 0.08;
            } else if event_type == "WARD_KILL" && event.killer_id == Some(stats.participant_id) {
                stats.vision += group.weight * 0.12;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectiveKind {
    Dragon,
    Elder,
    Baron,
    Herald,
    Voidgrub,
}

#[derive(Debug, Clone)]
struct ObjectiveGroup {
    kind: ObjectiveKind,
    team_id: Option<u64>,
    start_timestamp: f64,
    end_timestamp: f64,
    weight: f64,
    events: Vec<usize>,
}

#[derive(Debug, Clone)]
struct ObjectiveEntry {
    event_index: usize,
    timestamp: f64,
    team_id: Option<u64>,
    kind: ObjectiveKind,
    weight: f64,
}

fn create_objective_groups(
    events: &[&TimelineEvent],
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) -> Vec<ObjectiveGroup> {
    let mut entries: Vec<ObjectiveEntry> = Vec::new();
    for (index, event) in events.iter().enumerate() {
        let Some((kind, weight)) = classify_objective_event(event) else {
            continue;
        };
        let timestamp = read_timestamp_event(event);
        if !timestamp.is_finite() {
            continue;
        }
        entries.push(ObjectiveEntry {
            event_index: index,
            timestamp,
            team_id: resolve_event_team_id(event, participants_by_id),
            kind,
            weight,
        });
    }
    entries.sort_by(|left, right| {
        left.timestamp
            .partial_cmp(&right.timestamp)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut groups: Vec<ObjectiveGroup> = Vec::new();
    for entry in entries {
        if entry.kind == ObjectiveKind::Voidgrub {
            if let Some(previous) = groups.last_mut() {
                if previous.kind == ObjectiveKind::Voidgrub
                    && previous.team_id == entry.team_id
                    && entry.timestamp - previous.end_timestamp <= VOIDGRUB_GROUP_WINDOW_MS
                {
                    previous.events.push(entry.event_index);
                    previous.end_timestamp = entry.timestamp;
                    previous.weight = 0.65;
                    continue;
                }
            }
        }
        groups.push(ObjectiveGroup {
            kind: entry.kind,
            team_id: entry.team_id,
            start_timestamp: entry.timestamp,
            end_timestamp: entry.timestamp,
            weight: if entry.kind == ObjectiveKind::Voidgrub {
                0.65
            } else {
                entry.weight
            },
            events: vec![entry.event_index],
        });
    }
    groups
}

fn classify_objective_event(event: &TimelineEvent) -> Option<(ObjectiveKind, f64)> {
    if normalize_event_text(event.event_type.as_deref()) != "ELITE_MONSTER_KILL" {
        return None;
    }
    let monster_type = normalize_event_text(event.monster_type.as_deref());
    if monster_type.contains("BARON") {
        return Some((ObjectiveKind::Baron, 1.3));
    }
    if monster_type.contains("RIFTHERALD") || monster_type.contains("HERALD") {
        return Some((ObjectiveKind::Herald, 0.8));
    }
    if monster_type.contains("HORDE") || monster_type.contains("VOIDGRUB") {
        return Some((ObjectiveKind::Voidgrub, 0.65));
    }
    if monster_type.contains("ELDER") {
        return Some((ObjectiveKind::Elder, 1.3));
    }
    if monster_type.contains("DRAGON") {
        let elder = read_raw_event_string(event, "monsterSubType")
            .map(|value| value.to_uppercase().contains("ELDER"))
            .unwrap_or(false);
        return Some(if elder {
            (ObjectiveKind::Elder, 1.3)
        } else {
            (ObjectiveKind::Dragon, 0.9)
        });
    }
    None
}

fn resolve_event_team_id(
    event: &TimelineEvent,
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) -> Option<u64> {
    if let Some(killer_id) = event.killer_id {
        if let Some(participant) = participants_by_id.get(&killer_id) {
            return Some(participant.team_id);
        }
    }
    event.team_id
}

fn apply_low_effective_participation_penalty(
    points: Vec<RpIndexPoint>,
    penalty: f64,
    max_minute: u32,
) -> Vec<RpIndexPoint> {
    if penalty <= 0.0 {
        return points;
    }
    let ramp_end_minute = 8.0_f64.max((max_minute as f64 * 0.7).ceil().min(max_minute as f64));
    points
        .into_iter()
        .map(|point| {
            if point.minute == 0 {
                return point;
            }
            let progress = clamp(point.minute as f64 / ramp_end_minute.max(1.0), 0.0, 1.0);
            RpIndexPoint {
                score: round_score(clamp(point.score - penalty * progress, 0.0, 10.0)),
                ..point
            }
        })
        .collect()
}

fn calculate_low_effective_participation_penalty(
    participant: &GameParticipant,
    lane: ParticipantLane,
    participants_by_id: &BTreeMap<u64, &GameParticipant>,
) -> f64 {
    let team_id = participant.team_id;
    let teammates: Vec<&&GameParticipant> = participants_by_id
        .values()
        .filter(|candidate| candidate.team_id == team_id)
        .collect();
    let mut team_damage = 0.0;
    let mut team_taken = 0.0;
    let mut team_gold = 0.0;
    let mut team_vision = 0.0;
    let mut team_kills = 0.0;
    for teammate in &teammates {
        team_damage += teammate.stats.stat("totalDamageDealtToChampions");
        team_taken += teammate.stats.stat("totalDamageTaken");
        team_gold += teammate.stats.stat("goldEarned");
        team_vision += teammate.stats.stat("visionScore");
        team_kills += teammate.stats.stat("kills");
    }
    if team_gold <= 0.0 || (team_damage <= 0.0 && team_taken <= 0.0) {
        return 0.0;
    }

    let damage = participant.stats.stat("totalDamageDealtToChampions");
    let taken = participant.stats.stat("totalDamageTaken");
    let gold = participant.stats.stat("goldEarned");
    let vision = participant.stats.stat("visionScore");
    let kills = participant.stats.stat("kills");
    let assists = participant.stats.stat("assists");
    let damage_share = if team_damage > 0.0 {
        Some(damage / team_damage)
    } else {
        None
    };
    let taken_share = if team_taken > 0.0 {
        Some(taken / team_taken)
    } else {
        None
    };
    let gold_share = if team_gold > 0.0 {
        Some(gold / team_gold)
    } else {
        None
    };
    let vision_share = if team_vision > 0.0 {
        Some(vision / team_vision)
    } else {
        None
    };
    let damage_per_gold = if gold > 0.0 {
        Some(damage / gold)
    } else {
        None
    };
    let kp = if team_kills > 0.0 {
        Some((kills + assists) / team_kills)
    } else {
        None
    };
    let expectation = lane_expectation(lane);

    let low_damage = damage_share.is_some_and(|share| share <= 0.025);
    let low_conversion = damage_per_gold.is_some_and(|ratio| ratio <= 0.2);
    let low_taken = taken_share.is_some_and(|share| share <= 0.08);
    let low_gold =
        gold_share.is_some_and(|share| share <= 0.11_f64.max(expectation.gold_share * 0.7));
    let low_kp = kp.is_some_and(|kp| team_kills >= 4.0 && kp <= 0.28_f64.max(expectation.kp * 0.5));
    let low_vision = vision_share.is_some_and(|share| share <= 0.08);
    let severe_signal_count = [
        low_damage,
        low_conversion,
        low_taken,
        low_gold,
        low_kp,
        low_vision,
    ]
    .into_iter()
    .filter(|flag| *flag)
    .count();

    let severity = clamp(
        low_metric_severity(damage_share, 0.07) * 0.26
            + low_metric_severity(damage_per_gold, 0.65) * 0.24
            + low_metric_severity(taken_share, 0.13) * 0.18
            + low_metric_severity(gold_share, 0.12_f64.max(expectation.gold_share * 0.75)) * 0.14
            + low_metric_severity(kp, 0.28_f64.max(expectation.kp * 0.6)) * 0.12
            + low_metric_severity(vision_share, 0.1) * 0.06,
        0.0,
        1.0,
    );

    if low_damage && low_conversion && low_taken && (low_kp || low_gold) {
        return LOW_EFFECTIVE_PARTICIPATION_MAX_PENALTY * clamp(0.65 + severity * 0.35, 0.0, 1.0);
    }
    if severe_signal_count >= 5 {
        return LOW_EFFECTIVE_PARTICIPATION_MAX_PENALTY * clamp(0.6 + severity * 0.4, 0.0, 1.0);
    }
    if severe_signal_count >= 4 && low_damage && (low_conversion || low_kp) {
        return LOW_EFFECTIVE_PARTICIPATION_MAX_PENALTY * clamp(0.35 + severity * 0.35, 0.0, 0.75);
    }
    0.0
}

/// 旧 `createRpTrendLabel`：根据逐分钟得分与胜负生成 14 个标签之一。
pub fn create_rp_trend_label(points: &[RpIndexPoint], win: Option<bool>) -> String {
    let values: Vec<f64> = points
        .iter()
        .filter(|point| point.minute > 0)
        .map(|point| point.score)
        .collect();
    if values.is_empty() {
        return if win == Some(false) {
            "整局被压得很难展开".to_string()
        } else {
            "稳稳当当不掉线".to_string()
        };
    }

    let trend = summarize_rp_trend(&values);
    let shape = classify_rp_trend_shape(&trend);

    if win == Some(false) {
        if shape == RpTrendShape::RollerCoaster {
            return "过山车式发挥".to_string();
        }
        if shape == RpTrendShape::Falling {
            return if trend.early >= 5.7 {
                "前面打得好，后面没续上".to_string()
            } else {
                "整局被压得很难展开".to_string()
            };
        }
        if shape == RpTrendShape::Rising {
            return if trend.early <= 4.6 {
                "启动慢，但后面找回来了".to_string()
            } else {
                "逆风里一直在撑".to_string()
            };
        }
        if trend.final_score >= 6.0 || trend.total_average >= 5.8 {
            return "人打得不差，局没站到这边".to_string();
        }
        if trend.trough <= 4.2 && trend.late >= 5.3 {
            return "被打下去还能再抬回来".to_string();
        }
        if trend.final_score <= 4.2
            && trend.early <= 5.0
            && trend.middle <= 5.0
            && trend.late <= 5.0
        {
            return "整局被压得很难展开".to_string();
        }
        return "逆风里一直在撑".to_string();
    }

    if trend.final_score >= 7.0 && trend.early >= 6.2 && trend.middle >= 6.2 && trend.late >= 6.2 {
        return "一路压着打到结束".to_string();
    }
    if shape == RpTrendShape::RollerCoaster {
        return "过山车式发挥".to_string();
    }
    if trend.peak >= 8.5 && trend.total_average >= 6.6 {
        return "这局个人表现很顶".to_string();
    }
    if shape == RpTrendShape::Rising {
        if trend.early <= 4.8 {
            return "启动慢，但后面找回来了".to_string();
        }
        return if trend.late >= 6.3 {
            "关键阶段站出来接管".to_string()
        } else {
            "后程发力越打越猛".to_string()
        };
    }
    if shape == RpTrendShape::Falling {
        if trend.early >= 6.2 && trend.late >= 5.6 {
            return "队伍节奏发动机".to_string();
        }
        return "前面打得好，后面没续上".to_string();
    }
    if trend.trough <= 4.2 && trend.late >= 5.8 {
        return "被打下去还能再抬回来".to_string();
    }
    if trend.early >= 6.2 && trend.late >= 5.6 {
        return "队伍节奏发动机".to_string();
    }
    if trend.final_score <= 5.7 && trend.total_average <= 5.8 {
        return "为团队节奏做了牺牲".to_string();
    }
    "稳稳当当不掉线".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RpTrendShape {
    Rising,
    Falling,
    RollerCoaster,
    Flat,
}

struct RpTrendSummary {
    early: f64,
    middle: f64,
    late: f64,
    final_score: f64,
    peak: f64,
    trough: f64,
    range: f64,
    total_average: f64,
    early_to_middle: f64,
    middle_to_late: f64,
    early_to_late: f64,
    phase_range: f64,
}

fn summarize_rp_trend(values: &[f64]) -> RpTrendSummary {
    let (early_values, middle_values, late_values) = split_into_thirds(values);
    let early = average(&early_values);
    let middle = average(&middle_values);
    let late = average(&late_values);
    let final_score = *values.last().unwrap_or(&late);
    let peak = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let trough = values.iter().copied().fold(f64::INFINITY, f64::min);
    let early_to_middle = middle - early;
    let middle_to_late = late - middle;
    let early_to_late = late - early;
    RpTrendSummary {
        early,
        middle,
        late,
        final_score,
        peak,
        trough,
        range: peak - trough,
        total_average: average(values),
        early_to_middle,
        middle_to_late,
        early_to_late,
        phase_range: early.max(middle).max(late) - early.min(middle).min(late),
    }
}

fn classify_rp_trend_shape(trend: &RpTrendSummary) -> RpTrendShape {
    let early_to_middle_direction = normalize_trend_direction(trend.early_to_middle);
    let middle_to_late_direction = normalize_trend_direction(trend.middle_to_late);
    let has_strong_reversal = early_to_middle_direction != 0
        && middle_to_late_direction != 0
        && early_to_middle_direction != middle_to_late_direction
        && trend.early_to_middle.abs() >= TREND_REVERSAL_DELTA
        && trend.middle_to_late.abs() >= TREND_REVERSAL_DELTA
        && trend.phase_range >= TREND_REVERSAL_PHASE_RANGE
        && trend.range >= 2.0;
    if has_strong_reversal {
        return RpTrendShape::RollerCoaster;
    }
    if trend.early_to_late >= TREND_DIRECTION_DELTA
        && early_to_middle_direction >= 0
        && middle_to_late_direction >= 0
    {
        return RpTrendShape::Rising;
    }
    if trend.early_to_late <= -TREND_DIRECTION_DELTA
        && early_to_middle_direction <= 0
        && middle_to_late_direction <= 0
    {
        return RpTrendShape::Falling;
    }
    if trend.early_to_late >= TREND_DIRECTION_DELTA && trend.middle_to_late >= -TREND_PHASE_NOISE {
        return RpTrendShape::Rising;
    }
    if trend.early_to_late <= -TREND_DIRECTION_DELTA && trend.middle_to_late <= TREND_PHASE_NOISE {
        return RpTrendShape::Falling;
    }
    RpTrendShape::Flat
}

fn normalize_trend_direction(delta: f64) -> i32 {
    if delta >= TREND_PHASE_NOISE {
        1
    } else if delta <= -TREND_PHASE_NOISE {
        -1
    } else {
        0
    }
}

fn split_into_thirds(values: &[f64]) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let third = 1_usize.max(values.len() / 3);
    let early = values[..third.min(values.len())].to_vec();
    let middle_end = (third + 1).max(values.len().saturating_sub(third));
    let middle = values[third.min(values.len())..middle_end.min(values.len())].to_vec();
    let late_start = (third + 1).max(values.len().saturating_sub(third));
    let mut late = values[late_start.min(values.len())..].to_vec();
    if late.is_empty() {
        late = values[values.len().saturating_sub(third)..].to_vec();
    }
    (early, middle, late)
}

fn average(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 5.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn normalize_share_delta(delta: f64, tolerance: f64) -> f64 {
    let abs_delta = delta.abs();
    if abs_delta <= TEAM_SHARE_DEADZONE {
        return 0.0;
    }
    clamp(
        delta.signum() * (abs_delta - TEAM_SHARE_DEADZONE) / tolerance,
        -1.0,
        1.0,
    )
}

fn low_metric_severity(value: Option<f64>, acceptable_floor: f64) -> f64 {
    match value {
        Some(value) if acceptable_floor > 0.0 => {
            clamp((acceptable_floor - value) / acceptable_floor, 0.0, 1.0)
        }
        _ => 0.0,
    }
}

fn get_max_complete_minute(timeline: Option<&MatchTimeline>, game_detail: &GameDetail) -> u32 {
    let detail_duration = game_detail.game_duration as f64;
    let max_timestamp = sorted_frames(timeline)
        .iter()
        .map(|frame| read_timestamp_frame(frame))
        .fold(0.0_f64, f64::max);
    let timeline_minute = (max_timestamp / 60_000.0).floor();
    let max_minute = if detail_duration > 0.0 {
        (detail_duration / 60.0).floor().min(timeline_minute)
    } else {
        timeline_minute
    };
    if !max_minute.is_finite() || max_minute <= 0.0 {
        0
    } else {
        max_minute.min(u32::MAX as f64) as u32
    }
}

fn sorted_frames(timeline: Option<&MatchTimeline>) -> Vec<&TimelineFrame> {
    let Some(timeline) = timeline else {
        return Vec::new();
    };
    let mut frames: Vec<&TimelineFrame> = timeline
        .frames
        .iter()
        .filter(|frame| finite(frame.timestamp).is_some())
        .collect();
    frames.sort_by(|left, right| {
        read_timestamp_frame(left)
            .partial_cmp(&read_timestamp_frame(right))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    frames
}

fn timeline_events(timeline: Option<&MatchTimeline>) -> Vec<&TimelineEvent> {
    let Some(timeline) = timeline else {
        return Vec::new();
    };
    let mut events: Vec<&TimelineEvent> = if timeline.events.is_empty() {
        timeline
            .frames
            .iter()
            .flat_map(|frame| frame.events.iter())
            .collect()
    } else {
        timeline.events.iter().collect()
    };
    events.sort_by(|left, right| {
        read_timestamp_event(left)
            .partial_cmp(&read_timestamp_event(right))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    events
}

fn find_previous_frame<'a>(
    frames: &[&'a TimelineFrame],
    timestamp: f64,
) -> Option<&'a TimelineFrame> {
    let mut result: Option<&TimelineFrame> = None;
    for frame in frames {
        if read_timestamp_frame(frame) > timestamp {
            break;
        }
        result = Some(frame);
    }
    result
}

fn find_participant_frame(frame: &TimelineFrame, participant_id: u64) -> Option<&ParticipantFrame> {
    if let Some(direct) = frame.participant_frames.get(&participant_id.to_string()) {
        return Some(direct);
    }
    frame
        .participant_frames
        .values()
        .find(|candidate| candidate.participant_id == Some(participant_id))
}

fn read_frame_cs(frame: Option<&ParticipantFrame>) -> Option<f64> {
    let frame = frame?;
    Some(
        finite(frame.minions_killed).unwrap_or(0.0)
            + finite(frame.jungle_minions_killed).unwrap_or(0.0),
    )
}

fn read_assisting_participant_ids(event: &TimelineEvent) -> Vec<f64> {
    event
        .assisting_participant_ids
        .iter()
        .map(|id| *id as f64)
        .collect()
}

fn read_ward_creator_id(event: &TimelineEvent) -> Option<f64> {
    event
        .participant_id
        .map(|id| id as f64)
        .or_else(|| read_raw_event_number(event, "creatorId"))
}

fn read_raw_event_string(event: &TimelineEvent, key: &str) -> Option<String> {
    read_raw_event_value(event, key)?
        .as_str()
        .map(str::to_string)
}

fn read_raw_event_number(event: &TimelineEvent, key: &str) -> Option<f64> {
    read_raw_event_value(event, key)?
        .as_f64()
        .filter(|value| value.is_finite())
}

fn read_raw_event_value(event: &TimelineEvent, key: &str) -> Option<serde_json::Value> {
    let raw = event.raw_event_json.as_ref()?;
    let parsed: serde_json::Value = serde_json::from_str(raw).ok()?;
    parsed.get(key).cloned()
}

fn read_timestamp_frame(frame: &TimelineFrame) -> f64 {
    finite(frame.timestamp).unwrap_or(0.0)
}

fn read_timestamp_event(event: &TimelineEvent) -> f64 {
    finite(event.timestamp).unwrap_or(0.0)
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

fn normalize_event_text(value: Option<&str>) -> String {
    normalize_position(value).unwrap_or_default()
}

fn round_score(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn clamp(value: f64, min: f64, max: f64) -> f64 {
    value.max(min).min(max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_frontend::types::{GameStats, ParticipantTimeline};

    fn point(minute: u32, score: f64) -> RpIndexPoint {
        RpIndexPoint {
            minute,
            timestamp: minute as f64 * 60_000.0,
            score,
        }
    }

    #[test]
    fn unavailable_without_detail() {
        let model = create_match_rp_index_model(None, None, MatchRpIndexOptions::default());
        assert!(matches!(
            model,
            MatchRpIndexModel::Unavailable {
                reason: RpIndexUnavailableReason::MissingDetail,
                ..
            }
        ));
    }

    #[test]
    fn unavailable_for_non_ranked_queue() {
        let detail = GameDetail {
            queue_id: 2400,
            participants: vec![GameParticipant::default()],
            ..GameDetail::default()
        };
        let model =
            create_match_rp_index_model(None, Some(&detail), MatchRpIndexOptions::default());
        assert!(matches!(
            model,
            MatchRpIndexModel::Unavailable {
                reason: RpIndexUnavailableReason::NotRanked,
                ..
            }
        ));
    }

    #[test]
    fn unavailable_for_short_game_and_missing_timeline() {
        let detail = GameDetail {
            queue_id: 420,
            game_duration: 300,
            participants: (1..=10)
                .map(|id| GameParticipant {
                    participant_id: id,
                    team_id: if id <= 5 { 100 } else { 200 },
                    ..GameParticipant::default()
                })
                .collect(),
            ..GameDetail::default()
        };
        let model = create_match_rp_index_model(
            Some(&MatchTimeline::default()),
            Some(&detail),
            MatchRpIndexOptions::default(),
        );
        assert!(matches!(
            model,
            MatchRpIndexModel::Unavailable {
                reason: RpIndexUnavailableReason::MissingTimeline,
                ..
            }
        ));
        let timeline = MatchTimeline {
            frames: vec![TimelineFrame {
                timestamp: Some(300_000.0),
                ..TimelineFrame::default()
            }],
            events: Vec::new(),
        };
        let model = create_match_rp_index_model(
            Some(&timeline),
            Some(&detail),
            MatchRpIndexOptions::default(),
        );
        assert!(matches!(
            model,
            MatchRpIndexModel::Unavailable {
                reason: RpIndexUnavailableReason::ShortGame,
                ..
            }
        ));
    }

    #[test]
    fn trend_labels_cover_documented_paths() {
        let rising: Vec<RpIndexPoint> = (0..=10).map(|m| point(m, 4.0 + m as f64 * 0.3)).collect();
        assert_eq!(
            create_rp_trend_label(&rising, Some(true)),
            "启动慢，但后面找回来了"
        );
        let flat: Vec<RpIndexPoint> = (0..=10).map(|m| point(m, 5.5)).collect();
        // 平坦 5.5 且获胜：不命中上升/下降/翻盘，final<=5.7 且均值<=5.8 → 为团队节奏做了牺牲
        assert_eq!(
            create_rp_trend_label(&flat, Some(true)),
            "为团队节奏做了牺牲"
        );
        // 平坦 5.5 且失败：旧 JS 不命中 final>=6 也不命中 trough/late 组合 → 逆风里一直在撑
        assert_eq!(create_rp_trend_label(&flat, Some(false)), "逆风里一直在撑");
        assert_eq!(
            create_rp_trend_label(&[], Some(false)),
            "整局被压得很难展开"
        );
        assert_eq!(create_rp_trend_label(&[], None), "稳稳当当不掉线");
    }

    #[test]
    fn helpers_match_legacy_semantics() {
        assert_eq!(format_rp_score(Some(6.74)), "6.7");
        assert_eq!(format_rp_score(None), "--");
        assert_eq!(
            split_into_thirds(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]),
            (vec![1.0, 2.0], vec![3.0, 4.0, 5.0], vec![6.0, 7.0])
        );
        assert_eq!(average(&[]), 5.0);
        assert_eq!(round_score(6.25), 6.3);
        let _ = GameStats::default();
        let _ = ParticipantTimeline::default();
    }

    #[test]
    fn objective_classification_matches_legacy() {
        let dragon = TimelineEvent {
            event_type: Some("ELITE_MONSTER_KILL".into()),
            monster_type: Some("DRAGON".into()),
            raw_event_json: Some(r#"{"monsterSubType":"ELDER_DRAGON"}"#.into()),
            ..TimelineEvent::default()
        };
        assert_eq!(
            classify_objective_event(&dragon),
            Some((ObjectiveKind::Elder, 1.3))
        );
        let baron = TimelineEvent {
            event_type: Some("ELITE_MONSTER_KILL".into()),
            monster_type: Some("BARON_NASHOR".into()),
            ..TimelineEvent::default()
        };
        assert_eq!(
            classify_objective_event(&baron),
            Some((ObjectiveKind::Baron, 1.3))
        );
        let champion = TimelineEvent {
            event_type: Some("CHAMPION_KILL".into()),
            ..TimelineEvent::default()
        };
        assert_eq!(classify_objective_event(&champion), None);
    }
}
