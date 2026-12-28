//! OCR 与推荐（工位5）：模型/快照读取、卡牌识别、推荐排序、选牌状态。
//!
//! 迁移来源：旧版 RP 1.6.1 的 Electron 主进程 TypeScript（rankpeek-frontend/src/main/hextech/）。
//! 详细链路、文件清单与离线对拍路径见 docs/research/ocr-pipeline.md。
//!
//! 模块：
//! - modelpack：GBDT 推荐模型（RPPK v1）解析 / 树遍历 / 136 特征 / 批量打分（旧版 model/ 目录）；
//! - ocr：海斗强化标题识别（24x24 字分类器 + 切字 + 约束解码 + 闸门）；
//! - snapshot：推荐/OCR 快照清单的 serde 数据模型；
//! - sha256：零依赖 SHA-256（pack 与夹具校验）。

#![forbid(unsafe_code)]

pub mod combo;
pub mod equipment;
pub mod error;
pub mod modelpack;
pub mod ocr;
pub mod playstyle;
pub mod sha256;
pub mod snapshot;

pub use combo::{CardRecommendation, ComboEstimate, ComboLevel, ComboSnapshot, ItemRecommendation};
pub use equipment::{
    EnemyEquipmentRank, EquipmentCatalog, EquipmentShard, EquipmentVerification, ShardValidation,
};
pub use error::{OcrError, Result};
pub use ocr::{OcrModel, Recognizer, RgbaFrame, SlotImage, SlotLayout, StripGeometry};
pub use playstyle::{PairSnapshot, PlaystyleManifest, PlaystyleRecommendation, StyleEvidence};
