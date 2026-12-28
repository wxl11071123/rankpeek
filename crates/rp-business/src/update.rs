//! 更新检查与下载（旧版 `frontend/src/main/updateChecker.ts` 的 Rust 版）。
//!
//! 旧版行为（盘点文档 §3.5）：
//! - 清单 `latest.yml` 有**两个源**：先 R2 公开域名（快），失败/超时再回退 `api.example.invalid`
//!   （慢但一直能通）；两个源都失败就静默放弃（不重试、不提示）；
//! - 清单解析 `version` / `path` 或 `  url` / `mirrors` 列表；
//! - 只升不降：远端版本 ≤ 当前版本视为无更新；
//! - 下载地址 = mirrors 优先，没有则 `{download_base}/{path}`；
//! - 下载器按 mirrors 依次回退。
//!
//! 本模块补充了旧版没有的：**清单缓存**（网络全挂时返回缓存清单并标记 `stale`）、
//! 安装包 `size`/`sha512` 校验（electron-builder `latest.yml` 自带这两个字段）。
//!
//! 安全边界：**只检查/下载/校验，不执行安装**。NSIS 静默安装参数（`/S`、`/D=`）
//! 只在文档里说明，由后续原生安装器实现负责，避免迁移期误触发安装。
//! 仓库不写真实更新源地址：生产调用方通过配置/环境变量传入（`RANKPEEK_UPDATE_MANIFEST_URLS`）。

use std::cmp::Ordering;
use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use thiserror::Error;

use crate::cache::{CacheError, FileCache};
use crate::http::{HttpRequest, HttpTransport};
use crate::time::now_ms;

/// 清单地址环境变量（逗号分隔，按顺序回退）。
pub const UPDATE_MANIFEST_URLS_ENV: &str = "RANKPEEK_UPDATE_MANIFEST_URLS";
/// 下载基地址环境变量（清单没给 mirrors 时用）。
pub const UPDATE_DOWNLOAD_BASE_ENV: &str = "RANKPEEK_UPDATE_DOWNLOAD_BASE";
/// 清单缓存 key。
pub const MANIFEST_CACHE_KEY: &str = "update.latest-yml";
/// 清单默认缓存时间。
pub const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
/// 清单响应体上限。
pub const DEFAULT_MAX_MANIFEST_BYTES: usize = 256 * 1024;
/// 安装包响应体上限（真实安装包约 100MB，给足余量；生产若改为流式下载可调小）。
pub const DEFAULT_MAX_INSTALLER_BYTES: usize = 512 * 1024 * 1024;

/// 更新检查错误。
#[derive(Debug, Error)]
pub enum UpdateError {
    /// 清单内容非法（缺 version/path、sha512 格式错等）。
    #[error("update manifest is invalid: {0}")]
    InvalidManifest(String),
    /// 没有配置任何清单源。
    #[error("no update manifest source configured")]
    NotConfigured,
    /// 所有清单源都失败。
    #[error("all update manifest sources failed: {0}")]
    AllSourcesFailed(String),
    /// 安装包下载失败（含所有 mirrors）。
    #[error("installer download failed: {0}")]
    DownloadFailed(String),
    /// 安装包完整性校验失败。
    #[error("installer integrity check failed: {0}")]
    Integrity(String),
    /// 文件 IO 错误。
    #[error("update io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: io::Error,
    },
    /// 缓存错误。
    #[error("update cache error: {0}")]
    Cache(String),
}

impl From<CacheError> for UpdateError {
    fn from(error: CacheError) -> Self {
        Self::Cache(error.to_string())
    }
}

/// 更新检查配置。
#[derive(Debug, Clone)]
pub struct UpdateConfig {
    /// 清单源（按顺序尝试，前一个失败换下一个）。
    pub manifest_urls: Vec<String>,
    /// 下载基地址（清单没给 mirrors 时拼 `{base}/{path}`）。
    pub download_base: Option<String>,
    /// 出站 User-Agent。
    pub user_agent: String,
    /// 单请求超时。
    pub request_timeout: Duration,
    /// 清单响应体上限。
    pub max_manifest_bytes: usize,
    /// 安装包响应体上限。
    pub max_installer_bytes: usize,
    /// 清单缓存时间；`None` 关闭缓存。
    pub cache_ttl: Option<Duration>,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            manifest_urls: Vec::new(),
            download_base: None,
            user_agent: format!("RankPeek/{}", crate::APP_VERSION),
            request_timeout: Duration::from_secs(8),
            max_manifest_bytes: DEFAULT_MAX_MANIFEST_BYTES,
            max_installer_bytes: DEFAULT_MAX_INSTALLER_BYTES,
            cache_ttl: Some(DEFAULT_CACHE_TTL),
        }
    }
}

impl UpdateConfig {
    /// 用一组清单源构造（按顺序回退）。
    pub fn new(manifest_urls: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            manifest_urls: manifest_urls
                .into_iter()
                .map(|url| url.into().trim().to_string())
                .filter(|url| !url.is_empty())
                .collect(),
            ..Self::default()
        }
    }

    /// 从环境变量读取（`RANKPEEK_UPDATE_MANIFEST_URLS` 逗号分隔 + `RANKPEEK_UPDATE_DOWNLOAD_BASE`）。
    pub fn from_env() -> Self {
        let urls = std::env::var(UPDATE_MANIFEST_URLS_ENV)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();
        let mut config = Self::new(urls);
        if let Ok(base) = std::env::var(UPDATE_DOWNLOAD_BASE_ENV) {
            let base = base.trim().trim_end_matches('/');
            if !base.is_empty() {
                config.download_base = Some(base.to_string());
            }
        }
        config
    }

    /// 覆盖下载基地址。
    pub fn with_download_base(mut self, download_base: impl Into<String>) -> Self {
        let base = download_base.into();
        let base = base.trim().trim_end_matches('/');
        self.download_base = if base.is_empty() {
            None
        } else {
            Some(base.to_string())
        };
        self
    }

    /// 覆盖请求超时。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// 覆盖安装包大小上限。
    pub fn with_max_installer_bytes(mut self, max_bytes: usize) -> Self {
        self.max_installer_bytes = max_bytes;
        self
    }

    /// 关闭清单缓存。
    pub fn without_cache(mut self) -> Self {
        self.cache_ttl = None;
        self
    }

    /// 是否配置了清单源。
    pub fn configured(&self) -> bool {
        !self.manifest_urls.is_empty()
    }
}

/// `latest.yml` 解析结果（electron-builder 清单子集）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestYml {
    /// 远端版本（如 `1.6.1`）。
    pub version: String,
    /// 安装包文件名/相对路径（`path:` 或 `  url:` 行）。
    pub path: Option<String>,
    /// 备用下载地址（清单 `mirrors:` 段，每行一个）。
    pub mirrors: Vec<String>,
    /// 安装包 sha512（base64，electron-builder 字段）。
    pub sha512: Option<String>,
    /// 安装包字节数。
    pub size: Option<u64>,
}

impl LatestYml {
    /// 解析清单文本（容错行解析，口径对齐旧版 `updateChecker.ts` 的正则）。
    pub fn parse(raw: &str) -> Result<Self, UpdateError> {
        let mut version = None;
        let mut path = None;
        let mut mirrors = Vec::new();
        let mut sha512 = None;
        let mut size = None;
        let mut in_mirrors = false;
        for line in raw.lines() {
            let line = line.trim_end_matches('\r');
            let trimmed = line.trim();
            if in_mirrors {
                if let Some(item) = trimmed.strip_prefix("- ") {
                    let item = item.trim();
                    if !item.is_empty() {
                        mirrors.push(item.to_string());
                    }
                    continue;
                }
                if trimmed.is_empty() {
                    continue;
                }
                in_mirrors = false;
            }
            if trimmed == "mirrors:" {
                in_mirrors = true;
                continue;
            }
            let Some((key, value)) = trimmed.split_once(':') else {
                continue;
            };
            let key = key.trim();
            let value = unquote(value.trim());
            match key {
                "version" if version.is_none() => version = Some(value.to_string()),
                "path" if path.is_none() => path = Some(value.to_string()),
                "url" if path.is_none() => path = Some(value.to_string()),
                "sha512" if sha512.is_none() => sha512 = Some(value.to_string()),
                "size" if size.is_none() => size = value.parse::<u64>().ok(),
                _ => {}
            }
        }
        let version = version
            .filter(|value| !value.is_empty())
            .ok_or_else(|| UpdateError::InvalidManifest("missing version".to_string()))?;
        if let Some(sha512) = &sha512 {
            if sha512.len() != 88
                || !sha512
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '+' || ch == '/' || ch == '=')
            {
                return Err(UpdateError::InvalidManifest(
                    "sha512 must be base64 of 64 bytes".to_string(),
                ));
            }
        }
        Ok(Self {
            version,
            path,
            mirrors,
            sha512,
            size,
        })
    }
}

fn unquote(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && ((bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\''))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

/// 可用更新。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    /// 远端版本。
    pub version: String,
    /// 首选下载地址。
    pub url: String,
    /// 依次回退的下载地址（含 `url` 本身，顺序与旧版 `UpdateInfo.mirrors` 一致）。
    pub mirrors: Vec<String>,
    /// 安装包 sha512（base64）。
    pub sha512: Option<String>,
    /// 安装包字节数。
    pub size: Option<u64>,
}

/// 更新检查结果（不抛错：失败信息在 `errors` 里）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckOutcome {
    /// 是否配置了清单源。
    pub configured: bool,
    /// 当前版本。
    pub current_version: String,
    /// 远端版本（拿到清单时）。
    pub remote_version: Option<String>,
    /// 可用更新（远端版本更高时）。
    pub update: Option<UpdateInfo>,
    /// 是否来自缓存（所有网络源失败时的降级标记）。
    pub stale: bool,
    /// 实际尝试的清单源数量。
    pub sources_tried: usize,
    /// 各源错误。
    pub errors: Vec<String>,
    /// 检查时间（Unix 毫秒）。
    pub checked_at_ms: i64,
}

/// 安装包下载/校验结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadReport {
    /// 版本。
    pub version: String,
    /// 下载字节数。
    pub bytes: usize,
    /// 落盘路径（未传路径时为 `None`）。
    pub path: Option<String>,
    /// 实际使用的下载地址。
    pub source_url: String,
    /// 是否校验了大小。
    pub size_verified: bool,
    /// 是否校验了 sha512。
    pub sha512_verified: bool,
}

/// 更新检查/下载器。
pub struct UpdateChecker<T: HttpTransport> {
    http: T,
    config: UpdateConfig,
    cache: Option<FileCache>,
}

impl<T: HttpTransport> UpdateChecker<T> {
    /// 组装检查器（无缓存）。
    pub fn new(http: T, config: UpdateConfig) -> Self {
        Self {
            http,
            config,
            cache: None,
        }
    }

    /// 挂上清单缓存（网络全挂时用缓存清单降级，标记 `stale`）。
    pub fn with_cache(mut self, cache: FileCache) -> Self {
        self.cache = Some(cache);
        self
    }

    /// 配置。
    pub fn config(&self) -> &UpdateConfig {
        &self.config
    }

    /// 是否配置了清单源。
    pub fn configured(&self) -> bool {
        self.config.configured()
    }

    /// 检查更新：按顺序尝试清单源，全失败时回退缓存（`stale=true`）。
    pub fn check(&self, current_version: &str) -> UpdateCheckOutcome {
        let now = now_ms();
        let mut outcome = UpdateCheckOutcome {
            configured: self.config.configured(),
            current_version: current_version.trim().to_string(),
            remote_version: None,
            update: None,
            stale: false,
            sources_tried: 0,
            errors: Vec::new(),
            checked_at_ms: now,
        };
        if !self.config.configured() {
            outcome
                .errors
                .push("未配置更新清单源（RANKPEEK_UPDATE_MANIFEST_URLS）".to_string());
            return outcome;
        }
        for url in &self.config.manifest_urls {
            outcome.sources_tried += 1;
            match self.fetch_manifest(url) {
                Ok(raw) => match LatestYml::parse(&raw) {
                    Ok(manifest) => {
                        self.cache_manifest(&raw, now);
                        return self.outcome_from_manifest(outcome, &manifest, false);
                    }
                    Err(error) => outcome.errors.push(format!("{url}: {error}")),
                },
                Err(error) => outcome.errors.push(format!("{url}: {error}")),
            }
        }
        // 所有网络源失败：尝试缓存降级
        if let Some(cached) = self.cached_manifest() {
            if let Ok(manifest) = LatestYml::parse(&cached) {
                outcome
                    .errors
                    .push("所有清单源失败，使用缓存清单（stale）".to_string());
                return self.outcome_from_manifest(outcome, &manifest, true);
            }
        }
        outcome
    }

    /// 下载安装包并校验 size/sha512，按 mirrors 顺序回退；成功后原子落盘。
    pub fn download_to(
        &self,
        info: &UpdateInfo,
        path: &Path,
    ) -> Result<DownloadReport, UpdateError> {
        let mut urls: Vec<&str> = Vec::new();
        for url in std::iter::once(info.url.as_str()).chain(info.mirrors.iter().map(String::as_str))
        {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        let mut last_error = String::from("no download url");
        for url in urls {
            match self.fetch_bytes(url, self.config.max_installer_bytes) {
                Ok(bytes) => match verify_installer(info, &bytes) {
                    Ok((size_verified, sha512_verified)) => {
                        write_atomic(path, &bytes)?;
                        return Ok(DownloadReport {
                            version: info.version.clone(),
                            bytes: bytes.len(),
                            path: Some(path.to_string_lossy().into_owned()),
                            source_url: url.to_string(),
                            size_verified,
                            sha512_verified,
                        });
                    }
                    Err(error) => last_error = error.to_string(),
                },
                Err(error) => last_error = error,
            }
        }
        Err(UpdateError::DownloadFailed(last_error))
    }

    fn outcome_from_manifest(
        &self,
        mut outcome: UpdateCheckOutcome,
        manifest: &LatestYml,
        stale: bool,
    ) -> UpdateCheckOutcome {
        outcome.remote_version = Some(manifest.version.clone());
        outcome.stale = stale;
        if compare_versions(&manifest.version, &outcome.current_version) == Ordering::Greater {
            match self.build_update_info(manifest) {
                Ok(info) => outcome.update = Some(info),
                Err(error) => outcome.errors.push(error.to_string()),
            }
        }
        outcome
    }

    fn build_update_info(&self, manifest: &LatestYml) -> Result<UpdateInfo, UpdateError> {
        let file = manifest
            .path
            .as_deref()
            .filter(|file| !file.is_empty())
            .ok_or_else(|| UpdateError::InvalidManifest("missing path/url".to_string()))?;
        let mut urls: Vec<String> = manifest
            .mirrors
            .iter()
            .map(|mirror| mirror.trim().to_string())
            .filter(|mirror| !mirror.is_empty())
            .collect();
        if let Some(base) = &self.config.download_base {
            let from_base = join_download_url(base, file);
            if !urls.contains(&from_base) {
                urls.push(from_base);
            }
        }
        if urls.is_empty() {
            return Err(UpdateError::InvalidManifest(
                "manifest has no mirrors and no download base configured".to_string(),
            ));
        }
        Ok(UpdateInfo {
            version: manifest.version.clone(),
            url: urls[0].clone(),
            mirrors: urls,
            sha512: manifest.sha512.clone(),
            size: manifest.size,
        })
    }

    fn fetch_manifest(&self, url: &str) -> Result<String, String> {
        let request = HttpRequest {
            url: url.to_string(),
            user_agent: self.config.user_agent.clone(),
            timeout: self.config.request_timeout,
            max_body_bytes: self.config.max_manifest_bytes,
            headers: Vec::new(),
        };
        let response = self.http.get(&request).map_err(|error| error.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {}", response.status));
        }
        String::from_utf8(response.body).map_err(|error| format!("manifest is not UTF-8: {error}"))
    }

    fn fetch_bytes(&self, url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
        let request = HttpRequest {
            url: url.to_string(),
            user_agent: self.config.user_agent.clone(),
            timeout: self.config.request_timeout,
            max_body_bytes: max_bytes,
            headers: Vec::new(),
        };
        let response = self.http.get(&request).map_err(|error| error.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {} for {url}", response.status));
        }
        Ok(response.body)
    }

    fn cache_manifest(&self, raw: &str, now_ms: i64) {
        let (Some(cache), Some(ttl)) = (&self.cache, self.config.cache_ttl) else {
            return;
        };
        let _ = cache.put(MANIFEST_CACHE_KEY, raw.as_bytes(), Some(ttl), now_ms);
    }

    fn cached_manifest(&self) -> Option<String> {
        let cache = self.cache.as_ref()?;
        let hit = cache.get(MANIFEST_CACHE_KEY, now_ms()).ok()??;
        String::from_utf8(hit.entry.bytes).ok()
    }
}

/// 校验安装包：`size` 与 `sha512`（有则校验）。返回（size 已校验, sha512 已校验）。
pub fn verify_installer(info: &UpdateInfo, bytes: &[u8]) -> Result<(bool, bool), UpdateError> {
    let mut size_verified = false;
    if let Some(size) = info.size {
        if bytes.len() as u64 != size {
            return Err(UpdateError::Integrity(format!(
                "size mismatch: expected {size} bytes, got {}",
                bytes.len()
            )));
        }
        size_verified = true;
    }
    let mut sha512_verified = false;
    if let Some(expected) = &info.sha512 {
        let expected_bytes = base64::engine::general_purpose::STANDARD
            .decode(expected)
            .map_err(|error| {
                UpdateError::Integrity(format!("sha512 is not valid base64: {error}"))
            })?;
        let mut hasher = Sha512::new();
        hasher.update(bytes);
        let actual = hasher.finalize();
        if actual.as_slice() != expected_bytes.as_slice() {
            return Err(UpdateError::Integrity("sha512 mismatch".to_string()));
        }
        sha512_verified = true;
    }
    Ok((size_verified, sha512_verified))
}

/// 比较版本号（semver 风格：数字段逐段比较，预发布版本低于正式版）。
///
/// 兼容旧版 `compare-versions` 的常见输入（`1.6.1`、`1.6.1-beta.2`、`v1.6.1`）。
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let left = left.trim().trim_start_matches(['v', 'V']);
    let right = right.trim().trim_start_matches(['v', 'V']);
    let (left_core, left_pre) = split_prerelease(left);
    let (right_core, right_pre) = split_prerelease(right);
    let core = compare_numeric_core(left_core, right_core);
    if core != Ordering::Equal {
        return core;
    }
    match (left_pre, right_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => compare_prerelease(left, right),
    }
}

fn split_prerelease(version: &str) -> (&str, Option<&str>) {
    match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    }
}

fn compare_numeric_core(left: &str, right: &str) -> Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(part)) => {
                if part.parse::<u64>().unwrap_or(0) == 0 {
                    continue;
                }
                return Ordering::Less;
            }
            (Some(part), None) => {
                if part.parse::<u64>().unwrap_or(0) == 0 {
                    continue;
                }
                return Ordering::Greater;
            }
            (Some(left), Some(right)) => {
                let left = left.parse::<u64>().unwrap_or(0);
                let right = right.parse::<u64>().unwrap_or(0);
                match left.cmp(&right) {
                    Ordering::Equal => continue,
                    other => return other,
                }
            }
        }
    }
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(left), Some(right)) => {
                let left_number = left.parse::<u64>();
                let right_number = right.parse::<u64>();
                let ordering = match (left_number, right_number) {
                    (Ok(left), Ok(right)) => left.cmp(&right),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => left.cmp(right),
                };
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
        }
    }
}

fn join_download_url(base: &str, file: &str) -> String {
    if file.starts_with("http://") || file.starts_with("https://") {
        return file.to_string();
    }
    let base = base.trim_end_matches('/');
    let file = file.trim_start_matches('/');
    format!("{base}/{}", encode_path(file))
}

/// 只处理空格与非 ASCII 字节，保证 URL 可被 HTTP 客户端接受。
fn encode_path(path: &str) -> String {
    let mut output = String::with_capacity(path.len());
    for byte in path.as_bytes() {
        match byte {
            b' ' => output.push_str("%20"),
            b if b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b'.' | b'-' | b'_' | b'~' | b'+' | b'%') =>
            {
                output.push(*b as char)
            }
            other => output.push_str(&format!("%{other:02X}")),
        }
    }
    output
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| UpdateError::Io {
        path: parent.to_string_lossy().into_owned(),
        source: error,
    })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "installer".to_string());
    let temp = parent.join(format!(".{file_name}.tmp"));
    fs::write(&temp, bytes).map_err(|error| UpdateError::Io {
        path: temp.to_string_lossy().into_owned(),
        source: error,
    })?;
    if path.exists() {
        fs::remove_file(path).map_err(|error| UpdateError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
    }
    fs::rename(&temp, path).map_err(|error| UpdateError::Io {
        path: path.to_string_lossy().into_owned(),
        source: error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA512_ABC_BASE64: &str =
        "3a81oZNherrMQXNJriBBMRLm+k6JqX6iCp7u5ktV05ohkpkqJ0/BqDa6PCOj/uu9RU1EI2Q86A4qmslPpUyknw==";

    #[test]
    fn parses_basic_latest_yml() {
        let manifest = LatestYml::parse(
            "version: 1.6.1\npath: RankPeek Setup 1.6.1.exe\nreleaseDate: '2026-11-29'\n",
        )
        .expect("parse");
        assert_eq!(manifest.version, "1.6.1");
        assert_eq!(manifest.path.as_deref(), Some("RankPeek Setup 1.6.1.exe"));
        assert!(manifest.mirrors.is_empty());
        assert!(manifest.sha512.is_none());
        assert!(manifest.size.is_none());
    }

    #[test]
    fn parses_mirrors_and_integrity_fields() {
        let raw = format!(
            "version: 1.6.1\nfiles:\n  - url: RankPeek-Setup-1.6.1.exe\n    sha512: {SHA512_ABC_BASE64}\n    size: 12345\nmirrors:\n  - https://fast.example/download/a.exe\n  - https://slow.example/download/a.exe\npath: RankPeek-Setup-1.6.1.exe\n"
        );
        let manifest = LatestYml::parse(&raw).expect("parse");
        assert_eq!(manifest.version, "1.6.1");
        assert_eq!(manifest.path.as_deref(), Some("RankPeek-Setup-1.6.1.exe"));
        assert_eq!(
            manifest.mirrors,
            vec![
                "https://fast.example/download/a.exe".to_string(),
                "https://slow.example/download/a.exe".to_string()
            ]
        );
        assert_eq!(manifest.size, Some(12345));
    }

    #[test]
    fn rejects_manifest_without_version() {
        let error = LatestYml::parse("path: a.exe\n").expect_err("no version");
        assert!(matches!(error, UpdateError::InvalidManifest(_)));
    }

    #[test]
    fn rejects_bad_sha512() {
        let error = LatestYml::parse("version: 1.6.1\nsha512: not-base64\n").expect_err("bad sha");
        assert!(matches!(error, UpdateError::InvalidManifest(_)));
    }

    #[test]
    fn compares_versions_like_semver() {
        assert_eq!(compare_versions("1.6.1", "1.6.1"), Ordering::Equal);
        assert_eq!(compare_versions("1.6.2", "1.6.1"), Ordering::Greater);
        assert_eq!(compare_versions("1.5.9", "1.6.0"), Ordering::Less);
        assert_eq!(compare_versions("1.6", "1.6.0"), Ordering::Equal);
        assert_eq!(compare_versions("v1.6.1", "1.6.1"), Ordering::Equal);
        assert_eq!(compare_versions("1.6.1", "1.6.1-beta.1"), Ordering::Greater);
        assert_eq!(
            compare_versions("1.6.1-beta.2", "1.6.1-beta.10"),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("1.6.1-rc.1", "1.6.1-beta.9"),
            Ordering::Greater
        );
    }

    #[test]
    fn verifies_size_and_sha512() {
        let mut hasher = Sha512::new();
        hasher.update(b"abc");
        let digest = hasher.finalize();
        let encoded = base64::engine::general_purpose::STANDARD.encode(digest);
        let info = UpdateInfo {
            version: "1.6.1".into(),
            url: "https://example.invalid/a.exe".into(),
            mirrors: vec![],
            sha512: Some(encoded),
            size: Some(3),
        };
        let (size, sha) = verify_installer(&info, b"abc").expect("verify");
        assert!(size && sha);

        let error = verify_installer(&info, b"abcd").expect_err("size");
        assert!(matches!(error, UpdateError::Integrity(_)));

        let tampered = UpdateInfo {
            size: Some(3),
            ..info
        };
        let error = verify_installer(&tampered, b"abd").expect_err("sha");
        assert!(matches!(error, UpdateError::Integrity(_)));

        let empty = UpdateInfo {
            version: "1.6.1".into(),
            url: "https://example.invalid/a.exe".into(),
            mirrors: vec![],
            sha512: None,
            size: None,
        };
        assert_eq!(
            verify_installer(&empty, b"abc").expect("no checks"),
            (false, false)
        );
    }

    #[test]
    fn joins_download_urls_and_encodes_spaces() {
        assert_eq!(
            join_download_url("https://dl.example/download/", "RankPeek Setup.exe"),
            "https://dl.example/download/RankPeek%20Setup.exe"
        );
        assert_eq!(
            join_download_url(
                "https://dl.example/download",
                "https://mirror.example/a.exe"
            ),
            "https://mirror.example/a.exe"
        );
        assert_eq!(
            encode_path("安装包 1.6.1.exe"),
            "%E5%AE%89%E8%A3%85%E5%8C%85%201.6.1.exe"
        );
    }

    #[test]
    fn known_sha512_vector() {
        let mut hasher = Sha512::new();
        hasher.update(b"abc");
        let encoded = base64::engine::general_purpose::STANDARD.encode(hasher.finalize());
        assert_eq!(encoded, SHA512_ABC_BASE64);
    }
}
