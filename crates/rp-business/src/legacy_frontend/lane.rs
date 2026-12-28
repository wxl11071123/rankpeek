//! 分路识别（旧 `services/matchTimelineChart.ts` 的 `resolveParticipantLane` 等函数移植）。
//!
//! 旧版识别顺序：
//! 1. `teamPosition` → `individualPosition` → `timeline.teamPosition` → `selectedPosition`；
//! 2. `timeline.rawLane`/`lane` + `rawRole`/`role`：BOTTOM + SUPPORT/DUO_SUPPORT → support，
//!    BOTTOM + DUO_CARRY/CARRY/SOLO/空 → bottom；
//! 3. 位置兜底：TOP/JUNGLE/MIDDLE/BOTTOM/UTILITY/SUPPORT/DUO_* 映射到五路。

use serde::{Deserialize, Serialize};

use super::types::{GameParticipant, ParticipantTimeline};

/// RP 指数使用的五路（旧 `ParticipantLane`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParticipantLane {
    /// 上路。
    Top,
    /// 打野。
    Jungle,
    /// 中路。
    Middle,
    /// 下路（ADC）。
    Bottom,
    /// 辅助。
    Support,
}

impl ParticipantLane {
    /// 旧版 `LANE_ORDER`。
    pub const ORDER: [ParticipantLane; 5] = [
        ParticipantLane::Top,
        ParticipantLane::Jungle,
        ParticipantLane::Middle,
        ParticipantLane::Bottom,
        ParticipantLane::Support,
    ];

    /// 小写字符串（等同旧 JS lane 值）。
    pub fn as_str(self) -> &'static str {
        match self {
            ParticipantLane::Top => "top",
            ParticipantLane::Jungle => "jungle",
            ParticipantLane::Middle => "middle",
            ParticipantLane::Bottom => "bottom",
            ParticipantLane::Support => "support",
        }
    }

    /// 顺序（旧 `LANE_ORDER.indexOf`）。
    pub fn order_index(self) -> usize {
        Self::ORDER
            .iter()
            .position(|lane| *lane == self)
            .unwrap_or(usize::MAX)
    }
}

/// 旧 `normalizePosition`：trim + 大写 + 空白/连字符转下划线。
pub fn normalize_position(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    let mut normalized = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_whitespace() || ch == '-' {
            normalized.push('_');
        } else {
            normalized.extend(ch.to_uppercase());
        }
    }
    Some(normalized)
}

/// 旧 `laneToMetric`。
pub fn lane_to_metric(value: Option<&str>) -> Option<ParticipantLane> {
    match value? {
        "TOP" => Some(ParticipantLane::Top),
        "JUNGLE" => Some(ParticipantLane::Jungle),
        "MIDDLE" | "MID" => Some(ParticipantLane::Middle),
        "BOTTOM" | "BOT" | "DUO_CARRY" => Some(ParticipantLane::Bottom),
        "UTILITY" | "SUPPORT" | "DUO_SUPPORT" => Some(ParticipantLane::Support),
        _ => None,
    }
}

/// 旧 `firstLaneAlias`：按顺序取第一个能识别的位置。
pub fn first_lane_alias(values: &[Option<&str>]) -> Option<ParticipantLane> {
    for value in values {
        let normalized = normalize_position(*value);
        if let Some(lane) = lane_to_metric(normalized.as_deref()) {
            return Some(lane);
        }
    }
    None
}

/// 旧 `resolveParticipantLane`。
pub fn resolve_participant_lane(participant: &GameParticipant) -> Option<ParticipantLane> {
    let timeline = &participant.timeline;
    let direct = first_lane_alias(&[
        participant.team_position.as_deref(),
        participant.individual_position.as_deref(),
        timeline.team_position.as_deref(),
        participant.selected_position.as_deref(),
    ]);
    if direct.is_some() {
        return direct;
    }

    let lane = normalize_position(timeline.raw_lane.as_deref().or(timeline.lane.as_deref()));
    let role = normalize_position(timeline.raw_role.as_deref().or(timeline.role.as_deref()));

    if matches!(lane.as_deref(), Some("BOTTOM") | Some("BOT")) {
        if matches!(role.as_deref(), Some("SUPPORT") | Some("DUO_SUPPORT")) {
            return Some(ParticipantLane::Support);
        }
        if matches!(
            role.as_deref(),
            Some("DUO_CARRY") | Some("CARRY") | Some("SOLO") | None
        ) {
            return Some(ParticipantLane::Bottom);
        }
    }

    if let Some(lane) = lane_to_metric(lane.as_deref()) {
        return Some(lane);
    }
    lane_to_metric(role.as_deref())
}

/// 便捷入口：直接对一个旧版 `ParticipantTimeline` 解析（测试/上层用）。
pub fn resolve_timeline_lane(timeline: &ParticipantTimeline) -> Option<ParticipantLane> {
    let participant = GameParticipant {
        timeline: timeline.clone(),
        ..GameParticipant::default()
    };
    resolve_participant_lane(&participant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn participant(team_position: Option<&str>, timeline: ParticipantTimeline) -> GameParticipant {
        GameParticipant {
            team_position: team_position.map(str::to_string),
            timeline,
            ..GameParticipant::default()
        }
    }

    #[test]
    fn normalizes_positions() {
        assert_eq!(normalize_position(Some(" mid ")), Some("MID".to_string()));
        assert_eq!(
            normalize_position(Some("duo-support")),
            Some("DUO_SUPPORT".to_string())
        );
        assert_eq!(normalize_position(Some("   ")), None);
        assert_eq!(normalize_position(None), None);
    }

    #[test]
    fn resolves_direct_positions_first() {
        let timeline = ParticipantTimeline {
            lane: Some("JUNGLE".into()),
            ..ParticipantTimeline::default()
        };
        assert_eq!(
            resolve_participant_lane(&participant(Some("MIDDLE"), timeline)).unwrap(),
            ParticipantLane::Middle
        );
    }

    #[test]
    fn resolves_bottom_support_and_carry() {
        let support = ParticipantTimeline {
            lane: Some("BOTTOM".into()),
            role: Some("DUO_SUPPORT".into()),
            ..ParticipantTimeline::default()
        };
        assert_eq!(
            resolve_participant_lane(&participant(None, support)).unwrap(),
            ParticipantLane::Support
        );
        let carry = ParticipantTimeline {
            lane: Some("BOTTOM".into()),
            role: Some("DUO_CARRY".into()),
            ..ParticipantTimeline::default()
        };
        assert_eq!(
            resolve_participant_lane(&participant(None, carry)).unwrap(),
            ParticipantLane::Bottom
        );
        let bottom_no_role = ParticipantTimeline {
            lane: Some("BOTTOM".into()),
            role: None,
            ..ParticipantTimeline::default()
        };
        assert_eq!(
            resolve_participant_lane(&participant(None, bottom_no_role)).unwrap(),
            ParticipantLane::Bottom
        );
    }

    #[test]
    fn resolves_fallback_lanes_and_role() {
        let top = ParticipantTimeline {
            lane: Some("TOP".into()),
            ..ParticipantTimeline::default()
        };
        assert_eq!(
            resolve_participant_lane(&participant(None, top)).unwrap(),
            ParticipantLane::Top
        );
        let utility = ParticipantTimeline {
            lane: Some("UTILITY".into()),
            ..ParticipantTimeline::default()
        };
        assert_eq!(
            resolve_participant_lane(&participant(None, utility)).unwrap(),
            ParticipantLane::Support
        );
        let unknown = ParticipantTimeline::default();
        assert_eq!(resolve_participant_lane(&participant(None, unknown)), None);
    }

    #[test]
    fn lane_order_matches_old_js() {
        assert_eq!(
            ParticipantLane::ORDER.map(ParticipantLane::as_str),
            ["top", "jungle", "middle", "bottom", "support"]
        );
        assert_eq!(ParticipantLane::Support.order_index(), 4);
    }
}
