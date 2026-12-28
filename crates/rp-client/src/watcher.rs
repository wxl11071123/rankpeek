//! LCU 观察器：后台线程发现/连接/事件+轮询/重连，通过 mpsc 发布 [ClientSnapshot]。
//!
//! 行为约定（首链验收点）：
//! - start 先同步发布一条 Disconnected；
//! - 每轮重试前发布一条递增 revision 的未连接快照（从未连上 = Disconnected，连过 = Reconnecting）；
//! - 发现凭据发 Connecting；探活 200 后发 Connected + 账号 + 阶段；
//! - 已连接：WSS 事件优先（阶段/账号即时更新），1s 轮询兜底；事件通道断开 = WSS 掉线，
//!   自动退回纯轮询且不影响快照与连接状态；
//! - 请求失败 / 探活非 200：先 clear_for_reconnect() 清账号/阶段再发布，然后 1s -> 2s -> 5s 退避重发现；
//! - stop/Drop 停止事件流与主线程并 join。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rp_core::client::{ClientSnapshot, ConnectionState, RankedInfo, SummonerInfo};
use rp_core::game::GameflowPhase;

use crate::auth::LcuAuth;
use crate::backend::{
    LcuBackend, WindowsLcuBackend, CHAMP_SELECT_PATH, PHASE_PATH, RANKED_STATS_PREFIX,
    SESSION_PATH, SUMMONER_PATH,
};
use crate::event::LcuEvent;
use crate::event_stream::{EventStream, WinWsConnector};
use crate::live_client::{LiveClientBackend, LiveGameData, WindowsLiveClient};
use crate::parse;
use crate::query::{self, AccountRef, MatchSummary, Profile, QueryError};
use crate::win;

/// 轮询与重连参数；测试用短间隔，生产用 [Default]。
#[derive(Debug, Clone)]
pub struct WatcherConfig {
    /// 已连接时的阶段轮询间隔（也是事件等待切片）。
    pub poll_interval: Duration,
    /// 已连接时的账号刷新间隔。
    pub summoner_interval: Duration,
    /// 局内 Live Client Data（2999）刷新间隔。
    pub live_client_interval: Duration,
    /// 段位（ranked-stats）兜底刷新间隔（阶段变化/换号时会立即刷新）。
    pub ranked_interval: Duration,
    /// 单次 HTTP 超时（毫秒）。
    pub http_timeout_ms: u32,
    /// 重连退避序列（毫秒），按顺序取、到末尾后保持。
    pub backoff_ms: Vec<u64>,
    /// WSS 事件流内部重连退避（毫秒）。
    pub event_reconnect_backoff_ms: Vec<u64>,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_secs(1),
            summoner_interval: Duration::from_secs(30),
            live_client_interval: Duration::from_secs(2),
            ranked_interval: Duration::from_secs(60),
            http_timeout_ms: 1_500,
            backoff_ms: vec![1_000, 2_000, 5_000],
            event_reconnect_backoff_ms: vec![1_000, 2_000, 5_000],
        }
    }
}

/// 事件来源：生产用 Live（真实 WSS），测试可注入 mpsc 接收端或禁用。
pub enum EventSourceMode {
    Live,
    Disabled,
    Injected(Receiver<LcuEvent>),
}

/// 观察器的外部依赖来源。
pub struct WatcherSources {
    pub events: EventSourceMode,
    /// 局内 2999 数据源；None = 不拉取（离线夹具/单测）。
    pub live: Option<Arc<dyn LiveClientBackend>>,
}

impl WatcherSources {
    pub fn live() -> Self {
        Self {
            events: EventSourceMode::Live,
            live: Some(Arc::new(WindowsLiveClient::default())),
        }
    }

    pub fn disabled() -> Self {
        Self {
            events: EventSourceMode::Disabled,
            live: None,
        }
    }

    /// 测试用：从外部 channel 注入事件（等价于 WSS 收到的事件）。
    pub fn injected(receiver: Receiver<LcuEvent>) -> Self {
        Self {
            events: EventSourceMode::Injected(receiver),
            live: None,
        }
    }

    /// 测试/联调用：注入 2999 数据源。
    pub fn with_live(mut self, live: Arc<dyn LiveClientBackend>) -> Self {
        self.live = Some(live);
        self
    }
}

/// 手动刷新时凭据变化/丢失：外层立即重连（不等待退避）。
const REFRESH_RESTART: &str = "refresh: restart discovery";

/// 他人查询（账号/资料/段位/战绩）GET 超时（毫秒）。
const QUERY_TIMEOUT_MS: u32 = 5_000;
/// 单次最多取多少局最近对局（LCU 实际可能给的更少）。
const RECENT_MATCHES_MAX: usize = 20;

/// 头像/游戏资源 GET 超时（毫秒）。
const ASSET_FETCH_TIMEOUT_MS: u32 = 3_000;
/// 资源内存缓存上限（条目 / 单条字节）。
const ASSET_CACHE_MAX_ENTRIES: usize = 32;
const ASSET_CACHE_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 后台 LCU 观察器（连接状态的唯一权威来源）。
pub struct LcuWatcher {
    latest: Arc<Mutex<ClientSnapshot>>,
    live_data: Arc<Mutex<Option<LiveGameData>>>,
    /// 当前连接凭据，供 fetch_game_asset 使用；断开时清空。token 不出本模块。
    auth: Arc<Mutex<Option<LcuAuth>>>,
    /// 游戏资源（头像等）内存缓存；头像 id 不变时复用。
    asset_cache: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// 手动刷新请求标志（UI 按钮置位，watcher 线程消费；非阻塞）。
    refresh: Arc<AtomicBool>,
    connected: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl LcuWatcher {
    /// 用默认配置、真实 Win32/WinHTTP 后端与真实 WSS 事件流启动。
    pub fn start(tx: Sender<ClientSnapshot>) -> Self {
        Self::start_with_sources(
            tx,
            Arc::new(WindowsLcuBackend::default()),
            WatcherConfig::default(),
            WatcherSources::live(),
        )
    }

    /// 无事件流（离线夹具/单测用）。
    pub fn start_with_backend(
        tx: Sender<ClientSnapshot>,
        backend: Arc<dyn LcuBackend>,
        config: WatcherConfig,
    ) -> Self {
        Self::start_with_sources(tx, backend, config, WatcherSources::disabled())
    }

    /// 可注入后端/事件来源/配置（测试/联调用）。
    pub fn start_with_sources(
        tx: Sender<ClientSnapshot>,
        backend: Arc<dyn LcuBackend>,
        config: WatcherConfig,
        sources: WatcherSources,
    ) -> Self {
        let latest = Arc::new(Mutex::new(ClientSnapshot::default()));
        let live_data = Arc::new(Mutex::new(None));
        let auth = Arc::new(Mutex::new(None));
        let asset_cache = Arc::new(Mutex::new(HashMap::new()));
        let refresh = Arc::new(AtomicBool::new(false));
        let connected = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        // 同步发布首帧：start 返回后 latest() 立即可读，界面不会看到"空快照"。
        publish(
            &tx,
            &latest,
            &connected,
            ClientSnapshot {
                state: ConnectionState::Disconnected,
                ..ClientSnapshot::default()
            },
        );

        let thread_tx = tx.clone();
        let thread_latest = Arc::clone(&latest);
        let thread_connected = Arc::clone(&connected);
        let thread_stop = Arc::clone(&stop);
        let thread_live_data = Arc::clone(&live_data);
        let thread_auth = Arc::clone(&auth);
        let thread_refresh = Arc::clone(&refresh);
        let join = std::thread::Builder::new()
            .name("rp-lcu-watcher".to_owned())
            .spawn(move || {
                run(
                    thread_tx,
                    backend,
                    config,
                    sources,
                    thread_stop,
                    thread_latest,
                    thread_connected,
                    thread_live_data,
                    thread_auth,
                    thread_refresh,
                );
            })
            .ok();

        Self {
            latest,
            live_data,
            auth,
            asset_cache,
            refresh,
            connected,
            stop,
            join,
        }
    }

    /// 最新快照（界面每帧只读）。
    pub fn latest(&self) -> ClientSnapshot {
        lock(&self.latest).clone()
    }

    /// 当前是否已连接。
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// 局内 Live Client Data（2999）最新数据；未进对局/2999 不可用时为 None。
    ///
    /// 与 ClientSnapshot 解耦：2999 失败绝不影响连接状态。
    pub fn live_game_data(&self) -> Option<LiveGameData> {
        self.live_data
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// 只读拉取 LCU 游戏资源（如 /lol-game-data/assets/v1/profile-icons/{id}.jpg）。
    ///
    /// 使用当前内存 token；未连接/超时/非 200 返回 None。成功结果按路径做小容量内存缓存。
    /// token 不写日志、不进快照。
    pub fn fetch_game_asset(&self, path: &str) -> Option<Vec<u8>> {
        if !path.starts_with('/') {
            return None;
        }
        {
            let cache = self
                .asset_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(bytes) = cache.get(path) {
                return Some(bytes.clone());
            }
        }
        let auth = self
            .auth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()?;
        let (status, bytes) =
            win::http_get_bytes(auth.port, Some(&auth.token), path, ASSET_FETCH_TIMEOUT_MS)?;
        if status != 200 || bytes.is_empty() {
            return None;
        }
        let mut cache = self
            .asset_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if cache.len() < ASSET_CACHE_MAX_ENTRIES && bytes.len() <= ASSET_CACHE_MAX_BYTES {
            cache.insert(path.to_owned(), bytes.clone());
        }
        Some(bytes)
    }

    /// 请求立即刷新（首页"刷新连接"按钮）：非阻塞置位，watcher 线程会重读凭据、
    /// 重拉账号/段位/阶段并在完成后发布新快照（revision 递增）。
    ///
    /// - 已连接：校验凭据 → 重拉数据 → 无条件发布一次快照；
    /// - 未连接：立即打断退避等待并触发一次重新发现（无副作用、不会 panic）。
    pub fn request_refresh(&self) {
        self.refresh.store(true, Ordering::SeqCst);
    }

    /// 按 Riot ID（gameName#tagLine）查他人账号：GET /lol-summoner/v1/summoners/?name=...
    ///
    /// 同步阻塞最多 5s，UI 请在工作线程调用；token 不打印/不进快照。
    /// 404 → QueryError::NotFound（查无此人）；401/403 → Unauthorized；超时 → Network。
    pub fn lookup_account(&self, riot_id: &str) -> Result<AccountRef, QueryError> {
        let auth = self.current_auth()?;
        let encoded = query::url_encode_component(riot_id.trim());
        let body = Self::lcu_get_text(
            &auth,
            &format!("/lol-summoner/v1/summoners/?name={encoded}"),
        )?;
        query::parse_account_ref(&body)
    }

    /// 查他人基础资料：GET /lol-summoner/v2/summoners/puuid/{puuid}。
    pub fn summoner_profile(&self, puuid: &str) -> Result<Profile, QueryError> {
        let auth = self.current_auth()?;
        let encoded = query::url_encode_component(puuid.trim());
        let body = Self::lcu_get_text(
            &auth,
            &format!("/lol-summoner/v2/summoners/puuid/{encoded}"),
        )?;
        query::parse_profile(&body)
    }

    /// 查他人段位：GET /lol-ranked/v1/ranked-stats/{puuid}，复用 RankedInfo 双队列结构。
    pub fn ranked_stats(&self, puuid: &str) -> Result<Vec<RankedInfo>, QueryError> {
        let auth = self.current_auth()?;
        let encoded = query::url_encode_component(puuid.trim());
        let body = Self::lcu_get_text(&auth, &format!("/lol-ranked/v1/ranked-stats/{encoded}"))?;
        query::parse_ranked(&body)
    }

    /// 查他人最近对局（LCU match-history product，只含目标玩家自己的 participant）。
    ///
    /// 最多 20 局；LCU 实际返回可能更少（刚转区/很久没打等）。
    pub fn recent_matches(
        &self,
        puuid: &str,
        count: usize,
    ) -> Result<Vec<MatchSummary>, QueryError> {
        self.match_history_page(puuid, 0, count)
            .map(|(matches, _)| matches)
    }

    /// Reads one page of a player's match history and its unfiltered row count.
    pub fn match_history_page(
        &self,
        puuid: &str,
        start: usize,
        count: usize,
    ) -> Result<(Vec<MatchSummary>, usize), QueryError> {
        let auth = self.current_auth()?;
        let count = count.clamp(1, RECENT_MATCHES_MAX);
        let body = Self::lcu_get_text(&auth, &query::match_history_page_path(puuid, start, count))?;
        query::parse_match_history_page(&body, count)
    }

    /// Read a page from the regional match-history service.
    pub fn sgp_match_history_page(
        &self,
        puuid: &str,
        start: usize,
        count: usize,
    ) -> Result<(Vec<MatchSummary>, usize), String> {
        let auth = self.current_auth().map_err(|error| error.to_string())?;
        crate::sgp::player_history(puuid, start, count.clamp(1, 50), |path| {
            Self::lcu_get_text(&auth, path)
        })
    }

    fn current_auth(&self) -> Result<LcuAuth, QueryError> {
        self.auth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .ok_or(QueryError::NotConnected)
    }

    fn lcu_get_text(auth: &LcuAuth, path: &str) -> Result<String, QueryError> {
        let (status, body) = win::http_get(auth.port, Some(&auth.token), path, QUERY_TIMEOUT_MS)
            .ok_or(QueryError::Network)?;
        query::map_http_status(status)?;
        Ok(body)
    }

    /// 停止后台线程并 join（幂等）。
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.connected.store(false, Ordering::SeqCst);
    }
}

impl Drop for LcuWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lock(mutex: &Mutex<ClientSnapshot>) -> std::sync::MutexGuard<'_, ClientSnapshot> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 发布快照：revision 自增、写时间戳、更新 latest 与 connected 标志，再发给界面。
fn publish(
    tx: &Sender<ClientSnapshot>,
    latest: &Mutex<ClientSnapshot>,
    connected: &AtomicBool,
    snapshot: ClientSnapshot,
) {
    let mut guard = lock(latest);
    let revision = guard.revision + 1;
    let mut snapshot = snapshot;
    snapshot.revision = revision;
    snapshot.updated_at_unix_ms = rp_core::now_unix_ms();
    connected.store(snapshot.state.is_connected(), Ordering::SeqCst);
    *guard = snapshot.clone();
    drop(guard);
    let _ = tx.send(snapshot);
}

#[allow(clippy::too_many_arguments)]
fn run(
    tx: Sender<ClientSnapshot>,
    backend: Arc<dyn LcuBackend>,
    config: WatcherConfig,
    sources: WatcherSources,
    stop: Arc<AtomicBool>,
    latest: Arc<Mutex<ClientSnapshot>>,
    connected: Arc<AtomicBool>,
    live_data: Arc<Mutex<Option<LiveGameData>>>,
    auth_cell: Arc<Mutex<Option<LcuAuth>>>,
    refresh: Arc<AtomicBool>,
) {
    let (live_events, mut injected_events) = match sources.events {
        EventSourceMode::Live => (true, None),
        EventSourceMode::Disabled => (false, None),
        EventSourceMode::Injected(receiver) => (false, Some(receiver)),
    };
    let live_backend = sources.live;

    let mut snapshot = ClientSnapshot::default();
    let mut attempts: u32 = 0;
    let mut ever_connected = false;
    let mut backoff_step = 0usize;

    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        attempts += 1;
        snapshot.state = if ever_connected {
            ConnectionState::Reconnecting
        } else {
            ConnectionState::Disconnected
        };
        snapshot.clear_for_reconnect();
        snapshot.last_error = None;
        snapshot.lcu_pid = None;
        snapshot.port = None;
        snapshot.connection_attempts = attempts;
        publish(&tx, &latest, &connected, snapshot.clone());

        if let Some(auth) = backend.discover() {
            snapshot.state = ConnectionState::Connecting;
            snapshot.lcu_pid = auth.pid;
            snapshot.port = Some(auth.port);
            publish(&tx, &latest, &connected, snapshot.clone());

            match connect_and_poll(
                &*backend,
                &auth,
                &config,
                &stop,
                &tx,
                &latest,
                &connected,
                &mut snapshot,
                &mut ever_connected,
                live_events,
                &mut injected_events,
                live_backend.as_deref(),
                &live_data,
                &auth_cell,
                &refresh,
            ) {
                Ok(()) => return, // stop 请求
                Err(reason) => {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    snapshot.state = if ever_connected {
                        ConnectionState::Reconnecting
                    } else {
                        ConnectionState::Disconnected
                    };
                    snapshot.clear_for_reconnect();
                    snapshot.lcu_pid = None;
                    snapshot.port = None;
                    if reason == REFRESH_RESTART {
                        // 手动刷新时凭据变了/读不到：立即重新发现，不等待退避。
                        backoff_step = 0;
                        snapshot.last_error = None;
                        publish(&tx, &latest, &connected, snapshot.clone());
                        continue;
                    }
                    snapshot.last_error = Some(reason);
                    publish(&tx, &latest, &connected, snapshot.clone());
                }
            }
        }

        let delay_ms = config
            .backoff_ms
            .get(backoff_step)
            .copied()
            .unwrap_or(5_000);
        backoff_step = (backoff_step + 1).min(config.backoff_ms.len().saturating_sub(1));
        if sleep_until_refresh(&stop, &refresh, Duration::from_millis(delay_ms)) {
            // 未连接时点了刷新：打断退避，立即进入下一轮重新发现。
            backoff_step = 0;
        }
    }
}

/// 连接成功后：WSS 事件优先 + 1s 轮询兜底。返回 Ok(()) 表示收到 stop，Err(String) 表示断线原因。
#[allow(clippy::too_many_arguments)]
fn connect_and_poll(
    backend: &dyn LcuBackend,
    auth: &LcuAuth,
    config: &WatcherConfig,
    stop: &AtomicBool,
    tx: &Sender<ClientSnapshot>,
    latest: &Mutex<ClientSnapshot>,
    connected: &AtomicBool,
    snapshot: &mut ClientSnapshot,
    ever_connected: &mut bool,
    live_events: bool,
    injected_events: &mut Option<Receiver<LcuEvent>>,
    live_backend: Option<&dyn LiveClientBackend>,
    live_data: &Mutex<Option<LiveGameData>>,
    auth_cell: &Mutex<Option<LcuAuth>>,
    refresh: &AtomicBool,
) -> Result<(), String> {
    let phase = match backend.get(auth, PHASE_PATH) {
        Ok((200, body)) => parse::parse_phase_body(&body),
        Ok((status, _)) => return Err(format!("gameflow-phase HTTP {status}")),
        Err(error) => return Err(error.to_string()),
    };
    let summoner = fetch_summoner(backend, auth);

    *ever_connected = true;
    snapshot.state = ConnectionState::Connected;
    snapshot.phase = phase;
    snapshot.summoner = summoner;
    snapshot.last_error = None;
    snapshot.lcu_pid = auth.pid;
    snapshot.port = Some(auth.port);
    publish(tx, latest, connected, snapshot.clone());
    *auth_cell
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(auth.clone());
    refresh_session_context(backend, auth, snapshot, tx, latest, connected);
    refresh_ranked(backend, auth, snapshot, tx, latest, connected);

    // WSS 事件流（Live 模式）；测试注入模式下不创建。
    let mut event_stream = if live_events {
        Some(EventStream::start(
            Arc::new(WinWsConnector::new(auth.port, auth.token.clone())),
            config.event_reconnect_backoff_ms.clone(),
        ))
    } else {
        None
    };

    let mut outcome: Result<(), String> = Ok(());
    let mut next_poll_at = Instant::now() + config.poll_interval;
    let mut last_summoner_at = Instant::now();
    let mut last_event_at: Option<Instant> = None;
    let mut last_ranked_at = Instant::now();

    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        if refresh.swap(false, Ordering::SeqCst) {
            match refresh_now(backend, auth, snapshot, tx, latest, connected) {
                Ok(()) => {
                    next_poll_at = Instant::now() + config.poll_interval;
                    last_summoner_at = Instant::now();
                    last_ranked_at = Instant::now();
                    last_event_at = Some(Instant::now());
                    continue;
                }
                Err(reason) => {
                    outcome = Err(reason);
                    break;
                }
            }
        }
        let now = Instant::now();
        if now >= next_poll_at {
            // 事件优先：刚收到事件时跳过这一轮 phase 轮询，避免旧 HTTP 结果覆盖新事件。
            let event_recent =
                last_event_at.is_some_and(|at| at.elapsed() < config.poll_interval * 2);
            if !event_recent {
                match backend.get(auth, PHASE_PATH) {
                    Ok((200, body)) => {
                        let phase = parse::parse_phase_body(&body);
                        if apply_event(LcuEvent::Phase(phase), snapshot) {
                            publish(tx, latest, connected, snapshot.clone());
                            refresh_ranked(backend, auth, snapshot, tx, latest, connected);
                            last_ranked_at = Instant::now();
                        }
                    }
                    Ok((status, _)) => {
                        outcome = Err(format!("gameflow-phase HTTP {status}"));
                        break;
                    }
                    Err(error) => {
                        outcome = Err(error.to_string());
                        break;
                    }
                }
                // 轮询兜底时同步 queue id / 选人快照（事件优先：刚有事件时跳过本轮）。
                refresh_session_context(backend, auth, snapshot, tx, latest, connected);
                refresh_live_client_data(live_backend, snapshot, live_data);
                if last_ranked_at.elapsed() >= config.ranked_interval {
                    refresh_ranked(backend, auth, snapshot, tx, latest, connected);
                    last_ranked_at = Instant::now();
                }
            }

            if last_summoner_at.elapsed() >= config.summoner_interval {
                last_summoner_at = Instant::now();
                if let Some(summoner) = fetch_summoner(backend, auth) {
                    let switched = account_changed(snapshot.summoner.as_ref(), &summoner);
                    if apply_summoner(snapshot, summoner) {
                        publish(tx, latest, connected, snapshot.clone());
                        if switched {
                            refresh_session_context(backend, auth, snapshot, tx, latest, connected);
                        }
                    }
                }
            }

            next_poll_at = Instant::now() + config.poll_interval;
            continue;
        }

        let wait = next_poll_at - now;

        // 1) 真实 WSS 事件流
        if let Some(stream) = event_stream.as_ref() {
            match stream.rx.recv_timeout(wait) {
                Ok(event) => {
                    last_event_at = Some(Instant::now());
                    let phase_event = matches!(event, LcuEvent::Phase(_));
                    let summoner_event = matches!(event, LcuEvent::Summoner(_));
                    let account_switched = matches!(
                        &event,
                        LcuEvent::Summoner(summoner)
                            if account_changed(snapshot.summoner.as_ref(), summoner)
                    );
                    let changed = apply_event(event, snapshot);
                    if changed {
                        publish(tx, latest, connected, snapshot.clone());
                    }
                    if (phase_event && changed) || account_switched {
                        refresh_session_context(backend, auth, snapshot, tx, latest, connected);
                    }
                    if phase_event || summoner_event {
                        refresh_ranked(backend, auth, snapshot, tx, latest, connected);
                        last_ranked_at = Instant::now();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    // 事件流线程退出：退回纯轮询，不影响连接状态。
                    if let Some(mut stream) = event_stream.take() {
                        stream.stop();
                    }
                    continue;
                }
            }
        }

        // 2) 测试注入的事件通道
        if let Some(receiver) = injected_events.as_mut() {
            match receiver.recv_timeout(wait) {
                Ok(event) => {
                    last_event_at = Some(Instant::now());
                    let phase_event = matches!(event, LcuEvent::Phase(_));
                    let summoner_event = matches!(event, LcuEvent::Summoner(_));
                    let account_switched = matches!(
                        &event,
                        LcuEvent::Summoner(summoner)
                            if account_changed(snapshot.summoner.as_ref(), summoner)
                    );
                    let changed = apply_event(event, snapshot);
                    if changed {
                        publish(tx, latest, connected, snapshot.clone());
                    }
                    if (phase_event && changed) || account_switched {
                        refresh_session_context(backend, auth, snapshot, tx, latest, connected);
                    }
                    if phase_event || summoner_event {
                        refresh_ranked(backend, auth, snapshot, tx, latest, connected);
                        last_ranked_at = Instant::now();
                    }
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    *injected_events = None;
                    continue;
                }
            }
        }

        // 3) 没有事件源：短睡，避免忙等。
        sleep_interruptible(stop, wait.min(Duration::from_millis(200)));
    }

    if let Some(mut stream) = event_stream.take() {
        stream.stop();
    }
    // 断开/停止：清空局内数据与凭据，避免界面残留上一局 / 资源请求用旧 token。
    *live_data
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    *auth_cell
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    outcome
}

/// 进入清空阶段时旧版对战信息页不再展示上一局数据；快照同步清空队列/选人，避免残留。
fn is_session_clear_phase(phase: &GameflowPhase) -> bool {
    matches!(
        phase,
        GameflowPhase::None
            | GameflowPhase::EndOfGame
            | GameflowPhase::WaitingForStats
            | GameflowPhase::TerminatedInError
    )
}

/// 账号切换判定：puuid 变化为主；一侧缺失时退回 summonerId，避免同号改名/升级误判。
fn account_changed(previous: Option<&SummonerInfo>, next: &SummonerInfo) -> bool {
    let Some(previous) = previous else {
        return false;
    };
    if !previous.puuid.is_empty() && !next.puuid.is_empty() {
        return previous.puuid != next.puuid;
    }
    previous.summoner_id != 0 && next.summoner_id != 0 && previous.summoner_id != next.summoner_id
}

/// 切号清理：旧账号的选人/队列/局内英雄/段位都不可沿用到新账号。
fn clear_account_scoped_snapshot(snapshot: &mut ClientSnapshot) {
    snapshot.champ_select = None;
    snapshot.queue_id = None;
    snapshot.game_mode = None;
    snapshot.live_champion_id = None;
    snapshot.ranked.clear();
}

/// 应用 summoner 更新；返回是否发生变化。切号时同步清空账号作用域字段。
fn apply_summoner(snapshot: &mut ClientSnapshot, summoner: SummonerInfo) -> bool {
    if snapshot.summoner.as_ref() == Some(&summoner) {
        return false;
    }
    let switched = account_changed(snapshot.summoner.as_ref(), &summoner);
    snapshot.summoner = Some(summoner);
    if switched {
        clear_account_scoped_snapshot(snapshot);
    }
    true
}
fn apply_event(event: LcuEvent, snapshot: &mut ClientSnapshot) -> bool {
    match event {
        LcuEvent::Phase(phase) => {
            if snapshot.phase == phase {
                false
            } else {
                let leaves_champ_select = phase != GameflowPhase::ChampSelect;
                let enters_clear = is_session_clear_phase(&phase);
                snapshot.phase = phase;
                if leaves_champ_select {
                    snapshot.champ_select = None;
                }
                if enters_clear {
                    // 旧版清空阶段（None/EndOfGame/WaitingForStats 等）不保留上一局队列/局内英雄。
                    snapshot.queue_id = None;
                    snapshot.game_mode = None;
                    snapshot.live_champion_id = None;
                }
                true
            }
        }
        LcuEvent::Summoner(summoner) => apply_summoner(snapshot, summoner),
        LcuEvent::ChampSelect(session) => {
            if snapshot.champ_select == session {
                false
            } else {
                snapshot.champ_select = session;
                true
            }
        }
        LcuEvent::Session(queue_id, mode) => {
            if snapshot.queue_id == queue_id && snapshot.game_mode == mode {
                false
            } else {
                snapshot.queue_id = queue_id;
                snapshot.game_mode = mode;
                true
            }
        }
    }
}

/// 手动刷新（已连接时）：重读凭据 → 重拉阶段/账号/段位/上下文 → 无条件发布一次快照。
///
/// 凭据变化/丢失返回 REFRESH_RESTART，由外层立即重连（不等待退避）。
fn refresh_now(
    backend: &dyn LcuBackend,
    auth: &LcuAuth,
    snapshot: &mut ClientSnapshot,
    tx: &Sender<ClientSnapshot>,
    latest: &Mutex<ClientSnapshot>,
    connected: &AtomicBool,
) -> Result<(), String> {
    // 1) 重读凭据（命令行重新发现）；端口/token 变了说明客户端重启过。
    match backend.discover() {
        Some(fresh) if fresh.port == auth.port && fresh.token == auth.token => {}
        _ => return Err(REFRESH_RESTART.to_owned()),
    }
    // 2) 重拉阶段（同时验证连接仍可用）。
    let phase = match backend.get(auth, PHASE_PATH) {
        Ok((200, body)) => parse::parse_phase_body(&body),
        Ok((status, _)) => return Err(format!("gameflow-phase HTTP {status}")),
        Err(error) => return Err(error.to_string()),
    };
    snapshot.phase = phase;
    if let Some(summoner) = fetch_summoner(backend, auth) {
        // 切号时 apply_summoner 会清空账号作用域字段；下方无条件重拉上下文/段位。
        apply_summoner(snapshot, summoner);
    }
    refresh_session_context(backend, auth, snapshot, tx, latest, connected);
    refresh_ranked(backend, auth, snapshot, tx, latest, connected);
    // 3) 无条件发布一次：即使数据没变也递增 revision，UI 可确认刷新完成。
    publish(tx, latest, connected, snapshot.clone());
    Ok(())
}

/// 段位刷新：/lol-ranked/v1/ranked-stats/{puuid}，只映射单双排/灵活组排。
///
/// 未定级、404、超时都归为空列表；不改变连接状态，也不阻塞轮询。
fn refresh_ranked(
    backend: &dyn LcuBackend,
    auth: &LcuAuth,
    snapshot: &mut ClientSnapshot,
    tx: &Sender<ClientSnapshot>,
    latest: &Mutex<ClientSnapshot>,
    connected: &AtomicBool,
) {
    let puuid = snapshot
        .summoner
        .as_ref()
        .map(|summoner| summoner.puuid.clone())
        .unwrap_or_default();
    let ranked = if puuid.is_empty() {
        Vec::new()
    } else {
        let path = format!("{RANKED_STATS_PREFIX}{puuid}");
        match backend.get(auth, &path) {
            Ok((200, body)) => parse::parse_ranked_body(&body),
            _ => Vec::new(),
        }
    };
    if snapshot.ranked != ranked {
        snapshot.ranked = ranked;
        publish(tx, latest, connected, snapshot.clone());
    }
}

/// 阶段上下文刷新：queue id（gameflow session）与选人快照（champ-select session）。
///
/// 规则：
/// - 大厅到开局拉 gameflow session。局中启动或重连缺少队列时补查；
/// - 只有 ChampSelect 阶段才拉选人 session，离开选人即清空；
/// - 开局切换时可能暂时读不到队列，保留选人阶段的结果。
fn refresh_session_context(
    backend: &dyn LcuBackend,
    auth: &LcuAuth,
    snapshot: &mut ClientSnapshot,
    tx: &Sender<ClientSnapshot>,
    latest: &Mutex<ClientSnapshot>,
    connected: &AtomicBool,
) {
    let mut changed = false;
    let session_phase = matches!(
        snapshot.phase,
        GameflowPhase::Lobby
            | GameflowPhase::Matchmaking
            | GameflowPhase::ReadyCheck
            | GameflowPhase::ChampSelect
            | GameflowPhase::GameStart
    ) || (snapshot.queue_id.is_none()
        && matches!(
            snapshot.phase,
            GameflowPhase::InProgress | GameflowPhase::Reconnect
        ));
    if session_phase {
        match backend.get(auth, SESSION_PATH) {
            Ok((200, body)) => {
                let (queue_id, mode) = parse::parse_session_identity(&body);
                if (snapshot.queue_id != queue_id || snapshot.game_mode != mode)
                    && (queue_id.is_some()
                        || mode.is_some()
                        || snapshot.phase != GameflowPhase::GameStart)
                {
                    snapshot.queue_id = queue_id;
                    snapshot.game_mode = mode;
                    changed = true;
                }
            }
            _ => {
                if (snapshot.queue_id.is_some() || snapshot.game_mode.is_some())
                    && snapshot.phase != GameflowPhase::GameStart
                {
                    snapshot.queue_id = None;
                    snapshot.game_mode = None;
                    changed = true;
                }
            }
        }
    } else if is_session_clear_phase(&snapshot.phase)
        && (snapshot.queue_id.is_some() || snapshot.game_mode.is_some())
    {
        snapshot.queue_id = None;
        snapshot.game_mode = None;
        changed = true;
    }

    if snapshot.phase == GameflowPhase::ChampSelect {
        match backend.get(auth, CHAMP_SELECT_PATH) {
            Ok((200, body)) => {
                let session = parse::parse_champ_select_body(&body);
                if snapshot.champ_select != session {
                    snapshot.champ_select = session;
                    changed = true;
                }
            }
            _ => {
                if snapshot.champ_select.is_some() {
                    snapshot.champ_select = None;
                    changed = true;
                }
            }
        }
    } else if snapshot.champ_select.is_some() {
        snapshot.champ_select = None;
        changed = true;
    }

    if changed {
        publish(tx, latest, connected, snapshot.clone());
    }
}

/// 局内 Live Client Data 刷新：只在 InProgress/Reconnect 拉 2999；失败一律忽略（不影响连接状态）。
fn refresh_live_client_data(
    live_backend: Option<&dyn LiveClientBackend>,
    snapshot: &ClientSnapshot,
    live_data: &Mutex<Option<LiveGameData>>,
) {
    let in_game = matches!(
        snapshot.phase,
        GameflowPhase::InProgress | GameflowPhase::Reconnect
    );
    let mut guard = live_data
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !in_game {
        if guard.is_some() {
            *guard = None;
        }
        return;
    }
    let Some(live_backend) = live_backend else {
        return;
    };
    // 2999 不可用（未进对局/国服未开放）时保持 None，不影响连接状态。
    *guard = live_backend.fetch_all_game_data().ok();
}

fn fetch_summoner(backend: &dyn LcuBackend, auth: &LcuAuth) -> Option<SummonerInfo> {
    match backend.get(auth, SUMMONER_PATH) {
        Ok((200, body)) => parse::parse_summoner_body(&body),
        _ => None,
    }
}

/// 未连接时的退避睡眠：被 stop 或刷新请求打断；返回 true = 需要立即重试发现。
fn sleep_until_refresh(stop: &AtomicBool, refresh: &AtomicBool, duration: Duration) -> bool {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::SeqCst) {
        if refresh.swap(false, Ordering::SeqCst) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
    }
    false
}

fn sleep_interruptible(stop: &AtomicBool, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::LcuError;
    use rp_core::game::GameflowPhase;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{channel, Receiver};

    const AUTH_TOKEN: &str = "unit-test-token";

    struct FakeBackend {
        discover_script: Mutex<VecDeque<Option<LcuAuth>>>,
        phase_script: Mutex<VecDeque<Result<(u16, String), String>>>,
        summoner_script: Mutex<VecDeque<Result<(u16, String), String>>>,
        session_script: Mutex<VecDeque<Result<(u16, String), String>>>,
        champ_select_script: Mutex<VecDeque<Result<(u16, String), String>>>,
        ranked_script: Mutex<VecDeque<Result<(u16, String), String>>>,
        default_ranked: Mutex<Option<String>>,
        call_counts: Mutex<HashMap<String, usize>>,
        default_phase: Mutex<String>,
        discover_calls: AtomicUsize,
    }

    impl FakeBackend {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                discover_script: Mutex::new(VecDeque::new()),
                phase_script: Mutex::new(VecDeque::new()),
                summoner_script: Mutex::new(VecDeque::new()),
                session_script: Mutex::new(VecDeque::new()),
                champ_select_script: Mutex::new(VecDeque::new()),
                ranked_script: Mutex::new(VecDeque::new()),
                default_ranked: Mutex::new(None),
                call_counts: Mutex::new(HashMap::new()),
                default_phase: Mutex::new("Lobby".to_owned()),
                discover_calls: AtomicUsize::new(0),
            })
        }

        fn push_discover(&self, value: Option<LcuAuth>) {
            self.discover_script.lock().unwrap().push_back(value);
        }

        fn push_phase(&self, value: Result<(u16, String), String>) {
            self.phase_script.lock().unwrap().push_back(value);
        }

        fn push_summoner(&self, value: Result<(u16, String), String>) {
            self.summoner_script.lock().unwrap().push_back(value);
        }

        fn push_session(&self, value: Result<(u16, String), String>) {
            self.session_script.lock().unwrap().push_back(value);
        }

        fn push_champ_select(&self, value: Result<(u16, String), String>) {
            self.champ_select_script.lock().unwrap().push_back(value);
        }

        fn push_ranked(&self, value: Result<(u16, String), String>) {
            self.ranked_script.lock().unwrap().push_back(value);
        }

        fn set_default_ranked(&self, body: Option<String>) {
            *self.default_ranked.lock().unwrap() = body;
        }

        fn set_default_phase(&self, phase: &str) {
            *self.default_phase.lock().unwrap() = phase.to_owned();
        }

        fn discover_calls(&self) -> usize {
            self.discover_calls.load(Ordering::SeqCst)
        }

        fn calls(&self, path: &str) -> usize {
            *self.call_counts.lock().unwrap().get(path).unwrap_or(&0)
        }
    }

    impl LcuBackend for FakeBackend {
        fn discover(&self) -> Option<LcuAuth> {
            self.discover_calls.fetch_add(1, Ordering::SeqCst);
            self.discover_script
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(None)
        }

        fn get(&self, _auth: &LcuAuth, path: &str) -> Result<(u16, String), LcuError> {
            *self
                .call_counts
                .lock()
                .unwrap()
                .entry(path.to_owned())
                .or_insert(0) += 1;
            if path == SUMMONER_PATH {
                self.summoner_script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Ok((200, summoner_json("tester", 419))))
                    .map_err(|_| LcuError::Http)
            } else if path == SESSION_PATH {
                self.session_script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Ok((404, String::new())))
                    .map_err(|_| LcuError::Http)
            } else if path == CHAMP_SELECT_PATH {
                self.champ_select_script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or(Ok((404, String::new())))
                    .map_err(|_| LcuError::Http)
            } else if path.starts_with(RANKED_STATS_PREFIX) {
                let scripted = self.ranked_script.lock().unwrap().pop_front();
                match scripted {
                    Some(value) => value.map_err(|_| LcuError::Http),
                    None => match self.default_ranked.lock().unwrap().clone() {
                        Some(body) => Ok((200, body)),
                        None => Ok((404, String::new())),
                    },
                }
            } else {
                self.phase_script
                    .lock()
                    .unwrap()
                    .pop_front()
                    .unwrap_or_else(|| {
                        let phase = self.default_phase.lock().unwrap().clone();
                        Ok((200, format!("\"{phase}\"")))
                    })
                    .map_err(|_| LcuError::Http)
            }
        }
    }

    fn session_json(queue_id: i32) -> String {
        format!("{{\"gameData\":{{\"queue\":{{\"id\":{queue_id},\"name\":\"ARAM Mayhem\"}}}}}}")
    }

    fn champ_select_json() -> String {
        r#"{"localPlayerCellId":0,
            "myTeam":[{"cellId":0,"championId":157,"championPickIntent":0,"assignedPosition":"top","team":1,"summonerId":111}],
            "theirTeam":[{"cellId":5,"championId":0,"championPickIntent":0,"assignedPosition":"mid","team":2,"summonerId":333}],
            "bans":{"myTeamBans":[1],"theirTeamBans":[2],"numBans":10},
            "actions":[[{"id":1,"actorCellId":0,"championId":157,"type":"pick","completed":false,"isInProgress":true,"isAllyAction":true,"pickTurn":1}]],
            "timer":{"phase":"BAN_PICK","adjustedTimeLeftInPanel":0,"adjustedTimeLeftInPhase":15000}}"#
            .to_owned()
    }

    fn test_auth() -> LcuAuth {
        LcuAuth::new(15024, AUTH_TOKEN, Some(28768))
    }

    fn summoner_json(name: &str, level: u64) -> String {
        format!(
            "{{\"gameName\":\"{name}\",\"displayName\":\"\",\"summonerLevel\":{level},\"puuid\":\"puuid-test\",\"summonerId\":123456789}}"
        )
    }

    fn test_config() -> WatcherConfig {
        WatcherConfig {
            poll_interval: Duration::from_millis(5),
            summoner_interval: Duration::from_millis(30),
            live_client_interval: Duration::from_millis(10),
            ranked_interval: Duration::from_millis(10),
            http_timeout_ms: 200,
            backoff_ms: vec![10, 20, 40],
            event_reconnect_backoff_ms: vec![5, 10, 20],
        }
    }

    fn quiet_config() -> WatcherConfig {
        WatcherConfig {
            poll_interval: Duration::from_secs(5),
            summoner_interval: Duration::from_secs(5),
            ranked_interval: Duration::from_secs(5),
            ..test_config()
        }
    }

    fn next(rx: &Receiver<ClientSnapshot>) -> ClientSnapshot {
        rx.recv_timeout(Duration::from_secs(2))
            .expect("等待快照超时")
    }

    fn wait_for_state(rx: &Receiver<ClientSnapshot>, state: ConnectionState) -> ClientSnapshot {
        for _ in 0..200 {
            let snapshot = next(rx);
            if snapshot.state == state {
                return snapshot;
            }
        }
        panic!("未等到状态 {state:?}");
    }

    fn wait_for_attempt(
        rx: &Receiver<ClientSnapshot>,
        state: ConnectionState,
        min_attempts: u32,
    ) -> ClientSnapshot {
        for _ in 0..200 {
            let snapshot = next(rx);
            if snapshot.state == state && snapshot.connection_attempts >= min_attempts {
                return snapshot;
            }
        }
        panic!("未等到状态 {state:?} 第 {min_attempts} 轮");
    }

    fn wait_for<F: Fn(&ClientSnapshot) -> bool>(
        rx: &Receiver<ClientSnapshot>,
        predicate: F,
    ) -> ClientSnapshot {
        for _ in 0..300 {
            let snapshot = next(rx);
            if predicate(&snapshot) {
                return snapshot;
            }
        }
        panic!("未等到满足条件的快照");
    }

    #[test]
    fn no_client_keeps_disconnected_and_revision_increases() {
        let backend = FakeBackend::new();
        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let first = wait_for_attempt(&rx, ConnectionState::Disconnected, 1);
        assert_eq!(first.summoner, None);
        assert_eq!(first.phase, GameflowPhase::None);

        let second = wait_for_attempt(&rx, ConnectionState::Disconnected, 2);
        assert!(second.revision > first.revision);
        assert!(second.connection_attempts > first.connection_attempts);
        assert!(!watcher.is_connected());
        let _third = wait_for_attempt(&rx, ConnectionState::Disconnected, 3);
        assert!(backend.discover_calls() >= 2);
        watcher.stop();
    }

    #[test]
    fn connects_and_publishes_account_and_phase() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_summoner(Ok((200, summoner_json("tester", 419))));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(connected.phase, GameflowPhase::Lobby);
        let summoner = connected.summoner.as_ref().expect("账号");
        assert_eq!(summoner.display_name, "tester");
        assert_eq!(summoner.level, 419);
        assert_eq!(connected.lcu_pid, Some(28768));
        assert_eq!(connected.port, Some(15024));
        assert!(watcher.is_connected());
        assert_eq!(watcher.latest().state, ConnectionState::Connected);
        assert!(!format!("{connected:?}").contains(AUTH_TOKEN));
        watcher.stop();
    }

    #[test]
    fn disconnect_clears_old_state_then_reconnects() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_phase(Err("simulated disconnect".to_owned()));
        backend.set_default_phase("ChampSelect");

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(connected.phase, GameflowPhase::Lobby);

        let reconnecting = wait_for_state(&rx, ConnectionState::Reconnecting);
        assert_eq!(reconnecting.summoner, None, "重连时必须清空旧账号");
        assert_eq!(
            reconnecting.phase,
            GameflowPhase::None,
            "重连时必须清空旧阶段"
        );
        assert!(reconnecting.last_error.is_some());

        let reconnected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(reconnected.phase, GameflowPhase::ChampSelect);
        watcher.stop();
    }

    #[test]
    fn fast_reconnect_resets_backoff_and_reconnects() {
        let backend = FakeBackend::new();
        backend.push_discover(None);
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let first = wait_for_attempt(&rx, ConnectionState::Disconnected, 1);
        assert_eq!(first.connection_attempts, 1);
        let connected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(connected.connection_attempts, 2);
        watcher.stop();
    }

    #[test]
    fn late_phase_change_updates_snapshot_with_new_revision() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        let champ_select = wait_for(&rx, |snapshot| snapshot.phase == GameflowPhase::ChampSelect);
        assert!(champ_select.revision > connected.revision);
        watcher.stop();
    }

    #[test]
    fn summoner_refresh_keeps_connected_and_updates_level() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_summoner(Ok((200, summoner_json("tester", 419))));
        backend.push_summoner(Ok((200, summoner_json("tester", 420))));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(connected.summoner.as_ref().map(|s| s.level), Some(419));
        let updated = wait_for(&rx, |snapshot| {
            snapshot.summoner.as_ref().map(|s| s.level) == Some(420)
        });
        assert_eq!(updated.state, ConnectionState::Connected);
        watcher.stop();
    }

    #[test]
    fn wss_event_drives_phase_change_before_polling() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(connected.phase, GameflowPhase::Lobby);

        event_tx
            .send(LcuEvent::Phase(GameflowPhase::ChampSelect))
            .expect("send event");
        let from_event = wait_for(&rx, |snapshot| snapshot.phase == GameflowPhase::ChampSelect);
        assert!(from_event.revision > connected.revision);
        assert_eq!(from_event.state, ConnectionState::Connected);
        watcher.stop();
    }

    #[test]
    fn wss_event_updates_summoner_without_polling() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_summoner(Ok((200, summoner_json("tester", 419))));

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        let updated_summoner = SummonerInfo {
            display_name: "renamed".to_owned(),
            level: 420,
            puuid: "puuid-test".to_owned(),
            summoner_id: 123456789,
            ..SummonerInfo::default()
        };
        event_tx
            .send(LcuEvent::Summoner(updated_summoner.clone()))
            .expect("send event");
        let updated = wait_for(&rx, |snapshot| {
            snapshot.summoner.as_ref() == Some(&updated_summoner)
        });
        assert_eq!(updated.state, ConnectionState::Connected);
        assert!(updated.revision > connected.revision);
        watcher.stop();
    }

    #[test]
    fn wss_disconnect_falls_back_to_polling_without_state_change() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        // WSS 断开：事件通道关闭，watcher 必须继续用轮询更新，且连接状态不变。
        drop(event_tx);
        backend.set_default_phase("ChampSelect");
        let polled = wait_for(&rx, |snapshot| snapshot.phase == GameflowPhase::ChampSelect);
        assert_eq!(polled.state, ConnectionState::Connected);
        assert!(polled.revision > connected.revision);
        watcher.stop();
    }
    #[test]
    fn champ_select_and_queue_id_loaded_on_connect() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));
        backend.push_champ_select(Ok((200, champ_select_json())));
        backend.set_default_phase("ChampSelect");

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let snapshot = wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected
                && snapshot.champ_select.is_some()
                && snapshot.queue_id == Some(2400)
        });
        let champ_select = snapshot.champ_select.expect("选人快照");
        assert_eq!(champ_select.my_team[0].champion_id, 157);
        assert_eq!(champ_select.their_team.len(), 1);
        assert_eq!(champ_select.timer_phase, "BAN_PICK");
        assert!(champ_select.is_pick_in_progress);
        watcher.stop();
    }

    #[test]
    fn leaving_champ_select_clears_snapshot() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));
        backend.push_champ_select(Ok((200, champ_select_json())));
        backend.set_default_phase("Lobby");

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let in_champ_select = wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected && snapshot.champ_select.is_some()
        });
        assert_eq!(in_champ_select.queue_id, Some(2400));

        // 进入大厅后 queue id 由会话上下文刷新（404）清空；等待稳定快照再断言。
        let left = wait_for(&rx, |snapshot| {
            snapshot.phase == GameflowPhase::Lobby
                && snapshot.champ_select.is_none()
                && snapshot.queue_id.is_none()
        });
        assert_eq!(left.state, ConnectionState::Connected);
        assert_eq!(left.queue_id, None, "离开大厅/选人后 queue id 应清空");
        watcher.stop();
    }

    #[test]
    fn session_404_keeps_connected_without_queue_id() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        assert_eq!(connected.queue_id, None);
        // 再跑几轮轮询（session 一直 404），连接状态不能掉。
        std::thread::sleep(Duration::from_millis(30));
        let latest = watcher.latest();
        assert_eq!(latest.state, ConnectionState::Connected);
        assert_eq!(latest.queue_id, None);
        watcher.stop();
    }

    #[test]
    fn champ_select_event_updates_snapshot() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.set_default_phase("ChampSelect");

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );

        let connected = wait_for_state(&rx, ConnectionState::Connected);
        let session = parse::parse_champ_select_body(&champ_select_json()).expect("fixture");
        event_tx
            .send(LcuEvent::ChampSelect(Some(session.clone())))
            .expect("send event");
        let updated = wait_for(&rx, |snapshot| snapshot.champ_select.is_some());
        assert!(updated.revision > connected.revision);
        assert_eq!(updated.champ_select, Some(session));

        event_tx
            .send(LcuEvent::ChampSelect(None))
            .expect("send delete event");
        let cleared = wait_for(&rx, |snapshot| snapshot.champ_select.is_none());
        assert_eq!(cleared.state, ConnectionState::Connected);
        watcher.stop();
    }

    #[test]
    fn queue_id_event_updates_snapshot() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );

        wait_for_state(&rx, ConnectionState::Connected);
        event_tx
            .send(LcuEvent::Session(Some(2400), None))
            .expect("send event");
        let updated = wait_for(&rx, |snapshot| snapshot.queue_id == Some(2400));
        assert_eq!(updated.state, ConnectionState::Connected);
        watcher.stop();
    }
    struct FakeLiveBackend {
        data: Mutex<Option<LiveGameData>>,
        calls: AtomicUsize,
    }

    impl FakeLiveBackend {
        fn new(data: Option<LiveGameData>) -> Arc<Self> {
            Arc::new(Self {
                data: Mutex::new(data),
                calls: AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl LiveClientBackend for FakeLiveBackend {
        fn fetch_all_game_data(&self) -> Result<LiveGameData, LcuError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.data.lock().unwrap().clone().ok_or(LcuError::Http)
        }
    }

    fn live_game_data_fixture() -> LiveGameData {
        let body = r#"{"activePlayer":{"level":11,"currentGold":1234.5,"riotId":"tester#1234","summonerName":"tester"},
            "allPlayers":[{"championName":"Kennen","rawChampionName":"game_character_displayname_Kennen","level":11,"team":"ORDER","position":"TOP","riotId":"tester#1234","summonerName":"tester","isDead":false,
               "items":[{"itemID":3157,"displayName":"Void Staff","price":3000,"count":1}],"scores":{"kills":3,"deaths":1,"assists":5}}],
            "gameData":{"gameMode":"KIWI","gameTime":123.4,"mapName":"Map11","mapNumber":11}}"#;
        crate::live_client::parse_all_game_data(body).expect("fixture")
    }

    fn wait_for_live<F: Fn(&LcuWatcher) -> bool>(watcher: &LcuWatcher, predicate: F) -> bool {
        for _ in 0..300 {
            if predicate(watcher) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn live_client_2999_unavailable_keeps_connected() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"InProgress\"".to_owned())));
        backend.set_default_phase("InProgress");
        let live = FakeLiveBackend::new(None);

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::disabled().with_live(live.clone() as Arc<dyn LiveClientBackend>),
        );

        wait_for_state(&rx, ConnectionState::Connected);
        std::thread::sleep(Duration::from_millis(40));
        assert!(live.calls() > 0, "局内应尝试拉 2999");
        let latest = watcher.latest();
        assert_eq!(
            latest.state,
            ConnectionState::Connected,
            "2999 失败不能影响连接"
        );
        assert!(watcher.live_game_data().is_none());
        watcher.stop();
    }

    #[test]
    fn live_client_2999_data_exposed_and_cleared_after_game() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"InProgress\"".to_owned())));
        backend.set_default_phase("InProgress");
        let live = FakeLiveBackend::new(Some(live_game_data_fixture()));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::disabled().with_live(live.clone() as Arc<dyn LiveClientBackend>),
        );

        wait_for_state(&rx, ConnectionState::Connected);
        assert!(
            wait_for_live(&watcher, |watcher| watcher.live_game_data().is_some()),
            "局内应拿到 2999 数据"
        );
        let data = watcher.live_game_data().expect("live data");
        assert_eq!(data.game_mode, "KIWI");
        assert_eq!(
            data.local_player()
                .map(|player| player.champion_name.as_str()),
            Some("Kennen")
        );

        // 离开局内阶段后清空（模拟结算阶段）。
        backend.set_default_phase("EndOfGame");
        assert!(
            wait_for_live(&watcher, |watcher| watcher.live_game_data().is_none()),
            "离开对局后应清空 2999 数据"
        );
        assert_eq!(watcher.latest().state, ConnectionState::Connected);
        watcher.stop();
    }
    fn ranked_json() -> String {
        r#"{"queueMap":{
            "RANKED_SOLO_5x5":{"queueType":"RANKED_SOLO_5x5","tier":"EMERALD","division":"IV","leaguePoints":0,"wins":149,"losses":143,"isProvisional":false},
            "RANKED_FLEX_SR":{"queueType":"RANKED_FLEX_SR","tier":"PLATINUM","division":"I","leaguePoints":11,"wins":2,"losses":1,"isProvisional":true},
            "RANKED_TFT":{"queueType":"RANKED_TFT","tier":"","division":"NA","leaguePoints":0,"wins":0,"losses":0}}}"#
            .to_owned()
    }

    #[test]
    fn ranked_dual_queue_loaded_on_connect() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_ranked(Ok((200, ranked_json())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let snapshot = wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected && snapshot.ranked.len() == 2
        });
        assert_eq!(snapshot.ranked[0].queue, "RANKED_SOLO_5x5");
        assert_eq!(snapshot.ranked[0].tier, "EMERALD");
        assert_eq!(snapshot.ranked[0].division, "IV");
        assert_eq!(snapshot.ranked[0].wins, 149);
        assert_eq!(snapshot.ranked[0].losses, 143);
        assert_eq!(snapshot.ranked[1].queue, "RANKED_FLEX_SR");
        assert_eq!(snapshot.ranked[1].tier, "PLATINUM");
        assert_eq!(snapshot.ranked[1].league_points, 11);
        watcher.stop();
    }

    #[test]
    fn ranked_unranked_is_empty_and_keeps_connected() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_ranked(Ok((
            200,
            r#"{"queueMap":{"RANKED_SOLO_5x5":{"tier":"","division":"NA"}}}"#.to_owned(),
        )));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        wait_for_state(&rx, ConnectionState::Connected);
        std::thread::sleep(Duration::from_millis(30));
        let latest = watcher.latest();
        assert_eq!(latest.state, ConnectionState::Connected);
        assert!(latest.ranked.is_empty());
        watcher.stop();
    }

    #[test]
    fn ranked_404_keeps_connected_with_empty_ranked() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        wait_for_state(&rx, ConnectionState::Connected);
        std::thread::sleep(Duration::from_millis(30));
        let latest = watcher.latest();
        assert_eq!(latest.state, ConnectionState::Connected);
        assert!(latest.ranked.is_empty());
        watcher.stop();
    }

    #[test]
    fn reconnect_clears_ranked() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_phase(Err("simulated disconnect".to_owned()));
        backend.push_ranked(Ok((200, ranked_json())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected && snapshot.ranked.len() == 2
        });
        let reconnecting = wait_for_state(&rx, ConnectionState::Reconnecting);
        assert!(reconnecting.ranked.is_empty(), "重连时必须清空旧段位");
        assert!(reconnecting.summoner.is_none());
        watcher.stop();
    }

    #[test]
    fn fetch_game_asset_without_connection_returns_none() {
        let backend = FakeBackend::new();
        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );
        wait_for_attempt(&rx, ConnectionState::Disconnected, 1);
        assert!(watcher
            .fetch_game_asset("/lol-game-data/assets/v1/profile-icons/7244.jpg")
            .is_none());
        assert!(watcher.fetch_game_asset("not-a-path").is_none());
        watcher.stop();
    }
    fn ranked_json_gold() -> String {
        r#"{"queueMap":{
            "RANKED_SOLO_5x5":{"queueType":"RANKED_SOLO_5x5","tier":"GOLD","division":"II","leaguePoints":42,"wins":30,"losses":20},
            "RANKED_FLEX_SR":{"queueType":"RANKED_FLEX_SR","tier":"SILVER","division":"IV","leaguePoints":7,"wins":4,"losses":6}}}"#
            .to_owned()
    }

    #[test]
    fn request_refresh_connected_repulls_and_bumps_revision() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_summoner(Ok((200, summoner_json("tester", 419))));
        backend.push_ranked(Ok((200, ranked_json())));

        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        let first = wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected
                && snapshot.summoner.as_ref().map(|summoner| summoner.level) == Some(419)
                && snapshot.ranked.len() == 2
        });
        let ranked_path = format!("{RANKED_STATS_PREFIX}puuid-test");
        let summons_before = backend.calls(SUMMONER_PATH);
        let ranked_before = backend.calls(&ranked_path);
        let discovers_before = backend.discover_calls();

        // 刷新后应看到的数据：重读凭据 + 新的账号/段位。
        backend.push_discover(Some(test_auth()));
        backend.push_summoner(Ok((200, summoner_json("tester", 420))));
        backend.set_default_ranked(Some(ranked_json_gold()));

        watcher.request_refresh();

        let after = wait_for(&rx, |snapshot| {
            snapshot.revision > first.revision
                && snapshot.summoner.as_ref().map(|summoner| summoner.level) == Some(420)
        });
        assert!(after.revision > first.revision, "刷新必须发布新 revision");
        assert!(
            backend.discover_calls() > discovers_before,
            "刷新必须重读凭据（重新发现）"
        );
        assert!(
            backend.calls(SUMMONER_PATH) > summons_before,
            "刷新必须重拉账号"
        );
        assert!(
            backend.calls(&ranked_path) > ranked_before,
            "刷新必须重拉段位"
        );
        assert_eq!(
            after.ranked.first().map(|ranked| ranked.tier.as_str()),
            Some("GOLD")
        );
        assert_eq!(after.state, ConnectionState::Connected);
        watcher.stop();
    }

    #[test]
    fn request_refresh_while_disconnected_rediscovers_without_panic() {
        let backend = FakeBackend::new();
        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );

        wait_for_attempt(&rx, ConnectionState::Disconnected, 1);
        let discovers_before = backend.discover_calls();
        watcher.request_refresh();

        let mut rediscovered = false;
        for _ in 0..400 {
            if backend.discover_calls() > discovers_before {
                rediscovered = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(rediscovered, "未连接时刷新应触发一次重新发现");
        assert!(!watcher.is_connected());
        watcher.stop();
    }
    #[test]
    fn queries_without_connection_return_not_connected() {
        let backend = FakeBackend::new();
        let (tx, rx) = channel();
        let mut watcher = LcuWatcher::start_with_backend(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
        );
        wait_for_attempt(&rx, ConnectionState::Disconnected, 1);
        assert_eq!(
            watcher.lookup_account("测试玩家#12345"),
            Err(QueryError::NotConnected)
        );
        assert_eq!(
            watcher.summoner_profile("00000000-0000-0000-0000-00000000aaaa"),
            Err(QueryError::NotConnected)
        );
        assert_eq!(
            watcher.ranked_stats("00000000-0000-0000-0000-00000000aaaa"),
            Err(QueryError::NotConnected)
        );
        assert_eq!(
            watcher.recent_matches("00000000-0000-0000-0000-00000000aaaa", 5),
            Err(QueryError::NotConnected)
        );
        watcher.stop();
    }

    #[test]
    fn duplicate_phase_events_do_not_republish() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));
        backend.push_champ_select(Ok((200, champ_select_json())));
        backend.set_default_phase("ChampSelect");

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            quiet_config(),
            WatcherSources::injected(event_rx),
        );
        let initial = wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected
                && snapshot.phase == GameflowPhase::ChampSelect
                && snapshot.champ_select.is_some()
                && snapshot.queue_id == Some(2400)
        });
        event_tx
            .send(LcuEvent::Phase(GameflowPhase::ChampSelect))
            .expect("send duplicate phase");
        event_tx
            .send(LcuEvent::ChampSelect(initial.champ_select.clone()))
            .expect("send duplicate champ select");
        std::thread::sleep(Duration::from_millis(40));
        let latest = watcher.latest();
        assert_eq!(
            latest.revision, initial.revision,
            "重复事件不应递增 revision"
        );
        assert!(latest.champ_select.is_some());
        assert_eq!(latest.queue_id, Some(2400));
        watcher.stop();
    }

    #[test]
    fn postgame_phase_clears_previous_queue_and_champ_select() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));
        backend.push_champ_select(Ok((200, champ_select_json())));

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );
        wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected && snapshot.champ_select.is_some()
        });
        backend.set_default_phase("WaitingForStats");
        event_tx
            .send(LcuEvent::Phase(GameflowPhase::WaitingForStats))
            .expect("send postgame phase");
        let postgame = wait_for(&rx, |snapshot| {
            snapshot.phase == GameflowPhase::WaitingForStats
        });
        assert_eq!(postgame.state, ConnectionState::Connected);
        assert!(postgame.champ_select.is_none(), "结算阶段不保留选人快照");
        assert_eq!(postgame.queue_id, None, "结算阶段清空上一局队列 id");
        assert_eq!(postgame.game_mode, None);
        watcher.stop();
    }

    #[test]
    fn leaving_room_to_none_clears_queue_and_champ_select() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"Lobby\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );
        wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected
                && snapshot.phase == GameflowPhase::Lobby
                && snapshot.queue_id == Some(2400)
        });
        backend.set_default_phase("None");
        event_tx
            .send(LcuEvent::Phase(GameflowPhase::None))
            .expect("send none phase");
        let idle = wait_for(&rx, |snapshot| snapshot.phase == GameflowPhase::None);
        assert_eq!(idle.state, ConnectionState::Connected);
        assert_eq!(idle.queue_id, None, "退出房间后队列 id 清空");
        assert_eq!(idle.game_mode, None);
        assert!(idle.champ_select.is_none());
        watcher.stop();
    }

    #[test]
    fn account_switch_clears_old_account_session_fields() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));
        backend.push_champ_select(Ok((200, champ_select_json())));
        backend.set_default_phase("ChampSelect");

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );
        wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected
                && snapshot.champ_select.is_some()
                && snapshot.queue_id == Some(2400)
        });
        let other = rp_core::client::SummonerInfo {
            display_name: "other".to_owned(),
            level: 55,
            puuid: "puuid-other".to_owned(),
            summoner_id: 42,
            ..rp_core::client::SummonerInfo::default()
        };
        event_tx
            .send(LcuEvent::Summoner(other.clone()))
            .expect("send account switch");
        let switched = wait_for(&rx, |snapshot| snapshot.summoner.as_ref() == Some(&other));
        assert_eq!(switched.state, ConnectionState::Connected);
        assert!(
            switched.champ_select.is_none(),
            "切号后旧号选人快照不得残留"
        );
        assert_eq!(switched.queue_id, None, "切号后旧号队列 id 不得残留");
        assert_eq!(switched.game_mode, None);
        watcher.stop();
    }

    #[test]
    fn same_account_summoner_event_keeps_session_fields() {
        let backend = FakeBackend::new();
        backend.push_discover(Some(test_auth()));
        backend.push_phase(Ok((200, "\"ChampSelect\"".to_owned())));
        backend.push_session(Ok((200, session_json(2400))));
        backend.push_champ_select(Ok((200, champ_select_json())));
        backend.set_default_phase("ChampSelect");

        let (tx, rx) = channel();
        let (event_tx, event_rx) = channel();
        let mut watcher = LcuWatcher::start_with_sources(
            tx,
            Arc::clone(&backend) as Arc<dyn LcuBackend>,
            test_config(),
            WatcherSources::injected(event_rx),
        );
        wait_for(&rx, |snapshot| {
            snapshot.state == ConnectionState::Connected && snapshot.champ_select.is_some()
        });
        let renamed = rp_core::client::SummonerInfo {
            display_name: "renamed".to_owned(),
            level: 420,
            puuid: "puuid-test".to_owned(),
            summoner_id: 123456789,
            ..rp_core::client::SummonerInfo::default()
        };
        event_tx
            .send(LcuEvent::Summoner(renamed.clone()))
            .expect("send rename");
        let updated = wait_for(&rx, |snapshot| snapshot.summoner.as_ref() == Some(&renamed));
        assert!(
            updated.champ_select.is_some(),
            "同号改名/升级不清空选人快照"
        );
        assert_eq!(updated.queue_id, Some(2400));
        watcher.stop();
    }
}
