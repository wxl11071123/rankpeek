//! 旧版 Electron Local Storage（Chromium LevelDB）解析与设置迁移。
//!
//! Electron 的 localStorage 落在 userData/Local Storage/leveldb（LevelDB 格式），
//! 存的是 Chromium DOM Storage 的键值编码：
//! - 键：META:<origin> 为元数据；_<origin>\x00<localStorage key> 为实际值；
//! - 值：首字节为编码标记（0=UTF-16LE，1=Latin-1/UTF-8），其后为内容。
//!
//! 选型：rusty-leveldb 4.0.2（纯 Rust 的 LevelDB 读实现），只对“副本”打开，
//! 不碰旧目录；解析出主题/语言/悬浮窗/自动分析等设置，写入新存储的
//! settings/local-storage-settings.json（含默认值兜底与原始键值保留）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::checksum::{sha256_bytes, sha256_file};
use crate::error::{IoContext, JsonContext, Result, StoreError};

/// 相对 Electron userData 的 LevelDB 目录。
pub const LEVELDB_RELATIVE_DIR: &str = "Local Storage/leveldb";
/// 迁移输出文件名（写入新存储 settings/ 目录）。
pub const OUTPUT_FILE_NAME: &str = "local-storage-settings.json";
/// 输出结构版本。
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

/// 单个 LevelDB 文件信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageFile {
    /// 文件名。
    pub name: String,
    /// 字节数。
    pub bytes: u64,
}

/// 一条 localStorage 记录（已解码）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageEntry {
    /// Chromium origin（如 file:// 或 http://localhost:5173）。
    pub origin: String,
    /// localStorage 键名。
    pub key: String,
    /// 原始键字节（十六进制，诊断用）。
    pub raw_key_hex: String,
    /// 值编码类型：utf16 / latin1 / utf8 / empty / binary。
    pub value_kind: String,
    /// 原始值字节数。
    pub value_bytes: u64,
    /// 解码后的文本（二进制时为空）。
    pub text: String,
    /// 能解析成 JSON 时的结构化值。
    pub json: Option<Value>,
}

/// LevelDB 盘点结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageInventory {
    /// 目录是否存在。
    pub present: bool,
    /// 目录路径。
    pub directory: String,
    /// 目录内文件。
    pub files: Vec<LocalStorageFile>,
    /// 出现过的 origin（排序）。
    pub origins: Vec<String>,
    /// 实际记录（不含 META）。
    pub entries: Vec<LocalStorageEntry>,
    /// META 记录数量。
    pub meta_entries: u64,
    /// 告警。
    pub warnings: Vec<String>,
}

impl LocalStorageInventory {
    /// 按 origin 优先级取某个键的值：file:// 优先，其次其它 origin。
    pub fn find(&self, key: &str) -> Option<&LocalStorageEntry> {
        let mut best: Option<&LocalStorageEntry> = None;
        for entry in &self.entries {
            if entry.key != key {
                continue;
            }
            let better = match best {
                None => true,
                Some(current) => origin_priority(&entry.origin) >= origin_priority(&current.origin),
            };
            if better {
                best = Some(entry);
            }
        }
        best
    }

    /// 某前缀下所有键（按 origin 优先级排序后的并集）。
    pub fn find_prefix(&self, prefix: &str) -> Vec<&LocalStorageEntry> {
        let mut selected: BTreeMap<String, &LocalStorageEntry> = BTreeMap::new();
        for entry in &self.entries {
            if !entry.key.starts_with(prefix) {
                continue;
            }
            match selected.get(&entry.key) {
                Some(current)
                    if origin_priority(&current.origin) > origin_priority(&entry.origin) => {}
                _ => {
                    selected.insert(entry.key.clone(), entry);
                }
            }
        }
        selected.into_values().collect()
    }
}

fn origin_priority(origin: &str) -> u8 {
    if origin == "file://" || origin.starts_with("app://") {
        3
    } else if origin.is_empty() {
        1
    } else {
        2
    }
}

/// 旧版 Electron userData 下的 LevelDB 目录。
pub fn chromium_local_storage_dir(user_data_dir: &Path) -> PathBuf {
    user_data_dir.join(LEVELDB_RELATIVE_DIR)
}

/// 把 LevelDB 目录复制到 staging（只读打开副本，不碰旧目录）。
pub fn copy_leveldb_dir(source_dir: &Path, staging_dir: &Path) -> Result<()> {
    if staging_dir.exists() {
        fs::remove_dir_all(staging_dir).ctx(staging_dir)?;
    }
    fs::create_dir_all(staging_dir).ctx(staging_dir)?;
    let mut entries = fs::read_dir(source_dir)
        .ctx(source_dir)?
        .filter_map(|entry| entry.ok())
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let metadata = entry.metadata().ctx(&path)?;
        if !metadata.is_file() {
            continue;
        }
        let target = staging_dir.join(entry.file_name());
        fs::copy(&path, &target).ctx(&path)?;
    }
    Ok(())
}

/// 读取 LevelDB 目录（调用方应传入副本目录；rusty-leveldb 可能写恢复文件）。
pub fn read_local_storage(directory: &Path) -> Result<LocalStorageInventory> {
    let mut inventory = LocalStorageInventory {
        present: directory.is_dir(),
        directory: directory.display().to_string(),
        files: Vec::new(),
        origins: Vec::new(),
        entries: Vec::new(),
        meta_entries: 0,
        warnings: Vec::new(),
    };
    if !inventory.present {
        inventory
            .warnings
            .push("Electron Local Storage leveldb directory not found".to_string());
        return Ok(inventory);
    }

    let mut file_entries = fs::read_dir(directory)
        .ctx(directory)?
        .filter_map(|entry| entry.ok())
        .collect::<Vec<_>>();
    file_entries.sort_by_key(|entry| entry.file_name());
    for entry in file_entries {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_file() {
            inventory.files.push(LocalStorageFile {
                name: entry.file_name().to_string_lossy().to_string(),
                bytes: metadata.len(),
            });
        }
    }

    let options = rusty_leveldb::Options {
        create_if_missing: false,
        error_if_exists: false,
        paranoid_checks: false,
        ..rusty_leveldb::Options::default()
    };
    let mut database = rusty_leveldb::DB::open(directory, options).map_err(|status| {
        StoreError::InvalidData(format!(
            "failed to open Electron Local Storage LevelDB at {}: {status}",
            directory.display()
        ))
    })?;

    let mut iterator = database
        .new_iter()
        .map_err(|status| StoreError::InvalidData(format!("leveldb iterator failed: {status}")))?;
    use rusty_leveldb::LdbIterator;
    while let Some((raw_key, raw_value)) = iterator.next() {
        if raw_key.starts_with(b"META:") {
            inventory.meta_entries += 1;
            continue;
        }
        match parse_local_storage_key(&raw_key) {
            Some((origin, key)) => {
                let (value_kind, text, json) = decode_local_storage_value(&raw_value);
                inventory.entries.push(LocalStorageEntry {
                    origin,
                    key,
                    raw_key_hex: crate::checksum::to_hex(&raw_key),
                    value_kind,
                    value_bytes: raw_value.len() as u64,
                    text,
                    json,
                });
            }
            None => inventory.warnings.push(format!(
                "unrecognized localStorage key (hex): {}",
                crate::checksum::to_hex(&raw_key)
            )),
        }
    }
    let _ = database.close();

    inventory.entries.sort_by(|left, right| {
        left.origin
            .cmp(&right.origin)
            .then_with(|| left.key.cmp(&right.key))
    });
    let mut origins = BTreeMap::new();
    for entry in &inventory.entries {
        origins.insert(entry.origin.clone(), ());
    }
    inventory.origins = origins.into_keys().collect();
    Ok(inventory)
}

/// 复制 + 读取（对副本操作）。
pub fn read_local_storage_copy(
    source_dir: &Path,
    staging_dir: &Path,
) -> Result<LocalStorageInventory> {
    copy_leveldb_dir(source_dir, staging_dir)?;
    read_local_storage(staging_dir)
}

/// 解析 Chromium localStorage 键：_<origin>\x00<key>。
///
/// 本机实测（Electron 37/Chromium 138）：NUL 之后还有一个 0x01 前缀字节，
/// 形如 _file://\x00\x01rankpeek.privacyMode；解析时容忍并剥离这个前缀字节
/// （旧版本 Chromium 可能没有该字节，两种都兼容）。
pub fn parse_local_storage_key(raw: &[u8]) -> Option<(String, String)> {
    let rest = raw.strip_prefix(b"_").unwrap_or(raw);
    let separator = rest.iter().position(|byte| *byte == 0)?;
    let origin = String::from_utf8_lossy(&rest[..separator]).to_string();
    let mut key_bytes = &rest[separator + 1..];
    if key_bytes.first() == Some(&1) {
        key_bytes = &key_bytes[1..];
    }
    let key = String::from_utf8_lossy(key_bytes).to_string();
    if key.is_empty() {
        return None;
    }
    Some((origin, key))
}

/// 解码 Chromium localStorage 值：首字节 0=UTF-16LE，1=Latin-1，2=UTF-8。
pub fn decode_local_storage_value(raw: &[u8]) -> (String, String, Option<Value>) {
    if raw.is_empty() {
        return ("empty".to_string(), String::new(), None);
    }
    let (kind, payload) = match raw[0] {
        0 => ("utf16", &raw[1..]),
        1 => ("latin1", &raw[1..]),
        2 => ("utf8", &raw[1..]),
        _ => ("unknown", raw),
    };
    let text = match kind {
        "utf16" => {
            decode_utf16_le(payload).unwrap_or_else(|| String::from_utf8_lossy(payload).to_string())
        }
        "latin1" | "utf8" => String::from_utf8_lossy(payload).to_string(),
        _ => {
            if let Some(text) = std::str::from_utf8(raw).ok().map(str::to_string) {
                text
            } else {
                decode_utf16_le(raw).unwrap_or_else(|| format!("<binary:{} bytes>", raw.len()))
            }
        }
    };
    let kind = if kind == "unknown" {
        "binary".to_string()
    } else {
        kind.to_string()
    };
    let json = serde_json::from_str(&text).ok();
    (kind, text, json)
}

fn decode_utf16_le(bytes: &[u8]) -> Option<String> {
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]));
    let mut output = String::new();
    for decoded in char::decode_utf16(units) {
        match decoded {
            Ok(character) => output.push(character),
            Err(_) => return None,
        }
    }
    Some(output)
}

/// 迁移输出：结构化设置文件内容。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageSettings {
    /// 结构版本。
    pub schema_version: u32,
    /// 来源摘要。
    pub source: LocalStorageSource,
    /// 规范化后的设置（新 Rust 版读取）。
    pub settings: Map<String, Value>,
    /// 已知键的默认值（缺失时兜底）。
    pub defaults: Map<String, Value>,
    /// 本次实际应用了默认值的键路径。
    pub applied_defaults: Vec<String>,
    /// 原始键值（origin|key -> {kind, value}，原样保留，便于未来扩展）。
    pub raw: Map<String, Value>,
    /// 未映射到规范化设置的键。
    pub unmapped: Vec<String>,
    /// 告警。
    pub warnings: Vec<String>,
}

/// 来源摘要。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageSource {
    /// 目录路径。
    pub directory: String,
    /// 文件列表。
    pub files: Vec<LocalStorageFile>,
    /// origins。
    pub origins: Vec<String>,
    /// 记录数。
    pub entries: usize,
    /// META 数。
    pub meta_entries: u64,
}

/// 迁移结果报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalStorageMigrationReport {
    /// 源目录。
    pub source_dir: String,
    /// 输出路径。
    pub output_path: String,
    /// 输出 sha256。
    pub output_sha256: String,
    /// 输出字节数。
    pub output_bytes: u64,
    /// 本次是否跳过写入。
    pub skipped_write: bool,
    /// 记录数。
    pub entries: usize,
    /// META 数。
    pub meta_entries: u64,
    /// origins。
    pub origins: Vec<String>,
    /// 规范化设置顶层键。
    pub settings_keys: Vec<String>,
    /// 应用了默认值的键路径。
    pub applied_defaults: Vec<String>,
    /// 未映射键。
    pub unmapped: Vec<String>,
    /// 告警。
    pub warnings: Vec<String>,
}

/// 生成“可复现”的设置 JSON：source.directory 固定为逻辑路径（不含临时 staging 路径），
/// 保证迁移与校验两次读取得到完全相同的输出（幂等/校验和比对的前提）。
pub fn settings_json_for_migration(
    inventory: &LocalStorageInventory,
) -> Result<(LocalStorageSettings, String)> {
    let mut settings = build_settings(inventory);
    settings.source.directory = LEVELDB_RELATIVE_DIR.to_string();
    let mut text = serde_json::to_string_pretty(&settings).map_err(|source| StoreError::Json {
        path: PathBuf::from("<memory>"),
        source,
    })?;
    text.push('\n');
    Ok((settings, text))
}

/// 从 LevelDB 副本解析并生成设置文件；target_dir 通常是新存储的 settings/ 目录。
pub fn migrate_local_storage(
    source_dir: &Path,
    staging_dir: &Path,
    target_dir: &Path,
) -> Result<LocalStorageMigrationReport> {
    let inventory = read_local_storage_copy(source_dir, staging_dir)?;
    let (settings, text) = settings_json_for_migration(&inventory)?;
    let output_sha256 = sha256_bytes(text.as_bytes());
    let output_bytes = text.len() as u64;
    let output_path = target_dir.join(OUTPUT_FILE_NAME);
    let skipped_write =
        output_path.is_file() && sha256_file(&output_path).unwrap_or_default() == output_sha256;
    if !skipped_write {
        crate::migrate::write_text_atomic(&output_path, &text)?;
    }
    Ok(LocalStorageMigrationReport {
        source_dir: source_dir.display().to_string(),
        output_path: output_path.display().to_string(),
        output_sha256,
        output_bytes,
        skipped_write,
        entries: inventory.entries.len(),
        meta_entries: inventory.meta_entries,
        origins: inventory.origins.clone(),
        settings_keys: settings.settings.keys().cloned().collect(),
        applied_defaults: settings.applied_defaults.clone(),
        unmapped: settings.unmapped.clone(),
        warnings: inventory.warnings.clone(),
    })
}

/// 把 LevelDB 记录映射成新存储的设置结构。
pub fn build_settings(inventory: &LocalStorageInventory) -> LocalStorageSettings {
    let mut settings = Map::new();
    let mut raw = Map::new();
    let mut unmapped = Vec::new();
    let mut warnings = Vec::new();

    // 先低优先级 origin，后高优先级 origin，保证 file:// 覆盖 dev origin。
    let mut ordered = inventory.entries.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|entry| {
        (
            origin_priority(&entry.origin),
            entry.origin.clone(),
            entry.key.clone(),
        )
    });

    for entry in ordered {
        raw.insert(
            format!("{}|{}", entry.origin, entry.key),
            serde_json::json!({
                "kind": entry.value_kind,
                "value": entry.json.clone().unwrap_or_else(|| Value::String(entry.text.clone())),
            }),
        );
        match map_entry(entry) {
            Some((path, value)) => set_path(&mut settings, &path, value),
            None => {
                if !unmapped.contains(&entry.key) {
                    unmapped.push(entry.key.clone());
                }
            }
        }
    }

    let default_entries = default_settings();
    let mut applied_defaults = Vec::new();
    for (path, default) in &default_entries {
        if get_path(&settings, path).is_none() {
            set_path(&mut settings, path, default.clone());
            applied_defaults.push(path.join("."));
        }
    }
    let mut defaults = Map::new();
    for (path, default) in &default_entries {
        defaults.insert(path.join("."), default.clone());
    }

    if inventory.meta_entries == 0 {
        warnings
            .push("no META records found in LevelDB; origin list may be incomplete".to_string());
    }
    if !inventory.origins.iter().any(|origin| origin == "file://") {
        warnings.push(
            "no file:// origin found; production Local Storage values may be missing".to_string(),
        );
    }

    LocalStorageSettings {
        schema_version: SETTINGS_SCHEMA_VERSION,
        source: LocalStorageSource {
            directory: inventory.directory.clone(),
            files: inventory.files.clone(),
            origins: inventory.origins.clone(),
            entries: inventory.entries.len(),
            meta_entries: inventory.meta_entries,
        },
        settings,
        defaults,
        applied_defaults,
        raw,
        unmapped,
        warnings,
    }
}

fn map_entry(entry: &LocalStorageEntry) -> Option<(Vec<String>, Value)> {
    let key = entry.key.as_str();
    let text = entry.text.as_str();
    let json = entry.json.clone();
    let bool_value = || Value::Bool(text == "1" || text.eq_ignore_ascii_case("true"));

    match key {
        "rankpeek-theme" => {
            let theme = if text.to_ascii_lowercase().contains("light") {
                "light"
            } else {
                "dark"
            };
            Some((vec!["theme".to_string()], Value::String(theme.to_string())))
        }
        "rankpeek.locale" => {
            let locale = match text {
                "en-US" => "en-US",
                _ => "zh-CN",
            };
            Some((
                vec!["locale".to_string()],
                Value::String(locale.to_string()),
            ))
        }
        "rankpeek.privacyMode" => Some((
            vec!["privacy".to_string(), "mode".to_string()],
            bool_value(),
        )),
        "rankpeek.sidebarWidth" => {
            let width = text
                .parse::<f64>()
                .ok()
                .map(|value| value.round() as i64)
                .unwrap_or(252);
            let clamped = width.clamp(200, 340);
            Some((
                vec!["ui".to_string(), "sidebarWidth".to_string()],
                Value::from(clamped),
            ))
        }
        "hextech.inGamePanelPinned" | "rankpeek.hextech.inGamePanelPinned" => Some((
            vec![
                "ui".to_string(),
                "overlay".to_string(),
                "inGamePanelPinned".to_string(),
            ],
            bool_value(),
        )),
        "rankpeek.hextech.overlayAutoOpen" | "hextech.overlayAutoOpen" => Some((
            vec![
                "ui".to_string(),
                "overlay".to_string(),
                "autoOpen".to_string(),
            ],
            bool_value(),
        )),
        "rankpeek.hextech.champSelectAutoOpen" | "hextech.champSelectAutoOpen" => Some((
            vec![
                "ui".to_string(),
                "overlay".to_string(),
                "champSelectAutoOpen".to_string(),
            ],
            bool_value(),
        )),
        "hextech.contributeDialogSeen" | "rankpeek.hextech.contributeDialogSeen" => Some((
            vec![
                "ui".to_string(),
                "hextech".to_string(),
                "contributeDialogSeen".to_string(),
            ],
            bool_value(),
        )),
        "rankpeek:summoner:recent-lookups" => Some((
            vec![
                "ui".to_string(),
                "summoner".to_string(),
                "recentLookups".to_string(),
            ],
            json.unwrap_or(Value::Null),
        )),
        "rankpeek-assistant-view-v1" => Some((
            vec![
                "ui".to_string(),
                "champSelect".to_string(),
                "assistantView".to_string(),
            ],
            json.unwrap_or(Value::Null),
        )),
        "rankpeek.hextech.guide-drafts" => Some((
            vec![
                "ui".to_string(),
                "hextech".to_string(),
                "guideDrafts".to_string(),
            ],
            json.unwrap_or(Value::Null),
        )),
        "rankpeek.hextech.guide-author-draft" => Some((
            vec![
                "ui".to_string(),
                "hextech".to_string(),
                "guideAuthorDraft".to_string(),
            ],
            Value::String(text.to_string()),
        )),
        "rankpeek.cloud.installationId" => Some((
            vec!["cloud".to_string(), "installationId".to_string()],
            Value::String(text.to_string()),
        )),
        "rankpeek.cloud.dismissedAnnouncements" => Some((
            vec!["cloud".to_string(), "dismissedAnnouncements".to_string()],
            json.unwrap_or(Value::Null),
        )),
        "rankpeek.cloud.readAnnouncements" => Some((
            vec!["cloud".to_string(), "readAnnouncements".to_string()],
            json.unwrap_or(Value::Null),
        )),
        "rankpeek.aiAnalysisResults.v2" => Some((
            vec!["cache".to_string(), "aiAnalysisResults".to_string()],
            json.unwrap_or(Value::Null),
        )),
        "rankpeek.migration.defaultQueueMode.v1" => Some((
            vec!["migration".to_string(), "defaultQueueModeV1".to_string()],
            Value::String(text.to_string()),
        )),
        _ => map_prefixed_entry(entry),
    }
}

fn map_prefixed_entry(entry: &LocalStorageEntry) -> Option<(Vec<String>, Value)> {
    let rules: &[(&str, &[&str])] = &[
        (
            "rankpeek.home.aiCoachAutoAnalysis.",
            &["ui", "home", "aiCoachAutoAnalysis"],
        ),
        ("rankpeek.home.analysis.", &["ui", "home", "analysis"]),
        (
            "rankpeek.home.autoAnalysis.",
            &["ui", "home", "autoAnalysis"],
        ),
        ("rankpeek.home.fortune.", &["ui", "home", "fortune"]),
        (
            "rankpeek.gaming.pregameAutoAnalysis.",
            &["ai", "pregameAutoAnalysis"],
        ),
    ];
    for (prefix, base_path) in rules {
        if let Some(suffix) = entry.key.strip_prefix(prefix) {
            if suffix.is_empty() {
                return None;
            }
            let mut path = base_path
                .iter()
                .map(|segment| segment.to_string())
                .collect::<Vec<_>>();
            path.push(suffix.to_string());
            let value = if *prefix == "rankpeek.gaming.pregameAutoAnalysis." {
                Value::Bool(entry.text == "1" || entry.text.eq_ignore_ascii_case("true"))
            } else {
                entry
                    .json
                    .clone()
                    .unwrap_or(Value::String(entry.text.clone()))
            };
            return Some((path, value));
        }
    }
    None
}

fn default_settings() -> Vec<(Vec<String>, Value)> {
    let path = |segments: &[&str]| {
        segments
            .iter()
            .map(|segment| segment.to_string())
            .collect::<Vec<_>>()
    };
    vec![
        (path(&["theme"]), Value::String("dark".to_string())),
        (path(&["locale"]), Value::String("zh-CN".to_string())),
        (path(&["privacy", "mode"]), Value::Bool(false)),
        (path(&["ui", "sidebarWidth"]), Value::from(252)),
        (
            path(&["ui", "overlay", "inGamePanelPinned"]),
            Value::Bool(false),
        ),
        (path(&["ui", "overlay", "autoOpen"]), Value::Bool(false)),
        (
            path(&["ui", "overlay", "champSelectAutoOpen"]),
            Value::Bool(false),
        ),
    ]
}

fn set_path(target: &mut Map<String, Value>, path: &[String], value: Value) {
    if path.is_empty() {
        return;
    }
    if path.len() == 1 {
        target.insert(path[0].clone(), value);
        return;
    }
    let entry = target
        .entry(path[0].clone())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Some(map) = entry.as_object_mut() {
        set_path(map, &path[1..], value);
    }
}

fn get_path<'a>(target: &'a Map<String, Value>, path: &[String]) -> Option<&'a Value> {
    if path.is_empty() {
        return None;
    }
    let mut current = target.get(&path[0])?;
    for segment in &path[1..] {
        current = current.as_object()?.get(segment)?;
    }
    Some(current)
}

/// 读取输出文件（新存储侧消费用）。
pub fn load_settings_file(path: &Path) -> Result<LocalStorageSettings> {
    let bytes = fs::read(path).ctx(path)?;
    serde_json::from_slice(&bytes).ctx(path)
}
