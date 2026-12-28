//! 海斗强化标题识别：24x24 字分类器 + 切字 + 约束解码 + 闸门。
//!
//! 迁移自旧版 rankpeek-frontend/src/main/hextech/ 的 model.ts / pipeline.ts /
//! fuzzyDecode.ts / recognizer.ts（只保留纯计算部分，抓屏/主进程集成在工位4/6）。

pub mod frame;
pub mod fuzzy;
pub mod model;
pub mod pipeline;
pub mod recognizer;

pub use frame::{RgbaFrame, SlotImage, SlotLayout, StripGeometry};
pub use fuzzy::{align_name, score_fuzzy, AlignResult, FuzzyScored};
pub use model::{read_ocr_names, OcrModel, OcrNameDefinition};
pub use pipeline::{recognize_slots, strip_signature, GateInfo, SlotResult, StripResult};
pub use recognizer::Recognizer;
