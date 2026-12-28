//! The parent owns LCU access. Haidou only needs the hero, settings and a
//! team summary. Its child owns capture, OCR and the local recommendation state.
//! The remaining optional payloads are used by legacy IPC and offline demos.

use rp_core::champ_select::ChampSelectSnapshot;
use rp_core::client::ClientSnapshot;
use rp_core::recognize::{CardRecognition, RecognitionResult};
use rp_core::recommend::{Recommendation, RecommendationList};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HaidouInput {
    pub bench: Vec<u16>,
    pub analysis: BpTeam,
    pub show_admin: bool,
    pub champion: u16,
    pub capture: bool,
    pub weights: rp_recommend::Weights,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BpTeam {
    pub players: Vec<BpRow>,
    pub summary: String,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BpRow {
    #[serde(default)]
    pub can_lookup: bool,
    pub me: bool,
    pub name: String,
    pub grade: String,
    pub note: String,
}
/// overlay 的完整只读输入快照。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayInput {
    pub haidou: Option<HaidouInput>,
    /// rp-client 连接/阶段快照。
    pub client: ClientSnapshot,
    /// rp-ocr 识别结果（局内三/四卡）。
    pub recognition: Option<RecognitionResult>,
    /// 推荐结果（局内强化推荐 / 选人推荐）。
    pub recommendations: Option<RecommendationList>,
    /// 选人 BP 快照（rp-core 共享类型）。
    pub champ_select: Option<ChampSelectSnapshot>,
    /// 本快照更新时间（Unix 毫秒）。
    pub updated_at_unix_ms: u64,
}

impl OverlayInput {
    /// 识别到的卡牌数量。
    pub fn card_count(&self) -> usize {
        self.recognition
            .as_ref()
            .map(|result| result.cards.len())
            .unwrap_or(0)
    }

    /// 按界面槽位取卡牌。
    pub fn card(&self, slot: u8) -> Option<&CardRecognition> {
        self.recognition
            .as_ref()
            .and_then(|result| result.cards.iter().find(|card| card.slot == slot))
    }

    /// 按 augment_id 找推荐项。
    pub fn recommendation_for(&self, augment_id: Option<&str>) -> Option<&Recommendation> {
        let augment_id = augment_id?;
        self.recommendations
            .as_ref()
            .and_then(|list| list.items.iter().find(|item| item.augment_id == augment_id))
    }

    /// 取前 N 条推荐（按 rank 升序）。
    pub fn top_recommendations(&self, limit: usize) -> Vec<&Recommendation> {
        let mut items: Vec<&Recommendation> = self
            .recommendations
            .as_ref()
            .map(|list| list.items.iter().collect())
            .unwrap_or_default();
        items.sort_by_key(|item| item.rank);
        items.truncate(limit);
        items
    }

    /// 推荐上下文摘要。
    pub fn context(&self) -> &str {
        self.recommendations
            .as_ref()
            .map(|list| list.context.as_str())
            .unwrap_or("")
    }

    /// 识别结果是否过期（超过 max_age_ms 视为旧帧）。
    pub fn is_stale(&self, now_unix_ms: u64, max_age_ms: u64) -> bool {
        if self.updated_at_unix_ms == 0 {
            return true;
        }
        now_unix_ms.saturating_sub(self.updated_at_unix_ms) > max_age_ms
    }

    /// 单行 JSON 摘要（日志/验收）。
    pub fn to_json(&self) -> String {
        format!(
            "{{\"phase\":\"{}\",\"connected\":{},\"cards\":{},\"recommendations\":{},\"champ_select\":{},\"updated_at\":{}}}",
            self.client.phase.as_lcu(),
            self.client.state.is_connected(),
            self.card_count(),
            self.recommendations
                .as_ref()
                .map(|list| list.items.len())
                .unwrap_or(0),
            self.champ_select.is_some(),
            self.updated_at_unix_ms
        )
    }
}
