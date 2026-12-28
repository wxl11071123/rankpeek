//! 排位时间线按需取数、单飞去重与本地缓存（工位 3）。
//!
//! 首页排位趋势和战绩详情的 RP/线图共用时间线；完整计分板仍走原详情链路。
//! 缓存复用 ui_data_root/match-history.sqlite3 的 timeline_cache 表，键 (region, game_id)。
//! 全局 TimelineRuntime 懒初始化，页面退出/重进（同进程）保留 Ready 状态；进程重启从 SQLite 读取。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, OnceLock};

use rp_client::timeline::{
    fetch_game_timeline, normalize_region, now_unix_ms, resolve_region, validate_payload, SgpError,
    TimelineFetch,
};
use rp_store::timeline_cache::{TimelineCache, TimelineCacheRow};

use crate::logs;

/// 已完成对局的时间线缓存新鲜期；30 天内重进直接命中缓存，不重复请求 SGP。
pub const TIMELINE_CACHE_FRESH_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// 缓存文件：沿用战绩缓存库（RANKPEEK_UI_DATA_ROOT 隔离），仅操作 timeline_cache 表。
pub fn cache_path() -> PathBuf {
    crate::settings_store::ui_data_root().join("match-history.sqlite3")
}

/// 失败分类（UI 提示与重试判断；不包含任何凭据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineFailureKind {
    RateLimited,
    Timeout,
    Offline,
    Expired,
    Parse,
    Http,
    Unavailable,
    Other,
}

impl TimelineFailureKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RateLimited => "rate_limited",
            Self::Timeout => "timeout",
            Self::Offline => "offline",
            Self::Expired => "expired",
            Self::Parse => "parse",
            Self::Http => "http",
            Self::Unavailable => "unavailable",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::RateLimited => "请求被限流，请稍后重试",
            Self::Timeout => "请求超时，请重试",
            Self::Offline => "客户端离线或网络不可用，请检查连接后重试",
            Self::Expired => "会话已过期，请刷新客户端连接后重试",
            Self::Parse => "时间线数据解析失败",
            Self::Http => "SGP 返回异常状态，请重试",
            Self::Unavailable => "SGP 区服/凭据暂不可用",
            Self::Other => "时间线获取失败，请重试",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineFailure {
    pub kind: TimelineFailureKind,
    pub message: String,
}

impl TimelineFailure {
    pub fn from_sgp(error: &SgpError) -> Self {
        let kind = match error {
            SgpError::RateLimited => TimelineFailureKind::RateLimited,
            SgpError::Timeout => TimelineFailureKind::Timeout,
            SgpError::Offline => TimelineFailureKind::Offline,
            SgpError::Expired => TimelineFailureKind::Expired,
            SgpError::Parse(_) => TimelineFailureKind::Parse,
            SgpError::Http(_) => TimelineFailureKind::Http,
            SgpError::Unavailable(_) => TimelineFailureKind::Unavailable,
        };
        Self {
            kind,
            message: error.to_string(),
        }
    }

    pub fn other(message: impl Into<String>) -> Self {
        Self {
            kind: TimelineFailureKind::Other,
            message: message.into(),
        }
    }
}

impl From<SgpError> for TimelineFailure {
    fn from(error: SgpError) -> Self {
        Self::from_sgp(&error)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TimelineKey {
    pub region: String,
    pub game_id: i64,
}

impl TimelineKey {
    pub fn new(region: &str, game_id: i64) -> Self {
        Self {
            region: normalize_region(region),
            game_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineStatus {
    Idle,
    Loading,
    Ready,
    Failed(TimelineFailure),
    Stale(TimelineFailure),
}

#[derive(Debug, Clone, Default)]
pub struct TimelineEntry {
    pub status: Option<TimelineStatus>,
    pub payload_json: Option<std::sync::Arc<str>>,
    pub fetched_at_unix_ms: Option<i64>,
    pub source: Option<String>,
}

impl TimelineEntry {
    pub fn status(&self) -> TimelineStatus {
        self.status.clone().unwrap_or(TimelineStatus::Idle)
    }
}

/// 每 (region, gameId) 的 UI 状态 + 在途去重。
#[derive(Debug, Default)]
pub struct TimelineUiState {
    entries: HashMap<TimelineKey, TimelineEntry>,
    in_flight: HashSet<TimelineKey>,
}

impl TimelineUiState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn in_flight_len(&self) -> usize {
        self.in_flight.len()
    }

    /// 已请求的 key：精确匹配优先；仅 region 为空时，若同 gameId 唯一则复用，
    /// 保证切标签/空 region 不重复取同一场。
    fn lookup_key(&self, region: &str, game_id: i64) -> Option<TimelineKey> {
        let exact = TimelineKey::new(region, game_id);
        if self.entries.contains_key(&exact) || self.in_flight.contains(&exact) {
            return Some(exact);
        }
        if !exact.region.is_empty() {
            return None;
        }
        let mut matches = self
            .entries
            .keys()
            .chain(self.in_flight.iter())
            .filter(|key| key.game_id == game_id)
            .cloned();
        let first = matches.next()?;
        if matches.all(|key| key == first) {
            Some(first)
        } else {
            None
        }
    }

    pub fn resolve_key(&self, region: &str, game_id: i64) -> Option<&TimelineKey> {
        let exact = TimelineKey::new(region, game_id);
        if self.entries.contains_key(&exact) || self.in_flight.contains(&exact) {
            return self.entries.get_key_value(&exact).map(|(key, _)| key);
        }
        if !exact.region.is_empty() {
            return None;
        }
        let mut matches = self
            .entries
            .keys()
            .chain(self.in_flight.iter())
            .filter(|key| key.game_id == game_id);
        let first = matches.next()?;
        matches.all(|key| key == first).then_some(first)
    }

    pub fn status(&self, region: &str, game_id: i64) -> TimelineStatus {
        self.lookup_key(region, game_id)
            .and_then(|key| self.entries.get(&key))
            .map(TimelineEntry::status)
            .unwrap_or(TimelineStatus::Idle)
    }

    pub fn payload(&self, region: &str, game_id: i64) -> Option<&str> {
        self.lookup_key(region, game_id)
            .and_then(|key| self.entries.get(&key))
            .and_then(|entry| entry.payload_json.as_deref())
    }

    pub fn fetched_at_unix_ms(&self, region: &str, game_id: i64) -> Option<i64> {
        self.lookup_key(region, game_id)
            .and_then(|key| self.entries.get(&key))
            .and_then(|entry| entry.fetched_at_unix_ms)
    }

    /// 页面展示标签时调用：Idle 或显式 force(重试) 才返回请求；Loading/Ready/Stale/Failed 不重复发。
    pub fn ensure(&mut self, region: &str, game_id: i64, force: bool) -> Option<TimelineRequest> {
        if game_id <= 0 {
            return None;
        }
        let key = self
            .lookup_key(region, game_id)
            .unwrap_or_else(|| TimelineKey::new(region, game_id));
        if self.in_flight.contains(&key) {
            return None;
        }
        if let Some(entry) = self.entries.get(&key) {
            match entry.status() {
                TimelineStatus::Ready if !force => return None,
                TimelineStatus::Loading | TimelineStatus::Stale(_) | TimelineStatus::Failed(_)
                    if !force =>
                {
                    return None;
                }
                _ => {}
            }
        }
        let entry = self.entries.entry(key.clone()).or_default();
        entry.status = Some(TimelineStatus::Loading);
        self.in_flight.insert(key.clone());
        Some(TimelineRequest {
            region: key.region,
            game_id,
            force,
        })
    }

    /// 失败/过期后的显式重试：允许重新取数，旧缓存仍保留用于失败时回退 Stale。
    pub fn retry(&mut self, region: &str, game_id: i64) -> Option<TimelineRequest> {
        self.ensure(region, game_id, true)
    }

    pub fn on_event(&mut self, event: TimelineEvent) {
        let game_id = event.game_id();
        let event_key = TimelineKey::new(event.region(), game_id);
        let matched: Vec<TimelineKey> = self
            .in_flight
            .iter()
            .filter(|key| key.game_id == game_id && (key.region.is_empty() || **key == event_key))
            .cloned()
            .collect();
        for key in matched {
            self.in_flight.remove(&key);
            if key != event_key {
                self.entries.remove(&key);
            }
        }
        self.in_flight.remove(&event_key);
        match event {
            TimelineEvent::Ready {
                payload_json,
                fetched_at_unix_ms,
                source,
                ..
            } => {
                let entry = self.entries.entry(event_key).or_default();
                entry.status = Some(TimelineStatus::Ready);
                entry.payload_json = Some(payload_json.into());
                entry.fetched_at_unix_ms = Some(fetched_at_unix_ms);
                entry.source = source;
            }
            TimelineEvent::Stale {
                payload_json,
                fetched_at_unix_ms,
                source,
                failure,
                ..
            } => {
                let entry = self.entries.entry(event_key).or_default();
                entry.status = Some(TimelineStatus::Stale(failure));
                entry.payload_json = Some(payload_json.into());
                entry.fetched_at_unix_ms = Some(fetched_at_unix_ms);
                entry.source = source;
            }
            TimelineEvent::Failed { failure, .. } => {
                let entry = self.entries.entry(event_key).or_default();
                entry.status = Some(TimelineStatus::Failed(failure));
                entry.payload_json = None;
                entry.fetched_at_unix_ms = None;
                entry.source = None;
            }
        }
    }

    /// 账号切换/页面重置时清空 UI 状态（SQLite 缓存保留）。
    pub fn reset(&mut self) {
        self.entries.clear();
        self.in_flight.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRequest {
    pub region: String,
    pub game_id: i64,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineEvent {
    Ready {
        region: String,
        game_id: i64,
        payload_json: String,
        fetched_at_unix_ms: i64,
        source: Option<String>,
        from_cache: bool,
    },
    Stale {
        region: String,
        game_id: i64,
        payload_json: String,
        fetched_at_unix_ms: i64,
        source: Option<String>,
        failure: TimelineFailure,
    },
    Failed {
        region: String,
        game_id: i64,
        failure: TimelineFailure,
    },
}

impl TimelineEvent {
    pub fn region(&self) -> &str {
        match self {
            Self::Ready { region, .. }
            | Self::Stale { region, .. }
            | Self::Failed { region, .. } => region,
        }
    }

    pub fn game_id(&self) -> i64 {
        match self {
            Self::Ready { game_id, .. }
            | Self::Stale { game_id, .. }
            | Self::Failed { game_id, .. } => *game_id,
        }
    }
}

fn fresh(now_ms: i64, fetched_at_ms: i64) -> bool {
    now_ms.saturating_sub(fetched_at_ms) <= TIMELINE_CACHE_FRESH_MS
}

fn cached_valid(row: &TimelineCacheRow, game_id: i64) -> bool {
    !row.payload_json.is_empty() && validate_payload(game_id, &row.payload_json).is_ok()
}

fn event_region(row: &TimelineCacheRow, key_region: &str) -> String {
    let region = normalize_region(&row.region);
    if region.is_empty() {
        key_region.to_owned()
    } else {
        region
    }
}

/// 单次请求的纯逻辑（便于隔离单测）：解析 region、读缓存、按需取数、写缓存、分类失败。
pub fn process_request(
    cache_path: &Path,
    request: &TimelineRequest,
    now_ms: i64,
    resolve: &mut dyn FnMut(&str) -> Result<String, SgpError>,
    fetch: &mut dyn FnMut(i64, &str) -> Result<TimelineFetch, SgpError>,
) -> TimelineEvent {
    let game_id = request.game_id;
    let hint = normalize_region(&request.region);
    if game_id <= 0 {
        return TimelineEvent::Failed {
            region: hint,
            game_id,
            failure: TimelineFailure::from_sgp(&SgpError::Parse("无效的对局编号".to_owned())),
        };
    }
    let store = TimelineCache::open(cache_path)
        .or_else(|_| TimelineCache::open_readonly(cache_path))
        .ok();

    let mut key_region = hint.clone();
    let mut fallback_row: Option<TimelineCacheRow> = None;
    if hint.is_empty() {
        match resolve("") {
            Ok(region) => key_region = normalize_region(&region),
            Err(error) => {
                if let Some(row) = store
                    .as_ref()
                    .and_then(|store| store.unique_by_game(game_id).ok().flatten())
                {
                    key_region = normalize_region(&row.region);
                    fallback_row = Some(row);
                } else {
                    return TimelineEvent::Failed {
                        region: hint,
                        game_id,
                        failure: TimelineFailure::from_sgp(&error),
                    };
                }
            }
        }
    } else if let Ok(region) = resolve(&hint) {
        key_region = normalize_region(&region);
        if key_region.is_empty() {
            key_region = hint.clone();
        }
    }

    let mut cached = store
        .as_ref()
        .and_then(|store| store.get(&key_region, game_id).ok().flatten());
    if cached.is_none() {
        cached = fallback_row.take();
    }
    let cached = cached.filter(|row| cached_valid(row, game_id));
    if let Some(row) = &cached {
        if !request.force && fresh(now_ms, row.fetched_at_unix_ms) {
            let region = event_region(row, &key_region);
            logs::log(format!(
                "时间线命中缓存 region={region} game_id={game_id} frames={}",
                validate_payload(game_id, &row.payload_json)
                    .map(|summary| summary.frames)
                    .unwrap_or(0)
            ));
            return TimelineEvent::Ready {
                region,
                game_id,
                payload_json: row.payload_json.clone(),
                fetched_at_unix_ms: row.fetched_at_unix_ms,
                source: row.source.clone(),
                from_cache: true,
            };
        }
    }

    let fetch_region = if hint.is_empty() {
        String::new()
    } else {
        hint.clone()
    };
    let result = fetch(game_id, &fetch_region).and_then(|fetched| {
        validate_payload(game_id, &fetched.payload_json)
            .map(|summary| (fetched, summary))
            .map_err(|error| error)
    });
    match result {
        Ok((fetched, summary)) => {
            let region = normalize_region(&fetched.region);
            let region = if region.is_empty() {
                event_region(
                    cached.as_ref().unwrap_or(&TimelineCacheRow {
                        region: key_region.clone(),
                        game_id,
                        payload_json: String::new(),
                        source: None,
                        fetched_at_unix_ms: now_ms,
                    }),
                    &key_region,
                )
            } else {
                region
            };
            let fetched_at = if now_ms > 0 {
                now_ms
            } else {
                fetched.fetched_at_unix_ms
            };
            let wrote = store
                .as_ref()
                .map(|store| {
                    store
                        .put(
                            &region,
                            game_id,
                            &fetched.payload_json,
                            Some(rp_client::timeline::TIMELINE_CACHE_SOURCE),
                            fetched_at,
                        )
                        .is_ok()
                })
                .unwrap_or(false);
            logs::log(format!(
                "时间线取数成功 region={region} game_id={game_id} frames={} events={} wrote_cache={wrote}",
                summary.frames, summary.events
            ));
            TimelineEvent::Ready {
                region,
                game_id,
                payload_json: fetched.payload_json,
                fetched_at_unix_ms: fetched_at,
                source: Some(rp_client::timeline::TIMELINE_CACHE_SOURCE.to_owned()),
                from_cache: false,
            }
        }
        Err(error) => {
            let failure = TimelineFailure::from_sgp(&error);
            if let Some(row) = cached {
                let region = event_region(&row, &key_region);
                logs::log(format!(
                    "时间线取数失败，回退缓存 region={region} game_id={game_id} kind={}",
                    failure.kind.as_str()
                ));
                TimelineEvent::Stale {
                    region,
                    game_id,
                    payload_json: row.payload_json,
                    fetched_at_unix_ms: row.fetched_at_unix_ms,
                    source: row.source,
                    failure,
                }
            } else {
                let region = if key_region.is_empty() {
                    hint.clone()
                } else {
                    key_region.clone()
                };
                logs::log(format!(
                    "时间线取数失败 region={region} game_id={game_id} kind={}",
                    failure.kind.as_str()
                ));
                TimelineEvent::Failed {
                    region,
                    game_id,
                    failure,
                }
            }
        }
    }
}

fn worker_loop(
    ctx: egui::Context,
    cache_path: PathBuf,
    requests: Receiver<TimelineRequest>,
    events: Sender<TimelineEvent>,
) {
    for request in requests {
        let mut resolve = |hint: &str| resolve_region(hint);
        let mut fetch = |game_id: i64, region: &str| fetch_game_timeline(game_id, region);
        let mut event = process_request(
            &cache_path,
            &request,
            now_unix_ms(),
            &mut resolve,
            &mut fetch,
        );
        // The persistent cache uses the canonical SGP region. Complete the
        // exact UI request even when the supplied region was a client alias.
        if !request.region.is_empty() {
            match &mut event {
                TimelineEvent::Ready { region, .. }
                | TimelineEvent::Failed { region, .. }
                | TimelineEvent::Stale { region, .. } => *region = request.region,
            }
        }
        if events.send(event).is_err() {
            break;
        }
        ctx.request_repaint();
    }
}

/// UI 侧运行时：状态 + 工作线程通道；drain 收事件，ensure 触发按需取数。
pub struct TimelineRuntime {
    state: TimelineUiState,
    tx: Sender<TimelineRequest>,
    rx: Receiver<TimelineEvent>,
}

impl TimelineRuntime {
    pub fn spawn(ctx: egui::Context) -> Self {
        Self::spawn_at(cache_path(), ctx)
    }

    pub fn spawn_at(cache_path: PathBuf, ctx: egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let worker_path = cache_path.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("rp-timeline".to_owned())
            .spawn(move || worker_loop(ctx, worker_path, rx, event_tx))
        {
            logs::log(format!("时间线工作线程启动失败：{error}"));
        }
        Self {
            state: TimelineUiState::new(),
            tx,
            rx: event_rx,
        }
    }

    pub fn shared_payload(&self, region: &str, game_id: i64) -> Option<std::sync::Arc<str>> {
        let key = self.state.lookup_key(region, game_id)?;
        self.state.entries.get(&key)?.payload_json.clone()
    }

    pub fn state(&self) -> &TimelineUiState {
        &self.state
    }

    pub fn state_mut(&mut self) -> &mut TimelineUiState {
        &mut self.state
    }

    /// 收后台事件并更新状态；返回处理数量（worker 已 request_repaint）。
    pub fn drain(&mut self) -> usize {
        let mut count = 0;
        while let Ok(event) = self.rx.try_recv() {
            self.state.on_event(event);
            count += 1;
        }
        count
    }

    /// 需要时发送一次取数请求（同场在途/已就绪不重复）；返回是否真的入队。
    pub fn ensure(&mut self, region: &str, game_id: i64, force: bool) -> bool {
        let Some(request) = self.state.ensure(region, game_id, force) else {
            return false;
        };
        let (event_region, event_game) = (request.region.clone(), request.game_id);
        if self.tx.send(request).is_err() {
            self.state.on_event(TimelineEvent::Failed {
                region: event_region,
                game_id: event_game,
                failure: TimelineFailure::other("时间线工作线程已退出"),
            });
            return false;
        }
        true
    }

    pub fn retry(&mut self, region: &str, game_id: i64) -> bool {
        self.ensure(region, game_id, true)
    }

    pub fn status(&self, region: &str, game_id: i64) -> TimelineStatus {
        self.state.status(region, game_id)
    }

    pub fn payload(&self, region: &str, game_id: i64) -> Option<&str> {
        self.state.payload(region, game_id)
    }

    pub fn fetched_at_unix_ms(&self, region: &str, game_id: i64) -> Option<i64> {
        self.state.fetched_at_unix_ms(region, game_id)
    }

    pub fn reset(&mut self) {
        self.state.reset();
    }
}

static GLOBAL: OnceLock<Mutex<TimelineRuntime>> = OnceLock::new();

// Drop the old channels too, so in-flight events cannot repopulate the next account.
pub fn account_changed(ctx: &egui::Context) {
    if let Some(runtime) = GLOBAL.get() {
        *runtime.lock().unwrap_or_else(|p| p.into_inner()) = TimelineRuntime::spawn(ctx.clone());
    }
}

/// 懒初始化全局运行时（首次在 ranked_charts 显示时创建 worker，进程退出由系统回收）。
/// 两个战绩页共享同一状态与通道 -> 同场在途只有一次请求。
pub fn global(ctx: &egui::Context) -> std::sync::MutexGuard<'static, TimelineRuntime> {
    let runtime = GLOBAL.get_or_init(|| Mutex::new(TimelineRuntime::spawn(ctx.clone())));
    runtime
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_cache(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rp-timeline-data-{}-{}-{}",
            std::process::id(),
            tag,
            now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("match-history.sqlite3")
    }

    fn payload(game_id: i64) -> String {
        json!({
            "gameId": game_id,
            "sgpServerId": "HN1",
            "participants": [],
            "frames": [
                {"timestamp": 0, "participantFrames": {}, "events": []},
                {"timestamp": 60000, "participantFrames": {"1": {"participantId": 1, "totalGold": 600, "xp": 100}}, "events": []}
            ],
            "events": []
        })
        .to_string()
    }

    fn fetched(game_id: i64, region: &str, fetched_at: i64) -> TimelineFetch {
        TimelineFetch {
            region: region.to_owned(),
            game_id,
            payload_json: payload(game_id),
            fetched_at_unix_ms: fetched_at,
        }
    }

    fn resolver(hint: &str) -> Result<String, SgpError> {
        if hint.is_empty() {
            Err(SgpError::Offline)
        } else {
            Ok(normalize_region(hint))
        }
    }

    #[test]
    fn ui_state_dedupes_inflight_and_ready_across_tab_switches() {
        let mut state = TimelineUiState::new();
        let first = state.ensure("HN1", 9001, false).expect("first ensure");
        assert_eq!(first.region, "HN1");
        assert_eq!(state.status("HN1", 9001), TimelineStatus::Loading);
        assert!(state.ensure("HN1", 9001, false).is_none());
        assert!(state.ensure("", 9001, false).is_none());
        state.on_event(TimelineEvent::Ready {
            region: "HN1".to_owned(),
            game_id: 9001,
            payload_json: payload(9001),
            fetched_at_unix_ms: 1000,
            source: Some("sgp".to_owned()),
            from_cache: false,
        });
        assert_eq!(state.status("HN1", 9001), TimelineStatus::Ready);
        assert!(state.ensure("HN1", 9001, false).is_none());
        assert!(state.ensure("", 9001, false).is_none());
        assert!(state.payload("", 9001).is_some());
        assert!(state.ensure("HN1", 9001, true).is_some());
        assert_eq!(state.in_flight_len(), 1);
        state.reset();
        assert_eq!(state.len(), 0);
    }

    #[test]
    fn same_game_id_in_two_regions_keeps_two_independent_requests() {
        let mut state = TimelineUiState::new();
        assert!(state.ensure("HN1", 42, false).is_some());
        assert!(state.ensure("HN2", 42, false).is_some());
        state.on_event(TimelineEvent::Ready {
            region: "HN1".into(),
            game_id: 42,
            payload_json: payload(42),
            fetched_at_unix_ms: 1,
            source: None,
            from_cache: false,
        });
        assert_eq!(state.status("HN2", 42), TimelineStatus::Loading);
        assert_eq!(state.in_flight_len(), 1);
        assert_eq!(state.status("HN3", 42), TimelineStatus::Idle);
        assert!(state.payload("", 42).is_none());
        assert!(state.payload("HN2", 42).is_none());
        assert!(state.payload("hn1", 42).is_some());
    }
    #[test]
    fn ui_state_maps_empty_region_request_to_resolved_event_region() {
        let mut state = TimelineUiState::new();
        assert!(state.ensure("", 9002, false).is_some());
        state.on_event(TimelineEvent::Ready {
            region: "KR".to_owned(),
            game_id: 9002,
            payload_json: payload(9002),
            fetched_at_unix_ms: 1000,
            source: Some("sgp".to_owned()),
            from_cache: false,
        });
        assert_eq!(state.len(), 1);
        assert_eq!(state.status("", 9002), TimelineStatus::Ready);
        assert!(state.payload("KR", 9002).is_some());
        assert!(state.ensure("KR", 9002, false).is_none());
    }

    #[test]
    fn cache_hit_and_force_refresh_and_restart_cache_read() {
        let path = temp_cache("cache-hit");
        let store = TimelineCache::open(&path).unwrap();
        store
            .put("HN1", 9001, &payload(9001), Some("sgp"), 1000)
            .unwrap();
        let calls = std::cell::Cell::new(0usize);
        let mut fetch = |_game_id: i64, _region: &str| {
            calls.set(calls.get() + 1);
            Ok(fetched(9001, "HN1", 2000))
        };
        let req = TimelineRequest {
            region: "HN1".to_owned(),
            game_id: 9001,
            force: false,
        };
        let event = process_request(&path, &req, 1500, &mut resolver, &mut fetch);
        assert!(matches!(
            event,
            TimelineEvent::Ready {
                from_cache: true,
                ..
            }
        ));
        assert_eq!(calls.get(), 0);
        // 模拟进程重启：新运行时/新状态仍从同一 SQLite 缓存读，不请求。
        let req2 = TimelineRequest {
            region: "HN1".to_owned(),
            game_id: 9001,
            force: false,
        };
        let event2 = process_request(&path, &req2, 1600, &mut resolver, &mut fetch);
        assert!(matches!(
            event2,
            TimelineEvent::Ready {
                from_cache: true,
                ..
            }
        ));
        assert_eq!(calls.get(), 0);
        // force=true 才重新取并更新缓存。
        let req3 = TimelineRequest {
            region: "HN1".to_owned(),
            game_id: 9001,
            force: true,
        };
        let event3 = process_request(&path, &req3, 1700, &mut resolver, &mut fetch);
        assert!(matches!(
            event3,
            TimelineEvent::Ready {
                from_cache: false,
                ..
            }
        ));
        assert_eq!(calls.get(), 1);
        let row = store.get("HN1", 9001).unwrap().unwrap();
        assert_eq!(row.fetched_at_unix_ms, 1700);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn empty_region_offline_uses_latest_cache_row() {
        let path = temp_cache("offline-fallback");
        let store = TimelineCache::open(&path).unwrap();
        store
            .put("KR", 9002, &payload(9002), Some("sgp"), 1000)
            .unwrap();
        let mut fetch = |_: i64, _: &str| Err(SgpError::Offline);
        let req = TimelineRequest {
            region: String::new(),
            game_id: 9002,
            force: false,
        };
        let event = process_request(&path, &req, 1500, &mut resolver, &mut fetch);
        match event {
            TimelineEvent::Ready {
                region, from_cache, ..
            } => {
                assert_eq!(region, "KR");
                assert!(from_cache);
            }
            other => panic!("unexpected event: {other:?}"),
        }
        store
            .put("HN1", 9002, &payload(9002), Some("sgp"), 1100)
            .unwrap();
        assert!(matches!(
            process_request(&path, &req, 1500, &mut resolver, &mut fetch),
            TimelineEvent::Failed { .. }
        ));
        drop(store);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn first_fetch_writes_cache_and_retry_recovers_from_all_error_kinds() {
        let path = temp_cache("errors");
        let kinds = [
            (SgpError::RateLimited, TimelineFailureKind::RateLimited),
            (SgpError::Timeout, TimelineFailureKind::Timeout),
            (SgpError::Offline, TimelineFailureKind::Offline),
            (SgpError::Expired, TimelineFailureKind::Expired),
            (
                SgpError::Parse("bad".to_owned()),
                TimelineFailureKind::Parse,
            ),
        ];
        for (index, (error, kind)) in kinds.into_iter().enumerate() {
            let game_id = 9100 + index as i64;
            let mut fetch = |_game_id: i64, _region: &str| Err(error.clone());
            let req = TimelineRequest {
                region: "HN1".to_owned(),
                game_id,
                force: false,
            };
            let event = process_request(&path, &req, 1500, &mut resolver, &mut fetch);
            match event {
                TimelineEvent::Failed { failure, .. } => assert_eq!(failure.kind, kind),
                other => panic!("unexpected: {other:?}"),
            }
            let store = TimelineCache::open(&path).unwrap();
            assert!(store.get("HN1", game_id).unwrap().is_none());
            // 重试成功：写缓存并 Ready。
            let mut fetch_ok = |_game_id: i64, _region: &str| Ok(fetched(game_id, "HN1", 2000));
            let retry = TimelineRequest {
                region: "HN1".to_owned(),
                game_id,
                force: true,
            };
            let event = process_request(&path, &retry, 2000, &mut resolver, &mut fetch_ok);
            assert!(matches!(
                event,
                TimelineEvent::Ready {
                    from_cache: false,
                    ..
                }
            ));
            assert_eq!(
                store
                    .get("HN1", game_id)
                    .unwrap()
                    .unwrap()
                    .fetched_at_unix_ms,
                2000
            );
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    #[ignore = "真实 LCU/SGP 联网探针：空缓存取数→写 cache→第二次读缓存不联网"]
    fn live_fetch_writes_cache_and_second_read_hits_cache() {
        let path = temp_cache("live-cache");
        let game_id = std::env::var("RANKPEEK_LIVE_TIMELINE_GAME_ID")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(9_000_000_003);
        let request = TimelineRequest {
            region: String::new(),
            game_id,
            force: false,
        };
        let mut resolve = |hint: &str| resolve_region(hint);
        let mut fetch = |game_id: i64, region: &str| fetch_game_timeline(game_id, region);
        let now = now_unix_ms();
        let first = process_request(&path, &request, now, &mut resolve, &mut fetch);
        match &first {
            TimelineEvent::Ready {
                region,
                from_cache,
                payload_json,
                ..
            } => {
                assert!(!from_cache);
                let summary = validate_payload(game_id, payload_json).expect("payload valid");
                println!(
                    "first region={region} frames={} events={} bytes={}",
                    summary.frames,
                    summary.events,
                    payload_json.len()
                );
            }
            other => panic!("first request not ready: {other:?}"),
        }
        let store = TimelineCache::open(&path).unwrap();
        let row = store
            .get_latest_by_game(game_id)
            .unwrap()
            .expect("cache row");
        assert_eq!(row.fetched_at_unix_ms, now);
        let mut fetch_panic = |_: i64, _: &str| -> Result<TimelineFetch, SgpError> {
            panic!("second read must hit cache without network")
        };
        let second = process_request(&path, &request, now + 1, &mut resolve, &mut fetch_panic);
        match second {
            TimelineEvent::Ready {
                region,
                from_cache,
                payload_json,
                ..
            } => {
                assert!(from_cache);
                assert_eq!(payload_json, row.payload_json);
                println!("second region={region} from_cache={from_cache} hit=true");
            }
            other => panic!("second request not cache hit: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn stale_cache_is_returned_when_refresh_fails_then_recovers() {
        let path = temp_cache("stale");
        let store = TimelineCache::open(&path).unwrap();
        store
            .put("HN1", 9200, &payload(9200), Some("sgp"), 1000)
            .unwrap();
        let now = 1000 + TIMELINE_CACHE_FRESH_MS + 1;
        let mut fetch_offline = |_: i64, _: &str| Err(SgpError::Offline);
        let req = TimelineRequest {
            region: "HN1".to_owned(),
            game_id: 9200,
            force: false,
        };
        let event = process_request(&path, &req, now, &mut resolver, &mut fetch_offline);
        match event {
            TimelineEvent::Stale {
                failure,
                payload_json,
                ..
            } => {
                assert_eq!(failure.kind, TimelineFailureKind::Offline);
                assert_eq!(payload_json, payload(9200));
            }
            other => panic!("unexpected: {other:?}"),
        }
        // 重试成功更新缓存。
        let mut fetch_ok = |_: i64, _: &str| Ok(fetched(9200, "HN1", now + 10));
        let retry = TimelineRequest {
            region: "HN1".to_owned(),
            game_id: 9200,
            force: true,
        };
        let event = process_request(&path, &retry, now, &mut resolver, &mut fetch_ok);
        assert!(matches!(event, TimelineEvent::Ready { .. }));
        assert_eq!(
            store.get("HN1", 9200).unwrap().unwrap().fetched_at_unix_ms,
            now
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
