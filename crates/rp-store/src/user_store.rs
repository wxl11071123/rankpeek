//! 旧版 user-store JSON（用户标签/设置）的结构化解析与多副本合并。
//!
//! 旧版由 Java 后端 UserStoreService 写入（临时文件 + ATOMIC_MOVE），
//! 顶层结构见 UserStoreSnapshot.java：schemaVersion / settings / tagConfigs / metadata。
//! 这里用 serde 显式建模已知字段，并用 flatten 原样保留未知字段，保证迁移不丢信息。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::checksum::sha256_bytes;
use crate::error::{IoContext, JsonContext, Result, StoreError};

/// 旧版 user-store 顶层结构。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserStore {
    /// 结构版本，旧版固定为 1。
    #[serde(rename = "schemaVersion", default = "default_schema_version")]
    pub schema_version: i64,
    /// 设置（原样保留任意嵌套字段）。
    #[serde(default)]
    pub settings: Map<String, Value>,
    /// 用户标签配置。
    #[serde(rename = "tagConfigs", default)]
    pub tag_configs: Vec<TagConfig>,
    /// 元数据（createdAt / updatedAt 等）。
    #[serde(default)]
    pub metadata: Map<String, Value>,
    /// 未知顶层字段：原样保留，避免旧版新增字段在迁移中丢失。
    #[serde(flatten, default)]
    pub unknown: Map<String, Value>,
}

fn default_schema_version() -> i64 {
    1
}

impl Default for UserStore {
    fn default() -> Self {
        Self {
            schema_version: default_schema_version(),
            settings: Map::new(),
            tag_configs: Vec::new(),
            metadata: Map::new(),
            unknown: Map::new(),
        }
    }
}

impl UserStore {
    /// 从 JSON 字节解析（容忍未知字段）。
    pub fn from_json_bytes(bytes: &[u8]) -> serde_json::Result<Self> {
        serde_json::from_slice(bytes)
    }

    /// 从文件读取并解析。
    pub fn from_file(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).ctx(path)?;
        Self::from_json_bytes(&bytes).ctx(path)
    }

    /// 序列化为紧凑 JSON。
    pub fn to_json_string(&self) -> Result<String> {
        serde_json::to_string(self).map_err(|source| StoreError::Json {
            path: PathBuf::from("<memory>"),
            source,
        })
    }

    /// 序列化为带缩进的 JSON（迁移输出用，便于人工核对）。
    pub fn to_pretty_json_string(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|source| StoreError::Json {
            path: PathBuf::from("<memory>"),
            source,
        })
    }

    /// 全部标签 id（按原顺序，缺 id 的用空串占位）。
    pub fn tag_ids(&self) -> Vec<String> {
        self.tag_configs
            .iter()
            .map(|tag| tag.id.clone().unwrap_or_default())
            .collect()
    }

    /// 读取 settings.match.defaultQueueMode（旧版默认 0）。
    pub fn default_queue_mode(&self) -> Option<i64> {
        self.settings
            .get("match")
            .and_then(Value::as_object)
            .and_then(|match_settings| match_settings.get("defaultQueueMode"))
            .and_then(Value::as_i64)
    }

    /// 元数据里的 updatedAt（毫秒时间戳）。
    pub fn updated_at_ms(&self) -> Option<i64> {
        self.metadata.get("updatedAt").and_then(as_i64_loose)
    }

    /// 元数据里的 createdAt（毫秒时间戳）。
    pub fn created_at_ms(&self) -> Option<i64> {
        self.metadata.get("createdAt").and_then(as_i64_loose)
    }

    /// 结构自检：返回告警（不阻止迁移）。
    pub fn validate(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.schema_version != 1 {
            warnings.push(format!(
                "unexpected schemaVersion {} (supported: 1)",
                self.schema_version
            ));
        }
        let mut seen = BTreeSet::new();
        for (index, tag) in self.tag_configs.iter().enumerate() {
            match tag.id.as_deref() {
                Some(id) if !id.is_empty() => {
                    if !seen.insert(id.to_string()) {
                        warnings.push(format!("duplicate tag id '{id}' at index {index}"));
                    }
                }
                _ => warnings.push(format!("tag at index {index} has no id")),
            }
            if tag.name.as_deref().unwrap_or("").is_empty() {
                warnings.push(format!("tag '{:?}' has empty name", tag.id));
            }
            if let Some(condition) = &tag.condition {
                if let Some(kind) = condition.get("type").and_then(Value::as_str) {
                    if !KNOWN_CONDITION_TYPES.contains(&kind) {
                        warnings.push(format!(
                            "tag '{:?}' uses unknown condition type '{kind}' (kept as-is)",
                            tag.id
                        ));
                    }
                }
            }
        }
        warnings
    }
}

/// 旧版标签条件树的 type 取值（见 TagConfig.java:105-194）。
pub const KNOWN_CONDITION_TYPES: &[&str] = &[
    "and",
    "or",
    "not",
    "history",
    "currentQueue",
    "currentChampion",
];

/// 单个用户标签配置。已知字段显式建模，其余字段原样保留。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct TagConfig {
    /// 标签 id。
    #[serde(default)]
    pub id: Option<String>,
    /// 显示名称（支持 {N} 占位符）。
    #[serde(default)]
    pub name: Option<String>,
    /// 描述。
    #[serde(rename = "desc", default)]
    pub description: Option<String>,
    /// 是否正面标签。
    #[serde(default)]
    pub good: Option<bool>,
    /// 是否启用。
    #[serde(default)]
    pub enabled: Option<bool>,
    /// 是否默认标签。
    #[serde(rename = "isDefault", default)]
    pub is_default: Option<bool>,
    /// 条件树（整体按 Value 保留，避免把未来条件类型解析丢失）。
    #[serde(default)]
    pub condition: Option<Value>,
    /// 未知字段原样保留。
    #[serde(flatten, default)]
    pub unknown: Map<String, Value>,
}

impl TagConfig {
    /// 有效 id（缺省时为空串）。
    pub fn id_str(&self) -> &str {
        self.id.as_deref().unwrap_or("")
    }
}

/// 一份 user-store 副本（来源路径 + 原始哈希 + 解析结果）。
#[derive(Debug, Clone)]
pub struct UserStoreVariant {
    /// 文件路径。
    pub path: PathBuf,
    /// 原始字节 sha256。
    pub sha256: String,
    /// 原始字节数。
    pub bytes: u64,
    /// 解析后的结构。
    pub store: UserStore,
}

impl UserStoreVariant {
    /// 读取并解析一份副本；解析失败时返回错误（调用方可降级为告警）。
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path).ctx(path)?;
        let store = UserStore::from_json_bytes(&bytes).ctx(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            sha256: sha256_bytes(&bytes),
            bytes: bytes.len() as u64,
            store,
        })
    }

    /// 该副本的更新时间（毫秒）。
    pub fn updated_at_ms(&self) -> Option<i64> {
        self.store.updated_at_ms()
    }
}

/// 副本摘要（写进迁移报告，不含用户内容）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VariantSummary {
    /// 来源路径。
    pub path: String,
    /// 文件 sha256。
    pub sha256: String,
    /// 文件字节数。
    pub bytes: u64,
    /// schemaVersion。
    pub schema_version: i64,
    /// 标签数量。
    pub tag_count: usize,
    /// updatedAt（毫秒）。
    pub updated_at_ms: Option<i64>,
    /// 该副本的解析告警。
    pub warnings: Vec<String>,
}

/// 合并结果报告。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MergeReport {
    /// 参与合并的副本摘要（按新→旧排序）。
    pub variants: Vec<VariantSummary>,
    /// 合并后的标签 id 顺序。
    pub merged_tag_ids: Vec<String>,
    /// 合并后的 settings 顶层键。
    pub merged_settings_keys: Vec<String>,
    /// 合并告警。
    pub warnings: Vec<String>,
}

/// 多副本合并：settings/metadata 深合并（新副本优先、旧副本补缺），
/// tagConfigs 按 id 去重（新副本优先），未知字段原样保留。
pub fn merge_variants(variants: &[UserStoreVariant]) -> (UserStore, MergeReport) {
    let mut report = MergeReport::default();
    if variants.is_empty() {
        return (UserStore::default(), report);
    }

    // 新 → 旧；无 updatedAt 的排最后（但保持原有相对顺序，稳定排序）。
    let mut ordered: Vec<&UserStoreVariant> = variants.iter().collect();
    ordered.sort_by(|left, right| {
        let left_at = left.updated_at_ms();
        let right_at = right.updated_at_ms();
        match (left_at, right_at) {
            (Some(a), Some(b)) => b.cmp(&a),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });

    for variant in &ordered {
        let warnings = variant.store.validate();
        for warning in &warnings {
            report
                .warnings
                .push(format!("{}: {warning}", variant.path.display()));
        }
        report.variants.push(VariantSummary {
            path: variant.path.display().to_string(),
            sha256: variant.sha256.clone(),
            bytes: variant.bytes,
            schema_version: variant.store.schema_version,
            tag_count: variant.store.tag_configs.len(),
            updated_at_ms: variant.updated_at_ms(),
            warnings,
        });
    }

    let newest = ordered[0].store.clone();
    let mut merged = newest.clone();

    // 旧副本补缺：settings / unknown 深合并；metadata 单独处理。
    for older in ordered.iter().skip(1) {
        let mut settings_value = Value::Object(merged.settings.clone());
        deep_merge_newer_wins(
            &mut settings_value,
            &Value::Object(older.store.settings.clone()),
        );
        merged.settings = match settings_value {
            Value::Object(map) => map,
            _ => merged.settings,
        };

        let mut unknown_value = Value::Object(merged.unknown.clone());
        deep_merge_newer_wins(
            &mut unknown_value,
            &Value::Object(older.store.unknown.clone()),
        );
        merged.unknown = match unknown_value {
            Value::Object(map) => map,
            _ => merged.unknown,
        };

        let mut metadata_value = Value::Object(merged.metadata.clone());
        deep_merge_newer_wins(
            &mut metadata_value,
            &Value::Object(older.store.metadata.clone()),
        );
        merged.metadata = match metadata_value {
            Value::Object(map) => map,
            _ => merged.metadata,
        };

        merged.schema_version = merged.schema_version.max(older.store.schema_version);
    }

    // tagConfigs：新副本优先，按 id 去重；无 id 的按出现顺序全部保留。
    let mut tags: Vec<TagConfig> = Vec::new();
    let mut seen_ids: BTreeMap<String, usize> = BTreeMap::new();
    for variant in &ordered {
        for tag in &variant.store.tag_configs {
            let id = tag.id_str();
            if id.is_empty() {
                tags.push(tag.clone());
                continue;
            }
            if let Some(&existing_index) = seen_ids.get(id) {
                if tags[existing_index] != *tag {
                    report.warnings.push(format!(
                        "tag id '{id}' differs between variants; kept newest copy"
                    ));
                }
                continue;
            }
            seen_ids.insert(id.to_string(), tags.len());
            tags.push(tag.clone());
        }
    }
    merged.tag_configs = tags;

    // metadata 时间戳取极值：createdAt 最早、updatedAt 最新。
    let created = ordered
        .iter()
        .filter_map(|variant| variant.store.created_at_ms())
        .min();
    let updated = ordered
        .iter()
        .filter_map(|variant| variant.store.updated_at_ms())
        .max();
    if let Some(created) = created {
        merged
            .metadata
            .insert("createdAt".to_string(), Value::from(created));
    }
    if let Some(updated) = updated {
        merged
            .metadata
            .insert("updatedAt".to_string(), Value::from(updated));
    }

    report.merged_tag_ids = merged.tag_ids();
    report.merged_settings_keys = merged.settings.keys().cloned().collect();
    (merged, report)
}

/// 深合并：对象递归、base（新）优先，older 只补缺失键。
pub fn deep_merge_newer_wins(base: &mut Value, older: &Value) {
    if let (Value::Object(base_map), Value::Object(older_map)) = (base, older) {
        for (key, older_value) in older_map {
            match base_map.get_mut(key) {
                Some(base_value) => deep_merge_newer_wins(base_value, older_value),
                None => {
                    base_map.insert(key.clone(), older_value.clone());
                }
            }
        }
    }
}

fn as_i64_loose(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|raw| i64::try_from(raw).ok()))
        .or_else(|| value.as_str().and_then(|text| text.parse::<i64>().ok()))
}

/// 盘点旧数据根/Electron userData 下的 user-store 副本摘要（容错，不因坏文件失败）。
pub fn load_variant_summaries(old_root: &Path, electron_user_data: &Path) -> Vec<VariantSummary> {
    let candidates = [
        old_root.join("user-store").join("rankpeek-user-store.json"),
        electron_user_data
            .join("user-store")
            .join("rankpeek-user-store.json"),
        electron_user_data
            .join("local-data")
            .join("user-store")
            .join("rankpeek-user-store.json"),
    ];
    let mut summaries = Vec::new();
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        match UserStoreVariant::load(&path) {
            Ok(variant) => {
                let warnings = variant.store.validate();
                let updated_at_ms = variant.updated_at_ms();
                summaries.push(VariantSummary {
                    path: path.display().to_string(),
                    sha256: variant.sha256,
                    bytes: variant.bytes,
                    schema_version: variant.store.schema_version,
                    tag_count: variant.store.tag_configs.len(),
                    updated_at_ms,
                    warnings,
                });
            }
            Err(error) => summaries.push(VariantSummary {
                path: path.display().to_string(),
                sha256: String::new(),
                bytes: 0,
                schema_version: 0,
                tag_count: 0,
                updated_at_ms: None,
                warnings: vec![format!("parse failed: {error}")],
            }),
        }
    }
    summaries
}
