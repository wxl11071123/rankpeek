//! 推荐结果契约（工位5 产出）。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Recommendation {
    pub augment_id: String,
    pub name: String,
    pub score: f64,
    /// 1 为最推荐。
    pub rank: u32,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecommendationList {
    pub items: Vec<Recommendation>,
    /// 推荐上下文摘要（英雄、阶段、版本等），用于对拍复现。
    pub context: String,
    pub created_at_unix_ms: u64,
}
