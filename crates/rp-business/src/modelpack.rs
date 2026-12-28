//! 模型包分发 manifest 的只读校验（不解析模型文件本身，不动工位5的模型代码）。
//!
//! 覆盖两种 manifest：
//! 1. **分发 manifest**（服务器下发，`format = "rankpeek-model-manifest"`）：
//!    `version`（单调整数）/ `packId` / `baseUrl` / `files[{path,bytes,sha256,kind}]`，
//!    以及 `minAppVersion` / `channel` / `rolloutPercent` 灰度字段；
//! 2. **内置 pack manifest**（安装包/本地 pack 目录里的 `manifest.json`）：
//!    `model_version` / `app_min_version`（`>=1.5.0`）/ `format_version` / `files`。
//!
//! 只读能力：
//! - manifest 严格校验（字段/路径/sha256/版本/灰度范围），口径对齐旧版
//!   `frontend/src/main/hextech/modelPackManifest.ts`；
//! - 校验现有 pack 目录与 manifest 一致性：缺失 / 大小不符 / 哈希不符 / 目录内额外文件；
//! - 版本比较（`compare_semver_3` 对齐旧 `compareSemver`，`compare_manifest_version` 用于单调整数）；
//! - 灰度分桶（sha256(installId + `:rankpeek-model-rollout`) 前 4 hex % 100）；
//! - `active.json`（客户端已激活版本）与 manifest 的一致性；
//! - `SHA256SUMS.json`（`rankpeek-model-baseline`）与 manifest 交叉核对。
//!
//! **不下载、不写盘、不解析 pack 二进制、不执行安装**；纯只读校验。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

/// 分发 manifest 的 format 标识。
pub const MODEL_MANIFEST_FORMAT: &str = "rankpeek-model-manifest";
/// 内置 pack manifest 支持的 format_version。
pub const SUPPORTED_BUNDLED_FORMAT_VERSION: u64 = 1;
/// SHA256SUMS 文件的 format 标识。
pub const BASELINE_SUMS_FORMAT: &str = "rankpeek-model-baseline";
/// 灰度分桶盐（旧版同口径）。
pub const ROLLOUT_SALT: &str = ":rankpeek-model-rollout";
/// manifest 路径长度上限（旧版 512）。
pub const MAX_FILE_PATH_LENGTH: usize = 512;
/// pack 目录里允许出现、但不在 manifest 文件列表中的元数据文件。
pub const DEFAULT_ALLOWED_EXTRA: [&str; 3] = ["manifest.json", "pack.meta.json", "SHA256SUMS.json"];

/// 模型包校验错误。
#[derive(Debug, Error)]
pub enum ModelPackError {
    /// manifest JSON 语法错误。
    #[error("model manifest json error: {0}")]
    Json(#[from] serde_json::Error),
    /// manifest 内容非法（带具体原因，便于发布侧定位）。
    #[error("invalid model manifest: {0}")]
    InvalidManifest(String),
    /// 文件 IO 错误。
    #[error("model pack io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: io::Error,
    },
    /// 无法识别的 manifest 格式。
    #[error("unknown model manifest format")]
    UnknownFormat,
}

/// manifest 里的一个文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPackFile {
    /// 相对 pack 目录的路径（`/` 分隔）。
    pub path: String,
    /// 字节数（正整数）。
    pub bytes: u64,
    /// SHA-256（64 位小写十六进制）。
    pub sha256: String,
    /// 可选分类（equipment/augment/ocr…，只做日志/排查）。
    #[serde(default)]
    pub kind: Option<String>,
}

/// 分发 manifest（服务器下发）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPackManifest {
    /// 固定为 `rankpeek-model-manifest`。
    pub format: String,
    /// 单调递增版本（客户端只认更大的版本）。
    pub version: u64,
    /// pack 目录 id（`[A-Za-z0-9._-]+`）。
    pub pack_id: String,
    /// 发布时间（可选，字符串）。
    #[serde(default)]
    pub published_at: Option<String>,
    /// 最低 App 版本（可选）。
    #[serde(default)]
    pub min_app_version: Option<String>,
    /// 通道（stable/beta）。
    #[serde(default)]
    pub channel: Option<String>,
    /// 灰度百分比（0..=100）。
    #[serde(default)]
    pub rollout_percent: Option<f64>,
    /// 文件基地址（https 且以 `/` 结尾）。
    pub base_url: String,
    /// 模型文件列表。
    pub files: Vec<ModelPackFile>,
    /// OCR 文件列表（可选）。
    #[serde(default)]
    pub ocr: Vec<ModelPackFile>,
}

impl ModelPackManifest {
    /// 从 JSON 文本解析并严格校验（失败给具体原因）。
    pub fn parse(raw: &str) -> Result<Self, ModelPackError> {
        let value: serde_json::Value = serde_json::from_str(raw)?;
        Self::from_value(&value)
    }

    /// 从 JSON 值解析并严格校验。
    pub fn from_value(value: &serde_json::Value) -> Result<Self, ModelPackError> {
        let object = value
            .as_object()
            .ok_or_else(|| ModelPackError::InvalidManifest("manifest-not-object".to_string()))?;
        let format = text(object.get("format"))
            .ok_or_else(|| ModelPackError::InvalidManifest("bad-format".to_string()))?;
        if format != MODEL_MANIFEST_FORMAT {
            return Err(ModelPackError::InvalidManifest("bad-format".to_string()));
        }
        let version = object
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .filter(|version| *version > 0)
            .ok_or_else(|| ModelPackError::InvalidManifest("bad-version".to_string()))?;
        let pack_id = text(object.get("packId"))
            .ok_or_else(|| ModelPackError::InvalidManifest("bad-pack-id".to_string()))?;
        if !is_safe_pack_id(&pack_id) {
            return Err(ModelPackError::InvalidManifest("bad-pack-id".to_string()));
        }
        let base_url = text(object.get("baseUrl"))
            .ok_or_else(|| ModelPackError::InvalidManifest("bad-base-url".to_string()))?;
        if !is_https_base_url(&base_url) {
            return Err(ModelPackError::InvalidManifest("bad-base-url".to_string()));
        }
        let files = parse_file_list(object.get("files"), "bad-files")?;
        if files.is_empty() {
            return Err(ModelPackError::InvalidManifest("bad-files".to_string()));
        }
        let ocr = match object.get("ocr") {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(value) => parse_file_list(Some(value), "bad-ocr")?,
        };
        let mut seen = BTreeSet::new();
        for file in files.iter().chain(ocr.iter()) {
            if !seen.insert(file.path.clone()) {
                return Err(ModelPackError::InvalidManifest(
                    "duplicate-file-path".to_string(),
                ));
            }
        }
        if let Some(value) = object.get("publishedAt") {
            if !value.is_string() {
                return Err(ModelPackError::InvalidManifest(
                    "bad-published-at".to_string(),
                ));
            }
        }
        if let Some(value) = object.get("minAppVersion") {
            if !value.is_string() {
                return Err(ModelPackError::InvalidManifest(
                    "bad-min-app-version".to_string(),
                ));
            }
        }
        if let Some(value) = object.get("channel") {
            if !value.is_string() {
                return Err(ModelPackError::InvalidManifest("bad-channel".to_string()));
            }
        }
        let rollout_percent = match object.get("rolloutPercent") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => {
                let percent = value.as_f64().ok_or_else(|| {
                    ModelPackError::InvalidManifest("bad-rollout-percent".to_string())
                })?;
                if !percent.is_finite() || !(0.0..=100.0).contains(&percent) {
                    return Err(ModelPackError::InvalidManifest(
                        "bad-rollout-percent".to_string(),
                    ));
                }
                Some(percent)
            }
        };
        Ok(Self {
            format,
            version,
            pack_id,
            published_at: text(object.get("publishedAt")),
            min_app_version: text(object.get("minAppVersion")),
            channel: text(object.get("channel")),
            rollout_percent,
            base_url,
            files,
            ocr,
        })
    }

    /// 全部文件（files + ocr）。
    pub fn all_files(&self) -> impl Iterator<Item = &ModelPackFile> {
        self.files.iter().chain(self.ocr.iter())
    }

    /// 文件下载地址：`baseUrl + path`（`baseUrl` 已保证以 `/` 结尾）。
    pub fn download_url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }
}

/// 内置 pack manifest（本地 `manifest.json`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BundledPackManifest {
    /// 模型版本（如 `1.5.0-16.22-20261108`）。
    pub model_version: String,
    /// 最低 App 版本（如 `>=1.5.0`）。
    #[serde(default)]
    pub app_min_version: Option<String>,
    /// pack 格式版本（只支持 1）。
    pub format_version: u64,
    /// pack 类型（旧版 1/2）。
    #[serde(default)]
    pub kind: Option<u64>,
    /// 数据版本信息（原样保留，不解析）。
    #[serde(default)]
    pub data_versions: Option<serde_json::Value>,
    /// 文件列表。
    pub files: Vec<ModelPackFile>,
}

impl BundledPackManifest {
    /// 从 JSON 文本解析并校验。
    pub fn parse(raw: &str) -> Result<Self, ModelPackError> {
        let value: serde_json::Value = serde_json::from_str(raw)?;
        Self::from_value(&value)
    }

    /// 从 JSON 值解析并校验。
    pub fn from_value(value: &serde_json::Value) -> Result<Self, ModelPackError> {
        let object = value
            .as_object()
            .ok_or_else(|| ModelPackError::InvalidManifest("manifest-not-object".to_string()))?;
        let model_version = text(object.get("model_version"))
            .filter(|text| !text.is_empty())
            .ok_or_else(|| ModelPackError::InvalidManifest("bad-model-version".to_string()))?;
        let format_version = object
            .get("format_version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| ModelPackError::InvalidManifest("bad-format-version".to_string()))?;
        if format_version != SUPPORTED_BUNDLED_FORMAT_VERSION {
            return Err(ModelPackError::InvalidManifest(
                "unsupported-format-version".to_string(),
            ));
        }
        let files = parse_file_list(object.get("files"), "bad-files")?;
        if files.is_empty() {
            return Err(ModelPackError::InvalidManifest("bad-files".to_string()));
        }
        let mut seen = BTreeSet::new();
        for file in &files {
            if !seen.insert(file.path.clone()) {
                return Err(ModelPackError::InvalidManifest(
                    "duplicate-file-path".to_string(),
                ));
            }
        }
        Ok(Self {
            model_version,
            app_min_version: text(object.get("app_min_version")),
            format_version,
            kind: object.get("kind").and_then(serde_json::Value::as_u64),
            data_versions: object.get("data_versions").cloned(),
            files,
        })
    }

    /// 从 `app_min_version`（`>=1.5.0` 或 `1.5.0`）解析最低 App 版本。
    pub fn required_app_version(&self) -> Option<&str> {
        self.app_min_version
            .as_deref()
            .map(|raw| raw.trim())
            .map(|raw| raw.strip_prefix(">=").unwrap_or(raw).trim())
            .filter(|raw| !raw.is_empty())
    }
}

/// 自动识别的 manifest。
#[derive(Debug, Clone, PartialEq)]
pub enum AnyPackManifest {
    /// 服务器分发 manifest。
    Distribution(ModelPackManifest),
    /// 本地内置 pack manifest。
    Bundled(BundledPackManifest),
}

impl AnyPackManifest {
    /// 从 JSON 文本自动识别并解析。
    pub fn parse(raw: &str) -> Result<Self, ModelPackError> {
        let value: serde_json::Value = serde_json::from_str(raw)?;
        if value
            .get("format")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|format| format == MODEL_MANIFEST_FORMAT)
        {
            return Ok(AnyPackManifest::Distribution(
                ModelPackManifest::from_value(&value)?,
            ));
        }
        if value.get("format_version").is_some() || value.get("model_version").is_some() {
            return Ok(AnyPackManifest::Bundled(BundledPackManifest::from_value(
                &value,
            )?));
        }
        Err(ModelPackError::UnknownFormat)
    }

    /// 文件列表（统一视图）。
    pub fn files(&self) -> &[ModelPackFile] {
        match self {
            AnyPackManifest::Distribution(manifest) => &manifest.files,
            AnyPackManifest::Bundled(manifest) => &manifest.files,
        }
    }

    /// 人类可读的版本标识。
    pub fn version_label(&self) -> String {
        match self {
            AnyPackManifest::Distribution(manifest) => manifest.version.to_string(),
            AnyPackManifest::Bundled(manifest) => manifest.model_version.clone(),
        }
    }
}

/// pack 目录校验结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackVerifyReport {
    /// 校验的文件数。
    pub checked: usize,
    /// 缺失文件（manifest 有、目录没有）。
    pub missing: Vec<String>,
    /// 大小不符。
    pub size_mismatch: Vec<String>,
    /// 哈希不符。
    pub hash_mismatch: Vec<String>,
    /// 目录里存在、manifest 未列出的文件（默认排除已知元数据）。
    pub unexpected: Vec<String>,
    /// 是否通过（缺失/大小/哈希为空；unexpected 默认不判失败）。
    pub ok: bool,
}

/// 校验选项。
#[derive(Debug, Clone)]
pub struct PackVerifyOptions {
    /// 允许出现的额外文件（不判 unexpected）。
    pub allowed_extra: Vec<String>,
    /// unexpected 是否判失败（严格模式）。
    pub strict_extra: bool,
}

impl Default for PackVerifyOptions {
    fn default() -> Self {
        Self {
            allowed_extra: DEFAULT_ALLOWED_EXTRA
                .iter()
                .map(|name| name.to_string())
                .collect(),
            strict_extra: false,
        }
    }
}

/// 校验 pack 目录与 manifest 文件列表一致性（只读）。
pub fn verify_pack_dir(
    files: &[ModelPackFile],
    pack_dir: &Path,
    options: &PackVerifyOptions,
) -> Result<PackVerifyReport, ModelPackError> {
    let mut report = PackVerifyReport {
        checked: files.len(),
        missing: Vec::new(),
        size_mismatch: Vec::new(),
        hash_mismatch: Vec::new(),
        unexpected: Vec::new(),
        ok: false,
    };
    let mut listed = BTreeSet::new();
    for file in files {
        listed.insert(file.path.clone());
        let path = pack_dir.join(file.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !path.is_file() {
            report.missing.push(file.path.clone());
            continue;
        }
        let bytes = fs::metadata(&path)
            .map_err(|error| ModelPackError::Io {
                path: path.to_string_lossy().into_owned(),
                source: error,
            })?
            .len();
        if bytes != file.bytes {
            report.size_mismatch.push(file.path.clone());
            continue;
        }
        let actual = sha256_file(&path).map_err(|error| ModelPackError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
        if actual != file.sha256 {
            report.hash_mismatch.push(file.path.clone());
        }
    }
    for relative in collect_relative_paths(pack_dir)? {
        if listed.contains(&relative) {
            continue;
        }
        if options.allowed_extra.iter().any(|name| name == &relative) {
            continue;
        }
        report.unexpected.push(relative);
    }
    report.ok = report.missing.is_empty()
        && report.size_mismatch.is_empty()
        && report.hash_mismatch.is_empty()
        && (!options.strict_extra || report.unexpected.is_empty());
    Ok(report)
}

/// `active.json`（客户端已激活的模型包）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivePackState {
    /// 已激活版本（与分发 manifest 的 `version` 对应）。
    pub version: u64,
    /// 已激活 pack id。
    pub pack_id: String,
    /// 已激活文件列表。
    pub files: Vec<ModelPackFile>,
    /// 激活时间（字符串）。
    #[serde(default)]
    pub activated_at: Option<String>,
}

impl ActivePackState {
    /// 从 JSON 文本解析。
    pub fn parse(raw: &str) -> Result<Self, ModelPackError> {
        let state: ActivePackState = serde_json::from_str(raw)?;
        if state.pack_id.is_empty() {
            return Err(ModelPackError::InvalidManifest(
                "bad-active-pack-id".to_string(),
            ));
        }
        Ok(state)
    }
}

/// 版本关系（客户端已激活版本 vs manifest 版本）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum VersionRelation {
    /// 已是最新（相等）。
    UpToDate,
    /// manifest 更新（可升级）。
    Newer,
    /// manifest 更旧（客户端已领先，不降级）。
    Older,
}

/// active.json 与分发 manifest 的一致性。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveComparison {
    /// 版本关系。
    pub relation: VersionRelation,
    /// packId 是否一致。
    pub pack_id_matches: bool,
    /// 文件列表（path/bytes/sha256）是否一致。
    pub files_match: bool,
}

/// 比较 active 与 manifest。
pub fn compare_active(manifest: &ModelPackManifest, active: &ActivePackState) -> ActiveComparison {
    let relation = match manifest.version.cmp(&active.version) {
        std::cmp::Ordering::Equal => VersionRelation::UpToDate,
        std::cmp::Ordering::Greater => VersionRelation::Newer,
        std::cmp::Ordering::Less => VersionRelation::Older,
    };
    ActiveComparison {
        relation,
        pack_id_matches: manifest.pack_id == active.pack_id,
        files_match: file_sets_match(&manifest.files, &active.files),
    }
}

fn file_sets_match(left: &[ModelPackFile], right: &[ModelPackFile]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let to_map = |files: &[ModelPackFile]| {
        files
            .iter()
            .map(|file| (file.path.clone(), (file.bytes, file.sha256.clone())))
            .collect::<BTreeMap<_, _>>()
    };
    to_map(left) == to_map(right)
}

/// SHA256SUMS（`rankpeek-model-baseline`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineSums {
    /// 固定为 `rankpeek-model-baseline`。
    pub format: String,
    /// pack 版本（如 `1.5.0-16.22-20261108`）。
    #[serde(default)]
    pub pack_version: Option<String>,
    /// 文件列表。
    pub files: Vec<ModelPackFile>,
}

impl BaselineSums {
    /// 从 JSON 文本解析。
    pub fn parse(raw: &str) -> Result<Self, ModelPackError> {
        let sums: BaselineSums = serde_json::from_str(raw)?;
        if sums.format != BASELINE_SUMS_FORMAT {
            return Err(ModelPackError::InvalidManifest(
                "bad-sums-format".to_string(),
            ));
        }
        Ok(sums)
    }
}

/// manifest 与 SHA256SUMS 的交叉核对结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SumsCrossCheck {
    /// 两边都有的文件数。
    pub checked: usize,
    /// 大小或 sha256 不一致的文件。
    pub mismatches: Vec<String>,
    /// manifest 有、SHA256SUMS 没有的文件。
    pub missing_in_sums: Vec<String>,
    /// SHA256SUMS 有、manifest 没有的文件（如 manifest.json/pack.meta.json）。
    pub extra_in_sums: Vec<String>,
    /// 是否通过（只看两边都有的文件）。
    pub ok: bool,
}

/// 交叉核对 manifest 文件列表与 SHA256SUMS。
pub fn cross_check_sums(manifest_files: &[ModelPackFile], sums: &BaselineSums) -> SumsCrossCheck {
    let sums_map: BTreeMap<&str, &ModelPackFile> = sums
        .files
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    let manifest_paths: BTreeSet<&str> = manifest_files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    let mut checked = 0;
    let mut mismatches = Vec::new();
    let mut missing_in_sums = Vec::new();
    for file in manifest_files {
        match sums_map.get(file.path.as_str()) {
            None => missing_in_sums.push(file.path.clone()),
            Some(other) => {
                checked += 1;
                if other.bytes != file.bytes || other.sha256 != file.sha256 {
                    mismatches.push(file.path.clone());
                }
            }
        }
    }
    let extra_in_sums = sums
        .files
        .iter()
        .filter(|file| !manifest_paths.contains(file.path.as_str()))
        .map(|file| file.path.clone())
        .collect();
    SumsCrossCheck {
        checked,
        ok: mismatches.is_empty() && missing_in_sums.is_empty(),
        mismatches,
        missing_in_sums,
        extra_in_sums,
    }
}

/// 综合校验报告（只读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPackCheckReport {
    /// 识别到的 manifest 类型（distribution/bundled）。
    pub manifest_kind: String,
    /// 分发版本（distribution）或模型版本（bundled）。
    pub version: String,
    /// packId（distribution 才有）。
    pub pack_id: Option<String>,
    /// 最低 App 版本要求（若有）。
    pub required_app_version: Option<String>,
    /// 当前 App 版本是否满足（未提供当前版本时为 `None`）。
    pub app_version_ok: Option<bool>,
    /// 灰度是否命中（未提供 installId 或 manifest 无灰度时为 `None`）。
    pub rollout_included: Option<bool>,
    /// active.json 一致性（提供时）。
    pub active: Option<ActiveComparison>,
    /// 文件校验。
    pub verification: PackVerifyReport,
    /// 与 SHA256SUMS 的交叉核对（提供时）。
    pub sums: Option<SumsCrossCheck>,
    /// 综合结论。
    pub ok: bool,
}

/// 校验入口：manifest + pack 目录（+ 可选 active/sums/app 版本/installId）。
#[allow(clippy::too_many_arguments)]
pub fn check_pack(
    manifest: &AnyPackManifest,
    pack_dir: &Path,
    active: Option<&ActivePackState>,
    sums: Option<&BaselineSums>,
    current_app_version: Option<&str>,
    install_id: Option<&str>,
    options: &PackVerifyOptions,
) -> Result<ModelPackCheckReport, ModelPackError> {
    let (manifest_kind, version, pack_id, required_app_version, rollout_percent) = match manifest {
        AnyPackManifest::Distribution(manifest) => (
            "distribution",
            manifest.version.to_string(),
            Some(manifest.pack_id.clone()),
            manifest.min_app_version.clone(),
            manifest.rollout_percent,
        ),
        AnyPackManifest::Bundled(manifest) => (
            "bundled",
            manifest.model_version.clone(),
            None,
            manifest.required_app_version().map(str::to_string),
            None,
        ),
    };
    let app_version_ok = match (current_app_version, required_app_version.as_deref()) {
        (Some(current), Some(required)) => {
            Some(compare_semver_3(current, required) != std::cmp::Ordering::Less)
        }
        _ => None,
    };
    let rollout_included = match (install_id, rollout_percent) {
        (Some(install_id), Some(percent)) => Some(rollout_included(install_id, percent)),
        _ => None,
    };
    let active_comparison = match (manifest, active) {
        (AnyPackManifest::Distribution(manifest), Some(active)) => {
            Some(compare_active(manifest, active))
        }
        _ => None,
    };
    let verification = verify_pack_dir(manifest.files(), pack_dir, options)?;
    let sums_check = sums.map(|sums| cross_check_sums(manifest.files(), sums));
    let mut ok = verification.ok
        && app_version_ok != Some(false)
        && rollout_included != Some(false)
        && sums_check.as_ref().is_none_or(|check| check.ok);
    if let Some(active) = &active_comparison {
        if !active.pack_id_matches || !active.files_match {
            ok = false;
        }
    }
    Ok(ModelPackCheckReport {
        manifest_kind: manifest_kind.to_string(),
        version,
        pack_id,
        required_app_version,
        app_version_ok,
        rollout_included,
        active: active_comparison,
        verification,
        sums: sums_check,
        ok,
    })
}

/// 语义化版本比较（对齐旧版 `compareSemver`：只看 major.minor.patch，预发布按字符串比较）。
pub fn compare_semver_3(left: &str, right: &str) -> std::cmp::Ordering {
    fn parse(input: &str) -> ([u64; 3], Option<String>) {
        let raw = input.trim().trim_start_matches(['v', 'V']);
        let without_build = raw.split('+').next().unwrap_or_default();
        let (core, prerelease) = match without_build.split_once('-') {
            Some((core, rest)) => (core, Some(rest.to_string())),
            None => (without_build, None),
        };
        let mut numbers = [0_u64; 3];
        for (index, part) in core.split('.').take(3).enumerate() {
            numbers[index] = part.parse().unwrap_or(0);
        }
        (numbers, prerelease)
    }
    let (left_numbers, left_pre) = parse(left);
    let (right_numbers, right_pre) = parse(right);
    for index in 0..3 {
        match left_numbers[index].cmp(&right_numbers[index]) {
            std::cmp::Ordering::Equal => continue,
            other => return other,
        }
    }
    match (left_pre, right_pre) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (Some(_), None) => std::cmp::Ordering::Less,
        (Some(left), Some(right)) => left.cmp(&right),
    }
}

/// 灰度分桶：`sha256(installId + ":rankpeek-model-rollout")` 前 4 hex % 100 < percent。
///
/// 0% 恒 false、100% 恒 true；同一 installId 永远落同一桶（旧版同口径）。
pub fn rollout_included(install_id: &str, percent: f64) -> bool {
    let normalized = if percent.is_finite() {
        percent.clamp(0.0, 100.0)
    } else {
        0.0
    };
    if normalized <= 0.0 {
        return false;
    }
    if normalized >= 100.0 {
        return true;
    }
    let mut hasher = Sha256::new();
    hasher.update(install_id.as_bytes());
    hasher.update(ROLLOUT_SALT.as_bytes());
    let digest = hasher.finalize();
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let bucket = u32::from_str_radix(&hex[..4], 16).unwrap_or(0) % 100;
    (bucket as f64) < normalized
}

fn parse_file_list(
    value: Option<&serde_json::Value>,
    reason: &str,
) -> Result<Vec<ModelPackFile>, ModelPackError> {
    let Some(value) = value else {
        return Err(ModelPackError::InvalidManifest(reason.to_string()));
    };
    let array = value
        .as_array()
        .ok_or_else(|| ModelPackError::InvalidManifest(reason.to_string()))?;
    let mut files = Vec::with_capacity(array.len());
    for (index, entry) in array.iter().enumerate() {
        let object = entry
            .as_object()
            .ok_or_else(|| ModelPackError::InvalidManifest(format!("bad-file-{index}")))?;
        let path = text(object.get("path"))
            .ok_or_else(|| ModelPackError::InvalidManifest(format!("bad-file-path-{index}")))?;
        if !is_safe_manifest_path(&path) {
            return Err(ModelPackError::InvalidManifest(format!(
                "bad-file-path-{index}"
            )));
        }
        let bytes = object
            .get("bytes")
            .and_then(serde_json::Value::as_u64)
            .filter(|bytes| *bytes > 0)
            .ok_or_else(|| ModelPackError::InvalidManifest(format!("bad-file-bytes-{index}")))?;
        let sha256 = text(object.get("sha256"))
            .ok_or_else(|| ModelPackError::InvalidManifest(format!("bad-file-sha256-{index}")))?;
        if !is_sha256_hex(&sha256) {
            return Err(ModelPackError::InvalidManifest(format!(
                "bad-file-sha256-{index}"
            )));
        }
        let kind = match object.get("kind") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(
                value
                    .as_str()
                    .ok_or_else(|| {
                        ModelPackError::InvalidManifest(format!("bad-file-kind-{index}"))
                    })?
                    .to_string(),
            ),
        };
        files.push(ModelPackFile {
            path,
            bytes,
            sha256,
            kind,
        });
    }
    Ok(files)
}

/// manifest 相对路径安全校验（对齐旧版 `isSafeManifestFilePath`）。
pub fn is_safe_manifest_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > MAX_FILE_PATH_LENGTH
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.chars().nth(1).is_some_and(|ch| ch == ':')
    {
        return false;
    }
    path.split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn is_safe_pack_id(pack_id: &str) -> bool {
    !pack_id.is_empty()
        && pack_id.len() <= 128
        && pack_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
}

fn is_https_base_url(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    let Some((host, _)) = rest.split_once('/') else {
        return false;
    };
    !host.is_empty() && value.ends_with('/')
}

fn text(value: Option<&serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn collect_relative_paths(root: &Path) -> Result<Vec<String>, ModelPackError> {
    let mut paths = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let read_dir = fs::read_dir(&dir).map_err(|error| ModelPackError::Io {
            path: dir.to_string_lossy().into_owned(),
            source: error,
        })?;
        for entry in read_dir {
            let entry = entry.map_err(|error| ModelPackError::Io {
                path: dir.to_string_lossy().into_owned(),
                source: error,
            })?;
            let path = entry.path();
            let file_type = entry.file_type().map_err(|error| ModelPackError::Io {
                path: path.to_string_lossy().into_owned(),
                source: error,
            })?;
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .components()
                    .map(|component| component.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                paths.push(relative);
            }
        }
    }
    paths.sort();
    Ok(paths)
}

/// 便捷入口：读取 manifest 文件（自动识别格式）与 pack 目录并校验。
pub fn verify_manifest_file(
    manifest_path: &Path,
    pack_dir: &Path,
    options: &PackVerifyOptions,
) -> Result<ModelPackCheckReport, ModelPackError> {
    let raw = fs::read_to_string(manifest_path).map_err(|error| ModelPackError::Io {
        path: manifest_path.to_string_lossy().into_owned(),
        source: error,
    })?;
    let manifest = AnyPackManifest::parse(&raw)?;
    check_pack(&manifest, pack_dir, None, None, None, None, options)
}

/// pack 目录路径（便于 CLI/测试构造）。
pub fn pack_dir(base: &Path, pack_id: &str) -> PathBuf {
    base.join(pack_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("rp-biz-modelpack-{tag}-{unique}"));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    fn file(path: &str, bytes: &[u8]) -> ModelPackFile {
        ModelPackFile {
            path: path.to_string(),
            bytes: bytes.len() as u64,
            sha256: sha256_hex(bytes),
            kind: Some("equipment".to_string()),
        }
    }

    fn distribution_manifest(files: &[ModelPackFile]) -> ModelPackManifest {
        ModelPackManifest {
            format: MODEL_MANIFEST_FORMAT.to_string(),
            version: 20261108,
            pack_id: "16.22-20261108.1".to_string(),
            published_at: Some("2026-11-08T21:00:00+08:00".to_string()),
            min_app_version: Some("1.6.1".to_string()),
            channel: Some("stable".to_string()),
            rollout_percent: Some(100.0),
            base_url: "https://dl.example.invalid/model/16.22-20261108.1/".to_string(),
            files: files.to_vec(),
            ocr: Vec::new(),
        }
    }

    #[test]
    fn parses_and_validates_distribution_manifest() {
        let files = vec![
            file("model-item.pack", b"pack"),
            file("tables.bin", b"tables"),
        ];
        let manifest = distribution_manifest(&files);
        let raw = serde_json::to_string(&manifest).expect("serialize");
        let parsed = ModelPackManifest::parse(&raw).expect("parse");
        assert_eq!(parsed.version, 20261108);
        assert_eq!(parsed.pack_id, "16.22-20261108.1");
        assert_eq!(
            parsed.download_url("tables.bin"),
            "https://dl.example.invalid/model/16.22-20261108.1/tables.bin"
        );

        let bad_cases = [
            (r#"{"format":"wrong"}"#, "bad-format"),
            (
                r#"{"format":"rankpeek-model-manifest","version":0}"#,
                "bad-version",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a/b","baseUrl":"https://x/y/"}"#,
                "bad-pack-id",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a","baseUrl":"http://x/"}"#,
                "bad-base-url",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a","baseUrl":"https://x/y/","files":[]}"#,
                "bad-files",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a","baseUrl":"https://x/y/","files":[{"path":"../x","bytes":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
                "bad-file-path-0",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a","baseUrl":"https://x/y/","files":[{"path":"a","bytes":0,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
                "bad-file-bytes-0",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a","baseUrl":"https://x/y/","files":[{"path":"a","bytes":1,"sha256":"ABC"}]}"#,
                "bad-file-sha256-0",
            ),
            (
                r#"{"format":"rankpeek-model-manifest","version":1,"packId":"a","baseUrl":"https://x/y/","files":[{"path":"a","bytes":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"},{"path":"a","bytes":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#,
                "duplicate-file-path",
            ),
        ];
        for (raw, expected) in bad_cases {
            let error = ModelPackManifest::parse(raw).expect_err(expected);
            assert!(
                error.to_string().contains(expected),
                "expected {expected}, got {error}"
            );
        }
    }

    #[test]
    fn parses_bundled_manifest_and_required_version() {
        let files = vec![file("model-item.pack", b"pack")];
        let raw = serde_json::json!({
            "model_version": "1.5.0-16.22-20261108",
            "app_min_version": ">=1.5.0",
            "format_version": 1,
            "kind": 1,
            "files": files,
        })
        .to_string();
        let manifest = BundledPackManifest::parse(&raw).expect("parse bundled");
        assert_eq!(manifest.model_version, "1.5.0-16.22-20261108");
        assert_eq!(manifest.required_app_version(), Some("1.5.0"));
        assert_eq!(manifest.kind, Some(1));
        // 未知 format_version 必须拒绝
        let bad = raw.replace(r#""format_version":1"#, r#""format_version":2"#);
        let error = BundledPackManifest::parse(&bad).expect_err("bad format version");
        assert!(error.to_string().contains("unsupported-format-version"));
    }

    #[test]
    fn auto_detects_manifest_kind() {
        let files = vec![file("a.bin", b"a")];
        let distribution = serde_json::to_string(&distribution_manifest(&files)).expect("ser");
        assert!(matches!(
            AnyPackManifest::parse(&distribution).expect("dist"),
            AnyPackManifest::Distribution(_)
        ));
        let bundled = serde_json::json!({
            "model_version": "x",
            "format_version": 1,
            "files": files,
        })
        .to_string();
        assert!(matches!(
            AnyPackManifest::parse(&bundled).expect("bundled"),
            AnyPackManifest::Bundled(_)
        ));
        assert!(matches!(
            AnyPackManifest::parse(r#"{"foo":1}"#),
            Err(ModelPackError::UnknownFormat)
        ));
    }

    #[test]
    fn verifies_pack_dir_consistency() {
        let root = temp_root("verify");
        let files = vec![
            file("model-item.pack", b"pack-bytes"),
            file("tables.bin", b"tables"),
        ];
        fs::write(root.join("model-item.pack"), b"pack-bytes").expect("write");
        fs::write(root.join("tables.bin"), b"tables").expect("write");
        fs::write(root.join("manifest.json"), b"{}").expect("manifest");
        fs::write(root.join("pack.meta.json"), b"{}").expect("meta");
        let report = verify_pack_dir(&files, &root, &PackVerifyOptions::default()).expect("verify");
        assert!(report.ok, "report={report:?}");
        assert_eq!(report.checked, 2);
        assert!(report.unexpected.is_empty());

        // 额外非元数据文件 → unexpected（默认不失败，严格模式失败）
        fs::write(root.join("extra.bin"), b"extra").expect("extra");
        let report = verify_pack_dir(&files, &root, &PackVerifyOptions::default()).expect("verify");
        assert!(report.ok);
        assert_eq!(report.unexpected, vec!["extra.bin"]);
        let strict = PackVerifyOptions {
            strict_extra: true,
            ..PackVerifyOptions::default()
        };
        let report = verify_pack_dir(&files, &root, &strict).expect("strict");
        assert!(!report.ok);

        // 缺失 / 大小 / 哈希
        fs::remove_file(root.join("tables.bin")).expect("remove");
        fs::write(root.join("model-item.pack"), b"PACK-BYTES").expect("same-size-tamper");
        let report = verify_pack_dir(&files, &root, &PackVerifyOptions::default()).expect("verify");
        assert!(!report.ok);
        assert_eq!(report.missing, vec!["tables.bin"]);
        assert_eq!(report.hash_mismatch, vec!["model-item.pack"]);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn compares_active_state() {
        let files = vec![file("a.bin", b"a")];
        let manifest = distribution_manifest(&files);
        let active = ActivePackState {
            version: 20261108,
            pack_id: manifest.pack_id.clone(),
            files: files.clone(),
            activated_at: Some("2026-11-09T06:32:40Z".to_string()),
        };
        let comparison = compare_active(&manifest, &active);
        assert_eq!(comparison.relation, VersionRelation::UpToDate);
        assert!(comparison.pack_id_matches);
        assert!(comparison.files_match);

        let older = ActivePackState {
            version: 20261107,
            ..active.clone()
        };
        assert_eq!(
            compare_active(&manifest, &older).relation,
            VersionRelation::Newer
        );
        let newer = ActivePackState {
            version: 20261109,
            ..active.clone()
        };
        assert_eq!(
            compare_active(&manifest, &newer).relation,
            VersionRelation::Older
        );
        let wrong_pack = ActivePackState {
            pack_id: "other".to_string(),
            ..active
        };
        assert!(!compare_active(&manifest, &wrong_pack).pack_id_matches);
    }

    #[test]
    fn cross_checks_sha256sums() {
        let files = vec![file("a.bin", b"a"), file("b.bin", b"b")];
        let sums = BaselineSums {
            format: BASELINE_SUMS_FORMAT.to_string(),
            pack_version: Some("1.5.0".to_string()),
            files: vec![
                file("a.bin", b"a"),
                file("b.bin", b"b"),
                file("manifest.json", b"{}"),
            ],
        };
        let check = cross_check_sums(&files, &sums);
        assert!(check.ok);
        assert_eq!(check.checked, 2);
        assert_eq!(check.extra_in_sums, vec!["manifest.json"]);
        let tampered = BaselineSums {
            files: vec![file("a.bin", b"different"), file("b.bin", b"b")],
            ..sums
        };
        let check = cross_check_sums(&files, &tampered);
        assert!(!check.ok);
        assert_eq!(check.mismatches, vec!["a.bin"]);
        fs::create_dir_all(std::env::temp_dir()).ok();
    }

    #[test]
    fn semver_and_rollout_are_deterministic() {
        assert_eq!(
            compare_semver_3("1.6.1", "1.6.1"),
            std::cmp::Ordering::Equal
        );
        assert_eq!(
            compare_semver_3("1.6.2", "1.6.1"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(compare_semver_3("1.5.0", "1.6.0"), std::cmp::Ordering::Less);
        assert_eq!(
            compare_semver_3("1.6.1-beta.1", "1.6.1"),
            std::cmp::Ordering::Less
        );
        assert!(!rollout_included("install-1", 0.0));
        assert!(rollout_included("install-1", 100.0));
        assert_eq!(
            rollout_included("install-1", 37.0),
            rollout_included("install-1", 37.0)
        );
    }
}
