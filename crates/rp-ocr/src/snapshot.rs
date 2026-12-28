//! 推荐/OCR 快照清单的 serde 数据模型。
//!
//! 对应旧版安装包 resources/public/ 下的清单文件：
//! - hextech-recommendation/recommendation-pack.json（v1/v2 格式与版本）
//! - hextech-recommendation/band-affinity.json（RPA3 乐队证据快照清单）
//! - hextech-recommendation/combo.bin 的 JSON 头（RPHT0001，gzip 后自描述）
//! - hextech-templates/manifest.json（强化名模板库）
//!
//! 二进制主体（combo.bin / band-affinity.bin / playstyle-augments.bin.gz / equipment/*.pack.gz）
//! 需要 zlib inflate，本轮只做清单与头部数据模型（见 docs/research/ocr-pipeline.md §9 待测）。

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::error::{OcrError, Result};

/// recommendation-pack.json。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RecommendationDescriptor {
    pub format: String,
    pub version: u64,
    pub patch: String,
}

impl RecommendationDescriptor {
    /// 从 JSON 字节解析。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }

    /// 是否受支持的 v1/v2 格式且字段合法。
    pub fn is_supported(&self) -> bool {
        matches!(
            self.format.as_str(),
            "rankpeek-recommendation-v1" | "rankpeek-recommendation-v2"
        ) && self.version > 0
            && !self.patch.is_empty()
    }
}

/// band-affinity.json（RPA3 快照清单）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BandAffinityManifest {
    pub version: u32,
    pub patch: String,
    pub catalog_sha256: String,
    pub base_snapshot_sha256: String,
    pub sha256: String,
    /// augmentId -> 稀有度（JSON 的 key 是字符串）。
    #[serde(default)]
    pub rarity: BTreeMap<String, u8>,
    pub bytes: u64,
    pub candidates: u64,
    pub pairs: u64,
}

impl BandAffinityManifest {
    /// 从 JSON 字节解析。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        Ok(serde_json::from_slice(bytes)?)
    }

    /// 稀有度查表。
    pub fn rarity_of(&self, augment_id: u32) -> Option<u8> {
        self.rarity.get(&augment_id.to_string()).copied()
    }
}

/// 强化名模板库 manifest.json。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TemplateManifest {
    pub font: String,
    pub size: u32,
    pub spacing: u32,
    pub render: String,
    pub count: u32,
    pub width: u32,
    pub height: u32,
    pub names: Vec<String>,
}

impl TemplateManifest {
    /// 从 JSON 字节解析并校验名字数/画布。
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let manifest: Self = serde_json::from_slice(bytes)?;
        if manifest.names.len() != manifest.count as usize {
            return Err(OcrError::TablesShape(format!(
                "模板 manifest 名字数 {} != count {}",
                manifest.names.len(),
                manifest.count
            )));
        }
        if manifest.width == 0 || manifest.height == 0 {
            return Err(OcrError::TablesShape("模板画布尺寸为 0".into()));
        }
        Ok(manifest)
    }

    /// 模板二进制应有的字节数（每张 width*height 的 u8）。
    pub fn expected_bytes(&self) -> u64 {
        self.width as u64 * self.height as u64 * self.count as u64
    }
}

/// combo.bin 头部里的一个数据段。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ComboSection {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub offset: u64,
    pub bytes: u64,
}

/// combo.bin 的 JSON 头（RPHT0001 解压后：8B magic + u32 头长 + JSON 头 + 紧排段）。
///
/// 字段名沿用旧版头部的 camelCase（generatedAt / augTierCuts）。
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComboSnapshotHeader {
    pub games: u64,
    pub generated_at: u64,
    pub champs: Vec<u32>,
    pub augs: Vec<u32>,
    pub items: Vec<u32>,
    pub sections: Vec<ComboSection>,
    /// 按游戏版本分的局数，如 {"16.20.824.8524": 1741523}。
    #[serde(default)]
    pub versions: BTreeMap<String, u64>,
    /// v2 可选：强化档位切点（x10000）。
    #[serde(default)]
    pub aug_tier_cuts: Vec<u32>,
    /// v2 可选：总玩家数（pickRate 分母）。
    #[serde(default)]
    pub players: Option<u64>,
}

/// combo.bin 魔数。
pub const COMBO_MAGIC: &[u8; 8] = b"RPHT0001";

impl ComboSnapshotHeader {
    /// 从**已解压**的 combo.bin 字节解析头（前 8 字节魔数 + u32 头长 + JSON）。
    pub fn parse_uncompressed(payload: &[u8]) -> Result<Self> {
        if payload.len() < 12 {
            return Err(OcrError::TablesShape("combo.bin 太短".into()));
        }
        if &payload[0..8] != COMBO_MAGIC {
            return Err(OcrError::TablesShape("combo.bin 魔数不对".into()));
        }
        let header_len = u32::from_le_bytes(payload[8..12].try_into().expect("4B")) as usize;
        let end = 12 + header_len;
        if end > payload.len() {
            return Err(OcrError::TablesShape("combo.bin 头长度越界".into()));
        }
        let header: Self = serde_json::from_slice(&payload[12..end])?;
        if !end.is_multiple_of(4) {
            return Err(OcrError::TablesShape(format!(
                "combo.bin 头部没有对齐到 4 字节（body={end}）"
            )));
        }
        Ok(header)
    }
}
