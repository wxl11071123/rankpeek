//! 旧版本地布局的读写：读取旧数据包、校验并原子安装新包、持久化下载状态。
//!
//! 布局与旧 Java 完全一致（见模块文档），因此：
//! - 新 Rust 版可以**直接读**旧用户目录里的数据包（离线复验）；
//! - 安装写出的目录旧版也能继续读（升级/回滚共存）。
//!
//! 安装流程复刻旧版 `AramggBundleService.install`：先整包写 `.staging`，再逐文件替换，
//! 最后删除本版没有的旧矩阵文件；任何一步失败都不会清空已有数据。

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

use super::model::{Bundle, BundleManifest, BundleState};
use super::parse::{
    parse_bundle_value, parse_champion_matrix, parse_champions_file, parse_definitions_file,
    parse_global_stats_file,
};
use super::ParseError;

/// 状态文件名。
pub const STATE_FILE: &str = "bundle-state.json";
/// 版本文件名。
pub const VERSION_FILE: &str = "data-version.txt";
/// 强化定义文件名。
pub const DEFINITIONS_FILE: &str = "definitions.json";
/// 全局榜文件名。
pub const GLOBAL_STATS_FILE: &str = "global-stats.json";
/// 英雄榜文件名。
pub const CHAMPIONS_FILE: &str = "champions.json";
/// 矩阵目录名。
pub const MATRIX_DIR: &str = "matrix";
/// 安装暂存目录名。
pub const STAGING_DIR: &str = ".staging";

/// 数据包读写错误。
#[derive(Debug, Error)]
pub enum StoreError {
    /// 本地没有任何数据包。
    #[error("bundle is not installed at {0}")]
    NotInstalled(String),
    /// 文件 IO 错误。
    #[error("io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: io::Error,
    },
    /// 完整性校验失败（bytes / sha256 / gzip）。
    #[error("integrity check failed: {0}")]
    Integrity(String),
    /// 数据包内容非法（JSON / 空包）。
    #[error("invalid bundle: {0}")]
    InvalidBundle(String),
    /// 版本号为空。
    #[error("bundle version is empty")]
    EmptyVersion,
}

impl StoreError {
    fn io(path: &Path, source: io::Error) -> Self {
        Self::Io {
            path: path.to_string_lossy().into_owned(),
            source,
        }
    }
}

impl From<ParseError> for StoreError {
    fn from(error: ParseError) -> Self {
        Self::InvalidBundle(error.to_string())
    }
}

/// 安装结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    /// 安装的版本。
    pub version: String,
    /// 强化定义条数。
    pub definitions: usize,
    /// 全局榜条数。
    pub global_stats: usize,
    /// 英雄榜条数。
    pub champion_stats: usize,
    /// 矩阵文件数。
    pub matrices: usize,
    /// 删除的旧版本矩阵文件数。
    pub removed_stale_matrices: usize,
    /// 整包字节数（安装入口传入的原始字节）。
    pub bytes: u64,
}

/// 从磁盘读出的数据包 + 非致命告警。
#[derive(Debug, Clone)]
pub struct LoadedBundle {
    /// 解析后的数据包。
    pub bundle: Bundle,
    /// 解析过程中跳过的文件/字段（旧版同口径：降级为空，不整体失败）。
    pub warnings: Vec<String>,
}

/// 海斗自采数据包的本地存储（旧版布局）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleStore {
    base_dir: PathBuf,
}

impl BundleStore {
    /// 指定数据包目录（通常是 `<dataRoot>/hextech/aramgg`）。
    pub fn new(base_dir: impl Into<PathBuf>) -> Self {
        Self {
            base_dir: base_dir.into(),
        }
    }

    /// 数据包目录。
    pub fn base_dir(&self) -> &Path {
        &self.base_dir
    }

    /// 状态文件路径。
    pub fn state_path(&self) -> PathBuf {
        self.base_dir.join(STATE_FILE)
    }

    /// 版本文件路径。
    pub fn version_path(&self) -> PathBuf {
        self.base_dir.join(VERSION_FILE)
    }

    /// 矩阵目录。
    pub fn matrix_dir(&self) -> PathBuf {
        self.base_dir.join(MATRIX_DIR)
    }

    /// 本地是否已安装数据包（旧版 `hasLocalData`：有 definitions.json 或至少一个矩阵文件）。
    pub fn is_installed(&self) -> bool {
        self.base_dir.join(DEFINITIONS_FILE).is_file() || self.matrix_file_count() > 0
    }

    /// 已落盘的矩阵文件数。
    pub fn matrix_file_count(&self) -> usize {
        let dir = self.matrix_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .count()
    }

    /// 读取下载状态；文件缺失/损坏时返回默认值，并尽量从 `data-version.txt` 补齐版本。
    pub fn load_state(&self) -> BundleState {
        let mut state = match fs::read_to_string(self.state_path()) {
            Ok(raw) => serde_json::from_str::<BundleState>(&raw).unwrap_or_default(),
            Err(_) => BundleState::default(),
        };
        if state.local_version.is_none() {
            if let Ok(raw) = fs::read_to_string(self.version_path()) {
                let version = raw.trim();
                if !version.is_empty() {
                    state.local_version = Some(version.to_string());
                }
            }
        }
        if state.matrices == 0 {
            state.matrices = self.matrix_file_count();
        }
        state
    }

    /// 原子写入下载状态（先写临时文件再 rename）。
    pub fn save_state(&self, state: &BundleState) -> Result<(), StoreError> {
        fs::create_dir_all(&self.base_dir)
            .map_err(|error| StoreError::io(&self.base_dir, error))?;
        let bytes = serde_json::to_vec_pretty(state)
            .map_err(|error| StoreError::InvalidBundle(error.to_string()))?;
        let path = self.state_path();
        write_atomic(&path, &bytes).map_err(|error| StoreError::io(&path, error))
    }

    /// 读取并解析本地数据包（离线路径；不联网）。
    pub fn load(&self) -> Result<LoadedBundle, StoreError> {
        if !self.is_installed() {
            return Err(StoreError::NotInstalled(
                self.base_dir.to_string_lossy().into_owned(),
            ));
        }
        let mut warnings = Vec::new();
        let version = match fs::read_to_string(self.version_path()) {
            Ok(raw) => raw.trim().to_string(),
            Err(_) => {
                warnings.push(format!("缺少 {VERSION_FILE}，版本号按空处理"));
                String::new()
            }
        };
        let definitions = match read_text(&self.base_dir.join(DEFINITIONS_FILE)) {
            Some(raw) => match parse_definitions_file(&raw) {
                Ok(definitions) => definitions,
                Err(error) => {
                    warnings.push(format!("{DEFINITIONS_FILE} 解析失败: {error}"));
                    Default::default()
                }
            },
            None => Default::default(),
        };
        let (global_stats, stats_date) = match read_text(&self.base_dir.join(GLOBAL_STATS_FILE)) {
            Some(raw) => match parse_global_stats_file(&raw) {
                Ok((stats, date)) => (stats, date),
                Err(error) => {
                    warnings.push(format!("{GLOBAL_STATS_FILE} 解析失败: {error}"));
                    (Vec::new(), None)
                }
            },
            None => (Vec::new(), None),
        };
        let champions = match read_text(&self.base_dir.join(CHAMPIONS_FILE)) {
            Some(raw) => match parse_champions_file(&raw) {
                Ok(champions) => champions,
                Err(error) => {
                    warnings.push(format!("{CHAMPIONS_FILE} 解析失败: {error}"));
                    Default::default()
                }
            },
            None => Default::default(),
        };
        let mut matrices = std::collections::BTreeMap::new();
        if let Ok(entries) = fs::read_dir(self.matrix_dir()) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                    continue;
                };
                let Ok(champion_id) = stem.parse::<u64>() else {
                    warnings.push(format!("忽略非法矩阵文件名: {}", path.display()));
                    continue;
                };
                let Some(raw) = read_text(&path) else {
                    warnings.push(format!("读取矩阵失败: {}", path.display()));
                    continue;
                };
                match parse_champion_matrix(&raw, champion_id) {
                    Ok(matrix) => {
                        matrices.insert(champion_id, matrix);
                    }
                    Err(error) => {
                        warnings.push(format!("矩阵 {} 解析失败: {error}", path.display()))
                    }
                }
            }
        }
        let mut champion_ids = champions.champion_ids;
        if champion_ids.is_empty() {
            champion_ids = matrices.keys().copied().collect();
        }
        let bundle = Bundle {
            version,
            stats_date,
            definitions,
            global_stats,
            champion_stats: champions.stats,
            champion_ids,
            matrices,
        };
        if bundle.is_empty() {
            return Err(StoreError::InvalidBundle(
                "本地数据包没有任何可用数据".to_string(),
            ));
        }
        Ok(LoadedBundle { bundle, warnings })
    }

    /// 安装整包 JSON（已解压的文本）。
    pub fn install_json(&self, version: &str, json: &str) -> Result<InstallReport, StoreError> {
        let version = version.trim();
        if version.is_empty() {
            return Err(StoreError::EmptyVersion);
        }
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|error| StoreError::InvalidBundle(format!("invalid JSON: {error}")))?;
        // 先完整解析校验，再动磁盘：坏包不会破坏已有数据。
        let bundle = parse_bundle_value(&value, version)?;
        let counts = bundle.counts();
        let matrix_values = value
            .get("matrices")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();

        let staging = self.base_dir.join(STAGING_DIR);
        if staging.exists() {
            fs::remove_dir_all(&staging).map_err(|error| StoreError::io(&staging, error))?;
        }
        let staging_matrix = staging.join(MATRIX_DIR);
        fs::create_dir_all(&staging_matrix)
            .map_err(|error| StoreError::io(&staging_matrix, error))?;

        let definitions = value
            .get("definitions")
            .cloned()
            .unwrap_or(serde_json::Value::Object(Default::default()));
        write_json(&staging.join(DEFINITIONS_FILE), &definitions)?;
        let global_stats = value
            .get("globalStats")
            .cloned()
            .unwrap_or(serde_json::Value::Array(Vec::new()));
        write_json(&staging.join(GLOBAL_STATS_FILE), &global_stats)?;
        write_atomic(&staging.join(VERSION_FILE), version.as_bytes())
            .map_err(|error| StoreError::io(&staging.join(VERSION_FILE), error))?;
        let champions = value.get("champions").cloned();
        let has_champions = champions
            .as_ref()
            .and_then(serde_json::Value::as_object)
            .is_some_and(|object| !object.is_empty());
        if let Some(champions) = champions.filter(|_| has_champions) {
            write_json(&staging.join(CHAMPIONS_FILE), &champions)?;
        }

        let mut written = BTreeSet::new();
        for (key, matrix_value) in &matrix_values {
            let champion_id = key.trim();
            if champion_id.is_empty() || !champion_id.chars().all(|ch| ch.is_ascii_digit()) {
                continue;
            }
            let file_name = format!("{champion_id}.json");
            write_json(&staging_matrix.join(&file_name), matrix_value)?;
            written.insert(file_name);
        }

        let live_matrix = self.matrix_dir();
        fs::create_dir_all(&live_matrix).map_err(|error| StoreError::io(&live_matrix, error))?;
        move_into(
            &staging.join(DEFINITIONS_FILE),
            &self.base_dir.join(DEFINITIONS_FILE),
        )?;
        move_into(
            &staging.join(GLOBAL_STATS_FILE),
            &self.base_dir.join(GLOBAL_STATS_FILE),
        )?;
        move_into(&staging.join(VERSION_FILE), &self.version_path())?;
        if has_champions {
            move_into(
                &staging.join(CHAMPIONS_FILE),
                &self.base_dir.join(CHAMPIONS_FILE),
            )?;
        }
        for file_name in &written {
            move_into(
                &staging_matrix.join(file_name),
                &live_matrix.join(file_name),
            )?;
        }
        let mut removed_stale_matrices = 0_usize;
        if let Ok(entries) = fs::read_dir(&live_matrix) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if !written.contains(file_name) {
                    fs::remove_file(&path).map_err(|error| StoreError::io(&path, error))?;
                    removed_stale_matrices += 1;
                }
            }
        }
        fs::remove_dir_all(&staging).ok();
        Ok(InstallReport {
            version: version.to_string(),
            definitions: counts.definitions,
            global_stats: counts.global_stats,
            champion_stats: bundle.champion_stats.len(),
            matrices: counts.matrices,
            removed_stale_matrices,
            bytes: json.len() as u64,
        })
    }

    /// 校验并安装下载到的原始字节（可能是 gzip，旧版整包是 `.json.gz`）。
    ///
    /// 校验顺序与旧版一致：字节数 → sha256 → gzip 解压 → JSON 解析 → 落盘。
    pub fn install_verified(
        &self,
        version: &str,
        manifest: &BundleManifest,
        raw: &[u8],
    ) -> Result<InstallReport, StoreError> {
        if manifest.bytes > 0 && raw.len() as u64 != manifest.bytes {
            return Err(StoreError::Integrity(format!(
                "size mismatch: expected {} bytes, got {}",
                manifest.bytes,
                raw.len()
            )));
        }
        if let Some(expected) = manifest.sha256.as_deref() {
            let actual = sha256_hex(raw);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(StoreError::Integrity(format!(
                    "sha256 mismatch: expected {expected}, got {actual}"
                )));
            }
        }
        let decoded = decode_maybe_gzip(raw)?;
        let text = String::from_utf8(decoded)
            .map_err(|error| StoreError::InvalidBundle(format!("bundle is not UTF-8: {error}")))?;
        let mut report = self.install_json(version, &text)?;
        report.bytes = raw.len() as u64;
        Ok(report)
    }
}

/// 计算 SHA-256 十六进制串（小写）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn decode_maybe_gzip(raw: &[u8]) -> Result<Vec<u8>, StoreError> {
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut decoder = GzDecoder::new(raw);
        let mut decoded = Vec::new();
        decoder
            .read_to_end(&mut decoded)
            .map_err(|error| StoreError::Integrity(format!("gzip decode failed: {error}")))?;
        Ok(decoded)
    } else {
        Ok(raw.to_vec())
    }
}

fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn write_json(path: &Path, value: &serde_json::Value) -> Result<(), StoreError> {
    let bytes =
        serde_json::to_vec(value).map_err(|error| StoreError::InvalidBundle(error.to_string()))?;
    write_atomic(path, &bytes).map_err(|error| StoreError::io(path, error))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let temp = parent.join(format!(".{file_name}.tmp"));
    fs::write(&temp, bytes)?;
    replace_file(&temp, path)
}

fn move_into(from: &Path, to: &Path) -> Result<(), StoreError> {
    replace_file(from, to).map_err(|error| StoreError::io(to, error))
}

/// 覆盖式移动：Windows 上目标已存在时先删再 rename（旧版同样有 REPLACE_EXISTING 回退）。
fn replace_file(from: &Path, to: &Path) -> io::Result<()> {
    if to.exists() {
        fs::remove_file(to)?;
    }
    fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::BusinessPaths;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
    }

    fn fixture_bundle_json() -> String {
        fs::read_to_string(fixture_dir().join("bundle").join("bundle-16.21.6.json"))
            .expect("read bundle fixture")
    }

    fn temp_root(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("rp-biz-store-{tag}-{unique}"));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn copy_dir(from: &Path, to: &Path) {
        fs::create_dir_all(to).expect("create dir");
        for entry in fs::read_dir(from).expect("read dir").flatten() {
            let path = entry.path();
            let target = to.join(entry.file_name());
            if path.is_dir() {
                copy_dir(&path, &target);
            } else {
                fs::copy(&path, &target).expect("copy file");
            }
        }
    }

    fn store_with_legacy(tag: &str) -> (PathBuf, BundleStore) {
        let root = temp_root(tag);
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init layout");
        copy_dir(&fixture_dir().join("legacy"), &paths.hextech_bundle_dir());
        let store = BundleStore::new(paths.hextech_bundle_dir());
        (root, store)
    }

    #[test]
    fn loads_real_legacy_bundle_offline() {
        let (root, store) = store_with_legacy("legacy");
        assert!(store.is_installed());
        assert_eq!(store.matrix_file_count(), 2);
        let loaded = store.load().expect("load legacy bundle");
        assert!(loaded.warnings.is_empty(), "warnings={:?}", loaded.warnings);
        assert_eq!(loaded.bundle.version, "16.21.6");
        assert_eq!(loaded.bundle.stats_date.as_deref(), Some("2026-10-27"));
        assert_eq!(loaded.bundle.counts().definitions, 8);
        assert_eq!(loaded.bundle.counts().global_stats, 8);
        assert_eq!(loaded.bundle.champion_stats.len(), 8);
        assert_eq!(loaded.bundle.champion_ids.len(), 8);
        assert_eq!(loaded.bundle.counts().matrices, 2);
        assert_eq!(loaded.bundle.top_augments(1, 3).len(), 3);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn reads_real_legacy_state_file() {
        let (root, store) = store_with_legacy("state");
        let state = store.load_state();
        assert_eq!(state.local_version.as_deref(), Some("16.21.6"));
        assert_eq!(state.remote_version.as_deref(), Some("16.21.6"));
        assert_eq!(state.failure_count, 0);
        assert_eq!(state.bytes, 438_580);
        assert_eq!(state.definitions, 251);
        assert_eq!(state.global_stats, 231);
        assert_eq!(state.matrices, 173);
        assert_eq!(state.next_check_at, 1_796_094_922_281);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn state_roundtrip_and_defaults() {
        let root = temp_root("state-roundtrip");
        let store = BundleStore::new(root.join("hextech").join("aramgg"));
        assert_eq!(store.load_state(), BundleState::default());
        let state = BundleState {
            local_version: Some("16.21.6".into()),
            remote_version: Some("16.21.7".into()),
            updated_at: Some("2026-10-27T13:54:07.445Z".into()),
            checked_at: Some("2026-11-29T13:06:27.959Z".into()),
            next_check_at: 1_796_094_922_281,
            failure_count: 2,
            bytes: 438_580,
            definitions: 251,
            global_stats: 231,
            matrices: 173,
        };
        store.save_state(&state).expect("save");
        let loaded = store.load_state();
        assert_eq!(loaded, state);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn installs_bundle_and_reloads() {
        let root = temp_root("install");
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        let store = BundleStore::new(paths.hextech_bundle_dir());
        let report = store
            .install_json("16.21.6", &fixture_bundle_json())
            .expect("install");
        assert_eq!(report.version, "16.21.6");
        assert_eq!(report.definitions, 8);
        assert_eq!(report.global_stats, 8);
        assert_eq!(report.matrices, 2);
        assert_eq!(report.removed_stale_matrices, 0);
        assert!(store.version_path().is_file());
        assert!(store.base_dir().join(DEFINITIONS_FILE).is_file());
        assert!(store.base_dir().join(CHAMPIONS_FILE).is_file());
        let loaded = store.load().expect("reload");
        assert_eq!(loaded.bundle.version, "16.21.6");
        assert_eq!(loaded.bundle.counts().matrices, 2);
        assert!(!store.base_dir().join(STAGING_DIR).exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn install_removes_stale_matrices_on_update() {
        let root = temp_root("stale");
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        let store = BundleStore::new(paths.hextech_bundle_dir());
        store
            .install_json("16.21.6", &fixture_bundle_json())
            .expect("install v1");
        assert_eq!(store.matrix_file_count(), 2);
        // 第二版只带 1 个英雄矩阵
        let mut value: serde_json::Value =
            serde_json::from_str(&fixture_bundle_json()).expect("json");
        let matrices = value.get_mut("matrices").expect("matrices");
        let object = matrices.as_object_mut().expect("object");
        object.remove("157");
        let report = store
            .install_json(
                "16.21.7",
                &serde_json::to_string(&value).expect("serialize"),
            )
            .expect("install v2");
        assert_eq!(report.removed_stale_matrices, 1);
        assert_eq!(store.matrix_file_count(), 1);
        assert!(!store.matrix_dir().join("157.json").exists());
        assert_eq!(
            fs::read_to_string(store.version_path())
                .expect("version")
                .trim(),
            "16.21.7"
        );
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn failed_install_keeps_existing_data() {
        let root = temp_root("keep");
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        let store = BundleStore::new(paths.hextech_bundle_dir());
        store
            .install_json("16.21.6", &fixture_bundle_json())
            .expect("install");
        let error = store
            .install_json("16.21.7", "not json")
            .expect_err("bad json");
        assert!(matches!(error, StoreError::InvalidBundle(_)));
        let error = store
            .install_json("16.21.7", "{}")
            .expect_err("empty bundle");
        assert!(matches!(error, StoreError::InvalidBundle(_)));
        let loaded = store.load().expect("old data intact");
        assert_eq!(loaded.bundle.version, "16.21.6");
        assert_eq!(loaded.bundle.counts().matrices, 2);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verified_install_checks_size_and_sha256() {
        let root = temp_root("verified");
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        let store = BundleStore::new(paths.hextech_bundle_dir());
        let raw = fixture_bundle_json().into_bytes();
        let manifest = BundleManifest::from_json(&format!(
            r#"{{"version":"16.21.6","file":"bundle.json.gz","sha256":"{}","bytes":{}}}"#,
            sha256_hex(&raw),
            raw.len()
        ))
        .expect("manifest");
        let report = store
            .install_verified("16.21.6", &manifest, &raw)
            .expect("verified install");
        assert_eq!(report.matrices, 2);
        // 再次安装（覆盖）不应报错
        store
            .install_verified("16.21.6", &manifest, &raw)
            .expect("reinstall");
        let bad_sha = BundleManifest::from_json(&format!(
            r#"{{"version":"16.21.7","file":"bundle.json.gz","sha256":"{}","bytes":{}}}"#,
            "0".repeat(64),
            raw.len()
        ))
        .expect("manifest");
        let error = store
            .install_verified("16.21.7", &bad_sha, &raw)
            .expect_err("sha mismatch");
        assert!(matches!(error, StoreError::Integrity(_)));
        let bad_size =
            BundleManifest::from_json(r#"{"version":"16.21.7","file":"bundle.json.gz","bytes":1}"#)
                .expect("manifest");
        let error = store
            .install_verified("16.21.7", &bad_size, &raw)
            .expect_err("size mismatch");
        assert!(matches!(error, StoreError::Integrity(_)));
        // 旧版本仍是 16.21.6
        assert_eq!(store.load().expect("load").bundle.version, "16.21.6");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn verified_install_decodes_gzip() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let root = temp_root("gzip");
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        let store = BundleStore::new(paths.hextech_bundle_dir());
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(fixture_bundle_json().as_bytes())
            .expect("gzip write");
        let gz = encoder.finish().expect("gzip finish");
        let manifest = BundleManifest::from_json(&format!(
            r#"{{"version":"16.21.6","file":"bundle.json.gz","sha256":"{}","bytes":{}}}"#,
            sha256_hex(&gz),
            gz.len()
        ))
        .expect("manifest");
        let report = store
            .install_verified("16.21.6", &manifest, &gz)
            .expect("install gzip");
        assert_eq!(report.matrices, 2);
        assert_eq!(report.bytes, gz.len() as u64);
        let error = store
            .install_verified("16.21.7", &manifest, &[0x1f, 0x8b, 0x00])
            .expect_err("corrupt gzip");
        assert!(matches!(error, StoreError::Integrity(_)));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn not_installed_returns_error() {
        let root = temp_root("missing");
        let store = BundleStore::new(root.join("nope"));
        assert!(!store.is_installed());
        assert_eq!(store.matrix_file_count(), 0);
        assert!(matches!(store.load(), Err(StoreError::NotInstalled(_))));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
