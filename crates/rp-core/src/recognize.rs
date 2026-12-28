//! 识别结果契约（工位5 产出，界面与推荐消费）。

use serde::{Deserialize, Serialize};

/// 单张卡牌/海克斯的识别结果。slot 为界面位置（0 起）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardRecognition {
    pub slot: u8,
    pub augment_id: Option<String>,
    pub name: Option<String>,
    pub confidence: f32,
}

/// 一帧的识别结果；空帧也保留记录，方便对拍漏识别。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RecognitionResult {
    pub cards: Vec<CardRecognition>,
    pub captured_at_unix_ms: u64,
}

impl RecognitionResult {
    pub fn is_empty(&self) -> bool {
        self.cards.is_empty()
    }
}
