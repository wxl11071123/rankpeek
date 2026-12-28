//! 模拟数据：今晚没有真实对局，用 Mock 数据驱动 overlay 验收。
//!
//! 数据全部复用 rp-core 共享类型（RecognitionResult / CardRecognition /
//! RecommendationList / ClientSnapshot），只有选人 BP 面板是 overlay 本地占位类型。

use rp_core::client::{ClientSnapshot, ConnectionState, SummonerInfo};
use rp_core::game::GameflowPhase;
use rp_core::recognize::{CardRecognition, RecognitionResult};
use rp_core::recommend::{Recommendation, RecommendationList};

use rp_core::champ_select::{
    ChampSelectAction, ChampSelectBans, ChampSelectPlayer, ChampSelectSnapshot,
};

use crate::input::OverlayInput;
use crate::state::OverlayState;

/// Mock 强化（id, 名称, 推荐分, 胜率, 选取率, 推荐理由）。
const MOCK_AUGMENTS: [(&str, &str, f64, &str, &str, &str); 6] = [
    (
        "aug_double_ult",
        "双重大招",
        96.5,
        "58.2%",
        "31.4%",
        "海斗三件套联动",
    ),
    (
        "aug_blade_dance",
        "剑舞",
        88.1,
        "55.7%",
        "24.8%",
        "攻速流核心",
    ),
    (
        "aug_magic_missile",
        "魔法飞弹",
        84.7,
        "54.3%",
        "22.1%",
        "远程消耗稳定",
    ),
    (
        "aug_colossus",
        "巨像勇气",
        79.3,
        "53.1%",
        "18.6%",
        "前排承伤",
    ),
    (
        "aug_snowball",
        "雪球达人",
        74.8,
        "52.4%",
        "16.9%",
        "开团/追击",
    ),
    (
        "aug_ultimate_hunter",
        "终极猎手",
        68.2,
        "51.0%",
        "13.2%",
        "大招流备选",
    ),
];

/// 构造一个选人玩家（cell_id 与 champion_id 一致，便于 Mock 阅读）。
fn player(cell_id: i32, champion_id: i32, position: &str) -> ChampSelectPlayer {
    ChampSelectPlayer {
        cell_id,
        champion_id,
        champion_pick_intent: champion_id,
        assigned_position: position.to_string(),
        team: 1,
        summoner_id: 1000 + cell_id as u64,
    }
}

/// Mock 数据工厂。
pub struct Mock;

impl Mock {
    /// 构造 N 张卡的识别结果（slot 从 0 开始，置信度递减）。
    pub fn recognition(cards: usize) -> RecognitionResult {
        let cards = cards.clamp(1, MOCK_AUGMENTS.len());
        let mut result = Vec::with_capacity(cards);
        for (slot, (id, name, _, _, _, _)) in MOCK_AUGMENTS.iter().take(cards).enumerate() {
            result.push(CardRecognition {
                slot: slot as u8,
                augment_id: Some(id.to_string()),
                name: Some(name.to_string()),
                confidence: [0.94, 0.89, 0.86, 0.81, 0.78, 0.74][slot],
            });
        }
        RecognitionResult {
            cards: result,
            captured_at_unix_ms: rp_core::now_unix_ms(),
        }
    }

    /// 构造 N 条推荐（rank 从 1 开始）。
    pub fn recommendations(cards: usize) -> RecommendationList {
        let cards = cards.clamp(1, MOCK_AUGMENTS.len());
        let mut items = Vec::with_capacity(cards);
        for (slot, (id, name, score, win_rate, pick_rate, reason)) in
            MOCK_AUGMENTS.iter().take(cards).enumerate()
        {
            items.push(Recommendation {
                augment_id: id.to_string(),
                name: name.to_string(),
                score: *score,
                rank: (slot + 1) as u32,
                reasons: vec![
                    format!("胜率 {win_rate}"),
                    format!("选取率 {pick_rate}"),
                    reason.to_string(),
                ],
            });
        }
        RecommendationList {
            items,
            context: format!("海斗 · 16.23 · {} 选一", cards),
            created_at_unix_ms: rp_core::now_unix_ms(),
        }
    }

    /// 构造选人 BP 快照（复用 rp-core 共享类型）。
    pub fn champ_select() -> ChampSelectSnapshot {
        let my_team = vec![
            player(1, 1, "top"),
            player(2, 2, "jungle"),
            player(3, 3, "mid"),
            player(4, 4, "adc"),
            player(5, 5, "support"),
        ];
        let their_team = vec![
            player(11, 11, "top"),
            player(12, 12, "jungle"),
            player(13, 13, "mid"),
            player(14, 14, "adc"),
            player(15, 15, "support"),
        ];
        let actions = vec![
            ChampSelectAction {
                id: 1,
                actor_cell_id: 1,
                champion_id: 1,
                action_type: "pick".to_string(),
                completed: true,
                is_in_progress: false,
                is_ally_action: true,
                pick_turn: 1,
            },
            ChampSelectAction {
                id: 2,
                actor_cell_id: 2,
                champion_id: 2,
                action_type: "pick".to_string(),
                completed: true,
                is_in_progress: false,
                is_ally_action: true,
                pick_turn: 2,
            },
            ChampSelectAction {
                id: 3,
                actor_cell_id: 3,
                champion_id: 3,
                action_type: "pick".to_string(),
                completed: false,
                is_in_progress: true,
                is_ally_action: true,
                pick_turn: 3,
            },
        ];
        ChampSelectSnapshot {
            bench: vec![],
            local_player_cell_id: 3,
            my_team,
            their_team,
            bans: ChampSelectBans {
                my_team: vec![16, 17],
                their_team: vec![18, 19],
                num_bans: 10,
            },
            actions,
            timer_phase: "BAN_PICK".to_string(),
            adjusted_time_left_ms: 18_000,
            is_pick_in_progress: true,
        }
    }

    /// 构造客户端快照。
    pub fn client(phase: GameflowPhase) -> ClientSnapshot {
        ClientSnapshot {
            state: ConnectionState::Connected,
            summoner: Some(SummonerInfo {
                display_name: "RankPeek#Mock".to_string(),
                level: 512,
                puuid: "mock-puuid-0000".to_string(),
                summoner_id: 4242,
                game_name: "RankPeek".to_string(),
                tag_line: "Mock".to_string(),
                profile_icon_id: 7244,
            }),
            phase,
            last_error: None,
            updated_at_unix_ms: rp_core::now_unix_ms(),
            connection_attempts: 0,
            lcu_pid: Some(4242),
            port: Some(1),
            revision: 1,
            queue_id: Some(2400),
            game_mode: None,
            live_champion_id: None,
            champ_select: None,
            ranked: Vec::new(),
        }
    }

    /// 按状态构造完整输入快照。
    pub fn input(state: OverlayState) -> OverlayInput {
        let (phase, cards, with_champ_select) = match state {
            OverlayState::Hidden => (GameflowPhase::None, 0, false),
            OverlayState::ChampSelect => (GameflowPhase::ChampSelect, 0, true),
            OverlayState::InGameThree | OverlayState::TabPeek => {
                (GameflowPhase::InProgress, 3, false)
            }
            OverlayState::InGameFour => (GameflowPhase::InProgress, 4, false),
        };
        let mut client = Self::client(phase);
        if with_champ_select {
            client.champ_select = Some(Self::champ_select());
        }
        OverlayInput {
            haidou: None,
            client,
            recognition: if cards > 0 {
                Some(Self::recognition(cards))
            } else {
                None
            },
            recommendations: if cards > 0 || with_champ_select {
                Some(Self::recommendations(if with_champ_select {
                    3
                } else {
                    cards
                }))
            } else {
                None
            },
            champ_select: if with_champ_select {
                Some(Self::champ_select())
            } else {
                None
            },
            updated_at_unix_ms: rp_core::now_unix_ms(),
        }
    }

    /// 自动演示（--demo）的状态顺序。
    pub fn demo_sequence() -> [OverlayState; 4] {
        [
            OverlayState::ChampSelect,
            OverlayState::InGameThree,
            OverlayState::InGameFour,
            OverlayState::TabPeek,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognition_has_expected_slots() {
        let result = Mock::recognition(4);
        assert_eq!(result.cards.len(), 4);
        assert_eq!(result.cards[0].slot, 0);
        assert_eq!(result.cards[3].slot, 3);
        assert!(result.cards[0].confidence > result.cards[3].confidence);
    }

    #[test]
    fn recommendations_ranked() {
        let list = Mock::recommendations(3);
        assert_eq!(list.items.len(), 3);
        assert_eq!(list.items[0].rank, 1);
        assert!(list.items[0].score >= list.items[2].score);
    }

    #[test]
    fn input_matches_state() {
        let three = Mock::input(OverlayState::InGameThree);
        assert_eq!(three.card_count(), 3);
        assert_eq!(three.client.phase, GameflowPhase::InProgress);
        let four = Mock::input(OverlayState::InGameFour);
        assert_eq!(four.card_count(), 4);
        let select = Mock::input(OverlayState::ChampSelect);
        assert!(select.champ_select.is_some());
        assert_eq!(select.client.phase, GameflowPhase::ChampSelect);
        let hidden = Mock::input(OverlayState::Hidden);
        assert_eq!(hidden.card_count(), 0);
    }

    #[test]
    fn recommendation_lookup_by_augment() {
        let input = Mock::input(OverlayState::InGameThree);
        let card = input.card(0).expect("card 0");
        let recommendation = input
            .recommendation_for(card.augment_id.as_deref())
            .expect("recommendation");
        assert_eq!(recommendation.rank, 1);
        assert_eq!(input.top_recommendations(2).len(), 2);
    }
}
