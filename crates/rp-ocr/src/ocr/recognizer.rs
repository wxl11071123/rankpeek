//! 识别门面：Recognizer::recognize(&RgbaFrame) -> RecognitionResult。
//!
//! 对应旧版 hextech/recognizer.ts 的核心路径（抓帧前置检查、光标 hover 跳过、WGC 帧源、
//! 缓存等属于主进程集成层，见 docs/research/ocr-pipeline.md §3.5；本层只做「帧 -> 结果」）。

use std::collections::HashMap;
use std::path::Path;

use rp_core::recognize::{CardRecognition, RecognitionResult};

use crate::error::{OcrError, Result};
use crate::ocr::frame::{RgbaFrame, SlotImage, SlotLayout};
use crate::ocr::model::{read_ocr_names, OcrModel};
use crate::ocr::pipeline::{recognize_slots, validate_model_input, StripResult};

/// 识别器：模型 + 候选名字表 + 卡位布局。
#[derive(Debug, Clone)]
pub struct Recognizer {
    model: OcrModel,
    names: Vec<String>,
    /// 名字 -> augmentId（同名不同 id 的歧义名不在表里）。
    definitions: HashMap<String, u32>,
    layout: SlotLayout,
}

impl Recognizer {
    /// 从模型目录（W1/b1/W2/b2/chars.json/names.json）与卡位布局构造。
    pub fn load(model_dir: &Path, layout: SlotLayout) -> Result<Self> {
        let model = OcrModel::load_dir(model_dir)?;
        validate_model_input(&model)?;
        let (names, definitions) = read_ocr_names(model_dir)?;
        if names.is_empty() {
            return Err(OcrError::ModelUnavailable("候选名字表为空".into()));
        }
        Ok(Self {
            model,
            names,
            definitions,
            layout,
        })
    }

    /// 用已有模型/名字表构造（测试与外部快照更新用）。
    pub fn from_parts(
        model: OcrModel,
        names: Vec<String>,
        definitions: HashMap<String, u32>,
        layout: SlotLayout,
    ) -> Result<Self> {
        validate_model_input(&model)?;
        if names.is_empty() {
            return Err(OcrError::ModelUnavailable("候选名字表为空".into()));
        }
        Ok(Self {
            model,
            names,
            definitions,
            layout,
        })
    }

    /// 卡位布局。
    pub fn layout(&self) -> &SlotLayout {
        &self.layout
    }

    /// 模型。
    pub fn model(&self) -> &OcrModel {
        &self.model
    }

    /// 候选名字表（随包 names.json 的顺序）。
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// 名字 -> augmentId。
    pub fn augment_id(&self, name: &str) -> Option<u32> {
        self.definitions.get(name).copied()
    }

    /// 识别一条 3/4 卡标题帧。
    ///
    /// 出错（帧尺寸与布局不符等）时返回空结果并保留 captured_at_unix_ms；
    /// 需要区分错误请用 [Recognizer::try_recognize]。
    pub fn recognize(&self, frame: &RgbaFrame) -> RecognitionResult {
        match self.try_recognize(frame) {
            Ok(result) => result,
            Err(_) => RecognitionResult {
                cards: Vec::new(),
                captured_at_unix_ms: frame.captured_at_unix_ms,
            },
        }
    }

    /// 识别（错误可见）。
    pub fn try_recognize(&self, frame: &RgbaFrame) -> Result<RecognitionResult> {
        let slots = frame.slice_slots(&self.layout)?;
        let strip = self.recognize_slots(&slots)?;
        Ok(self.to_recognition_result(&strip, frame.captured_at_unix_ms))
    }

    /// 静帧签名：同一帧重复调用返回相同字符串，可据此跳过重复识别。
    pub fn frame_signature(&self, frame: &RgbaFrame) -> Result<String> {
        let slots = frame.slice_slots(&self.layout)?;
        Ok(crate::ocr::pipeline::strip_signature(&slots))
    }

    /// 直接识别已切好的卡位（工位4 若已按几何切好可走这里）。
    pub fn recognize_slots(&self, slots: &[SlotImage]) -> Result<StripResult> {
        recognize_slots(&self.model, slots, &self.names)
    }

    /// StripResult -> 共享契约 RecognitionResult。
    fn to_recognition_result(
        &self,
        strip: &StripResult,
        captured_at_unix_ms: u64,
    ) -> RecognitionResult {
        let mut cards = Vec::new();
        for (index, slot) in strip.slots.iter().enumerate() {
            let Some(name) = slot.name.as_ref() else {
                continue;
            };
            // 置信度：平均每字概率 exp(avg logP)，裁剪到 0..1。
            let confidence = slot
                .score
                .map(|score| score.exp().clamp(0.0, 1.0) as f32)
                .unwrap_or(0.0);
            cards.push(CardRecognition {
                slot: index as u8,
                augment_id: self.augment_id(name).map(|id| id.to_string()),
                name: Some(name.clone()),
                confidence,
            });
        }
        RecognitionResult {
            cards,
            captured_at_unix_ms,
        }
    }
}
