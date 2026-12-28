//! 主界面：frameless 窗口 + 旧版标题栏/侧栏 + 7 页面路由。
//!
//! 本轮按 RP 1.6.1 还原：窗口（1200×800/最小 900×600/恢复 bounds/边缘缩放）、
//! 38px 自定义标题栏、252px 可拖侧栏、首页五张卡片；其余页面保留旧版入口与“还原中”占位。
//! 不显示 PID/端口/快照序号等诊断信息，相关事件写 <用户数据目录>/logs/rankpeek-ui.log。

use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke, Vec2,
};
use rp_business::ai::coach::{
    build_coach_summary_request, CoachAccountInput, CoachMatchInput, CoachSummaryInput,
};
use rp_business::ai::provider::AiProviderStore;
use rp_business::ai::service::{AiAnalysisService, AiServiceConfig};
use rp_business::http::UreqTransport;
use rp_business::legacy_frontend::{
    AnnouncementCenter, AnnouncementConfig, AnnouncementStateStore,
};

use rp_business::time::SystemClock;

use rp_core::client::{ClientSnapshot, SummonerInfo};
use rp_core::game::GameflowPhase;

/// 赛后自动展开：结算数据延迟时 3s 重试，最多 5 次（旧版等战绩列表刷到刚结束的一局）。
const POSTGAME_RETRY_DELAY: Duration = Duration::from_secs(3);
const POSTGAME_MAX_RETRIES: u8 = 5;

use crate::announcements_ui::AnnouncementsUi;
use crate::asset_cache::AssetCache;
use crate::assets::UiAssets;
use crate::data::{self, DemoScenario, SourceCommand, SourceHandle, SourceKind};
use crate::game_catalog::GameCatalog;
use crate::home_state::FortuneState;
use crate::legacy_matches::{MatchesLoad, MatchesUiState};
use crate::logs;
use crate::match_detail_ui::MatchDetailUi;
use crate::match_history_data::{
    self, DetailKey, Event as HistoryEvent, LoadReason, Request as HistoryRequest,
};
use crate::opgg_window::OpggWindowState;
use crate::pages::{self, home, Action as PageAction, PageCtx, PageId};
use crate::reports::{self, ReportsLoad};
use crate::settings_store::{SettingsStore, UiSettings, WindowBounds};
use crate::sidebar::{self, Action as SidebarAction};
use crate::storage_bootstrap::{self, StorageConfig, StorageEvent, StorageState};
use crate::theme::{self, Palette, ThemeChoice};
use crate::titlebar::{self, Action as TitlebarAction};

/// 默认心跳间隔（秒；仅窗口聚焦可见时生效）。
const DEFAULT_HEARTBEAT_SECS: u64 = 5;

/// 手动验收电子教练生成报告的后台结果。
pub enum CoachEvent {
    Done,
    Failed(String),
}

/// 主界面 App。
pub struct RankPeekApp {
    page: PageId,
    theme: ThemeChoice,
    snapshot: ClientSnapshot,
    source: SourceHandle,
    source_kind: SourceKind,
    demo: DemoScenario,
    demo_auto: bool,
    last_demo_switch: Instant,
    heartbeat_secs: u64,
    toast: Option<(String, Instant)>,
    settings_store: SettingsStore,
    window_bounds: Option<WindowBounds>,
    last_window_persist: Instant,
    assets: UiAssets,
    asset_cache: AssetCache,
    catalog: GameCatalog,
    match_detail: MatchDetailUi,
    sidebar_width: f32,
    home: home::HomeUiState,
    gaming: crate::pages::gaming::GamingUiState,
    opgg_window: OpggWindowState,
    match_history: crate::pages::match_history::MatchHistoryUiState,
    /// 赛后自动打开最新战绩：上一次 gameflow phase（旧版 transition tracker 去重）。
    postgame_last_phase: Option<rp_core::game::GameflowPhase>,
    /// 最近自动展开的对局用于合并两次结算阶段通知。
    postgame_opened: Option<DetailKey>,
    /// 结算自动展开待办：最近一次 Postgame 同步读到的 gameId（用于日志/对齐）。
    postgame_pending_id: Option<i64>,
    /// 结算延迟重试：下次重试时间与已重试次数。
    postgame_retry_at: Option<Instant>,
    postgame_retries: u8,
    summoner: crate::pages::summoner::SummonerUiState,
    ai_analysis: crate::pages::ai_analysis::AiAnalysisUiState,
    lookup_event: Option<crate::data::LookupEvent>,
    pending_lookup: Option<String>,
    reports_ui: reports::ReportsUiState,
    hextech: crate::pages::hextech::HextechUiState,
    /// 海斗悬浮窗 supervisor（独立子进程 + stdin/stdout JSONL）。
    overlay_wiring: OverlayWiring,
    game_cursor: Option<rp_overlay::GameCursorGuard>,
    settings_ui: crate::pages::settings::SettingsUiState,
    matches: MatchesUiState,
    matches_tx: Sender<HistoryRequest>,
    matches_rx: Receiver<HistoryEvent>,
    matches_account: Option<SummonerInfo>,
    matches_ticket: u64,
    reports: ReportsLoad,
    coach_rx: Option<Receiver<CoachEvent>>,
    /// 验收钩子是否已执行（env 门控，仅开发/测试路径）。
    acceptance_action_done: bool,
    /// 是否已去掉 Win11 DWM frameless 边框（旧 Electron 无此边框）。
    window_chrome_applied: bool,
    fortune: FortuneState,
    account_key: String,
    avatar: Option<(u32, egui::TextureHandle)>,
    avatar_attempt: Option<(u32, Instant)>,
    refresh_pending: Option<(u64, Instant)>,
    last_log_key: String,
    /// 公告中心（business 模块；离线夹具或云端接口）。
    announcements: AnnouncementsUi,
    storage_state: StorageState,
    storage_rx: Receiver<StorageEvent>,
    #[allow(dead_code)]
    storage_tx: std::sync::mpsc::Sender<StorageEvent>,
    #[allow(dead_code)]
    storage_config: StorageConfig,
}

impl RankPeekApp {
    /// 创建 App（加载设置/字体/素材/数据源/首页本地状态）。
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let settings_store = SettingsStore::new();
        let persisted = settings_store.load();
        let theme = env_theme()
            .or_else(|| persisted.as_ref().map(|settings| settings.theme()))
            .unwrap_or_default();
        theme::install(&ctx, theme);
        // 隐私模式：启动即安装全局开关（旧版 localStorage rankpeek.privacyMode → settings.privacy.mode）。
        crate::privacy::install(settings_store.load_app().privacy.enabled());
        // 系统托盘（显示/隐藏/退出由 tray 模块直接操作窗口，导航动作入队）。
        crate::tray::install();
        let source_kind = env_source().unwrap_or_else(|| {
            persisted
                .as_ref()
                .map(|settings| settings.source())
                .unwrap_or_default()
        });
        let demo = env_demo().unwrap_or_else(|| {
            persisted
                .as_ref()
                .map(|settings| settings.demo())
                .unwrap_or_default()
        });
        let demo_auto = persisted
            .as_ref()
            .map(|settings| settings.demo_auto)
            .unwrap_or(false);
        let heartbeat_secs = persisted
            .as_ref()
            .map(|settings| settings.heartbeat_secs())
            .unwrap_or(DEFAULT_HEARTBEAT_SECS);
        let sidebar_width = persisted
            .as_ref()
            .map(|settings| settings.sidebar_width())
            .unwrap_or(sidebar::DEFAULT_WIDTH);
        let page = env_page().unwrap_or(PageId::Home);
        let window_bounds = persisted
            .as_ref()
            .and_then(|settings| settings.window_bounds());

        let assets = UiAssets::load(&ctx);
        let asset_cache = AssetCache::new();
        let catalog = GameCatalog::new();
        let match_detail = MatchDetailUi::new();
        if crate::settings_store::migrate_ai().is_err() {
            logs::log("[AI] 旧配置暂不可读，已保留原文件");
        }
        let source = data::spawn(source_kind, ctx.clone());
        source.send(SourceCommand::SetDemo(demo));
        let (matches_tx, matches_rx) = match_history_data::spawn(ctx.clone());
        let _ = matches_tx.send(HistoryRequest::Load {
            ticket: 0,
            summoner: None,
            reason: LoadReason::Local,
        });
        let reports = reports::load_reports();
        // 首启旧数据迁移保持后台静默执行（结果只写日志；状态页后续还原）。
        let (storage_tx, storage_rx) = storage_bootstrap::channel();
        let storage_config = StorageConfig::from_env();
        storage_bootstrap::spawn_bootstrap(ctx.clone(), storage_config.clone(), storage_tx.clone());
        let fortune = FortuneState::load("local");
        // 公告中心：business AnnouncementCenter；默认离线夹具 1 条未读，配置云端 URL 后走真实接口。
        let announcement_center = Arc::new(build_announcement_center());
        let announcements = AnnouncementsUi::new(announcement_center.clone());
        {
            let center = announcement_center.clone();
            let thread_ctx = ctx.clone();
            let _ = std::thread::Builder::new()
                .name("rp-announcements".to_owned())
                .spawn(move || {
                    let snapshot = center.refresh();
                    logs::log(format!(
                        "公告刷新 source={:?} unread={} errors={}",
                        snapshot.source,
                        snapshot.unread_count,
                        snapshot.errors.len()
                    ));
                    thread_ctx.request_repaint();
                });
        }

        logs::log(format!(
            "启动 rankpeek-ui v{} page={} source={:?} 数据目录={}",
            env!("CARGO_PKG_VERSION"),
            page.title(),
            source_kind,
            crate::settings_store::ui_data_root().display()
        ));

        Self {
            page,
            theme,
            snapshot: ClientSnapshot::default(),
            source,
            source_kind,
            demo,
            demo_auto,
            last_demo_switch: Instant::now(),
            heartbeat_secs,
            toast: None,
            settings_store,
            window_bounds,
            last_window_persist: Instant::now(),
            assets,
            asset_cache,
            catalog,
            match_detail,
            sidebar_width,
            home: home::HomeUiState::default(),
            gaming: crate::pages::gaming::GamingUiState::default(),
            opgg_window: OpggWindowState::default(),
            match_history: crate::pages::match_history::MatchHistoryUiState::default(),
            postgame_last_phase: None,
            postgame_opened: None,
            postgame_pending_id: None,
            postgame_retry_at: None,
            postgame_retries: 0,
            summoner: crate::pages::summoner::SummonerUiState::default(),
            ai_analysis: crate::pages::ai_analysis::AiAnalysisUiState::default(),
            lookup_event: None,
            pending_lookup: None,
            reports_ui: reports::ReportsUiState::default(),
            hextech: crate::pages::hextech::HextechUiState::load(),
            overlay_wiring: OverlayWiring::new(),
            game_cursor: None,
            settings_ui: {
                let mut settings = crate::pages::settings::SettingsUiState::default();
                if source_kind == SourceKind::Lcu && std::env::var_os("RANKPEEK_OFFLINE").is_none()
                {
                    let root = if crate::storage_bootstrap::is_portable() {
                        std::env::temp_dir().join("RankPeek-Portable")
                    } else {
                        crate::settings_store::ui_data_root()
                    };
                    rp_business::daily::start(&root, env!("CARGO_PKG_VERSION"));
                    settings.start_update_check();
                }
                settings
            },
            matches: MatchesUiState::default(),
            matches_tx,
            matches_rx,
            matches_account: None,
            matches_ticket: 0,
            reports,
            coach_rx: None,
            acceptance_action_done: false,
            window_chrome_applied: false,
            fortune,
            account_key: "local".to_owned(),
            avatar: None,
            avatar_attempt: None,
            refresh_pending: None,
            last_log_key: String::new(),
            announcements,
            storage_state: StorageState::Checking,
            storage_rx,
            storage_tx,
            storage_config,
        }
    }

    // -----------------------------------------------------------------------
    // 数据收取
    // -----------------------------------------------------------------------

    /// 托盘导航动作（显示/隐藏由 tray 模块直接操作窗口；这里处理页面切换）。
    fn poll_tray_actions(&mut self, ctx: &egui::Context) {
        while let Some(action) = crate::tray::poll_action() {
            match action {
                crate::tray::TrayAction::NavigateHome => {
                    self.page = PageId::Home;
                    self.reports = reports::load_reports();
                }
                crate::tray::TrayAction::NavigateSummoner => {
                    self.page = PageId::Summoner;
                }
                crate::tray::TrayAction::NavigateMatchHistory => {
                    self.page = PageId::MatchHistory;
                }
                crate::tray::TrayAction::ToggleDevTools => {
                    logs::log("[tray] 开发者工具在 egui 版不可用，忽略");
                }
            }
            logs::log(format!("[tray] 导航动作 {action:?} → {:?}", self.page));
            ctx.request_repaint();
        }
    }

    /// 报告详情浮层（复盘记录/AI 报告列表"打开报告"）。
    ///
    /// 旧 CoachSummaryReportModal 口径（business 对照旧 CSS 给出参数）：宽 min(1180,100vw-96)，
    /// header 标题 30/800 + 关闭 36×36，正文 22 行高/分节 28，时间本地时区。
    #[allow(deprecated)]
    fn report_detail_overlay(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.reports_ui.selected_id.is_none() {
            return;
        }
        let Some(Ok(detail)) = self.reports_ui.detail.as_ref() else {
            return;
        };
        let record = detail.record.clone();
        let mut close = false;
        let kind = match record.kind {
            rp_business::reports::ReportKind::CoachSummary => "电子教练",
            rp_business::reports::ReportKind::Pregame => "赛前分析",
            rp_business::reports::ReportKind::Postgame => "赛后复盘",
            rp_business::reports::ReportKind::Other => "报告",
        };
        // 旧版 modal header 显示正文首个 "# " 标题，并从正文去重。
        let mut body_lines: Vec<&str> = record.content.lines().collect();
        let content_title = body_lines.iter().find_map(|line| {
            line.trim()
                .strip_prefix("# ")
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(str::to_owned)
        });
        if let Some(title) = content_title.as_deref() {
            if let Some(index) = body_lines
                .iter()
                .position(|line| line.trim().strip_prefix("# ").map(str::trim) == Some(title))
            {
                body_lines.remove(index);
            }
        }
        let display_title = content_title.unwrap_or_else(|| record.title.clone());
        // 旧版 modal 有 .52 深色遮罩（Esc 关闭）；遮罩放 Middle 层，不盖 Foreground 卡片。
        let dim = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("rp-report-dim"),
        ));
        dim.rect_filled(ctx.content_rect(), 0.0, Color32::from_black_alpha(133));
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        egui::Area::new(egui::Id::new("rp-report-detail"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(Margin::ZERO)
                    .show(ui, |ui| {
                        // 旧版 modal 宽 min(1180, 100vw-96)；Area 内 available_width 是内容宽，改用屏幕宽。
                        let screen_w = ui.ctx().content_rect().width();
                        let width = (screen_w - 96.0).clamp(360.0, 1180.0);
                        ui.set_width(width);
                        ui.set_max_height(720.0);
                        Frame::new()
                            .inner_margin(Margin::symmetric(22, 14))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(&display_title)
                                            .font(theme::serif(30.0))
                                            .color(p.text),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let button = egui::Button::new(
                                            RichText::new("×")
                                                .font(theme::bold(24.0))
                                                .color(p.text_secondary),
                                        )
                                        .fill(p.elevated)
                                        .stroke(Stroke::new(1.0, p.border))
                                        .corner_radius(CornerRadius::same(8))
                                        .min_size(Vec2::splat(36.0));
                                        if ui.add(button).clicked() {
                                            close = true;
                                        }
                                        ui.add_space(10.0);
                                        ui.label(
                                            RichText::new(kind)
                                                .font(theme::font(12.0))
                                                .color(p.text_tertiary),
                                        );
                                    });
                                });
                            });
                        ui.separator();
                        Frame::new()
                            .inner_margin(Margin::symmetric(22, 6))
                            .show(ui, |ui| {
                                let time = rp_business::time::format_local_datetime(
                                    record.created_at_ms,
                                    8 * 60,
                                );
                                ui.label(
                                    RichText::new(time)
                                        .font(theme::font(12.0))
                                        .color(p.text_tertiary),
                                );
                            });
                        ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                            Frame::new()
                                .inner_margin(Margin {
                                    left: 22,
                                    right: 22,
                                    top: 18,
                                    bottom: 22,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    render_report_content(ui, p, &body_lines);
                                });
                        });
                    });
            });
        if close {
            self.reports_ui.selected_id = None;
            self.reports_ui.detail = None;
        }
    }

    /// 打开本地报告详情（AI 分析页复用 reports_ui 的选中/详情）。
    fn open_report(&mut self, ctx: &egui::Context, id: String) {
        let dir = reports::reports_dir();
        self.reports_ui.selected_id = Some(id.clone());
        self.reports_ui.detail = Some(reports::load_detail_from(&dir, &id));
        self.reports = reports::load_reports();
        self.page = PageId::AiAnalysis;
        ctx.request_repaint();
    }

    /// 验收钩子（env 门控，仅开发/测试路径；产品 UI 不暴露）。
    ///
    /// 支持：
    /// - `RANKPEEK_ACCEPTANCE_ACTION=coach-analyze`：手动生成电子教练报告。
    /// - `RANKPEEK_ACCEPTANCE_ACTION=settings-save-queue:420`：等价设置页保存默认队列。
    /// - `RANKPEEK_ACCEPTANCE_ACTION=open-report:latest`：打开最新报告详情（AI 分析页）。
    fn run_acceptance_action(&mut self, ctx: &egui::Context) {
        if self.acceptance_action_done {
            return;
        }
        let Ok(action) = std::env::var("RANKPEEK_ACCEPTANCE_ACTION") else {
            return;
        };
        let action = action.trim().to_owned();
        if action.is_empty() {
            return;
        }
        self.acceptance_action_done = true;
        logs::log(format!("[acceptance] action={action}"));
        if action == "coach-analyze" {
            self.handle_page_action(ctx, PageAction::GenerateCoachSummary);
        } else if let Some(mode) = action.strip_prefix("settings-save-queue:") {
            let mode: u32 = mode.trim().parse().unwrap_or(0);
            match self.settings_store.save_default_queue_mode(mode) {
                Ok(()) => logs::log(format!("[acceptance] settings-save-queue:{mode} ok")),
                Err(error) => {
                    logs::log(format!(
                        "[acceptance] settings-save-queue:{mode} failed: {error}"
                    ));
                }
            }
        } else if action == "open-report:latest" {
            let id = match &self.reports {
                ReportsLoad::Ready(data) => data.items.first().map(|item| item.id.clone()),
                _ => None,
            };
            match id {
                Some(id) => self.open_report(ctx, id),
                None => logs::log("[acceptance] open-report:latest 无可用报告"),
            }
        } else if action == "reload-reports" {
            self.reports = reports::load_reports();
        } else {
            logs::log(format!("[acceptance] 未知 action={action}"));
        }
    }

    /// 组装电子教练输入（真实旧库行；验收可用 RANKPEEK_COACH_MATCH_FIXTURE 注入 20 场夹具）。
    fn build_coach_input(&self) -> Option<CoachSummaryInput> {
        let mut rows: Vec<CoachMatchInput> = Vec::new();
        if let Ok(path) = std::env::var("RANKPEEK_COACH_MATCH_FIXTURE") {
            if let Ok(text) = std::fs::read_to_string(&path) {
                rows = serde_json::from_str(&text).unwrap_or_default();
            }
        }
        if rows.is_empty() {
            let MatchesLoad::Ready(data) = &self.matches.load else {
                return None;
            };
            for row in &data.matches {
                let Some(queue_id) = row.queue_id else {
                    continue;
                };
                if !rp_business::ai::coach::COACH_SUMMARY_RANKED_QUEUE_IDS.contains(&queue_id) {
                    continue;
                }
                let Some(game_creation) = row.game_creation else {
                    continue;
                };
                let Some(champion) = row.champion_id.filter(|id| *id > 0) else {
                    continue;
                };
                rows.push(CoachMatchInput {
                    game_id: row.match_id.parse().unwrap_or(row.id),
                    queue_id,
                    game_creation_ms: game_creation,
                    win: row.win.unwrap_or(0) == 1,
                    champion_id: champion as u64,
                    champion_name: Some(crate::champions::display_name(champion as u64)),
                    kills: row.kills.unwrap_or(0).max(0) as u32,
                    deaths: row.deaths.unwrap_or(0).max(0) as u32,
                    assists: row.assists.unwrap_or(0).max(0) as u32,
                    game_duration_secs: row.game_duration.unwrap_or(0).max(0) as u64,
                    team_position: row.role.clone().or_else(|| row.lane.clone()),
                    lane: row.lane.clone(),
                    role: row.role.clone(),
                    ..Default::default()
                });
            }
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.game_creation_ms));
        let summoner = self.snapshot.summoner.as_ref();
        Some(CoachSummaryInput {
            account: CoachAccountInput {
                account_key: self.account_key.clone(),
                game_name: summoner.map(|summoner| summoner.game_name.clone()),
                tag_line: summoner.map(|summoner| summoner.tag_line.clone()),
                rank_text: None,
            },
            matches: rows,
            options: Default::default(),
        })
    }

    fn drain_coach(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.coach_rx.take() else {
            return;
        };
        let mut done = false;
        while let Ok(event) = rx.try_recv() {
            match event {
                CoachEvent::Done => self.reports = reports::load_reports(),
                CoachEvent::Failed(message) => self.toast = Some((message, Instant::now())),
            }
            done = true;
            ctx.request_repaint();
        }
        if !done {
            self.coach_rx = Some(rx);
        }
    }

    fn drain_source(&mut self, ctx: &egui::Context) {
        // 页面登记的素材请求交给数据源后台线程；未连接时留在队列里，连上后再发。
        let asset_requests = self.asset_cache.take_requests();
        if self.snapshot.state.is_connected() {
            for path in asset_requests {
                self.source.request_asset(path);
            }
        } else {
            self.asset_cache.requeue(asset_requests);
        }
        if let Some(snapshot) = self.source.drain_latest() {
            let account_changed = account_key(&snapshot) != self.account_key;
            let state_changed = snapshot.state != self.snapshot.state;
            let revision_changed = snapshot.revision != self.snapshot.revision;
            self.snapshot = snapshot;
            if let Some(account) = self.connected_history_account().cloned() {
                if self
                    .matches_account
                    .as_ref()
                    .map(|previous| &previous.puuid)
                    != Some(&account.puuid)
                {
                    self.matches_account = Some(account);
                    self.matches.load = MatchesLoad::Loading;
                    self.match_history.reset_expansion();
                    self.postgame_last_phase = None;
                    self.postgame_opened = None;
                    self.postgame_pending_id = None;
                    self.postgame_retry_at = None;
                    self.postgame_retries = 0;
                    self.load_matches(LoadReason::Local);
                }
            }
            if account_changed {
                crate::timeline_data::account_changed(ctx);
                self.account_key = account_key(&self.snapshot);
                self.fortune.set_account(self.account_key.clone());
                self.avatar = None;
                self.hextech.portrait = None;
                self.avatar_attempt = None;
                self.refresh_pending = None;
            }
            if revision_changed || state_changed {
                let key = format!("{:?}:{}", self.snapshot.state, self.snapshot.revision);
                if key != self.last_log_key {
                    self.last_log_key = key;
                    logs::log(format!(
                        "连接状态={:?} revision={} 账号={}",
                        self.snapshot.state,
                        self.snapshot.revision,
                        titlebar::summoner_name(&self.snapshot).unwrap_or_else(|| "-".to_owned())
                    ));
                }
                if self.refresh_pending.is_some() {
                    self.refresh_pending = None;
                    self.toast = Some(("刷新完成".to_owned(), Instant::now()));
                }
            }
            self.maybe_postgame_auto_open();
            self.maybe_request_avatar();
        }
        let asset_results = self.source.drain_assets();
        // 只有真正拿到字节/目录数据才唤醒重绘；失败结果不触发连续重绘。
        let any_ready = asset_results.iter().any(|result| result.bytes.is_some());
        if any_ready {
            ctx.request_repaint();
        } else if !asset_results.is_empty() {
            // 失败后 5s 再试（catalog/素材冷却期一致），期间不空转。
            ctx.request_repaint_after(Duration::from_secs(5));
        }
        if self.snapshot.state.is_connected() {
            if let Some(query) = self.pending_lookup.take() {
                self.source.lookup_summoner(query);
            }
            let mut catalog_requests: Vec<String> = Vec::new();
            self.catalog
                .request_once(|path| catalog_requests.push(path));
            for path in catalog_requests {
                self.source.request_asset(path);
            }
        }
        for event in self.source.drain_lookups() {
            match event {
                crate::data::LookupEvent::MoreMatches {
                    puuid,
                    offset,
                    result,
                } => {
                    if let Some(crate::data::LookupEvent::Ready(lookup)) = &mut self.lookup_event {
                        if lookup.profile.puuid == puuid && lookup.next_match_offset == Some(offset)
                        {
                            self.summoner.finish_match_page(lookup, result);
                        }
                    }
                }
                event => self.lookup_event = Some(event),
            }
            ctx.request_repaint();
        }
        for result in asset_results {
            if result.path.ends_with(".json") {
                self.catalog.on_result(&result.path, result.bytes);
                continue;
            }
            let avatar_path = self.avatar_attempt.as_ref().map(|(icon_id, _)| {
                format!("/lol-game-data/assets/v1/profile-icons/{icon_id}.jpg")
            });
            // 账号头像请求命中同一个 icon id 时，优先给素材缓存（他人战绩查询结果卡）。
            let is_avatar = avatar_path.as_deref() == Some(result.path.as_str())
                && !self.asset_cache.is_pending(&result.path);
            if !is_avatar {
                self.asset_cache.on_result(&result.path, result.bytes);
                continue;
            }
            let Some((icon_id, _)) = self.avatar_attempt else {
                continue;
            };
            if !result.path.ends_with(&format!("/{icon_id}.jpg")) {
                continue;
            }
            let Some(bytes) = result.bytes else {
                logs::log(format!("头像读取失败 profile_icon_id={icon_id}"));
                continue;
            };
            let Some(image) = crate::assets::decode_avatar(&bytes) else {
                logs::log(format!("头像解码失败 profile_icon_id={icon_id}"));
                continue;
            };
            self.hextech.portrait = Some((icon_id, image.clone()));
            let texture = ctx.load_texture(
                format!("rp-avatar-{icon_id}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            self.avatar = Some((icon_id, texture));
        }
    }

    fn maybe_request_avatar(&mut self) {
        let Some(summoner) = self.snapshot.summoner.as_ref() else {
            return;
        };
        let icon_id = summoner.profile_icon_id;
        if icon_id == 0 || self.avatar.as_ref().map(|(id, _)| *id) == Some(icon_id) {
            return;
        }
        if self
            .avatar_attempt
            .map(|(id, at)| id == icon_id && at.elapsed() < Duration::from_secs(5))
            .unwrap_or(false)
        {
            return;
        }
        self.avatar_attempt = Some((icon_id, Instant::now()));
        self.source.request_asset(format!(
            "/lol-game-data/assets/v1/profile-icons/{icon_id}.jpg"
        ));
    }

    fn connected_history_account(&self) -> Option<&SummonerInfo> {
        if self.source_kind == SourceKind::Lcu && self.snapshot.state.is_connected() {
            return self
                .snapshot
                .summoner
                .as_ref()
                .filter(|account| !account.puuid.is_empty());
        }
        None
    }

    fn load_matches(&mut self, reason: LoadReason) {
        self.matches_ticket = self.matches_ticket.wrapping_add(1);
        self.matches.refreshing = reason != LoadReason::Local;
        self.match_detail.release_legacy();
        let request = HistoryRequest::Load {
            ticket: self.matches_ticket,
            summoner: self.matches_account.clone(),
            reason,
        };
        if self.matches_tx.send(request).is_err() {
            self.matches.refreshing = false;
            self.toast = Some(("战绩后台任务已退出".to_owned(), Instant::now()));
        }
    }

    fn drain_matches(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.matches_rx.try_recv() {
            match event {
                HistoryEvent::Loaded {
                    ticket,
                    data,
                    reason,
                    refresh,
                } if ticket == self.matches_ticket => {
                    // Only the account-specific local read can bootstrap a new
                    // profile. A failed or empty sync never reschedules itself.
                    if reason == LoadReason::Local
                        && self
                            .connected_history_account()
                            .is_some_and(|a| match_history_data::needs_first_sync(&data, &a.puuid))
                    {
                        self.load_matches(LoadReason::FirstSync);
                        continue;
                    }
                    if reason == LoadReason::FirstSync && matches!(refresh, Some(Err(_))) {
                        self.toast = Some((
                            "首次同步战绩失败，请在我的战绩中刷新重试".to_owned(),
                            Instant::now(),
                        ));
                    }
                    let mut opened = false;
                    if let Some(Ok(synced)) = &refresh {
                        opened = self.open_finished_match(&data, synced.finished_match.as_ref());
                    }
                    if reason == LoadReason::Postgame {
                        self.after_postgame_refresh(refresh.as_ref(), opened);
                    }
                    let loaded = matches!(&data, MatchesLoad::Ready(_));
                    // Keep the last successful list on a read error. An account switch
                    // already replaced that list with Loading before issuing its request.
                    if loaded || !matches!(&self.matches.load, MatchesLoad::Ready(_)) {
                        self.matches.load = data;
                    }
                    let legacy_path = match &self.matches.load {
                        MatchesLoad::Ready(data) if data.copy_path.is_file() => {
                            Some(data.copy_path.as_path())
                        }
                        _ => None,
                    };
                    self.match_detail.set_db(legacy_path);
                    if matches!(reason, LoadReason::Manual | LoadReason::ManualLocal) {
                        let message = match refresh {
                            Some(Ok(synced)) => format!("已同步 {} 场近期对局", synced.count),
                            Some(Err(error)) => format!("战绩同步失败：{error}"),
                            None if loaded => "已读取本地战绩".to_owned(),
                            None => "本地战绩读取失败".to_owned(),
                        };
                        self.toast = Some((message, Instant::now()));
                    }
                    self.matches.refreshing = false;
                    if reason == LoadReason::Postgame {
                        if let Some(delay) = self
                            .postgame_retry_at
                            .map(|at| at.saturating_duration_since(Instant::now()))
                        {
                            ctx.request_repaint_after(delay);
                        }
                    }
                }
                HistoryEvent::Loaded { .. } => {}
                HistoryEvent::Detail { key, result } => {
                    let detail = match result {
                        Ok(detail) => Some(*detail),
                        Err(error) => {
                            logs::log(format!("完整对局读取失败：{error}"));
                            None
                        }
                    };
                    self.match_detail.finish_request(key, detail);
                }
            }
        }
    }

    fn drain_storage(&mut self) {
        while let Ok(event) = self.storage_rx.try_recv() {
            match &event {
                StorageEvent::Imported(summary) => {
                    logs::log(format!(
                        "旧数据迁移完成 rows={} report={}",
                        summary.rows.len(),
                        summary.report_path.display()
                    ));
                }
                StorageEvent::Failed(message) => logs::log(format!("旧数据迁移失败: {message}")),
                StorageEvent::Skipped(reason) => logs::log(format!("旧数据迁移跳过: {reason}")),
                StorageEvent::RolledBack(message) | StorageEvent::RollbackFailed(message) => {
                    logs::log(format!("旧数据回滚: {message}"));
                }
            }
            self.storage_state = match event {
                StorageEvent::Skipped(reason) => StorageState::Skipped(reason),
                StorageEvent::Imported(summary) => StorageState::Done(summary),
                StorageEvent::Failed(message) => StorageState::Failed(message),
                StorageEvent::RolledBack(message) => StorageState::RolledBack(message),
                StorageEvent::RollbackFailed(message) => StorageState::Failed(message),
            };
        }
    }

    // -----------------------------------------------------------------------
    // 设置/窗口
    // -----------------------------------------------------------------------

    fn persist_settings(&mut self) {
        let mut settings = UiSettings::from_shell(self.theme, self.source_kind, self.sidebar_width);
        settings.heartbeat_secs = Some(self.heartbeat_secs);
        settings.demo = self.demo.code().to_owned();
        settings.demo_auto = self.demo_auto;
        settings.window = self.window_bounds;
        if let Err(error) = self.settings_store.save(&settings) {
            self.toast = Some((format!("设置保存失败: {error}"), Instant::now()));
        }
    }

    fn sync_window_bounds(&mut self, ctx: &egui::Context) {
        let viewport = ctx.input(|input| input.viewport().clone());
        let Some(rect) = viewport.inner_rect else {
            return;
        };
        let bounds = WindowBounds {
            x: rect.min.x,
            y: rect.min.y,
            width: rect.width(),
            height: rect.height(),
        };
        if !bounds.valid() || self.window_bounds == Some(bounds) {
            return;
        }
        let elapsed = self.last_window_persist.elapsed();
        if elapsed >= Duration::from_secs(2) {
            self.window_bounds = Some(bounds);
            self.last_window_persist = Instant::now();
            self.persist_settings();
        } else {
            self.window_bounds = Some(bounds);
            ctx.request_repaint_after(Duration::from_secs(2) - elapsed + Duration::from_millis(50));
        }
    }

    /// frameless 窗口边缘缩放（左/右/下边与底部两角；顶边保留给标题栏拖动）。
    fn maybe_begin_resize(&self, ctx: &egui::Context) {
        let screen = ctx.content_rect();
        let edge = 4.0;
        if let Some(pos) = ctx.input(|input| input.pointer.hover_pos()) {
            let left = pos.x <= screen.left() + edge;
            let right = pos.x >= screen.right() - edge;
            let bottom = pos.y >= screen.bottom() - edge;
            let dir = if left && bottom {
                Some(egui::viewport::ResizeDirection::SouthWest)
            } else if right && bottom {
                Some(egui::viewport::ResizeDirection::SouthEast)
            } else if left {
                Some(egui::viewport::ResizeDirection::West)
            } else if right {
                Some(egui::viewport::ResizeDirection::East)
            } else if bottom {
                Some(egui::viewport::ResizeDirection::South)
            } else {
                None
            };
            if let Some(dir) = dir {
                let cursor = match dir {
                    egui::viewport::ResizeDirection::SouthWest => egui::CursorIcon::ResizeSouthWest,
                    egui::viewport::ResizeDirection::SouthEast => egui::CursorIcon::ResizeSouthEast,
                    egui::viewport::ResizeDirection::West
                    | egui::viewport::ResizeDirection::East => egui::CursorIcon::ResizeHorizontal,
                    _ => egui::CursorIcon::ResizeVertical,
                };
                ctx.set_cursor_icon(cursor);
            }
        }
        let Some(origin) = ctx.input(|input| input.pointer.press_origin()) else {
            return;
        };
        let left = origin.x <= screen.left() + edge;
        let right = origin.x >= screen.right() - edge;
        let bottom = origin.y >= screen.bottom() - edge;
        let dir = if left && bottom {
            Some(egui::viewport::ResizeDirection::SouthWest)
        } else if right && bottom {
            Some(egui::viewport::ResizeDirection::SouthEast)
        } else if left {
            Some(egui::viewport::ResizeDirection::West)
        } else if right {
            Some(egui::viewport::ResizeDirection::East)
        } else if bottom {
            Some(egui::viewport::ResizeDirection::South)
        } else {
            None
        };
        if let Some(dir) = dir {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }

    // -----------------------------------------------------------------------
    // 壳
    // -----------------------------------------------------------------------

    fn titlebar_panel(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let ctx = ui.ctx().clone();
        let maximized = ctx.input(|input| input.viewport().maximized.unwrap_or(false));
        let mut actions = Vec::new();
        let assets = &self.assets;
        let snapshot = &self.snapshot;
        let unread = self.announcements.unread().min(99) as u32;
        egui::Panel::top("rp-titlebar")
            .exact_size(38.0)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                titlebar::show(ui, p, assets, snapshot, unread, maximized, &mut actions);
            });
        for action in actions {
            match action {
                TitlebarAction::Minimize => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                TitlebarAction::ToggleMaximize => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
                }
                TitlebarAction::Close => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                TitlebarAction::ShowAnnouncements => {
                    self.announcements.open_panel();
                    ctx.request_repaint();
                }
            }
        }
    }

    fn sidebar_panel(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut actions = Vec::new();
        let assets = &self.assets;
        let snapshot = &self.snapshot;
        let width = self.sidebar_width;
        let page = self.page;
        egui::Panel::left("rp-sidebar")
            .exact_size(width)
            .frame(Frame::new().fill(p.panel).inner_margin(Margin::ZERO))
            .show(ui, |ui| {
                sidebar::show(ui, p, assets, page, width, snapshot, &mut actions);
            });
        for action in actions {
            match action {
                SidebarAction::SetPage(next) => {
                    if next != self.page {
                        self.page = next;
                        logs::log(format!("切换页面 {}", next.title()));
                        if next == PageId::AiAnalysis {
                            self.reports = reports::load_reports();
                        }
                    }
                }
                SidebarAction::SetWidth(width) => {
                    self.sidebar_width = width.clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH);
                }
                SidebarAction::PersistWidth => {
                    self.sidebar_width = self
                        .sidebar_width
                        .clamp(sidebar::MIN_WIDTH, sidebar::MAX_WIDTH);
                    self.persist_settings();
                }
            }
        }
    }

    fn central_panel(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let mut page_actions = Vec::new();
        egui::CentralPanel::default()
            // 旧版主区内容画到窗口底（y=800）；底部不留 24px 内边距，否则首页图表底部被裁。
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: 24,
                right: 24,
                top: 24,
                bottom: 0,
            }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .scroll_bar_visibility(if self.page == PageId::Home {
                        egui::scroll_area::ScrollBarVisibility::AlwaysHidden
                    } else {
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded
                    })
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // 旧版主区内容宽 1087：padding 24 + 右侧滚动条预留 ~8-10px。
                        let content_width = (ui.available_width() - 8.0).max(200.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(content_width, 0.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                let fortune_label = self.fortune.today_label();
                                let refresh_pending = self.refresh_pending.is_some();
                                let avatar = self.avatar.as_ref().map(|(_, texture)| texture);
                                let mut page_ctx = PageCtx {
                                    ui,
                                    p,
                                    assets: &self.assets,
                                    snapshot: &self.snapshot,
                                    matches: &self.matches,
                                    reports: &self.reports,
                                    home: &mut self.home,
                                    gaming: &mut self.gaming,
                                    match_history: &mut self.match_history,
                                    assets_cache: &mut self.asset_cache,
                                    catalog: &self.catalog,
                                    match_detail: &mut self.match_detail,
                                    summoner: &mut self.summoner,
                                    ai_analysis: &mut self.ai_analysis,
                                    summoner_lookup: self.lookup_event.as_ref(),
                                    reports_ui: &mut self.reports_ui,
                                    hextech: &mut self.hextech,
                                    settings: &mut self.settings_ui,
                                    theme: self.theme,
                                    fortune_label,
                                    refresh_pending,
                                    avatar,
                                };
                                page_actions = pages::render(self.page, &mut page_ctx);
                                if std::env::var("RANKPEEK_PAGE_SCROLL")
                                    .map(|value| value == "bottom" || value == "1")
                                    .unwrap_or(false)
                                {
                                    ui.scroll_to_rect(ui.min_rect(), Some(egui::Align::BOTTOM));
                                    ui.ctx().request_repaint();
                                }
                            },
                        );
                    });
            });
        let ctx = ui.ctx().clone();
        for action in page_actions {
            self.handle_page_action(&ctx, action);
        }
    }

    fn handle_page_action(&mut self, ctx: &egui::Context, action: PageAction) {
        match action {
            PageAction::RefreshConnection => {
                self.refresh_pending = Some((self.snapshot.revision, Instant::now()));
                self.source.request_refresh();
                ctx.request_repaint();
            }
            PageAction::ShowToast(message) => {
                self.toast = Some((message, Instant::now()));
            }
            PageAction::DrawFortune => {
                let label = self.fortune.draw_today(self.home.bridge_pool());
                logs::log(format!("抽签 {} => {}", self.account_key, label));
                ctx.request_repaint();
            }
            PageAction::SetTheme(choice) => {
                self.theme = choice;
                theme::apply(ctx, choice);
                crate::logs::log(format!("主题切换 => {:?}", choice));
                self.persist_settings();
                ctx.request_repaint();
            }
            PageAction::SeaAnalysis => {
                self.hextech.sea.active = true;
                self.hextech.close_overlay_settings();
                self.page = PageId::Hextech;
                ctx.request_repaint();
            }
            PageAction::LookupSummoner(query) => {
                self.lookup_event = None;
                // 旧版行为：点名字即跳「战绩查询」并带入查询词。
                self.page = PageId::Summoner;
                self.summoner.begin_lookup(&query);
                if self.snapshot.state.is_connected() {
                    self.source.lookup_summoner(query);
                } else {
                    self.pending_lookup = Some(query);
                }
                ctx.request_repaint();
            }
            PageAction::LoadMoreSummonerMatches { puuid, offset } => {
                self.source
                    .send(crate::data::SourceCommand::LoadMoreSummonerMatches { puuid, offset });
            }
            PageAction::OpenOpggWindow => {
                self.opgg_window.open();
                ctx.request_repaint();
            }
            PageAction::OpenHistory(target) => {
                self.match_history.open_from_home(target);
                self.page = PageId::MatchHistory;
                ctx.request_repaint();
            }
            PageAction::GenerateCoachSummary => {
                let provider =
                    AiProviderStore::default_in(&crate::settings_store::ai_paths().user_aux_dir());
                if provider.resolve_runnable().is_err() {
                    self.toast = Some((
                        "请先在设置里配置 AI 服务商和 API Key。".to_owned(),
                        Instant::now(),
                    ));
                } else if let Some(input) = self.build_coach_input() {
                    let settings = provider.get_settings();
                    logs::log(format!(
                        "[coach] start provider={} model={} base_url={} input_matches={}",
                        settings.provider_id,
                        settings.model,
                        settings.base_url,
                        input.matches.len()
                    ));
                    let (tx, rx) = std::sync::mpsc::channel::<CoachEvent>();
                    self.coach_rx = Some(rx);
                    let coach_ctx = ctx.clone();
                    std::thread::spawn(move || {
                        let result = build_coach_summary_request(&input)
                            .map_err(|err| {
                                logs::log(format!("[coach] build failed: {err}"));
                                err.to_string()
                            })
                            .and_then(|built| {
                                logs::log(format!(
                                    "[coach] request input_hash={} match_count={} user_prompt_bytes={}",
                                    built.request.input_hash,
                                    built.match_count,
                                    built.request.user_prompt.len()
                                ));
                                let outcome = AiAnalysisService::new(
                                    UreqTransport::new(),
                                    AiServiceConfig {
                                        report_store: rp_business::reports::ReportStore::new(reports::reports_dir()),
                                        ..AiServiceConfig::from_paths(&crate::settings_store::ai_paths())
                                    },
                                )
                                .generate_coach_summary(&built.request)
                                .map_err(|err| {
                                    logs::log(format!("[coach] generate failed: {err}"));
                                    err.to_string()
                                })?;
                                // 任务5：只有报告实际落盘成功才显示完成态；写盘失败按 Failed 提示。
                                logs::log(format!(
                                    "[coach] generate ok report_id={} saved={} path={:?}",
                                    outcome.report.id,
                                    outcome.saved(),
                                    outcome.report_path
                                ));
                                if outcome.saved() {
                                    Ok(outcome.report)
                                } else {
                                    Err(outcome
                                        .save_failure_message()
                                        .unwrap_or("报告保存失败，请检查数据目录权限")
                                        .to_owned())
                                }
                            });
                        let event = match result {
                            Ok(_) => CoachEvent::Done,
                            Err(message) => CoachEvent::Failed(message),
                        };
                        let _ = tx.send(event);
                        coach_ctx.request_repaint();
                    });
                } else {
                    self.toast = Some((
                        "战绩数据未就绪（需要至少 20 场排位）".to_owned(),
                        Instant::now(),
                    ));
                }
                ctx.request_repaint();
            }
            PageAction::ReloadMatches => {
                if !self.matches.refreshing {
                    let reason = if self.connected_history_account().is_some() {
                        LoadReason::Manual
                    } else {
                        LoadReason::ManualLocal
                    };
                    self.load_matches(reason);
                }
                ctx.request_repaint();
            }
            PageAction::FetchMatchDetail(key, region) => {
                if let Some(connected_puuid) = self
                    .connected_history_account()
                    .map(|account| account.puuid.clone())
                {
                    if self.match_detail.begin_request(&key)
                        && self
                            .matches_tx
                            .send(HistoryRequest::Detail {
                                key: key.clone(),
                                region,
                                connected_puuid,
                            })
                            .is_err()
                    {
                        self.match_detail.finish_request(key, None);
                    }
                    ctx.request_repaint();
                    ctx.request_repaint();
                }
            }
            PageAction::RefreshReports => {
                self.reports = reports::load_reports();
                ctx.request_repaint();
            }
            PageAction::OpenReport(id) => {
                self.open_report(ctx, id);
            }
        }
    }

    #[allow(deprecated)]
    fn toast_overlay(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some((message, at)) = self.toast.as_ref() else {
            return;
        };
        if at.elapsed() > Duration::from_secs(4) {
            self.toast = None;
            return;
        }
        let message = message.clone();
        egui::Area::new(egui::Id::new("rp-toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -36.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.label(RichText::new(message).font(theme::font(12.0)).color(p.text));
                    });
            });
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    /// 验收钩子：无真局时用 env/文件驱动 phase，验证主程序→supervisor→子进程真实链路。
    fn apply_overlay_phase_hook(&mut self) {
        let value = std::env::var("RANKPEEK_OVERLAY_PHASE_FILE")
            .ok()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .or_else(|| std::env::var("RANKPEEK_OVERLAY_PHASE").ok());
        let Some(value) = value else { return };
        let value = value.trim();
        let phase = if value.is_empty() {
            GameflowPhase::None
        } else {
            GameflowPhase::from_lcu(value)
        };
        if self.snapshot.phase != phase {
            crate::logs::log(format!("[acceptance] overlay phase -> {}", phase.as_lcu()));
            self.snapshot.phase = phase;
        }
    }

    /// 进入 WaitingForStats / EndOfGame 时切到「我的战绩」并同步；
    /// 若刚结束的一局尚未进入最新战绩（延迟结算），3s 后重试（最多 5 次）直到可自动展开。
    fn maybe_postgame_auto_open(&mut self) {
        if self.connected_history_account().is_none() {
            self.postgame_last_phase = None;
            self.clear_postgame_pending();
            return;
        }
        let phase = self.snapshot.phase.clone();
        if self.postgame_last_phase.as_ref() != Some(&phase) {
            self.postgame_last_phase = Some(phase.clone());
            if matches!(
                phase,
                GameflowPhase::EndOfGame | GameflowPhase::WaitingForStats
            ) {
                self.page = PageId::MatchHistory;
                self.postgame_retry_at = None;
                self.postgame_retries = 0;
                self.load_matches(LoadReason::Postgame);
            } else {
                // 离开结算阶段（回大厅/选人/空闲/重连等）：丢弃待办与重试，防止延迟触发旧结算展开。
                self.clear_postgame_pending();
            }
        }
        self.tick_postgame_retry();
    }

    fn clear_postgame_pending(&mut self) {
        self.postgame_pending_id = None;
        self.postgame_retry_at = None;
        self.postgame_retries = 0;
    }

    fn in_postgame_phase(&self) -> bool {
        matches!(
            self.snapshot.phase,
            GameflowPhase::EndOfGame | GameflowPhase::WaitingForStats
        )
    }

    fn tick_postgame_retry(&mut self) {
        if !self.in_postgame_phase() || self.page != PageId::MatchHistory {
            self.clear_postgame_pending();
            return;
        }
        let Some(due) = self.postgame_retry_at else {
            return;
        };
        if Instant::now() < due {
            return;
        }
        if self.postgame_retries >= POSTGAME_MAX_RETRIES {
            self.clear_postgame_pending();
            return;
        }
        self.postgame_retry_at = None;
        self.load_matches(LoadReason::Postgame);
    }

    /// 尝试自动展开刚结束的一局；返回 true 表示该局已处理（新请求或之前已请求过）。
    fn open_finished_match(&mut self, data: &MatchesLoad, match_key: Option<&DetailKey>) -> bool {
        let (MatchesLoad::Ready(history), Some(key)) = (data, match_key) else {
            return false;
        };
        let connected = self
            .connected_history_account()
            .map(|account| account.puuid.as_str());
        let latest = history.matches.first().map(DetailKey::from);
        if !(self.in_postgame_phase()
            && self.page == PageId::MatchHistory
            && connected == Some(key.puuid.as_str())
            && latest.as_ref() == Some(key))
        {
            return false;
        }
        if self.postgame_opened.as_ref() == Some(key) {
            // WaitingForStats -> EndOfGame 二次通知：同一局已请求过，视为已处理，避免重复重试。
            return true;
        }
        self.match_history.request_auto_open_latest(&key.match_id);
        self.postgame_opened = Some(key.clone());
        true
    }

    /// 处理 Postgame 同步结果：已展开则清待办；否则保留 pending gameId 并安排下一次重试。
    fn after_postgame_refresh(
        &mut self,
        refresh: Option<&Result<crate::match_history_data::SyncedHistory, String>>,
        opened: bool,
    ) {
        if !self.in_postgame_phase() || self.page != PageId::MatchHistory {
            self.clear_postgame_pending();
            return;
        }
        if opened {
            self.clear_postgame_pending();
            return;
        }
        let Some(result) = refresh else {
            return;
        };
        match result {
            Ok(synced) => {
                self.postgame_pending_id = synced.postgame_id.or(self.postgame_pending_id);
                crate::logs::log(format!(
                    "[postgame] 刚结束对局尚未进入最新战绩 gameId={:?}，{}ms 后重试（{}/{}）",
                    self.postgame_pending_id,
                    POSTGAME_RETRY_DELAY.as_millis(),
                    self.postgame_retries + 1,
                    POSTGAME_MAX_RETRIES
                ));
            }
            Err(error) => {
                crate::logs::log(format!(
                    "[postgame] 战绩同步失败：{error}，{}ms 后重试（{}/{}）",
                    POSTGAME_RETRY_DELAY.as_millis(),
                    self.postgame_retries + 1,
                    POSTGAME_MAX_RETRIES
                ));
            }
        }
        if self.postgame_retries < POSTGAME_MAX_RETRIES {
            self.postgame_retries += 1;
            self.postgame_retry_at = Some(Instant::now() + POSTGAME_RETRY_DELAY);
        } else {
            self.clear_postgame_pending();
        }
    }

    /// 排干 supervisor 事件（ready/state/child log/exit），避免管道阻塞；
    /// 子进程退出时清句柄，下一次阶段同步按需重启（限次）。
    fn poll_overlay_events(&mut self, ctx: &egui::Context) {
        let Some(supervisor) = self.overlay_wiring.supervisor.as_mut() else {
            return;
        };
        for _ in 0..32 {
            match supervisor.recv(std::time::Duration::from_millis(0)) {
                Some(rp_overlay::SupervisorEvent::RequestLookup { slot }) => {
                    if let Some(query) = self.gaming.scout.lookup(&self.snapshot, slot) {
                        crate::tray::show_main_window();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        self.handle_page_action(ctx, PageAction::LookupSummoner(query));
                    }
                    return;
                }
                Some(rp_overlay::SupervisorEvent::RequestAdmin) => {
                    let denied = if self.snapshot.phase == GameflowPhase::ChampSelect
                        && self.snapshot.is_haidou()
                        && !crate::elevation::is_elevated()
                    {
                        let outcome = crate::elevation::relaunch_elevated();
                        if outcome.ok {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            return;
                        }
                        let denied = outcome.code == Some(5);
                        let message = if denied {
                            "未获得管理员权限"
                        } else {
                            "管理员重启失败"
                        };
                        self.toast = Some((message.to_owned(), Instant::now()));
                        denied
                    } else {
                        false
                    };
                    if let Err(error) =
                        supervisor.send(&ParentCommand::AdminRestartFailed { denied })
                    {
                        crate::logs::log(format!("[overlay] 提权结果回传失败：{error}"));
                        self.overlay_wiring.shutdown();
                    }
                    return;
                }
                Some(rp_overlay::SupervisorEvent::ChildExit { code }) => {
                    crate::logs::log(format!("[overlay] 子进程退出 code={code:?}"));
                    self.overlay_wiring.supervisor = None;
                    self.overlay_wiring.last_sent = None;
                    return;
                }
                Some(rp_overlay::SupervisorEvent::Eof) => {
                    crate::logs::log("[overlay] 子进程 stdout EOF");
                    self.overlay_wiring.supervisor = None;
                    self.overlay_wiring.last_sent = None;
                    return;
                }
                Some(rp_overlay::SupervisorEvent::ChildError { message }) => {
                    crate::logs::log(format!("[overlay] 子进程错误：{message}"));
                }
                Some(rp_overlay::SupervisorEvent::DecodeError { line, message }) => {
                    crate::logs::log(format!("[overlay] IPC 解析失败：{message} line={line}"));
                }
                Some(rp_overlay::SupervisorEvent::Timeout { operation }) => {
                    crate::logs::log(format!("[overlay] IPC 超时：{operation}"));
                }
                Some(_) => {}
                None => return,
            }
        }
    }

    /// 同步选人、局内识别和退出。贴片异常退出时由 IPC 唤醒主窗口逻辑。
    fn sync_hextech_overlay(&mut self, ctx: &egui::Context) {
        self.poll_overlay_events(ctx);
        self.hextech.sea.reset_account(&self.snapshot);
        self.gaming.scout.sync(
            ctx,
            &self.snapshot,
            self.hextech.overlay_settings.champ_select_auto_open,
        );
        self.overlay_wiring.sync(
            ctx,
            &self.snapshot,
            &self.hextech.overlay_settings,
            &self.gaming.scout.team,
        );
    }

    fn tick_demo_auto(&mut self, ctx: &egui::Context) {
        if !self.demo_auto {
            return;
        }
        if self.last_demo_switch.elapsed() >= Duration::from_secs(3) {
            self.demo = self.demo.next();
            self.last_demo_switch = Instant::now();
            self.source.send(SourceCommand::SetDemo(self.demo));
        }
        ctx.request_repaint_after(Duration::from_millis(300));
    }
}

/// 旧 CoachSummaryReportContent 排版：正文 22、## 28/800、### 22/800、列表项 22 + 底部分隔。
fn render_report_content(ui: &mut egui::Ui, p: &Palette, lines: &[&str]) {
    for line in lines {
        let text = line.trim_end();
        if let Some(rest) = text.strip_prefix("## ") {
            ui.add_space(18.0);
            ui.label(RichText::new(rest).font(theme::bold(28.0)).color(p.text));
            ui.add_space(8.0);
        } else if let Some(rest) = text.strip_prefix("### ") {
            ui.add_space(12.0);
            ui.label(RichText::new(rest).font(theme::bold(22.0)).color(p.text));
            ui.add_space(4.0);
        } else if let Some(rest) = text.strip_prefix("- ") {
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("•").font(theme::bold(22.0)).color(p.accent));
                ui.label(RichText::new(rest).font(theme::serif(22.0)).color(p.text));
            });
            ui.add_space(10.0);
            ui.separator();
        } else if text.trim().is_empty() {
            ui.add_space(10.0);
        } else {
            ui.add_space(2.0);
            ui.label(
                RichText::new(text)
                    .font(theme::serif(22.0))
                    .color(p.text_secondary),
            );
        }
    }
}

impl eframe::App for RankPeekApp {
    // eframe skips ui() while minimized. Keep the match lifecycle independent
    // of painting so a hidden RP still sees champion select and game end.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_tray_actions(ctx);
        let mut settings_actions = Vec::new();
        self.settings_ui.poll(ctx, &mut settings_actions);
        for action in settings_actions {
            self.handle_page_action(ctx, action);
        }
        self.drain_source(ctx);
        self.apply_overlay_phase_hook();
        self.maybe_postgame_auto_open();
        if let Some(at) = self.postgame_retry_at {
            ctx.request_repaint_after(at.saturating_duration_since(Instant::now()));
        }
        let protect = self.source_kind == SourceKind::Lcu
            && self.snapshot.state.is_connected()
            && self.snapshot.phase == GameflowPhase::InProgress
            && self.hextech.overlay_settings.cursor_guard;
        if !protect {
            self.game_cursor = None;
        } else if self.game_cursor.is_none() {
            self.game_cursor = rp_overlay::GameCursorGuard::start().ok();
        }
        self.sync_hextech_overlay(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_coach(&ctx);
        self.run_acceptance_action(&ctx);
        if !self.window_chrome_applied && crate::window_chrome::remove_dwm_border() {
            self.window_chrome_applied = true;
            logs::log("[window] 已关闭 DWM frameless 边框（旧版无此边框）");
        }
        self.drain_matches(&ctx);
        self.drain_storage();
        self.sync_window_bounds(&ctx);
        self.maybe_begin_resize(&ctx);
        self.tick_demo_auto(&ctx);

        let p = theme::palette_for(self.theme);
        self.titlebar_panel(ui, &p);
        self.sidebar_panel(ui, &p);
        self.central_panel(ui, &p);
        crate::opgg_window::show(
            &ctx,
            &mut self.opgg_window,
            &p,
            &self.snapshot,
            &self.assets,
            &mut self.asset_cache,
        );
        self.toast_overlay(&ctx, &p);
        self.announcements.sync();
        self.announcements.show(&ctx, &p, &self.assets);
        self.report_detail_overlay(&ctx, &p);

        // 空闲重绘：只在窗口聚焦且可见时开低频心跳（当前首页没有相对时间，保留为后续页面）。
        let viewport = ctx.input(|input| input.viewport().clone());
        let active = viewport.focused.unwrap_or(true) && viewport.visible().unwrap_or(true);
        if active && self.heartbeat_secs > 0 {
            ctx.request_repaint_after(Duration::from_secs(self.heartbeat_secs));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.game_cursor = None;
        self.overlay_wiring.shutdown();
        crate::tray::shutdown();
    }
}

/// 开发夹具必须显式指定。
fn build_announcement_center() -> AnnouncementCenter<UreqTransport> {
    let root = crate::settings_store::ui_data_root();
    let aux = root.join("announcements");
    let _ = std::fs::create_dir_all(&aux);
    let mut config = AnnouncementConfig::from_env();
    config.query.version = crate::pages::settings::PRODUCT_VERSION.into();
    config.query.channel = crate::cloud::CHANNEL.into();
    if !config.is_online()
        && std::env::var_os("RANKPEEK_OFFLINE").is_none()
        && config.fixture_path.is_none()
        && std::env::var_os("RANKPEEK_ANNOUNCEMENT_TEST_CASE").is_none()
    {
        config = config.with_base_url(crate::cloud::API);
    }
    let state_store = AnnouncementStateStore::new(aux.join("state.json"));
    let center = AnnouncementCenter::new(
        UreqTransport::new(),
        config,
        state_store,
        Arc::new(SystemClock),
    );
    // 验收用：RANKPEEK_ANNOUNCEMENT_READ=v1.6.0,v1.6.1 预置已读（用于未读=1 的截图对齐）。
    if let Ok(value) = std::env::var("RANKPEEK_ANNOUNCEMENT_READ") {
        for id in value.split(',').map(str::trim).filter(|id| !id.is_empty()) {
            let _ = center.mark_read(id);
        }
    }
    center
}

// ---------------------------------------------------------------------------
// 启动环境变量（只用于验收/调试；产品界面不暴露）
// ---------------------------------------------------------------------------

fn env_value(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .filter(|value| !value.is_empty())
}

fn env_page() -> Option<PageId> {
    env_value("RANKPEEK_PAGE").and_then(|value| PageId::from_code(&value))
}

fn env_theme() -> Option<ThemeChoice> {
    env_value("RANKPEEK_THEME").and_then(|value| ThemeChoice::parse(&value))
}

fn env_source() -> Option<SourceKind> {
    env_value("RANKPEEK_SOURCE").and_then(|value| SourceKind::parse(&value))
}

fn env_demo() -> Option<DemoScenario> {
    env_value("RANKPEEK_DEMO").and_then(|value| DemoScenario::parse(&value))
}

fn account_key(snapshot: &ClientSnapshot) -> String {
    snapshot
        .summoner
        .as_ref()
        .map(|summoner| summoner.puuid.clone())
        .filter(|puuid| !puuid.is_empty())
        .unwrap_or_else(|| "local".to_owned())
}

/// 旧版没有主题切换入口（默认深色）；保留内部环境变量供验收。
#[allow(dead_code)]
fn _theme_is_internal(choice: ThemeChoice) -> Color32 {
    theme::palette_for(choice).bg
}

// ---------------------------------------------------------------------------
// 海斗悬浮窗 supervisor（独立子进程 --overlay-ipc-stdio；方案见
// docs/plans/hextech-overlay-wiring.md、hextech-overlay-ipc-step1/2.md）
// ---------------------------------------------------------------------------

use rp_overlay::ipc::WireState;
use rp_overlay::{ChildSpec, OverlayInput, ParentCommand, Supervisor, SupervisorConfig};

use crate::pages::hextech::HextechOverlaySettings;

use rp_overlay::input::HaidouInput;
#[derive(Default)]
struct OverlayWiring {
    supervisor: Option<Supervisor>,
    last_sent: Option<WireState>,
    last_input: Option<HaidouInput>,
    champion: u16,
    restarts: u32,
}
fn local_pick(s: &ClientSnapshot) -> u16 {
    s.champ_select
        .as_ref()
        .and_then(|m| {
            m.my_team
                .iter()
                .find(|p| p.cell_id == m.local_player_cell_id)
        })
        .map(|p| {
            if p.champion_id > 0 {
                p.champion_id
            } else {
                p.champion_pick_intent
            }
        })
        .and_then(|id| u16::try_from(id).ok())
        .unwrap_or_default()
}
impl OverlayWiring {
    fn new() -> Self {
        Self::default()
    }
    fn desired(
        &mut self,
        s: &ClientSnapshot,
        settings: &HextechOverlaySettings,
    ) -> Option<WireState> {
        if !s.is_haidou() {
            self.champion = 0;
            return None;
        }
        match s.phase {
            GameflowPhase::ChampSelect => {
                let pick = local_pick(s);
                if s.champ_select.is_some() {
                    self.champion = pick;
                }
                settings
                    .champ_select_auto_open
                    .then_some(WireState::ChampSelect)
            }
            GameflowPhase::GameStart | GameflowPhase::InProgress | GameflowPhase::Reconnect => {
                if let Some(hero) = s.live_champion_id {
                    self.champion = hero;
                }
                settings.auto_open.then_some(WireState::InGameThree)
            }
            _ => {
                self.champion = 0;
                None
            }
        }
    }
    fn sync(
        &mut self,
        ctx: &egui::Context,
        s: &ClientSnapshot,
        settings: &HextechOverlaySettings,
        analysis: &rp_overlay::input::BpTeam,
    ) {
        let Some(state) = self.desired(s, settings) else {
            if self.supervisor.is_some() {
                self.shutdown();
            }
            self.restarts = 0;
            return;
        };
        if self
            .supervisor
            .as_mut()
            .is_some_and(|c| !matches!(c.alive(), Ok(true)))
        {
            self.supervisor = None;
        }
        if self.supervisor.is_none() {
            if self.restarts >= 3 {
                return;
            }
            self.restarts += 1;
            self.spawn(ctx.clone());
        }
        let Some(child) = self.supervisor.as_mut() else {
            return;
        };
        let bp = state == WireState::ChampSelect;
        let lobby = s.champ_select.as_ref().filter(|_| bp);
        let spec = HaidouInput {
            bench: lobby.map(|m| m.bench.clone()).unwrap_or_default(),
            analysis: if bp {
                analysis.clone()
            } else {
                Default::default()
            },
            show_admin: bp && !crate::elevation::is_elevated(),
            champion: self.champion,
            capture: !bp && crate::pages::hextech::effective_capture_enabled(settings),
            weights: settings.weights,
        };
        if self.last_sent != Some(state) || self.last_input.as_ref() != Some(&spec) {
            let input = OverlayInput {
                haidou: Some(spec.clone()),
                client: ClientSnapshot {
                    state: s.state,
                    phase: s.phase.clone(),
                    queue_id: s.queue_id,
                    game_mode: s.game_mode.clone(),
                    ..Default::default()
                },
                // Only display names, tags and slot numbers cross IPC. No account IDs.
                updated_at_unix_ms: s.updated_at_unix_ms,
                ..Default::default()
            };
            if child
                .send(&ParentCommand::SetInput {
                    input: Box::new(input),
                })
                .is_err()
            {
                self.supervisor = None;
                return;
            }
            self.last_input = Some(spec);
        }
        if self.last_sent != Some(state) {
            if child.send(&ParentCommand::SetState { state }).is_err() {
                self.supervisor = None;
                return;
            }
            self.last_sent = Some(state);
        }
    }
    fn spawn(&mut self, ctx: egui::Context) {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                crate::logs::log(format!("[overlay] current_exe 失败：{error}"));
                return;
            }
        };
        let config = SupervisorConfig::new(ChildSpec::new(exe).arg("--overlay-ipc-stdio"));
        match Supervisor::spawn_notifying(config, move || ctx.request_repaint()) {
            Ok(supervisor) => {
                self.supervisor = Some(supervisor);
                self.last_sent = None;
                self.last_input = None;
                crate::logs::log(format!("[overlay] 子进程已启动（第 {} 次）", self.restarts));
            }
            Err(error) => {
                crate::logs::log(format!("[overlay] 子进程启动失败：{error}"));
            }
        }
    }

    fn shutdown(&mut self) {
        if let Some(mut supervisor) = self.supervisor.take() {
            let _ = supervisor.shutdown();
        }
        self.last_sent = None;
        self.last_input = None;
    }
}
#[cfg(test)]
mod overlay_tests {
    use super::*;
    #[test]
    fn only_haidou_and_keep_pick_across_bp() {
        let mut w = OverlayWiring::new();
        let mut s = ClientSnapshot {
            phase: GameflowPhase::ChampSelect,
            ..Default::default()
        };
        let mut flags = HextechOverlaySettings::default();
        assert_eq!(w.desired(&s, &flags), None);
        s.queue_id = Some(3270);
        assert_eq!(w.desired(&s, &flags), Some(WireState::ChampSelect));
        s.game_mode = Some("KIWI".into());
        s.champ_select = Some(rp_core::champ_select::ChampSelectSnapshot {
            my_team: vec![rp_core::champ_select::ChampSelectPlayer {
                champion_id: 22,
                ..Default::default()
            }],
            ..Default::default()
        });
        flags.champ_select_auto_open = false;
        assert_eq!(w.desired(&s, &flags), None);
        s.phase = GameflowPhase::InProgress;
        s.champ_select = None;
        assert_eq!(w.desired(&s, &flags), Some(WireState::InGameThree));
        assert_eq!(w.champion, 22);
        s.live_champion_id = Some(21);
        w.desired(&s, &flags);
        assert_eq!(w.champion, 21);
        flags.auto_open = false;
        assert!(w.desired(&s, &flags).is_none());
        s.phase = GameflowPhase::EndOfGame;
        assert_eq!(w.desired(&s, &flags), None);
        assert_eq!(w.champion, 0);
    }
}
