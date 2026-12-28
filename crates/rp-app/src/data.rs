//! 数据源边界：界面只读 `ClientSnapshot`，不直接访问 LCU。
//!
//! 结构：
//! - [`SnapshotSource`] 是唯一边界 trait：后台线程把 `rp_core::client::ClientSnapshot`
//!   推进 mpsc channel，界面侧只做非阻塞收取；
//! - [`SourceHandle`] 持有接收端与控制端，界面不关心数据源内部实现；
//! - [`MockSource`] 供验收/演示，可切换五种连接状态，并能模拟一次“连接中 → 已连接”的慢连接；
//! - [`LcuSource`] 是工位1 `rp-client` 的适配层，真实连接合入后只改本文件，界面无需改动。
//!
//! 重连语义沿用 `rp-core`：断线/重连时快照必须清空旧账号与阶段，界面不缓存第二份状态。

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use rp_client::{MatchSummary, Profile, QueryError};
use rp_core::client::{ClientSnapshot, ConnectionState, RankedInfo, SummonerInfo};
use rp_core::game::GameflowPhase;
use rp_core::now_unix_ms;

/// 当前选择的数据源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SourceKind {
    /// 演示/验收用 Mock，不访问真实客户端（设置页可切换）。
    Mock,
    /// 工位1 的 rp-client 真实连接（只读，默认）。
    #[default]
    Lcu,
}

impl SourceKind {
    pub const ALL: [Self; 2] = [Self::Mock, Self::Lcu];

    /// 持久化代码。
    pub fn code(self) -> &'static str {
        match self {
            Self::Mock => "mock",
            Self::Lcu => "lcu",
        }
    }

    /// 从持久化配置解析数据源。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "mock" | "demo" => Some(Self::Mock),
            "lcu" | "real" => Some(Self::Lcu),
            _ => None,
        }
    }
}

/// Mock 可切换的五种连接状态（对应任务书验收点）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DemoScenario {
    /// 客户端未开：未连接，无错误。
    #[default]
    ClientClosed,
    /// 连接中：正在建立连接（可能较慢）。
    Connecting,
    /// 已连接：有账号与阶段。
    Connected,
    /// 重连中：连接中断后的自动重连，旧状态已清理。
    Reconnecting,
    /// 断线：已连接过的会话断开。
    DisconnectedAfterConnected,
}

impl DemoScenario {
    pub const ALL: [Self; 5] = [
        Self::ClientClosed,
        Self::Connecting,
        Self::Connected,
        Self::Reconnecting,
        Self::DisconnectedAfterConnected,
    ];

    /// 持久化代码（设置保存/恢复用）。
    pub fn code(self) -> &'static str {
        match self {
            Self::ClientClosed => "closed",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Reconnecting => "reconnecting",
            Self::DisconnectedAfterConnected => "disconnected",
        }
    }

    /// 从持久化代码解析（未知值回退“客户端未开”）。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "closed" | "client-closed" => Some(Self::ClientClosed),
            "connecting" => Some(Self::Connecting),
            "connected" => Some(Self::Connected),
            "reconnecting" => Some(Self::Reconnecting),
            "disconnected" | "disconnected-after-connected" => {
                Some(Self::DisconnectedAfterConnected)
            }
            _ => None,
        }
    }

    /// 自动演示轮播的下一个状态。
    pub fn next(self) -> Self {
        match self {
            Self::ClientClosed => Self::Connecting,
            Self::Connecting => Self::Connected,
            Self::Connected => Self::Reconnecting,
            Self::Reconnecting => Self::DisconnectedAfterConnected,
            Self::DisconnectedAfterConnected => Self::ClientClosed,
        }
    }

    /// 该演示状态对应的连接状态。
    pub fn state(self) -> ConnectionState {
        match self {
            Self::ClientClosed | Self::DisconnectedAfterConnected => ConnectionState::Disconnected,
            Self::Connecting => ConnectionState::Connecting,
            Self::Connected => ConnectionState::Connected,
            Self::Reconnecting => ConnectionState::Reconnecting,
        }
    }

    /// 构造该状态的快照。使用 `..Default::default()` 保证 rp-core 增加字段时无需改动。
    pub fn snapshot(self, attempts: u32) -> ClientSnapshot {
        let attempts = attempts.max(1);
        let summoner = match self {
            Self::Connected => Some(SummonerInfo {
                display_name: "RankPeek测试号".to_owned(),
                level: 328,
                puuid: "demo-puuid-0001".to_owned(),
                summoner_id: 4242,
                game_name: "RankPeek测试号".to_owned(),
                tag_line: "0001".to_owned(),
                profile_icon_id: 0,
            }),
            _ => None,
        };
        let phase = match self {
            Self::Connected => GameflowPhase::Lobby,
            _ => GameflowPhase::None,
        };
        let last_error = match self {
            Self::ClientClosed | Self::Connecting | Self::Connected => None,
            Self::Reconnecting => Some("LCU 连接中断，正在自动重连".to_owned()),
            Self::DisconnectedAfterConnected => {
                Some("与客户端的连接已断开，请确认客户端仍在运行".to_owned())
            }
        };
        let state = self.state();
        // 只有连接中/重连中才展示尝试次数；已连接与未连接均为 0。
        let connection_attempts = match state {
            ConnectionState::Connecting | ConnectionState::Reconnecting => attempts,
            _ => 0,
        };
        let mut snapshot = ClientSnapshot {
            state,
            summoner,
            phase,
            last_error,
            connection_attempts,
            ..Default::default()
        };
        snapshot.updated_at_unix_ms = now_unix_ms();
        snapshot
    }
}

/// 界面发给数据源的控制命令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceCommand {
    /// 切换 Mock 演示状态。
    SetDemo(DemoScenario),
    /// 重试/重新建立连接（内部实现为刷新重连）。
    Restart,
    /// 非阻塞刷新账号/段位/阶段（旧版首页“刷新连接”）。
    Refresh,
    /// 读取 LCU 游戏资源（如头像）；结果通过 assets channel 返回。
    FetchAsset(String),
    /// 按 Riot ID 查询他人战绩（后台线程执行，结果通过 lookups channel 返回）。
    LookupSummoner(String),
    LoadMoreSummonerMatches {
        puuid: String,
        offset: usize,
    },
}

/// 游戏资源读取结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetResult {
    /// 请求的资源路径（如 /lol-game-data/assets/v1/profile-icons/7244.jpg）。
    pub path: String,
    /// 资源字节；未连接/失败为 None。
    pub bytes: Option<Vec<u8>>,
}

/// 他人战绩查询结果（LCU lookup + profile + ranked + 最近对局）。
#[derive(Debug, Clone)]
pub struct SummonerLookup {
    pub details: LookupDetails,
    pub query: String,
    pub profile: Profile,
    pub ranked: Vec<RankedInfo>,
    pub matches: Vec<MatchSummary>,
    pub next_match_offset: Option<usize>,
}

pub const SUMMONER_MATCH_PAGE_SIZE: usize = 20;

#[derive(Debug, Clone)]
pub struct SummonerMatchPage {
    pub details: LookupDetails,
    pub matches: Vec<MatchSummary>,
    pub next_offset: Option<usize>,
}

/// 查询完成事件（后台线程 → UI）。
#[derive(Debug, Clone)]
pub enum LookupEvent {
    Ready(SummonerLookup),
    Failed {
        query: String,
        message: String,
    },
    MoreMatches {
        puuid: String,
        offset: usize,
        result: Result<SummonerMatchPage, String>,
    },
}

/// 界面侧的数据源句柄：只读快照 + 控制命令 + 资源读取结果。
pub struct SourceHandle {
    pub snapshots: Receiver<ClientSnapshot>,
    pub control: Sender<SourceCommand>,
    pub assets: Receiver<AssetResult>,
    pub lookups: Receiver<LookupEvent>,
}

impl SourceHandle {
    /// 非阻塞取走所有新快照，只保留最后一个（界面只关心最新状态）。
    pub fn drain_latest(&self) -> Option<ClientSnapshot> {
        let mut latest = None;
        while let Ok(snapshot) = self.snapshots.try_recv() {
            latest = Some(snapshot);
        }
        latest
    }

    /// 非阻塞取走所有资源读取结果。
    pub fn drain_assets(&self) -> Vec<AssetResult> {
        let mut results = Vec::new();
        while let Ok(result) = self.assets.try_recv() {
            results.push(result);
        }
        results
    }

    /// 非阻塞取走他人战绩查询结果。
    pub fn drain_lookups(&self) -> Vec<LookupEvent> {
        let mut results = Vec::new();
        while let Ok(event) = self.lookups.try_recv() {
            results.push(event);
        }
        results
    }

    /// 提交他人战绩查询（后台线程执行，不阻塞 UI）。
    pub fn lookup_summoner(&self, query: impl Into<String>) {
        self.send(SourceCommand::LookupSummoner(query.into()));
    }

    /// 发送控制命令；数据源已退出时静默忽略。
    pub fn send(&self, command: SourceCommand) {
        let _ = self.control.send(command);
    }

    /// 请求刷新（非阻塞）。
    pub fn request_refresh(&self) {
        self.send(SourceCommand::Refresh);
    }

    /// 请求读取游戏资源（如头像）；结果从 drain_assets 取。
    pub fn request_asset(&self, path: impl Into<String>) {
        self.send(SourceCommand::FetchAsset(path.into()));
    }
}

/// 数据源边界 trait：只产出 `ClientSnapshot`，界面不感知连接细节。
pub trait SnapshotSource: Send + 'static {
    /// 启动后台线程并返回界面侧句柄。channel 断开后线程自行退出。
    fn spawn(self: Box<Self>, ctx: egui::Context) -> SourceHandle;
}

/// 按类型创建数据源。
pub fn spawn(kind: SourceKind, ctx: egui::Context) -> SourceHandle {
    match kind {
        SourceKind::Mock => Box::new(MockSource).spawn(ctx),
        SourceKind::Lcu => Box::new(LcuSource).spawn(ctx),
    }
}

/// 把快照推给界面并请求重绘；channel 已断开时返回 false。
fn publish(tx: &Sender<ClientSnapshot>, ctx: &egui::Context, snapshot: ClientSnapshot) -> bool {
    if tx.send(snapshot).is_err() {
        return false;
    }
    ctx.request_repaint();
    true
}

// ---------------------------------------------------------------------------
// Mock 数据源
// ---------------------------------------------------------------------------

/// 演示用数据源：手动切换五种状态，也可模拟一次慢连接。
pub struct MockSource;

impl SnapshotSource for MockSource {
    fn spawn(self: Box<Self>, ctx: egui::Context) -> SourceHandle {
        let (tx, snapshots) = mpsc::channel();
        let (control, commands) = mpsc::channel();
        let (asset_tx, assets) = mpsc::channel();
        let (lookup_tx, lookups) = mpsc::channel();
        let thread_ctx = ctx.clone();
        let _ = thread::Builder::new()
            .name("rp-mock-source".to_owned())
            .spawn(move || mock_loop(tx, commands, asset_tx, lookup_tx, thread_ctx));
        SourceHandle {
            snapshots,
            control,
            assets,
            lookups,
        }
    }
}

fn mock_loop(
    tx: Sender<ClientSnapshot>,
    commands: Receiver<SourceCommand>,
    asset_tx: Sender<AssetResult>,
    lookup_tx: Sender<LookupEvent>,
    ctx: egui::Context,
) {
    let mut scenario = DemoScenario::ClientClosed;
    let mut attempts: u32 = 0;
    // Restart 时模拟一次慢连接：连接中 → 若干秒后自动变为已连接。
    let mut auto_complete = false;
    let mut next_tick: Option<Instant> = None;
    if !publish(&tx, &ctx, scenario.snapshot(attempts)) {
        return;
    }
    loop {
        let timeout = match next_tick {
            Some(at) => at
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(100)),
            None => Duration::from_millis(250),
        };
        match commands.recv_timeout(timeout) {
            Ok(SourceCommand::SetDemo(next)) => {
                scenario = next;
                attempts = 1;
                auto_complete = false;
                if !publish(&tx, &ctx, scenario.snapshot(attempts)) {
                    return;
                }
                next_tick = match scenario {
                    DemoScenario::Connecting | DemoScenario::Reconnecting => {
                        Some(Instant::now() + Duration::from_secs(1))
                    }
                    _ => None,
                };
            }
            Ok(SourceCommand::Restart) | Ok(SourceCommand::Refresh) => {
                scenario = DemoScenario::Connecting;
                attempts = 1;
                auto_complete = true;
                if !publish(&tx, &ctx, scenario.snapshot(attempts)) {
                    return;
                }
                next_tick = Some(Instant::now() + Duration::from_secs(1));
            }
            Ok(SourceCommand::FetchAsset(path)) => {
                let bytes = crate::asset_local::parse_request(&path)
                    .and_then(|(kind, id, _)| crate::asset_local::lookup(kind, id));
                let result_path = crate::asset_local::base_key(&path).to_owned();
                let _ = asset_tx.send(AssetResult {
                    path: result_path,
                    bytes,
                });
            }
            Ok(SourceCommand::LookupSummoner(query)) => {
                let _ = lookup_tx.send(LookupEvent::Failed {
                    query,
                    message: "Mock 数据源不支持查询".to_owned(),
                });
            }
            Ok(SourceCommand::LoadMoreSummonerMatches { puuid, offset }) => {
                let _ = lookup_tx.send(LookupEvent::MoreMatches {
                    puuid,
                    offset,
                    result: Err("Mock 数据源不支持查询".to_owned()),
                });
                ctx.request_repaint();
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some(at) = next_tick else { continue };
                if Instant::now() < at {
                    continue;
                }
                attempts += 1;
                if auto_complete && attempts >= 4 {
                    scenario = DemoScenario::Connected;
                    auto_complete = false;
                    next_tick = None;
                } else if !auto_complete && attempts >= 5 {
                    next_tick = None;
                } else {
                    next_tick = Some(Instant::now() + Duration::from_secs(1));
                }
                if !publish(&tx, &ctx, scenario.snapshot(attempts)) {
                    return;
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

// ---------------------------------------------------------------------------
// LCU 数据源（rp-client 适配层）
// ---------------------------------------------------------------------------

/// 工位1 `rp-client` 的适配层。
///
/// rp-client 的 LcuWatcher 是真实连接状态的唯一权威来源：后台线程负责发现、
/// 探活、轮询与重连，这里只做两件事——把 watcher 最新快照转发到界面的 channel，
/// 以及在快照变化时请求一次重绘。界面与 Mock 共用同一 channel 契约，
/// 因此真实连接合入后界面代码无需改动。
pub struct LcuSource;

impl SnapshotSource for LcuSource {
    fn spawn(self: Box<Self>, ctx: egui::Context) -> SourceHandle {
        let (tx, snapshots) = mpsc::channel();
        let (control, commands) = mpsc::channel();
        let (asset_tx, assets) = mpsc::channel();
        let (lookup_tx, lookups) = mpsc::channel();
        let thread_ctx = ctx.clone();
        let _ = thread::Builder::new()
            .name("rp-lcu-source".to_owned())
            .spawn(move || lcu_loop(tx, commands, asset_tx, lookup_tx, thread_ctx));
        SourceHandle {
            snapshots,
            control,
            assets,
            lookups,
        }
    }
}

/// 旧版本地图标缓存（只读）根：RANKPEEK_GAME_ASSETS 覆盖，默认 %APPDATA%/RankPeek/game-assets/lcu。
fn local_game_assets_root() -> Option<std::path::PathBuf> {
    if let Ok(root) = std::env::var("RANKPEEK_GAME_ASSETS") {
        return Some(std::path::PathBuf::from(root));
    }
    std::env::var_os("APPDATA").map(|root| {
        std::path::PathBuf::from(root)
            .join("RankPeek")
            .join("game-assets")
            .join("lcu")
    })
}

/// 把 LCU 素材路径映射到旧版本地缓存目录/文件名；找不到归属返回 None。
fn local_asset_relative(path: &str) -> Option<(&'static str, String)> {
    let name = path.rsplit('/').next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    let lower = path.to_ascii_lowercase();
    let dir = if lower.contains("/champion-icons/") {
        "champion"
    } else if lower.contains("/profile-icons/") {
        "profile"
    } else if lower.contains("/items/") {
        "item"
    } else if lower.contains("/summoner-spells/") {
        "spell"
    } else if lower.contains("/perk-images/") || lower.contains("/perks/") {
        "perk"
    } else {
        return None;
    };
    let _ = (stem, ext);
    Some((dir, name.to_owned()))
}

/// 本地优先读图：命中旧版 game-assets 直接返回字节，避免逐张等 LCU；
/// 未命中/读失败返回 None，由调用方回落 LCU。
fn read_local_game_asset(path: &str) -> Option<Vec<u8>> {
    let (dir, name) = local_asset_relative(path)?;
    let root = local_game_assets_root()?;
    let direct = root.join(dir).join(&name);
    if let Ok(bytes) = std::fs::read(&direct) {
        return Some(bytes);
    }
    // profile-icons 旧缓存可能是 .png 扩展；items/champion 等保持原名优先。
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
    for ext in ["png", "jpg", "jpeg", "webp"] {
        if let Ok(bytes) = std::fs::read(root.join(dir).join(format!("{stem}.{ext}"))) {
            return Some(bytes);
        }
    }
    None
}

/// 统一取图：类型+ID 直读 → 本地长路径 → LCU；成功字节写 Rust 自有缓存。
fn fetch_asset_bytes(watcher: &rp_client::LcuWatcher, path: &str) -> Option<Vec<u8>> {
    if let Some((kind, id, download)) = crate::asset_local::parse_request(path) {
        if let Some(bytes) = crate::asset_local::lookup(kind, id) {
            return Some(bytes);
        }
        let download = download.or_else(|| kind.download_path(id))?;
        let bytes = watcher.fetch_game_asset(&download)?;
        crate::asset_local::write(kind, id, &bytes);
        return Some(bytes);
    }
    if let Some(bytes) = read_local_game_asset(path) {
        return Some(bytes);
    }
    let bytes = watcher.fetch_game_asset(path)?;
    crate::asset_local::cache_from_download_path(path, &bytes);
    Some(bytes)
}

fn lcu_loop(
    tx: Sender<ClientSnapshot>,
    commands: Receiver<SourceCommand>,
    asset_tx: Sender<AssetResult>,
    lookup_tx: Sender<LookupEvent>,
    ctx: egui::Context,
) {
    // watcher 的 channel 只用于让后台线程有地方发布；权威快照仍以 latest() 为准。
    let (watch_tx, watch_rx) = mpsc::channel();
    let mut watcher = rp_client::LcuWatcher::start(watch_tx);
    let mut last = watcher.latest();
    if !publish(&tx, &ctx, last.clone()) {
        watcher.stop();
        return;
    }
    loop {
        match commands.recv_timeout(Duration::from_millis(200)) {
            Ok(SourceCommand::Refresh) | Ok(SourceCommand::Restart) => {
                // 非阻塞刷新：watcher 线程消费后重拉账号/段位/阶段并发布新 revision。
                watcher.request_refresh();
            }
            Ok(SourceCommand::SetDemo(_)) => {}
            Ok(SourceCommand::FetchAsset(path)) => {
                let bytes = fetch_asset_bytes(&watcher, &path);
                let result_path = crate::asset_local::base_key(&path).to_owned();
                let _ = asset_tx.send(AssetResult {
                    path: result_path,
                    bytes,
                });
                ctx.request_repaint();
            }
            Ok(SourceCommand::LookupSummoner(query)) => {
                let event = match perform_lookup(&watcher, &query) {
                    Ok(lookup) => LookupEvent::Ready(lookup),
                    Err(message) => LookupEvent::Failed { query, message },
                };
                let _ = lookup_tx.send(event);
                ctx.request_repaint();
            }
            Ok(SourceCommand::LoadMoreSummonerMatches { puuid, offset }) => {
                let result = load_summoner_match_page(&watcher, &puuid, offset);
                let _ = lookup_tx.send(LookupEvent::MoreMatches {
                    puuid,
                    offset,
                    result,
                });
                ctx.request_repaint();
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                watcher.stop();
                return;
            }
        }
        while watch_rx.try_recv().is_ok() {}
        let mut snapshot = watcher.latest();
        if matches!(
            snapshot.phase,
            GameflowPhase::InProgress | GameflowPhase::Reconnect
        ) {
            if let Some(live) = watcher.live_game_data() {
                if !live.game_mode.trim().is_empty() {
                    snapshot.game_mode = Some(live.game_mode.clone());
                }
                if snapshot.is_haidou() {
                    snapshot.live_champion_id = live.local_player().and_then(|player| {
                        let name = player.champion_name.trim();
                        if name.is_empty() {
                            return None;
                        }
                        rp_recommend::catalog()
                            .heroes
                            .iter()
                            .find(|h| {
                                crate::champions::name(h.id) == Some(name)
                                    || crate::champions::title(h.id) == Some(name)
                                    || rp_recommend::active().champion_name(h.id as u16) == name
                            })
                            .map(|h| h.id as u16)
                    });
                }
            }
        }
        if snapshot != last {
            last = snapshot.clone();
            if !publish(&tx, &ctx, snapshot) {
                watcher.stop();
                return;
            }
        }
    }
}

/// 执行一次他人战绩查询（在数据源后台线程调用；同步 LCU 请求，5s 超时）。
fn perform_lookup(watcher: &rp_client::LcuWatcher, query: &str) -> Result<SummonerLookup, String> {
    let account = watcher.lookup_account(query).map_err(query_error_message)?;
    let profile = watcher
        .summoner_profile(&account.puuid)
        .map_err(query_error_message)?;
    let ranked = watcher
        .ranked_stats(&account.puuid)
        .map_err(query_error_message)?;
    let page =
        initial_history(|offset, size| load_history_range(watcher, &account.puuid, offset, size))?;
    Ok(SummonerLookup {
        details: page.details,
        query: query.to_owned(),
        profile,
        ranked,
        matches: page.matches,
        next_match_offset: page.next_offset,
    })
}

fn load_summoner_match_page(
    watcher: &rp_client::LcuWatcher,
    puuid: &str,
    offset: usize,
) -> Result<SummonerMatchPage, String> {
    load_history_range(watcher, puuid, offset, SUMMONER_MATCH_PAGE_SIZE)
}

// One SGP request normally fills the overview. If the client caps responses at
// 20 rows, keep paging without discarding the first page on a transient error.
fn initial_history(
    mut fetch: impl FnMut(usize, usize) -> Result<SummonerMatchPage, String>,
) -> Result<SummonerMatchPage, String> {
    let limit = crate::match_history_data::OVERVIEW_LOOKBACK;
    let mut page = fetch(0, limit)?;
    let mut seen = std::collections::HashSet::new();
    page.matches.retain(|row| seen.insert(row.game_id));
    while let Some(offset) = page.next_offset.filter(|offset| *offset < limit) {
        let Ok(next) = fetch(offset, limit - offset) else {
            break;
        };
        let before = page.matches.len();
        page.details.extend(next.details);
        page.matches.extend(
            next.matches
                .into_iter()
                .filter(|row| seen.insert(row.game_id)),
        );
        page.next_offset = next.next_offset.filter(|n| *n > offset);
        if page.matches.len() == before {
            break;
        }
    }
    Ok(page)
}

type LookupDetails = std::collections::HashMap<i64, std::sync::Arc<rp_store::MatchDetail>>;

/// A batch may include only the queried player, especially for custom games.
pub(crate) fn complete_scoreboard(detail: &rp_store::MatchDetail, puuid: &str) -> bool {
    detail.participants.len() >= 2
        && (!matches!(detail.queue_id, Some(420 | 440 | 2400)) || detail.participants.len() == 10)
        && detail
            .participants
            .iter()
            .any(|p| p.puuid.as_deref() == Some(puuid))
        && detail
            .participants
            .iter()
            .all(|p| p.champion_id.is_some() && p.gold_earned.is_some())
}

// Consume the SGP batch on the worker. No extra game requests or JSON decoding in the render loop.
fn lookup_details(matches: &mut [MatchSummary], puuid: &str) -> LookupDetails {
    matches
        .iter_mut()
        .filter_map(|row| {
            let raw = row.scoreboard.take()?;
            let mut detail = rp_store::parse_match_detail_json(
                &raw,
                None,
                rp_store::MatchDetailSource::MatchDetails,
            )?;
            if detail.game_id != Some(row.game_id)
                || detail.participants.len() < 2
                || !detail
                    .participants
                    .iter()
                    .any(|p| p.puuid.as_deref() == Some(puuid))
            {
                return None;
            }
            if row.sea_game.is_none() && row.queue_id == 2400 {
                row.sea_game = rp_client::bp_strength::SeaGame::from_detail(&raw);
            }
            detail.sea_source = None;
            if !complete_scoreboard(&detail, puuid) {
                detail.source = rp_store::MatchDetailSource::MatchSummary;
            }
            Some((row.game_id, std::sync::Arc::new(detail)))
        })
        .collect()
}

fn load_history_range(
    watcher: &rp_client::LcuWatcher,
    puuid: &str,
    offset: usize,
    size: usize,
) -> Result<SummonerMatchPage, String> {
    let (mut matches, row_count) = watcher
        .sgp_match_history_page(puuid, offset, size)
        .or_else(|sgp_error| {
            watcher
                .match_history_page(puuid, offset, size.min(SUMMONER_MATCH_PAGE_SIZE))
                .map_err(|lcu_error| {
                    if offset == 0 {
                        query_error_message(lcu_error)
                    } else {
                        format!("{sgp_error}，{}", query_error_message(lcu_error))
                    }
                })
        })?;
    Ok(SummonerMatchPage {
        details: lookup_details(&mut matches, puuid),
        matches,
        next_offset: (row_count == size || row_count == SUMMONER_MATCH_PAGE_SIZE)
            .then_some(offset + row_count),
    })
}

fn query_error_message(error: QueryError) -> String {
    match error {
        QueryError::NotConnected => "客户端未连接".to_owned(),
        QueryError::NotFound => "查无此人（404）".to_owned(),
        QueryError::Unauthorized => "客户端权限不足（401/403）".to_owned(),
        QueryError::Network => "网络错误/超时，请重试".to_owned(),
        QueryError::Http(status) => format!("LCU 返回状态码 {status}"),
        QueryError::Parse => "响应解析失败".to_owned(),
    }
}

#[cfg(test)]
mod local_asset_tests {
    use super::local_asset_relative;

    #[test]
    fn maps_lcu_asset_paths_to_legacy_cache_dirs() {
        assert_eq!(
            local_asset_relative("/lol-game-data/assets/v1/items/1001.png"),
            Some(("item", "1001.png".to_owned()))
        );
        assert_eq!(
            local_asset_relative("/lol-game-data/assets/v1/champion-icons/103.png"),
            Some(("champion", "103.png".to_owned()))
        );
        assert_eq!(
            local_asset_relative("/lol-game-data/assets/v1/profile-icons/7244.jpg"),
            Some(("profile", "7244.jpg".to_owned()))
        );
        assert_eq!(
            local_asset_relative("/lol-game-data/assets/v1/summoner-spells/4.png"),
            Some(("spell", "4.png".to_owned()))
        );
        assert!(local_asset_relative("/lol-game-data/assets/v1/unknown/x.png").is_none());
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    #[test]
    #[ignore = "manual read-only check with a connected game client and RANKPEEK_TEST_LOOKUP"]
    fn live_lookup_before_click() {
        let (tx, _rx) = mpsc::channel();
        let watcher = rp_client::LcuWatcher::start(tx);
        for _ in 0..60 {
            if watcher.is_connected() {
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }
        assert!(watcher.is_connected(), "client offline");
        let lookup =
            perform_lookup(&watcher, &std::env::var("RANKPEEK_TEST_LOOKUP").unwrap()).unwrap();
        println!(
            "summary rows={} batch details={}",
            lookup.matches.len(),
            lookup.details.len()
        );
        let mut checked = 0;
        let mut solo = 0;
        for m in &lookup.matches {
            // A one-player custom lobby (3270) has no team scoreboard. Still
            // check every multiplayer row, even past the first 20 results.
            let Some(d) = lookup.details.get(&m.game_id) else {
                assert!(
                    m.queue_id == 3270
                        && m.team_kills.is_none()
                        && m.kills == 0
                        && m.assists == 0
                        && m.sea_game.is_none(),
                    "missing collapsed details for queue {}",
                    m.queue_id
                );
                solo += 1;
                continue;
            };
            checked += 1;
            let p = d
                .participants
                .iter()
                .find(|p| p.puuid.as_deref() == Some(&lookup.profile.puuid))
                .unwrap();
            let kp = m
                .team_kills
                .filter(|n| *n > 0)
                .map(|n| (f64::from(m.kills + m.assists) * 100.0 / n as f64).round() as i64);
            println!(
                "{} {}/{}/{} players={} full={} spells={} items={} kp={:?} score={:?}",
                m.game_creation_ms,
                m.kills,
                m.deaths,
                m.assists,
                d.participants.len(),
                d.source == rp_store::MatchDetailSource::MatchDetails,
                p.spell1_id.is_some(),
                p.items.is_some(),
                kp,
                m.sea_game
                    .as_ref()
                    .and_then(|g| g.player(&lookup.profile.puuid))
                    .map(|p| p.score())
            );
        }
        println!("verified {checked} scoreboards, {solo} solo summaries");
        assert!(checked > 0, "need multiplayer matches for this probe");
    }
}
