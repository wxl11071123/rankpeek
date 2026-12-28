//! 数据包检查/下载状态机：过期判断、下载冷却、失败退避、离线降级。
//!
//! 行为对齐旧版 `AramggBundleService`：
//! - 启动 90s 后首次检查、之后每 6h 醒一次，但真正发请求受 `minIntervalHours`（默认 36h）约束；
//! - 本地没有数据时无视冷却立即下载（自愈）；
//! - 手动 `check(true)` 无视冷却；
//! - 失败按 30 分钟起步指数退避（最长 6h），成功清零；
//! - **失败保留本地已有数据**：[`HextechService::snapshot`] 仍返回缓存并标记 `stale`；
//! - 本地也没有数据时返回空（`available=false`），不回退任何外部数据源。
//!
//! 与旧版的一处刻意差异：旧版 `nextCheckAt` 对外是 ISO 字符串、状态文件里是 epoch 毫秒；
//! Rust 版状态 DTO 统一用 epoch 毫秒（`nextCheckAt`），避免为了一个字段引入时间库。

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::http::{HttpRequest, HttpTransport};
use crate::time::{format_iso8601_utc, Clock};

use super::model::{
    Bundle, BundleManifest, BundleState, BundleStatus, CheckState, DEFAULT_MIN_INTERVAL_MS,
};
use super::store::{BundleStore, StoreError};

/// 失败退避起点：30 分钟。
pub const BACKOFF_BASE_MS: i64 = 30 * 60 * 1000;
/// 失败退避上限：6 小时。
pub const MAX_BACKOFF_MS: i64 = 6 * 60 * 60 * 1000;
/// 整包下载默认重试次数（旧版 `BUNDLE_DOWNLOAD_ATTEMPTS = 4`）。
pub const MAX_DOWNLOAD_ATTEMPTS: u32 = 4;
/// 整包响应体上限（真实包 < 1MB，给足余量）。
pub const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// manifest 响应体上限。
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// 分发地址环境变量（仓库不写真实地址，与旧版 `endpoints.properties` 约定一致）。
pub const BUNDLE_BASE_URL_ENV: &str = "RANKPEEK_HEXTECH_BUNDLE_BASE_URL";

/// 数据包服务配置。
#[derive(Debug, Clone)]
pub struct BundleConfig {
    /// 分发地址（空 = 功能关闭，不联网）。
    pub base_url: String,
    /// 出站 User-Agent。
    pub user_agent: String,
    /// 单请求超时。
    pub request_timeout: Duration,
    /// 默认下载冷却（毫秒）；manifest 的 `minIntervalHours` 优先。
    pub min_interval_ms: i64,
    /// 整包下载最大尝试次数（含首次）。
    pub max_download_attempts: u32,
}

impl Default for BundleConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            user_agent: format!("RankPeek/{}", crate::APP_VERSION),
            request_timeout: Duration::from_secs(8),
            min_interval_ms: DEFAULT_MIN_INTERVAL_MS,
            max_download_attempts: MAX_DOWNLOAD_ATTEMPTS,
        }
    }
}

impl BundleConfig {
    /// 用分发地址构造（自动去掉尾部 `/`）。
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: normalize_base_url(base_url.into()),
            ..Self::default()
        }
    }

    /// 从环境变量 `RANKPEEK_HEXTECH_BUNDLE_BASE_URL` 读取分发地址。
    pub fn from_env() -> Self {
        Self::new(std::env::var(BUNDLE_BASE_URL_ENV).unwrap_or_default())
    }

    /// 覆盖 User-Agent。
    pub fn with_user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.user_agent = user_agent.into();
        self
    }

    /// 覆盖请求超时。
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// 覆盖默认下载冷却。
    pub fn with_min_interval(mut self, min_interval: Duration) -> Self {
        self.min_interval_ms = min_interval.as_millis() as i64;
        self
    }

    /// 覆盖下载尝试次数（至少 1）。
    pub fn with_max_download_attempts(mut self, attempts: u32) -> Self {
        self.max_download_attempts = attempts.max(1);
        self
    }

    /// 是否配置了分发地址。
    pub fn configured(&self) -> bool {
        !self.base_url.is_empty()
    }

    /// 当前默认冷却小时数（向上取整，至少 1）。
    pub fn min_interval_hours(&self) -> u64 {
        let ms = self.min_interval_ms.max(60_000);
        (ms as u64).div_ceil(3_600_000)
    }
}

#[derive(Debug)]
struct RuntimeState {
    state: CheckState,
    message: Option<String>,
    error: Option<String>,
    remote_version: Option<String>,
    running: bool,
    min_interval_ms: i64,
}

impl Default for RuntimeState {
    fn default() -> Self {
        Self {
            state: CheckState::Idle,
            message: None,
            error: None,
            remote_version: None,
            running: false,
            min_interval_ms: DEFAULT_MIN_INTERVAL_MS,
        }
    }
}

/// `check()` 结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    /// 是否配置了分发地址。
    pub configured: bool,
    /// 是否更新到了新版本。
    pub updated: bool,
    /// 本次是否真的下载了整包。
    pub downloaded: bool,
    /// 缓存是否已过期/上次失败（离线降级标记）。
    pub stale: bool,
    /// 本次错误（成功为 `None`）。
    pub error: Option<String>,
    /// 检查后的完整状态。
    pub status: BundleStatus,
}

/// 离线快照来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SnapshotSource {
    /// 来自本地缓存。
    Cache,
    /// 本地没有数据。
    Missing,
}

/// 离线快照：网络不可用时调用方拿这个继续渲染，并据 `stale` 标记提示用户。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleSnapshot {
    /// 本地是否有可用数据。
    pub available: bool,
    /// 数据是否过期/上次检查失败。
    pub stale: bool,
    /// 数据来源。
    pub source: SnapshotSource,
    /// 解析后的数据包（`available=false` 时为 `None`）。
    pub bundle: Option<Bundle>,
    /// 读取时的非致命告警。
    pub warnings: Vec<String>,
    /// 当前状态。
    pub status: BundleStatus,
}

/// 海斗自采数据包服务。
pub struct HextechService<T: HttpTransport> {
    store: BundleStore,
    http: T,
    clock: Arc<dyn Clock>,
    config: BundleConfig,
    runtime: Mutex<RuntimeState>,
}

impl<T: HttpTransport> HextechService<T> {
    /// 组装服务。
    pub fn new(store: BundleStore, http: T, clock: Arc<dyn Clock>, config: BundleConfig) -> Self {
        Self {
            store,
            http,
            clock,
            config,
            runtime: Mutex::new(RuntimeState::default()),
        }
    }

    /// 本地存储。
    pub fn store(&self) -> &BundleStore {
        &self.store
    }

    /// 配置。
    pub fn config(&self) -> &BundleConfig {
        &self.config
    }

    /// 传输层（测试里用来检查请求次数/URL）。
    pub fn transport(&self) -> &T {
        &self.http
    }

    /// 是否配置了分发地址。
    pub fn configured(&self) -> bool {
        self.config.configured()
    }

    /// 当前本地版本（读状态文件，失败时回退 `data-version.txt`）。
    pub fn local_version(&self) -> Option<String> {
        self.store.load_state().local_version
    }

    /// 当前状态 DTO。
    pub fn status(&self) -> BundleStatus {
        let state = self.store.load_state();
        let now = self.clock.now_ms();
        self.status_from_state(&state, now)
    }

    /// 榜单只读查询（本地数据包 → 强化榜/英雄榜/详情/最佳强化；不联网）。
    ///
    /// UI 海斗页/悬浮窗用这个：本地没数据时返回空视图，读取告警可从
    /// [`super::query::HextechQuery::warnings`] 取。
    pub fn query(&self) -> super::query::HextechQuery {
        match self.store.load() {
            Ok(loaded) => {
                super::query::HextechQuery::from_optional(Some(loaded.bundle), loaded.warnings)
            }
            Err(StoreError::NotInstalled(_)) => super::query::HextechQuery::default(),
            Err(error) => super::query::HextechQuery::from_optional(None, vec![error.to_string()]),
        }
    }

    /// 离线快照：只读本地，不联网；网络失败后调用方靠它继续用缓存。
    pub fn snapshot(&self) -> BundleSnapshot {
        let status = self.status();
        match self.store.load() {
            Ok(loaded) => BundleSnapshot {
                available: true,
                stale: status.stale,
                source: SnapshotSource::Cache,
                bundle: Some(loaded.bundle),
                warnings: loaded.warnings,
                status,
            },
            Err(StoreError::NotInstalled(_)) => BundleSnapshot {
                available: false,
                stale: false,
                source: SnapshotSource::Missing,
                bundle: None,
                warnings: Vec::new(),
                status,
            },
            Err(error) => BundleSnapshot {
                available: false,
                stale: status.stale,
                source: SnapshotSource::Missing,
                bundle: None,
                warnings: vec![error.to_string()],
                status,
            },
        }
    }

    /// 检查并按需下载；`force=true` 无视下载冷却（手动"检查更新"）。
    ///
    /// 永远不 panic、不向调用方抛错：失败会写进返回值的 `error` 与状态，并保留本地数据。
    pub fn check(&self, force: bool) -> CheckResult {
        let now = self.clock.now_ms();
        let mut state = self.store.load_state();
        if !self.configured() {
            self.set_runtime(
                CheckState::Idle,
                Some("未配置数据包分发地址（功能关闭）".to_string()),
                None,
            );
            return self.result_from_state(&state, now, false, false);
        }
        {
            let mut runtime = self.runtime.lock().expect("runtime lock");
            if runtime.running {
                // 后台自动检查 / 用户连点：直接返回当前状态（旧版同口径）
                drop(runtime);
                return self.result_from_state(&state, now, false, false);
            }
            runtime.running = true;
            runtime.state = CheckState::Checking;
            runtime.message = Some("正在检查更新".to_string());
            runtime.error = None;
        }
        let result = self.check_inner(force, now, &mut state);
        self.runtime.lock().expect("runtime lock").running = false;
        result
    }

    fn check_inner(&self, force: bool, now: i64, state: &mut BundleState) -> CheckResult {
        let local = self.store.is_installed();
        if !force && !is_due(state, local, now) {
            self.set_runtime(CheckState::Idle, Some("未到检查时间".to_string()), None);
            return self.result_from_state(state, now, false, false);
        }
        let manifest = match self.fetch_manifest() {
            Ok(manifest) => manifest,
            Err(reason) => {
                self.mark_failure(state, now, &reason);
                self.set_runtime(CheckState::Error, Some(reason.clone()), Some(reason));
                return self.result_from_state(state, now, false, false);
            }
        };
        if manifest.min_interval_hours > 0 {
            self.set_min_interval(manifest.min_interval_ms());
        }
        state.remote_version = Some(manifest.version.clone());
        self.set_remote_version(Some(manifest.version.clone()));
        if local && state.local_version.as_deref() == Some(manifest.version.as_str()) {
            apply_manifest_counts(state, &manifest);
            let message = format!("数据已是最新（{}）", manifest.version);
            self.mark_success(state, now, false);
            self.set_runtime(CheckState::Idle, Some(message), None);
            return self.result_from_state(state, now, false, false);
        }
        self.set_runtime(
            CheckState::Downloading,
            Some(format!("正在下载数据包 {}", manifest.version)),
            None,
        );
        let mut last_error = "下载数据包失败".to_string();
        let attempts = self.config.max_download_attempts.max(1);
        for attempt in 1..=attempts {
            let url = self.bundle_file_url(&manifest, attempt, now);
            match self.fetch_bytes(&url) {
                Ok(raw) => match self
                    .store
                    .install_verified(&manifest.version, &manifest, &raw)
                {
                    Ok(report) => {
                        state.local_version = Some(report.version.clone());
                        state.bytes = raw.len() as u64;
                        state.definitions = report.definitions;
                        state.global_stats = report.global_stats;
                        state.matrices = report.matrices;
                        let message = format!("已更新到 {}", report.version);
                        self.mark_success(state, now, true);
                        self.set_runtime(CheckState::Idle, Some(message), None);
                        return self.result_from_state(state, now, true, true);
                    }
                    Err(error) => last_error = error.to_string(),
                },
                Err(reason) => last_error = reason,
            }
        }
        self.mark_failure(state, now, &last_error);
        self.set_runtime(
            CheckState::Error,
            Some(last_error.clone()),
            Some(last_error),
        );
        self.result_from_state(state, now, false, false)
    }

    fn fetch_manifest(&self) -> Result<BundleManifest, String> {
        let url = format!("{}/manifest.json", self.config.base_url);
        let request = HttpRequest {
            url,
            user_agent: self.config.user_agent.clone(),
            timeout: self.config.request_timeout,
            max_body_bytes: MAX_MANIFEST_BYTES,
            headers: Vec::new(),
        };
        let response = self.http.get(&request).map_err(|error| error.to_string())?;
        if response.status != 200 {
            return Err(format!("manifest HTTP {}", response.status));
        }
        let text = String::from_utf8(response.body)
            .map_err(|error| format!("manifest is not UTF-8: {error}"))?;
        BundleManifest::from_json(&text).map_err(|error| error.to_string())
    }

    fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let request = HttpRequest {
            url: url.to_string(),
            user_agent: self.config.user_agent.clone(),
            timeout: self.config.request_timeout,
            max_body_bytes: MAX_BODY_BYTES,
            headers: Vec::new(),
        };
        let response = self.http.get(&request).map_err(|error| error.to_string())?;
        if response.status != 200 {
            return Err(format!("HTTP {} for {url}", response.status));
        }
        Ok(response.body)
    }

    fn bundle_file_url(&self, manifest: &BundleManifest, attempt: u32, now: i64) -> String {
        let mut url = format!("{}/{}", self.config.base_url, manifest.file);
        if attempt > 1 {
            // 旧版经验：同一 URL 可能在不同 CDN 边缘拿到被重新压缩过的坏副本，
            // 重试时加随机 query 强制换节点。
            let cache_buster = splitmix64(now as u64 ^ attempt as u64);
            url.push_str(&format!("?cb={cache_buster:x}"));
        }
        url
    }

    fn mark_success(&self, state: &mut BundleState, now: i64, downloaded: bool) {
        state.failure_count = 0;
        state.checked_at = Some(format_iso8601_utc(now));
        if downloaded {
            state.updated_at = Some(format_iso8601_utc(now));
        }
        let min_interval = self.min_interval_ms();
        state.next_check_at = now.saturating_add(jitter(min_interval, now));
        let _ = self.store.save_state(state);
    }

    fn mark_failure(&self, state: &mut BundleState, now: i64, _reason: &str) {
        state.failure_count = (state.failure_count + 1).min(6);
        state.checked_at = Some(format_iso8601_utc(now));
        let exponent = state.failure_count.saturating_sub(1).min(5);
        let backoff = (BACKOFF_BASE_MS << exponent).min(MAX_BACKOFF_MS);
        state.next_check_at = now.saturating_add(jitter(backoff, now));
        let _ = self.store.save_state(state);
    }

    fn status_from_state(&self, state: &BundleState, now: i64) -> BundleStatus {
        let runtime = self.runtime.lock().expect("runtime lock");
        let local = self.store.is_installed();
        let matrices = if state.matrices > 0 {
            state.matrices
        } else {
            self.store.matrix_file_count()
        };
        let stale = is_stale(state, local, now);
        let min_interval_ms = runtime.min_interval_ms.max(60_000);
        BundleStatus {
            configured: self.configured(),
            state: runtime.state.as_str().to_string(),
            local_version: state.local_version.clone(),
            remote_version: runtime
                .remote_version
                .clone()
                .or_else(|| state.remote_version.clone()),
            updated_at: state.updated_at.clone(),
            checked_at: state.checked_at.clone(),
            next_check_at: (state.next_check_at > 0).then_some(state.next_check_at),
            bytes: state.bytes,
            definitions: state.definitions,
            global_stats: state.global_stats,
            matrices,
            min_interval_hours: (min_interval_ms as u64).div_ceil(3_600_000),
            message: runtime.message.clone(),
            error: runtime.error.clone(),
            stale,
        }
    }

    fn result_from_state(
        &self,
        state: &BundleState,
        now: i64,
        updated: bool,
        downloaded: bool,
    ) -> CheckResult {
        let status = self.status_from_state(state, now);
        CheckResult {
            configured: status.configured,
            updated,
            downloaded,
            stale: status.stale,
            error: status.error.clone(),
            status,
        }
    }

    fn set_runtime(&self, state: CheckState, message: Option<String>, error: Option<String>) {
        let mut runtime = self.runtime.lock().expect("runtime lock");
        runtime.state = state;
        runtime.message = message;
        runtime.error = error;
    }

    fn set_remote_version(&self, version: Option<String>) {
        self.runtime.lock().expect("runtime lock").remote_version = version;
    }

    fn set_min_interval(&self, min_interval_ms: i64) {
        self.runtime.lock().expect("runtime lock").min_interval_ms = min_interval_ms.max(60_000);
    }

    fn min_interval_ms(&self) -> i64 {
        self.runtime.lock().expect("runtime lock").min_interval_ms
    }
}

fn apply_manifest_counts(state: &mut BundleState, manifest: &BundleManifest) {
    if manifest.counts.definitions > 0 {
        state.definitions = manifest.counts.definitions;
    }
    if manifest.counts.global_stats > 0 {
        state.global_stats = manifest.counts.global_stats;
    }
    if manifest.counts.matrices > 0 {
        state.matrices = manifest.counts.matrices;
    }
}

fn is_due(state: &BundleState, local: bool, now: i64) -> bool {
    !local || state.next_check_at <= 0 || now >= state.next_check_at
}

fn is_stale(state: &BundleState, local: bool, now: i64) -> bool {
    // 没有本地缓存时"stale"没有意义（是 missing 而不是 stale）；只有存在缓存时
    // 上次失败或超过应检查时间才标记过期，供 UI 提示"数据可能不是最新"。
    local && (state.failure_count > 0 || (state.next_check_at > 0 && now >= state.next_check_at))
}

fn normalize_base_url(url: String) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// 在基准值上加 0~10% 抖动（旧版 `jitter` 同口径，最小 60s）。
fn jitter(base_ms: i64, seed: i64) -> i64 {
    let base = base_ms.max(60_000);
    let range = ((base / 10) as u64).saturating_add(1);
    let mixed = splitmix64(seed as u64 ^ 0x9E37_79B9_7F4A_7C15);
    base.saturating_add((mixed % range) as i64)
}

fn splitmix64(seed: u64) -> u64 {
    let mut value = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::mock::MockTransport;
    use crate::http::{HttpError, HttpResponse};
    use crate::paths::BusinessPaths;
    use crate::time::ManualClock;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::fs;
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    const NOW: i64 = 1_793_109_247_445; // 2026-10-27T13:54:07.445Z
    const BASE: &str = "https://bundle.test/aramgg";

    struct TestService {
        service: HextechService<MockTransport>,
        clock: Arc<ManualClock>,
        store: BundleStore,
        root: PathBuf,
    }

    impl TestService {
        fn new(tag: &str, responses: Vec<Result<HttpResponse, HttpError>>) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir().join(format!("rp-biz-service-{tag}-{unique}"));
            let paths = BusinessPaths::new(&root);
            paths.init().expect("init layout");
            let store = BundleStore::new(paths.hextech_bundle_dir());
            let clock = Arc::new(ManualClock::new(NOW));
            let service = HextechService::new(
                store.clone(),
                MockTransport::new(responses),
                clock.clone(),
                BundleConfig::new(BASE),
            );
            Self {
                service,
                clock,
                store,
                root,
            }
        }

        fn install_fixture(&self) {
            self.store
                .install_json("16.21.6", &fixture_bundle_json())
                .expect("install fixture");
        }
    }

    impl Drop for TestService {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.root).ok();
        }
    }

    fn fixture_bundle_json() -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("bundle")
            .join("bundle-16.21.6.json");
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).expect("gzip write");
        encoder.finish().expect("gzip finish")
    }

    fn manifest_for(version: &str, file: &str, body: &[u8]) -> String {
        format!(
            r#"{{"version":"{version}","file":"{file}","sha256":"{}","bytes":{},"minIntervalHours":36,"counts":{{"definitions":8,"globalStats":8,"matrices":2}}}}"#,
            crate::hextech::store::sha256_hex(body),
            body.len()
        )
    }

    fn ok(body: impl Into<Vec<u8>>) -> Result<HttpResponse, HttpError> {
        Ok(HttpResponse {
            status: 200,
            body: body.into(),
        })
    }

    fn offline() -> Result<HttpResponse, HttpError> {
        Err(HttpError::Connect("offline in test".to_string()))
    }

    fn gz_fixture() -> Vec<u8> {
        gzip(fixture_bundle_json().as_bytes())
    }

    fn assert_installed(service: &TestService) {
        let loaded = service.store.load().expect("load installed bundle");
        assert_eq!(loaded.bundle.version, "16.21.6");
        assert_eq!(loaded.bundle.counts().definitions, 8);
        assert_eq!(loaded.bundle.counts().matrices, 2);
    }

    #[test]
    fn installs_from_manifest_and_gzip() {
        let body = gz_fixture();
        let manifest = manifest_for("16.21.6", "aramgg-16.21.6.json.gz", &body);
        let test = TestService::new("install", vec![ok(manifest), ok(body.clone())]);
        let result = test.service.check(false);
        assert!(result.configured);
        assert!(result.updated, "error={:?}", result.error);
        assert!(result.downloaded);
        assert!(!result.stale);
        assert!(result.error.is_none(), "error={:?}", result.error);
        assert_eq!(result.status.local_version.as_deref(), Some("16.21.6"));
        assert_eq!(result.status.definitions, 8);
        assert_eq!(result.status.global_stats, 8);
        assert_eq!(result.status.matrices, 2);
        assert_eq!(result.status.bytes, body.len() as u64);
        assert!(result.status.next_check_at.is_some_and(|next| next > NOW));
        assert_eq!(test.service.transport().request_count(), 2);
        let requests = test.service.transport().requests();
        assert_eq!(requests[0].url, format!("{BASE}/manifest.json"));
        assert!(requests[0].user_agent.starts_with("RankPeek/"));
        assert_eq!(requests[1].url, format!("{BASE}/aramgg-16.21.6.json.gz"));
        assert_installed(&test);
        let state = test.store.load_state();
        assert_eq!(state.local_version.as_deref(), Some("16.21.6"));
        assert_eq!(state.failure_count, 0);
        let snapshot = test.service.snapshot();
        assert!(snapshot.available);
        assert!(!snapshot.stale);
        assert_eq!(snapshot.source, SnapshotSource::Cache);
        assert_eq!(snapshot.bundle.expect("bundle").version, "16.21.6");
    }

    #[test]
    fn same_version_skips_download_and_respects_cooldown() {
        let test = TestService::new(
            "same",
            vec![ok(manifest_for(
                "16.21.6",
                "aramgg-16.21.6.json.gz",
                &gz_fixture(),
            ))],
        );
        test.install_fixture();
        let result = test.service.check(false);
        assert!(!result.updated);
        assert!(!result.downloaded);
        assert_eq!(test.service.transport().request_count(), 1);
        assert!(result
            .status
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("最新"));
        // 冷却期内再检查不发请求
        test.clock.advance(60 * 60 * 1000);
        let result = test.service.check(false);
        assert!(!result.updated);
        assert_eq!(test.service.transport().request_count(), 1);
        assert!(result
            .status
            .message
            .as_deref()
            .unwrap_or_default()
            .contains("未到检查时间"));
    }

    #[test]
    fn offline_failure_keeps_cache_and_marks_stale() {
        let test = TestService::new("offline", vec![offline()]);
        test.install_fixture();
        let result = test.service.check(true);
        assert!(!result.updated);
        assert!(result.stale);
        assert!(result.error.is_some());
        assert_eq!(result.status.local_version.as_deref(), Some("16.21.6"));
        assert_eq!(test.service.transport().request_count(), 1);
        assert_installed(&test);
        let state = test.store.load_state();
        assert_eq!(state.failure_count, 1);
        assert!(state.next_check_at > NOW);
        // 缓存仍可离线读取，并标记 stale
        let snapshot = test.service.snapshot();
        assert!(snapshot.available);
        assert!(snapshot.stale);
        assert_eq!(snapshot.bundle.expect("bundle").counts().definitions, 8);
        // 状态接口同样带 stale / error
        let status = test.service.status();
        assert!(status.stale);
        assert!(status.error.is_some());
    }

    #[test]
    fn download_failure_retries_then_marks_failure() {
        let test = TestService::new(
            "retry",
            vec![
                ok(manifest_for(
                    "16.21.6",
                    "aramgg-16.21.6.json.gz",
                    &gz_fixture(),
                )),
                offline(),
                offline(),
                offline(),
                offline(),
            ],
        );
        let result = test.service.check(true);
        assert!(!result.updated);
        assert!(result.error.is_some());
        assert!(!result.stale, "本地无数据时没有 stale 语义");
        assert_eq!(test.service.transport().request_count(), 5); // 1 manifest + 4 次下载
        assert!(!test.store.is_installed());
        let state = test.store.load_state();
        assert_eq!(state.failure_count, 1);
        // 失败退避 30min 起
        assert!(state.next_check_at >= NOW + BACKOFF_BASE_MS);
    }

    #[test]
    fn sha_mismatch_is_rejected_after_retries() {
        let body = gz_fixture();
        let manifest = format!(
            r#"{{"version":"16.21.6","file":"aramgg-16.21.6.json.gz","sha256":"{}","bytes":{}}}"#,
            "0".repeat(64),
            body.len()
        );
        let test = TestService::new(
            "sha",
            vec![
                ok(manifest),
                ok(body.clone()),
                ok(body.clone()),
                ok(body.clone()),
                ok(body),
            ],
        );
        let result = test.service.check(true);
        assert!(!result.updated);
        assert!(result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("sha256"));
        assert!(!test.store.is_installed());
        assert_eq!(test.service.transport().request_count(), 5);
        // 第 2 次及之后的重试带换节点 query
        let requests = test.service.transport().requests();
        assert!(requests[2].url.contains("?cb="));
    }

    #[test]
    fn bytes_mismatch_is_rejected() {
        let body = gz_fixture();
        let manifest = format!(
            r#"{{"version":"16.21.6","file":"aramgg-16.21.6.json.gz","sha256":"{}","bytes":1}}"#,
            crate::hextech::store::sha256_hex(&body)
        );
        let test = TestService::new(
            "bytes",
            vec![
                ok(manifest),
                ok(body.clone()),
                ok(body.clone()),
                ok(body.clone()),
                ok(body),
            ],
        );
        let result = test.service.check(true);
        assert!(!result.updated);
        assert!(result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("size mismatch"));
        assert!(!test.store.is_installed());
    }

    #[test]
    fn force_ignores_cooldown() {
        let state = BundleState {
            local_version: Some("16.21.6".into()),
            next_check_at: NOW + 100 * 60 * 60 * 1000,
            ..BundleState::default()
        };
        let test = TestService::new(
            "force",
            vec![ok(manifest_for(
                "16.21.6",
                "aramgg-16.21.6.json.gz",
                &gz_fixture(),
            ))],
        );
        test.install_fixture();
        test.store.save_state(&state).expect("save state");
        let result = test.service.check(false);
        assert!(!result.updated);
        assert_eq!(test.service.transport().request_count(), 0);
        let result = test.service.check(true);
        assert!(!result.updated);
        assert_eq!(test.service.transport().request_count(), 1);
    }

    #[test]
    fn unconfigured_service_makes_no_requests() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("rp-biz-service-unconfigured-{unique}"));
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init");
        let service = HextechService::new(
            BundleStore::new(paths.hextech_bundle_dir()),
            MockTransport::default(),
            Arc::new(ManualClock::new(NOW)),
            BundleConfig::default(),
        );
        let result = service.check(true);
        assert!(!result.configured);
        assert!(!result.updated);
        assert_eq!(service.transport().request_count(), 0);
        assert_eq!(service.snapshot().source, SnapshotSource::Missing);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn corrupt_manifest_marks_failure() {
        let test = TestService::new("bad-manifest", vec![ok("not json")]);
        let result = test.service.check(true);
        assert!(!result.updated);
        assert!(result.error.is_some());
        assert_eq!(test.store.load_state().failure_count, 1);
    }

    #[test]
    fn stale_after_next_check_without_success() {
        let test = TestService::new("stale", Vec::new());
        test.install_fixture();
        let mut state = test.store.load_state();
        state.failure_count = 0;
        state.next_check_at = NOW - 1;
        test.store.save_state(&state).expect("save");
        let status = test.service.status();
        assert!(status.stale);
        assert!(test.service.snapshot().stale);
    }

    #[test]
    fn snapshot_missing_without_data() {
        let test = TestService::new("missing", Vec::new());
        let snapshot = test.service.snapshot();
        assert!(!snapshot.available);
        assert_eq!(snapshot.source, SnapshotSource::Missing);
        assert!(snapshot.bundle.is_none());
    }

    #[test]
    fn new_version_triggers_update() {
        let body = gz_fixture();
        let manifest = manifest_for("16.21.7", "aramgg-16.21.7.json.gz", &body);
        let test = TestService::new("update", vec![ok(manifest), ok(body)]);
        test.install_fixture();
        let result = test.service.check(true);
        assert!(result.updated);
        assert!(result.downloaded);
        assert_eq!(result.status.local_version.as_deref(), Some("16.21.7"));
        assert_eq!(
            fs::read_to_string(test.store.version_path())
                .expect("version")
                .trim(),
            "16.21.7"
        );
    }

    #[test]
    fn retry_with_cache_buster_can_succeed() {
        let good = gz_fixture();
        let manifest = manifest_for("16.21.6", "aramgg-16.21.6.json.gz", &good);
        let mut bad = good.clone();
        bad.truncate(good.len() / 2);
        let test = TestService::new("cache-buster", vec![ok(manifest), ok(bad), ok(good)]);
        let result = test.service.check(true);
        assert!(result.updated, "error={:?}", result.error);
        let requests = test.service.transport().requests();
        assert_eq!(requests.len(), 3);
        assert!(requests[2].url.contains("?cb="));
        assert_installed(&test);
    }

    #[test]
    fn jitter_stays_within_ten_percent() {
        for seed in [0_i64, 1, NOW, 42, i64::MAX / 2] {
            let value = jitter(3_600_000, seed);
            assert!((3_600_000..=3_600_000 + 360_001).contains(&value));
        }
        assert!(jitter(0, 1) >= 60_000);
    }

    #[test]
    fn is_due_semantics() {
        let mut state = BundleState::default();
        assert!(is_due(&state, false, NOW));
        state.next_check_at = NOW + 1;
        assert!(!is_due(&state, true, NOW));
        assert!(is_due(&state, false, NOW));
        assert!(is_due(&state, true, NOW + 1));
    }
}
