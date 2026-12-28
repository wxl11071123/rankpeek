//! 我的战绩页（RP 1.6.1 第一版）：标题+筛选栏、账号概览、20 场列表、行内展开详情。
//!
//! 列表合并新版同步缓存和旧库只读副本，展开时按需请求完整对局。
//! 旧版“自动展开最新一局”只在赛后自动导航 token 场景触发（B12），普通打开页面不自动展开。

use std::collections::{BTreeMap, HashMap};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};
use rp_business::legacy_frontend::tier_map::{format_rank_division_label, get_tier_short};
use rp_core::client::ClientSnapshot;

use crate::asset_local::Kind as AssetKind;
use crate::assets::UiAssets;
use crate::game_catalog::GameCatalog;
use crate::legacy_matches::{MatchesLoad, MatchesUiState};
use crate::match_detail_ui::DetailFetchState;
use crate::match_history_data::{
    performance_stat_values, recent_performance_stats, DetailKey, PerformanceSample,
    RecentPerformanceStats,
};
use crate::theme::{self, Palette};
use rp_store::legacy_match_detail::{MatchDetail, ParticipantDetail};
use rp_store::legacy_sqlite::MatchRecordRow;

use super::{ranked_charts, Action};

/// 行内详情 tab。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailTab {
    #[default]
    Overview,
    /// 排位显示逐分钟曲线，海斗显示单场同英雄同胜负对比。
    Rp,
    Runes,
    /// 排位对局才出现：旧版「线图」tab（timeline 经济差/经验差曲线）。
    Chart,
}

/// 强化定义（只取页面上要显示的字段；来自海斗数据包，缺包时为空，不伪造）。
#[derive(Debug, Clone)]
pub struct AugmentInfo {
    pub name: String,
    pub rarity: u8,
    /// 数据包里的 iconSmall 文件名（LCU 强化图标路径用；缺失时退回 GameCatalog）。
    pub icon_small: Option<String>,
}

/// 我的战绩页跨帧状态。
#[derive(Debug, Clone)]
pub struct MatchHistoryUiState {
    pub(crate) sea_game: Option<std::sync::Arc<rp_client::bp_strength::SeaGame>>,
    pub champion_filter: Option<u64>,
    pub queue_filter: Option<String>,
    pub show_count: usize,
    pub expanded: Option<String>,
    requested_detail: Option<String>,
    pub detail_tab: DetailTab,
    sea_selected: Option<i64>,
    ranked_charts: Option<ranked_charts::RankedCharts>,
    /// 赛后自动打开最新一局 token（旧版 B12：postgameAutoOpenLatestMatchToken；消费一次）。
    pub auto_open_token: Option<String>,
    pub auto_open_consumed: bool,
    /// 验收环境变量只初始化一次。
    pub initialized: bool,
    /// 海斗强化 id → 名称/稀有度（第一次渲染时从本地数据包加载一次）。
    pub augment_catalog: HashMap<u64, AugmentInfo>,
    pub augment_catalog_loaded: bool,
    /// 符文页当前展开的参与者（旧版点行展开；本人默认展开）。
    pub rune_expanded: Option<i64>,
    rune_initialized: bool,
    /// 等待滚到可视区顶部再展开的对局。
    pin_target: Option<String>,
}

impl MatchHistoryUiState {
    pub(crate) fn open_from_home(&mut self, target: Option<String>) {
        self.reset_expansion();
        self.champion_filter = None;
        self.queue_filter = None;
        self.show_count = 20;
        begin_pin(self, target);
    }

    pub fn reset_expansion(&mut self) {
        self.expanded = None;
        self.requested_detail = None;
        self.sea_selected = None;
        self.ranked_charts = None;
        self.auto_open_token = None;
        self.auto_open_consumed = false;
        self.rune_expanded = None;
        self.rune_initialized = false;
        self.pin_target = None;
    }

    /// 由 App/赛后流程注入“自动打开最新一局”token（旧版格式 phase:now:seq）。
    pub fn request_auto_open_latest(&mut self, token: impl Into<String>) {
        let token = token.into();
        if !token.trim().is_empty() {
            self.auto_open_token = Some(token);
            self.auto_open_consumed = false;
        }
    }
}

/// 赛后自动展开判定：仅当 token 等于未筛选列表最新一局的 match_id 时消费；
/// 列表尚未刷到目标场次（例如结算延迟）时保持待处理，不消费、不重置筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AutoOpenDecision {
    Idle,
    Wait,
    OpenLatest,
}

fn auto_open_decision(
    consumed: bool,
    token: Option<&str>,
    latest_match_id: Option<&str>,
) -> AutoOpenDecision {
    if consumed {
        return AutoOpenDecision::Idle;
    }
    let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) else {
        return AutoOpenDecision::Idle;
    };
    match latest_match_id {
        Some(latest) if latest == token => AutoOpenDecision::OpenLatest,
        _ => AutoOpenDecision::Wait,
    }
}

impl Default for MatchHistoryUiState {
    fn default() -> Self {
        Self {
            sea_game: None,
            champion_filter: None,
            queue_filter: None,
            show_count: 20,
            expanded: None,
            requested_detail: None,
            detail_tab: DetailTab::Overview,
            sea_selected: None,
            ranked_charts: None,
            auto_open_token: None,
            auto_open_consumed: false,
            initialized: false,
            augment_catalog: HashMap::new(),
            augment_catalog_loaded: false,
            rune_expanded: None,
            rune_initialized: false,
            pin_target: None,
        }
    }
}

/// 载入海斗强化名称（本地数据包；缺失/解析失败时保持空表，页面用“强化 #id”兜底）。
pub(crate) fn ensure_augment_catalog(state: &mut MatchHistoryUiState) {
    if state.augment_catalog_loaded {
        return;
    }
    state.augment_catalog_loaded = true;
    let paths = rp_business::paths::BusinessPaths::from_env();
    let store = rp_business::hextech::store::BundleStore::new(paths.hextech_bundle_dir());
    let Ok(loaded) = store.load() else {
        return;
    };
    for (id, definition) in loaded.bundle.definitions {
        let name = definition
            .display_name
            .filter(|name| !name.trim().is_empty())
            .or_else(|| definition.name.filter(|name| !name.trim().is_empty()))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        state.augment_catalog.insert(
            id,
            AugmentInfo {
                name,
                rarity: definition.rarity,
                icon_small: definition.icon_small,
            },
        );
    }
}

/// 渲染我的战绩页。
pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let p = *ctx.p;
    let ui = &mut *ctx.ui;
    let snapshot = ctx.snapshot;
    let assets = ctx.assets;
    let matches = ctx.matches;
    let assets_cache = &mut *ctx.assets_cache;
    let catalog = ctx.catalog;
    let match_detail = &mut *ctx.match_detail;
    let self_puuid = snapshot
        .summoner
        .as_ref()
        .map(|summoner| summoner.puuid.as_str())
        .or_else(|| match &matches.load {
            MatchesLoad::Ready(data) => data.account.as_ref().map(|account| account.puuid.as_str()),
            _ => None,
        })
        .unwrap_or_default();
    let badge = ctx.hextech.sea.badge(ui.ctx(), snapshot, None);
    let state = &mut *ctx.match_history;
    ensure_augment_catalog(state);
    init_acceptance_state(state, matches);
    let pin_top_inset = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let width = ui.available_width().min(1180.0);
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        header(ui, &p, snapshot, matches, state, &mut actions);
        // 旧版：page-shell margin-bottom 4 + view gap22 → 内容壳约在 header 底 +26；
        // history-shell surface：padding18、内含 overview(账户卡) + gap18 + match-list(gap12)。
        ui.add_space(25.0);
        let mut active_header = None;
        egui::Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(18, 18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let tags = match &matches.load {
                    MatchesLoad::Ready(data) => {
                        super::profile_tags::tags(data.matches.iter().collect(), self_puuid, |id| {
                            match_detail.cached(self_puuid, id)
                        })
                    }
                    _ => Default::default(),
                };
                profile_card(
                    &tags.chips,
                    ui,
                    &p,
                    snapshot,
                    ctx.avatar,
                    assets,
                    matches,
                    &badge,
                    &mut actions,
                );
                tags.relationships(ui, &p, assets_cache);
                ui.add_space(18.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                match &matches.load {
                    MatchesLoad::Loading => {
                        theme::card(ui, &p, |ui| {
                            ui.label(
                                RichText::new("正在读取战绩…")
                                    .font(theme::font(14.0))
                                    .color(p.text_secondary),
                            );
                        });
                    }
                    MatchesLoad::Failed(error) => {
                        theme::card(ui, &p, |ui| {
                            ui.label(
                                RichText::new(format!("战绩读取失败：{}", error.message))
                                    .font(theme::font(14.0))
                                    .color(p.error),
                            );
                            if ui.button("重新加载").clicked() {
                                actions.push(Action::ReloadMatches);
                            }
                        });
                    }
                    MatchesLoad::Ready(data) => {
                        let mut rows = filtered_rows(&data.matches, state);
                        // 赛后自动导航 token：必须匹配未筛选列表的最新一局 match_id；
                        // 不匹配（刚结束的对局尚未刷进列表）时保持待处理，不消费、不改筛选。
                        let latest_id = data.matches.first().map(|row| row.match_id.as_str());
                        match auto_open_decision(
                            state.auto_open_consumed,
                            state.auto_open_token.as_deref(),
                            latest_id,
                        ) {
                            AutoOpenDecision::OpenLatest => {
                                state.auto_open_token = None;
                                state.auto_open_consumed = true;
                                state.champion_filter = None;
                                state.queue_filter = None;
                                state.show_count = state.show_count.max(20);
                                rows = filtered_rows(&data.matches, state);
                                state.requested_detail = None;
                                state.detail_tab = DetailTab::Overview;
                                begin_pin(state, rows.first().map(|row| row.match_id.clone()));
                            }
                            AutoOpenDecision::Wait => {
                                // 保持 auto_open_token 等待下一次 Loaded（结算延迟/手动刷新）。
                            }
                            AutoOpenDecision::Idle => {}
                        }
                        if rows.is_empty() {
                            theme::card(ui, &p, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new("当前筛选下暂无对局")
                                            .font(theme::bold(14.0))
                                            .color(p.text),
                                    );
                                    ui.add_space(4.0);
                                    ui.label(
                                        RichText::new("试试切换英雄或模式筛选。")
                                            .font(theme::font(12.0))
                                            .color(p.text_secondary),
                                    );
                                });
                            });
                        } else {
                            let total = rows.len();
                            let augment_catalog = state.augment_catalog.clone();
                            // 本帧点击可能发生在旧详情已经绘制之后，只追踪布局开始时的目标。
                            let active_match = state
                                .pin_target
                                .as_ref()
                                .or(state.expanded.as_ref())
                                .cloned();
                            for (index, row) in rows.iter().take(state.show_count).enumerate() {
                                if index > 0 {
                                    ui.add_space(12.0);
                                }
                                let expanded_key = (state.expanded.as_deref()
                                    == Some(row.match_id.as_str()))
                                .then(|| DetailKey::from(*row));
                                let mut detail_fetch = expanded_key
                                    .as_ref()
                                    .map(|key| match_detail.fetch_state(key))
                                    .unwrap_or_default();
                                let sea_game = if row.queue_id == Some(2400) {
                                    badge.game(&row.match_id, self_puuid).or_else(|| {
                                        match_detail.sea_game(&row.account_puuid, &row.match_id)
                                    })
                                } else {
                                    None
                                };
                                let detail = match_detail.get(&row.account_puuid, &row.match_id);
                                let row_rect = match_row(
                                    ui,
                                    &p,
                                    row,
                                    state,
                                    &mut actions,
                                    assets_cache,
                                    catalog,
                                    &augment_catalog,
                                    detail,
                                    self_puuid,
                                    sea_game
                                        .as_deref()
                                        .and_then(|g| g.player(self_puuid))
                                        .map(|p| p.score()),
                                );
                                if active_match.as_deref() == Some(row.match_id.as_str()) {
                                    active_header = Some((&row.match_id, row_rect));
                                }
                                if let Some(key) = expanded_key.filter(|_| {
                                    state.expanded.as_deref() == Some(row.match_id.as_str())
                                }) {
                                    if snapshot.state.is_connected()
                                        && state.requested_detail.as_ref() != Some(&row.match_id)
                                        && detail.is_none_or(|detail| {
                                            detail.source
                                                == rp_store::MatchDetailSource::MatchSummary
                                        })
                                    {
                                        state.requested_detail = Some(row.match_id.clone());
                                        actions.push(Action::FetchMatchDetail(
                                            key,
                                            row.region.clone(),
                                        ));
                                        detail_fetch = DetailFetchState::Loading;
                                    }
                                    state.sea_game = sea_game;
                                    expanded_detail(
                                        ui,
                                        &p,
                                        row,
                                        state,
                                        &mut actions,
                                        detail,
                                        detail_fetch,
                                        catalog,
                                        assets_cache,
                                        self_puuid,
                                    );
                                }
                            }
                            if total > state.show_count {
                                // 旧版 .match-list-footer.load-more-button：34px 高、padding 8/12、radius 8、rgba 白 0.035 底。
                                ui.add_space(12.0);
                                let loaded = state.show_count.min(total);
                                let label = format!("已加载 {loaded} 场战绩，加载更多");
                                let frame = egui::Frame::new()
                                    .fill(theme::tint(p.text, 12))
                                    .stroke(Stroke::new(1.0, p.border))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(12, 8));
                                let inner = frame.show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new(label)
                                                .font(theme::bold(12.0))
                                                .color(p.text_secondary),
                                        )
                                    })
                                    .inner
                                    .interact(Sense::click())
                                });
                                let label_response =
                                    inner.inner.on_hover_cursor(egui::CursorIcon::PointingHand);
                                let frame_response = ui
                                    .interact(
                                        inner.response.rect,
                                        ui.scope_id().with("rp-mh-load-more"),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                // 标签自身和整框都能点击：避免点到 footer 文字时事件被 label/帧边界吞掉。
                                if label_response.clicked() || frame_response.clicked() {
                                    state.show_count += 20;
                                }
                                if label_response.hovered() || frame_response.hovered() {
                                    ui.painter().rect_filled(
                                        inner.response.rect,
                                        CornerRadius::same(8),
                                        theme::tint(p.text, 18),
                                    );
                                    ui.painter().rect_stroke(
                                        inner.response.rect,
                                        CornerRadius::same(8),
                                        Stroke::new(
                                            1.0,
                                            theme::tint(Color32::from_rgb(0x5c, 0xa3, 0xea), 110),
                                        ),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                            } else if total > 20 {
                                ui.add_space(12.0);
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "已加载 {total} 场战绩，没有更多了。"
                                        ))
                                        .font(theme::font(12.0))
                                        .color(p.text_tertiary),
                                    );
                                });
                            }
                        }
                    }
                }
            });
        if let Some((match_id, header)) = active_header {
            position_active_match(ui, state, match_id, header, pin_top_inset);
        }
    });
    actions
}

pub(super) fn style_light_history_dropdown(ui: &mut Ui, p: &Palette) {
    if ui.visuals().dark_mode {
        return;
    }
    let widgets = &mut ui.visuals_mut().widgets;
    for (widget, fill) in [
        (&mut widgets.inactive, p.elevated),
        (&mut widgets.hovered, p.hover),
        (&mut widgets.active, p.active),
        (&mut widgets.open, p.elevated),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, p.border);
        widget.fg_stroke = Stroke::new(1.0, p.text_secondary);
    }
}

pub(super) struct MatchCardColors {
    pub fill: Color32,
    pub hover_fill: Color32,
    pub border: Color32,
    pub hover_border: Color32,
    pub result: Color32,
    pub kda: Color32,
}

pub(super) fn match_card_colors(ui: &Ui, p: &Palette, win: bool) -> MatchCardColors {
    let dark = ui.visuals().dark_mode;
    // 两页共用旧版 MatchHistoryCard 的浅色胜负色面，深色沿用已验收的颜色。
    let (fill, hover_fill) = match (dark, win) {
        (true, true) => (Color32::from_rgb(15, 32, 25), Color32::from_rgb(18, 39, 30)),
        (true, false) => (Color32::from_rgb(33, 19, 22), Color32::from_rgb(42, 24, 28)),
        (false, true) => (
            Color32::from_rgb(241, 247, 243),
            Color32::from_rgb(232, 242, 236),
        ),
        (false, false) => (
            Color32::from_rgb(251, 242, 243),
            Color32::from_rgb(247, 232, 234),
        ),
    };
    let (border, hover_border, kda) = if dark {
        (
            Color32::from_rgba_unmultiplied(255, 255, 255, 18),
            Color32::from_rgba_unmultiplied(92, 163, 234, 82),
            Color32::from_rgb(33, 196, 255),
        )
    } else {
        (
            Color32::from_rgba_unmultiplied(24, 35, 54, 33),
            Color32::from_rgba_unmultiplied(47, 111, 188, 77),
            Color32::from_rgb(0, 101, 150),
        )
    };
    MatchCardColors {
        fill,
        hover_fill,
        border,
        hover_border,
        result: if win { p.success } else { p.error },
        kda,
    }
}

/// 已关闭旧详情的布局可用于置顶。用实际到达位置决定何时展开。
fn position_active_match(
    ui: &mut Ui,
    state: &mut MatchHistoryUiState,
    match_id: &str,
    header: egui::Rect,
    top_inset: f32,
) {
    let pending = state.pin_target.as_deref() == Some(match_id);
    if !pending && state.expanded.as_deref() != Some(match_id) {
        return;
    }

    let viewport = ui.clip_rect();
    // ScrollArea 的顶部对齐会保留父级行间距。改用内容坐标锚定，避免动画期间的相对位移累积。
    let distance = header.top() - viewport.top() - top_inset;
    // 末几条也能置顶。只在当前目标需要时，在战绩容器外保留所需滚动空间。
    let tail = viewport.bottom() + distance - ui.min_rect().bottom();
    if tail > 0.0 {
        ui.add_space(tail);
    }

    if pending {
        if distance.abs() <= 1.0 {
            state.expanded = state.pin_target.take();
        } else {
            ui.scroll_to_rect_animation(
                header,
                Some(Align::TOP),
                egui::style::ScrollAnimation::new(100_000.0, egui::emath::Rangef::new(0.36, 0.36)),
            );
        }
        ui.ctx().request_repaint();
    }
}

/// 收起旧详情并登记新目标，下一帧根据收起后的布局开始滚动。
fn begin_pin(state: &mut MatchHistoryUiState, target: Option<String>) {
    state.expanded = None;
    state.sea_selected = None;
    state.ranked_charts = None;
    state.rune_initialized = false;
    state.rune_expanded = None;
    state.pin_target = target;
    state.requested_detail = None;
    state.detail_tab = DetailTab::Overview;
}

/// 验收/截图用环境变量：RANKPEEK_MATCH_CHAMPION / RANKPEEK_MATCH_QUEUE / RANKPEEK_MATCH_EXPAND=1。
fn init_acceptance_state(state: &mut MatchHistoryUiState, matches: &MatchesUiState) {
    if state.initialized {
        return;
    }
    state.initialized = true;
    let MatchesLoad::Ready(data) = &matches.load else {
        state.initialized = false;
        return;
    };
    if let Ok(value) = std::env::var("RANKPEEK_MATCH_CHAMPION") {
        if let Ok(champion) = value.trim().parse::<u64>() {
            state.champion_filter = Some(champion);
        }
    }
    if let Ok(value) = std::env::var("RANKPEEK_MATCH_QUEUE") {
        let value = value.trim();
        if !value.is_empty() {
            state.queue_filter = Some(value.to_owned());
        }
    }
    if let Ok(value) = std::env::var("RANKPEEK_MATCH_SHOW_COUNT") {
        if let Ok(count) = value.trim().parse::<usize>() {
            if count > 0 {
                state.show_count = count;
            }
        }
    }
    if std::env::var("RANKPEEK_MATCH_EXPAND").is_ok() {
        begin_pin(state, data.matches.first().map(|row| row.match_id.clone()));
    }
    if let Ok(match_id) = std::env::var("RANKPEEK_MATCH_EXPAND_ID") {
        let match_id = match_id.trim();
        if !match_id.is_empty() {
            if let Some(row) = data.matches.iter().find(|row| row.match_id == match_id) {
                begin_pin(state, Some(row.match_id.clone()));
            }
        }
    }
    // 验收夹具：按 match_id 精确展开某局详情（ui 截图用真实旧库 match id，见
    // .research/my-matches-detail/store/DATA-SOURCES.md，例如 9000000199）。
    if let Ok(match_id) = std::env::var("RANKPEEK_MATCH_EXPAND_MATCH_ID") {
        let match_id = match_id.trim();
        if !match_id.is_empty() {
            if let Some(row) = data.matches.iter().find(|row| row.match_id == match_id) {
                state.detail_tab = DetailTab::Overview;
                begin_pin(state, Some(row.match_id.clone()));
            }
        }
    }
    if let Ok(token) = std::env::var("RANKPEEK_MATCH_AUTO_OPEN_TOKEN") {
        if !token.trim().is_empty() {
            state.request_auto_open_latest(token);
        }
    }
    apply_acceptance_tab(state);
}

pub(super) fn apply_acceptance_tab(state: &mut MatchHistoryUiState) {
    if let Ok(tab) = std::env::var("RANKPEEK_MATCH_TAB") {
        state.detail_tab = match tab.trim().to_ascii_lowercase().as_str() {
            "runes" | "符文" => DetailTab::Runes,
            "rp" => DetailTab::Rp,
            "chart" | "线图" => DetailTab::Chart,
            _ => DetailTab::Overview,
        };
    }
}

fn header(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &ClientSnapshot,
    matches: &MatchesUiState,
    state: &mut MatchHistoryUiState,
    actions: &mut Vec<Action>,
) {
    let _ = snapshot;
    let champions = champion_options(matches);
    let queues = queue_options(matches);
    // 旧版 page-shell：radius 20、padding 14px 24px、min-height 86。
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(Margin::symmetric(24, 14));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        // 旧版 page-shell：min-height 86、padding 14x24，内容 58 高并垂直居中；
        // h1 clamp(24,2vw,30) 在 1395 宽约 28px（旧图标题 bbox 111×28）。
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 54.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                // 旧图标题 bbox (301,90)-(411,117)；page-shell 内容区顶 77，
                // 28px 字高 ink 顶距 text top ≈5.5 → text top 84.5（行顶+7.5）。
                let (title_rect, _) =
                    ui.allocate_exact_size(Vec2::new(260.0, 54.0), Sense::hover());
                ui.painter().text(
                    egui::pos2(title_rect.left(), title_rect.top() + 5.5),
                    egui::Align2::LEFT_TOP,
                    "我的战绩",
                    theme::bold(28.0),
                    p.text,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.scope(|ui| {
                        ui.spacing_mut().interact_size.y = 38.0;
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.visuals_mut().widgets.inactive.bg_fill = p.elevated;
                        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
                        ui.visuals_mut().widgets.inactive.corner_radius = CornerRadius::same(10);
                        ui.visuals_mut().widgets.hovered.bg_fill = p.hover;
                        ui.visuals_mut().widgets.hovered.corner_radius = CornerRadius::same(10);
                        ui.visuals_mut().widgets.open.bg_fill = p.elevated;
                        ui.visuals_mut().widgets.open.corner_radius = CornerRadius::same(10);
                        style_light_history_dropdown(ui, p);
                        let mut refresh_clicked = false;
                        if refresh_button(ui, p, matches.refreshing).clicked()
                            && !matches.refreshing
                        {
                            refresh_clicked = true;
                        }
                        ui.add_space(14.0);
                        egui::ComboBox::from_id_salt("rp-mh-queue")
                            .selected_text(
                                RichText::new(
                                    state
                                        .queue_filter
                                        .clone()
                                        .unwrap_or_else(|| "全部模式".to_owned()),
                                )
                                .font(theme::bold(13.0))
                                .color(p.text),
                            )
                            .width(106.0)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(state.queue_filter.is_none(), "全部模式")
                                    .clicked()
                                {
                                    state.queue_filter = None;
                                    state.show_count = 20;
                                }
                                for queue in &queues {
                                    let selected =
                                        state.queue_filter.as_deref() == Some(queue.as_str());
                                    if ui.selectable_label(selected, queue).clicked() {
                                        state.queue_filter = Some(queue.clone());
                                        state.show_count = 20;
                                    }
                                }
                            });
                        ui.add_space(11.0);
                        // 旧 .champion-filter-menu：+6、左右-1、padding6、radius10、
                        // bg rgba(13,17,24,.98)、option 30px/9px/13px700、active accent16%、
                        // 名称左、场次蓝(#4aa3ff)+单位 muted 右对齐。
                        let popup_palette = *p;
                        let mut champion_choice: Option<Option<u64>> = None;
                        egui::ComboBox::from_id_salt("rp-mh-champion")
                            .selected_text(
                                RichText::new(match state.champion_filter {
                                    Some(id) => crate::champions::display_name(id),
                                    None => "全部英雄".to_owned(),
                                })
                                .font(theme::bold(13.0))
                                .color(p.text),
                            )
                            .width(146.0)
                            .popup_style(egui::style::StyleModifier::from(
                                move |style: &mut egui::Style| {
                                    style.visuals.window_fill = popup_palette.card;
                                    style.visuals.window_stroke =
                                        Stroke::new(1.0, popup_palette.border);
                                    style.visuals.window_corner_radius = CornerRadius::same(10);
                                    style.spacing.menu_margin = Margin::same(6);
                                    style.spacing.item_spacing = Vec2::ZERO;
                                },
                            ))
                            .show_ui(ui, |ui| {
                                let paint_row = |ui: &mut Ui,
                                                 label: &str,
                                                 games: Option<usize>,
                                                 selected: bool|
                                 -> bool {
                                    let (rect, response) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), 30.0),
                                        Sense::click(),
                                    );
                                    if response.hovered() || selected {
                                        ui.painter().rect_filled(
                                            rect,
                                            CornerRadius::same(7),
                                            theme::tint(p.accent, 41),
                                        );
                                    }
                                    ui.painter().text(
                                        egui::pos2(rect.left() + 9.0, rect.center().y),
                                        egui::Align2::LEFT_CENTER,
                                        label,
                                        theme::bold(13.0),
                                        p.text,
                                    );
                                    if let Some(games) = games {
                                        let count_galley = ui.painter().layout_no_wrap(
                                            games.to_string(),
                                            theme::bold(13.0),
                                            Color32::from_rgb(0x4a, 0xa3, 0xff),
                                        );
                                        let unit_galley = ui.painter().layout_no_wrap(
                                            " 场".to_owned(),
                                            theme::font(13.0),
                                            p.text_tertiary,
                                        );
                                        let right = rect.right() - 9.0;
                                        let unit_x = right - unit_galley.size().x;
                                        ui.painter().galley(
                                            egui::pos2(
                                                unit_x,
                                                rect.center().y - unit_galley.size().y / 2.0,
                                            ),
                                            unit_galley,
                                            p.text_tertiary,
                                        );
                                        ui.painter().galley(
                                            egui::pos2(
                                                unit_x - count_galley.size().x,
                                                rect.center().y - count_galley.size().y / 2.0,
                                            ),
                                            count_galley,
                                            Color32::from_rgb(0x4a, 0xa3, 0xff),
                                        );
                                    }
                                    response.clicked()
                                };
                                if paint_row(ui, "全部英雄", None, state.champion_filter.is_none())
                                {
                                    champion_choice = Some(None);
                                }
                                for (champion, name, games) in &champions {
                                    let selected = state.champion_filter == Some(*champion);
                                    if paint_row(ui, name, Some(*games), selected) {
                                        champion_choice = Some(Some(*champion));
                                    }
                                }
                            });
                        if let Some(choice) = champion_choice {
                            state.champion_filter = choice;
                            state.show_count = 20;
                        }
                        if refresh_clicked {
                            actions.push(Action::ReloadMatches);
                        }
                    });
                });
            },
        );
    });
}

fn refresh_button(ui: &mut Ui, p: &Palette, refreshing: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(255),
        if response.hovered() { p.hover } else { p.card },
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(255),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        if refreshing { "…" } else { "↻" },
        theme::bold(17.0),
        p.text_secondary,
    );
    response.on_hover_text("刷新战绩")
}

pub(super) fn paint_profile_avatar(
    ui: &egui::Ui,
    p: &Palette,
    avatar: Option<&egui::TextureHandle>,
    rect: egui::Rect,
) {
    let radius = CornerRadius::same(18);
    if let Some(texture) = avatar {
        egui::Image::new(texture)
            .corner_radius(radius)
            .paint_at(ui, rect);
    } else {
        ui.painter().rect_filled(rect, radius, p.elevated);
    }
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
}

fn profile_card(
    tags: &[super::gaming::tags::TagChip],
    ui: &mut Ui,
    p: &Palette,
    snapshot: &ClientSnapshot,
    avatar: Option<&egui::TextureHandle>,
    assets: &UiAssets,
    matches: &MatchesUiState,
    badge: &super::hextech::sea::Badge,
    actions: &mut Vec<Action>,
) {
    // 旧版 .overview-panel：grid
    // minmax(210px,0.95fr) minmax(170px,230px) minmax(330px,1.35fr)，gap≈17；
    // 行高由 rank-section（2×42 + gap8）= 92 决定。
    let avail = ui.available_width();
    let gap = 17.0_f32;
    let rank_width = 230.0_f32;
    let identity_width = ((avail - gap * 2.0 - rank_width) * 328.0 / 786.0).max(210.0_f32);
    let stats_width = (avail - gap * 2.0 - rank_width - identity_width).max(330.0_f32);
    let row_height = 92.0_f32;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        // 1) identity-section：头像 62 + 等级角标 + 名字/#TAG/状态 chip。
        ui.allocate_ui_with_layout(
            Vec2::new(identity_width, row_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.set_min_width(identity_width);
                let (avatar_rect, _) = ui.allocate_exact_size(Vec2::splat(62.0), Sense::hover());
                paint_profile_avatar(ui, p, avatar, avatar_rect);
                // 旧版 .level-badge：right/bottom -5、min-width24、高20、11px/700、pill。
                if let Some(summoner) = snapshot.summoner.as_ref() {
                    let text = summoner.level.to_string();
                    let galley =
                        ui.painter()
                            .layout_no_wrap(text, theme::bold(11.0), p.text_secondary);
                    let width = (galley.size().x + 12.0).max(24.0);
                    let badge_rect = egui::Rect::from_min_size(
                        egui::pos2(
                            avatar_rect.right() + 5.0 - width,
                            avatar_rect.bottom() + 5.0 - 20.0,
                        ),
                        Vec2::new(width, 20.0),
                    );
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(255), p.card);
                    ui.painter().rect_stroke(
                        badge_rect,
                        CornerRadius::same(255),
                        Stroke::new(1.0, p.border),
                        egui::StrokeKind::Inside,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            badge_rect.center().x - galley.size().x / 2.0,
                            badge_rect.center().y - galley.size().y / 2.0,
                        ),
                        galley,
                        p.text_secondary,
                    );
                }
                ui.add_space(14.0);
                let copy_width = (identity_width - 62.0 - 14.0).max(120.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(copy_width, row_height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ui.add_space(18.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (display, tag_line) = match snapshot.summoner.as_ref() {
                                Some(summoner) if crate::privacy::enabled() => (
                                    crate::privacy::mask_display(
                                        summoner.display_name.as_str(),
                                        Some(summoner.puuid.as_str()),
                                    ),
                                    None,
                                ),
                                Some(summoner) => {
                                    (summoner.game_name.clone(), Some(summoner.tag_line.clone()))
                                }
                                None => ("未识别到账号".to_owned(), None),
                            };
                            let riot_id = tag_line
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .map(|tag| format!("{display}#{tag}"));
                            super::profile_tags::copy_name(ui, p, display, riot_id, actions);
                            if let Some(tag_line) = tag_line {
                                if !tag_line.is_empty() {
                                    ui.label(
                                        RichText::new(format!("#{tag_line}"))
                                            .font(theme::font(12.0))
                                            .color(p.text_tertiary),
                                    );
                                }
                            }
                        });
                        ui.add_space(5.0);
                        super::profile_tags::show(ui, p, tags);
                    },
                );
            },
        );
        // 2) rank-section：左右 1px subtle 分隔线、padding-inline14、2 行 42+8。
        let (rank_rect, _) =
            ui.allocate_exact_size(Vec2::new(rank_width, row_height), Sense::hover());
        ui.painter().line_segment(
            [rank_rect.left_top(), rank_rect.left_bottom()],
            Stroke::new(1.0, p.border_subtle),
        );
        ui.painter().line_segment(
            [rank_rect.right_top(), rank_rect.right_bottom()],
            Stroke::new(1.0, p.border_subtle),
        );
        // 旧图 rank 图标 art 左缘 654；本实现 42px 图内自带透明边，14→10 对齐。
        let rank_left = rank_rect.left() + 10.0;
        if snapshot.ranked.is_empty() {
            ui.painter().text(
                egui::pos2(rank_left, rank_rect.center().y),
                egui::Align2::LEFT_CENTER,
                "未定级",
                theme::font(12.0),
                p.text_tertiary,
            );
        } else {
            let mut item_top = rank_rect.top();
            for ranked in snapshot.ranked.iter().take(2) {
                let icon_rect =
                    egui::Rect::from_min_size(egui::pos2(rank_left, item_top), Vec2::splat(42.0));
                let icon = assets.rank_icon(&ranked.tier);
                ui.painter().image(
                    icon.id(),
                    icon_rect,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
                let text_x = icon_rect.right() + 8.0;
                let tier = get_tier_short(Some(ranked.tier.as_str())).unwrap_or("未定级");
                let division = format_rank_division_label(Some(ranked.division.as_str()));
                ui.painter().text(
                    egui::pos2(text_x, item_top + 7.0),
                    egui::Align2::LEFT_TOP,
                    format!("{tier} {division} {}LP", ranked.league_points),
                    theme::bold(13.0),
                    p.text,
                );
                ui.painter().text(
                    egui::pos2(text_x, item_top + 26.0),
                    egui::Align2::LEFT_TOP,
                    format!("{}胜", ranked.wins),
                    theme::font(11.0),
                    p.text_tertiary,
                );
                item_top += 50.0;
            }
        }
        // 3) stats-section：5 列左对齐 + 底部 sample-count。
        let (stats_rect, _) =
            ui.allocate_exact_size(Vec2::new(stats_width, row_height), Sense::hover());
        badge.paint(ui, p, stats_rect, actions);
        let stats = profile_stats(matches, snapshot);
        let values = performance_stat_values(&stats);
        let column_gap = 10.0_f32;
        let column_width = (stats_width - column_gap * 4.0) / 5.0;
        let label_top = stats_rect.top() + 18.0;
        for (index, (label, value)) in values.iter().enumerate() {
            let x = stats_rect.left() + index as f32 * (column_width + column_gap);
            ui.painter().text(
                egui::pos2(x, label_top),
                egui::Align2::LEFT_TOP,
                *label,
                theme::font(11.0),
                p.text_tertiary,
            );
            let color = if value == "--" {
                p.text_secondary
            } else {
                p.text
            };
            ui.painter().text(
                egui::pos2(x, label_top + 20.0),
                egui::Align2::LEFT_TOP,
                value,
                theme::bold(24.0),
                color,
            );
        }
        ui.painter().text(
            egui::pos2(stats_rect.left(), label_top + 52.0),
            egui::Align2::LEFT_TOP,
            format!("已统计 {} 局的数据", stats.sample_count),
            theme::font(11.0),
            p.text_tertiary,
        );
    });
}

/// 我的战绩资料卡：旧版最近 20 场排位（420/440、剔 remake）共享样本；
/// 账号切换尚未完成时若当前快照账号与已加载数据账号不一致，返回空样本，避免显示上一账号统计。
fn profile_stats(matches: &MatchesUiState, snapshot: &ClientSnapshot) -> RecentPerformanceStats {
    let MatchesLoad::Ready(data) = &matches.load else {
        return RecentPerformanceStats::default();
    };
    if let Some(current) = snapshot
        .summoner
        .as_ref()
        .map(|summoner| summoner.puuid.as_str())
        .filter(|puuid| !puuid.is_empty())
    {
        if data
            .account
            .as_ref()
            .is_some_and(|account| account.puuid != current)
        {
            return RecentPerformanceStats::default();
        }
    }
    let samples: Vec<PerformanceSample> = data
        .matches
        .iter()
        .map(|row| PerformanceSample {
            queue_id: row.queue_id,
            game_creation: row.game_creation,
            game_duration: row.game_duration,
            win: row.win.map(|win| win != 0),
            kills: row.kills,
            deaths: row.deaths,
            assists: row.assists,
            gold_earned: row.gold_earned,
            damage_to_champions: row.total_damage_dealt_to_champions,
            team_kills: row.team_kills,
        })
        .collect();
    recent_performance_stats(&samples)
}

fn display_name(snapshot: &ClientSnapshot) -> String {
    snapshot
        .summoner
        .as_ref()
        .map(|summoner| summoner.display_name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "未识别到账号".to_owned())
}

fn champion_options(matches: &MatchesUiState) -> Vec<(u64, String, usize)> {
    let MatchesLoad::Ready(data) = &matches.load else {
        return Vec::new();
    };
    let mut counts: BTreeMap<u64, usize> = BTreeMap::new();
    for row in &data.matches {
        if let Some(champion) = row.champion_id.filter(|id| *id > 0) {
            *counts.entry(champion as u64).or_default() += 1;
        }
    }
    let mut options: Vec<(u64, String, usize)> = counts
        .into_iter()
        .map(|(champion, games)| (champion, crate::champions::display_name(champion), games))
        .collect();
    options.sort_by(|left, right| left.1.cmp(&right.1));
    options
}

fn queue_options(matches: &MatchesUiState) -> Vec<String> {
    let MatchesLoad::Ready(data) = &matches.load else {
        return Vec::new();
    };
    let mut queues: Vec<String> = data
        .matches
        .iter()
        .filter_map(|row| row.queue_name.clone())
        .filter(|queue| !queue.trim().is_empty())
        .collect();
    queues.sort();
    queues.dedup();
    queues
}

fn filtered_rows<'a>(
    rows: &'a [MatchRecordRow],
    state: &MatchHistoryUiState,
) -> Vec<&'a MatchRecordRow> {
    rows.iter()
        .filter(|row| {
            state
                .champion_filter
                .map(|champion| row.champion_id == Some(champion as i64))
                .unwrap_or(true)
        })
        .filter(|row| {
            state
                .queue_filter
                .as_deref()
                .map(|queue| row.queue_name.as_deref() == Some(queue))
                .unwrap_or(true)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn match_row(
    ui: &mut Ui,
    p: &Palette,
    row: &MatchRecordRow,
    state: &mut MatchHistoryUiState,
    actions: &mut Vec<Action>,
    assets_cache: &mut crate::asset_cache::AssetCache,
    catalog: &GameCatalog,
    augment_catalog: &HashMap<u64, AugmentInfo>,
    detail: Option<&MatchDetail>,
    self_puuid: &str,
    sea_score: Option<f64>,
) -> egui::Rect {
    // 旧版 MatchHistoryCard：98px 高、grid 86 | 1fr | 74 | auto(5+5 头像) | 26(chevron)，gap 12、padding 10/12。
    let dark = ui.visuals().dark_mode;
    let win = row.win == Some(1);
    let card_colors = match_card_colors(ui, p, win);
    let bg = card_colors.fill;
    let accent = card_colors.result;
    let estimated = egui::Rect::from_min_size(
        ui.next_widget_position(),
        Vec2::new(ui.available_width(), 98.0),
    );
    let hovered = ui.rect_contains_pointer(estimated);
    let pinned = state.pin_target.as_deref() == Some(row.match_id.as_str());
    let icons_visible = ui.is_rect_visible(estimated);
    let self_participant = detail.and_then(|detail| find_self_participant(detail, self_puuid, row));
    let augment_ids = self_participant
        .and_then(|participant| participant.augments.as_deref())
        .unwrap_or_default();
    let perks = perk_pair(self_participant);
    let mut hovered_player: Option<String> = None;
    let frame = egui::Frame::new()
        .fill(if pinned || hovered {
            card_colors.hover_fill
        } else {
            bg
        })
        .stroke(Stroke::new(
            if pinned { 1.5 } else { 1.0 },
            if pinned {
                theme::tint(p.accent, 210)
            } else if hovered {
                card_colors.hover_border
            } else {
                card_colors.border
            },
        ))
        .corner_radius(CornerRadius::same(4))
        // 旧版卡 98px：内容 75 + 上下 5*2 + 2px 描边 = 97（实测旧 98，容差 1px）。
        .inner_margin(Margin {
            left: 12,
            right: 12,
            top: 5,
            bottom: 5,
        });
    let frame_response = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_height(75.0);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            // 1) meta 列 86px：结果 16w900 / 队列 11 / 时间 11，gap 4，垂直居中。
            ui.allocate_ui_with_layout(Vec2::new(86.0, 75.0), Layout::top_down(Align::Min), |ui| {
                ui.set_min_width(86.0);
                ui.add_space(8.0);
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.label(
                    RichText::new(if win { "胜利" } else { "失败" })
                        .font(theme::bold(16.0))
                        .color(accent),
                );
                ui.label(
                    RichText::new(queue_label(row))
                        .font(theme::font(11.0))
                        .color(p.text_secondary),
                );
                ui.label(
                    RichText::new(match_time(row))
                        .font(theme::font(11.0))
                        .color(p.text_secondary),
                );
            });
            ui.add_space(8.0);
            // 2) 玩家信息和装备沿卡片中线布置，表现标签放在装备下方。
            // D：阵容 2 行×5，头像 24px（23–24 规范），gap4；沿卡高居中。
            let teams_width = 5.0 * 24.0 + 4.0 * 4.0;
            let summary_width =
                (ui.available_width() - 74.0 - teams_width - 26.0 - 12.0 * 3.0).max(380.0);
            ui.allocate_ui_with_layout(
                Vec2::new(summary_width, 75.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_width(summary_width);
                    let mut first_item_rect = None;
                    ui.add_space(13.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 7.0;
                        // champion 46
                        let (champion_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(46.0), Sense::hover());
                        let champion_texture = if icons_visible {
                            row.champion_id.filter(|id| *id > 0).and_then(|id| {
                                assets_cache.get_by_id(ui.ctx(), AssetKind::Champion, id)
                            })
                        } else {
                            None
                        };
                        match champion_texture {
                            Some(texture) => draw_icon(ui, &texture, champion_rect, 1.0),
                            None => {
                                ui.painter().rect_filled(
                                    champion_rect,
                                    CornerRadius::same(7),
                                    theme::blend(bg, accent, 40),
                                );
                            }
                        }
                        // spells 21 竖排
                        ui.allocate_ui_with_layout(
                            Vec2::new(21.0, 46.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(21.0);
                                ui.spacing_mut().item_spacing.y = 3.0;
                                for spell in [
                                    self_participant.and_then(|participant| participant.spell1_id),
                                    self_participant.and_then(|participant| participant.spell2_id),
                                ] {
                                    let (slot, slot_response) =
                                        ui.allocate_exact_size(Vec2::splat(21.0), Sense::hover());
                                    let texture = if icons_visible {
                                        spell.and_then(|id| {
                                            assets_cache.get_by_id_with(
                                                ui.ctx(),
                                                AssetKind::Spell,
                                                id,
                                                catalog.spell_path(id),
                                            )
                                        })
                                    } else {
                                        None
                                    };
                                    match texture {
                                        Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                                        None => {
                                            ui.painter().rect_filled(
                                                slot,
                                                CornerRadius::same(4),
                                                theme::blend(bg, accent, 36),
                                            );
                                        }
                                    }
                                    slot_response.on_hover_text("召唤师技能");
                                }
                            },
                        );
                        // traits：3x2 21px（强化）或 2x1 竖排（符文），列宽 69 固定
                        ui.allocate_ui_with_layout(
                            Vec2::new(69.0, 46.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(69.0);
                                if augment_ids.is_empty() {
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    for perk in perks {
                                        let (slot, response) = ui
                                            .allocate_exact_size(Vec2::splat(21.0), Sense::hover());
                                        let texture = if icons_visible {
                                            assets_cache.get_by_id_with(
                                                ui.ctx(),
                                                AssetKind::Perk,
                                                perk,
                                                catalog.perk_path(perk),
                                            )
                                        } else {
                                            None
                                        };
                                        match texture {
                                            Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                                            None => {
                                                ui.painter().rect_filled(
                                                    slot,
                                                    CornerRadius::same(4),
                                                    theme::blend(bg, accent, 32),
                                                );
                                            }
                                        }
                                        if perk > 0 {
                                            response.on_hover_text(catalog.perk_name(perk));
                                        }
                                    }
                                } else {
                                    ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                                    for row_index in 0..2 {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 3.0;
                                            for column in 0..3 {
                                                let index = row_index * 3 + column;
                                                let (slot, response) = ui.allocate_exact_size(
                                                    Vec2::splat(21.0),
                                                    Sense::hover(),
                                                );
                                                let augment_id =
                                                    self_participant.and_then(|participant| {
                                                        augment_at(participant, index)
                                                    });
                                                let texture = if icons_visible {
                                                    augment_id.and_then(|id| {
                                                        fetch_augment_texture(
                                                            ui,
                                                            assets_cache,
                                                            catalog,
                                                            augment_catalog,
                                                            id,
                                                        )
                                                    })
                                                } else {
                                                    None
                                                };
                                                paint_augment_slot(
                                                    ui,
                                                    slot,
                                                    texture.as_ref(),
                                                    augment_id.and_then(|id| {
                                                        augment_tone(catalog, augment_catalog, id)
                                                    }),
                                                    theme::blend(bg, accent, 32),
                                                );
                                                if let Some(id) = augment_id {
                                                    let label = augment_catalog
                                                        .get(&(id as u64))
                                                        .map(|info| info.name.clone())
                                                        .unwrap_or_else(|| format!("强化 #{id}"));
                                                    response.on_hover_text(label);
                                                }
                                            }
                                        });
                                    }
                                }
                            },
                        );
                        // combat 104：KDA 18 / KDA ratio 12 accent
                        ui.allocate_ui_with_layout(
                            Vec2::new(104.0, 46.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(104.0);
                                ui.add_space(3.0);
                                ui.label(
                                    RichText::new(kda_text(row))
                                        .font(theme::bold(18.0))
                                        .color(p.text),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(format!("KDA {}", kda_ratio(row)))
                                        .font(theme::bold(12.0))
                                        .color(card_colors.kda),
                                );
                            },
                        );
                        // participation 58：参团率 11 + 70% 17w900
                        ui.allocate_ui_with_layout(
                            Vec2::new(58.0, 46.0),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.set_min_width(58.0);
                                ui.add_space(3.0);
                                ui.label(
                                    RichText::new("参团率")
                                        .font(theme::font(11.0))
                                        .color(p.text_secondary),
                                );
                                ui.label(
                                    RichText::new(participation_text(
                                        self_participant,
                                        team_kills_for(detail, self_participant),
                                    ))
                                    .font(theme::bold(17.0))
                                    .color(p.text),
                                );
                            },
                        );
                        // D：装备整排进入主行（英雄/技能/海克斯/战绩/装备同一行）。
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            for item in self_participant
                                .and_then(|participant| participant.items)
                                .unwrap_or([0; 7])
                            {
                                let (slot, slot_response) =
                                    ui.allocate_exact_size(Vec2::splat(25.0), Sense::hover());
                                first_item_rect.get_or_insert(slot);
                                let texture = if icons_visible {
                                    assets_cache.get_by_id_with(
                                        ui.ctx(),
                                        AssetKind::Item,
                                        item,
                                        catalog.item_path(item),
                                    )
                                } else {
                                    None
                                };
                                match texture {
                                    Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                                    None => {
                                        ui.painter().rect_filled(
                                            slot,
                                            CornerRadius::same(4),
                                            theme::blend(bg, accent, 34),
                                        );
                                    }
                                }
                                if item > 0 {
                                    slot_response.on_hover_text(format!("装备 #{item}"));
                                }
                            }
                        });
                    });
                    let tags = achievement_tags(detail, self_participant, dark);
                    if let Some(first_item) = first_item_rect.filter(|_| !tags.is_empty()) {
                        // 以装备的实际位置为锚点，标签的高度不参与主行布局。
                        let tags_start = first_item.left_bottom() + Vec2::new(0.0, 5.0);
                        let mut tags_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt("achievement_tags")
                                .max_rect(egui::Rect::from_min_max(tags_start, ui.max_rect().max))
                                .layout(Layout::left_to_right(Align::Min)),
                        );
                        tags_ui.spacing_mut().item_spacing.x = 8.0;
                        for (tag, color) in tags {
                            egui::Frame::new()
                                .fill(theme::tint(color, 26))
                                .stroke(Stroke::new(1.0, theme::tint(color, 71)))
                                .corner_radius(CornerRadius::same(255))
                                .inner_margin(Margin::symmetric(6, 2))
                                .show(&mut tags_ui, |ui| {
                                    ui.label(
                                        RichText::new(tag).font(theme::bold(11.0)).color(color),
                                    );
                                });
                        }
                    }
                },
            );
            ui.add_space(12.0);
            sea_badge(ui, p, row.queue_id, sea_score);
            ui.add_space(12.0);
            // 4) teams-strip：蓝/红两队各 5 个 26px 头像，gap4/6
            ui.allocate_ui_with_layout(
                Vec2::new(teams_width, 75.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_width(teams_width);
                    // 两行 24px、行间 gap6；在 75 高列内垂直居中 (75-24*2-6)/2 ≈ 10。
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let participants = detail
                        .map(|detail| detail.participants.as_slice())
                        .unwrap_or(&[]);
                    for team_id in [100_i64, 200_i64] {
                        let mut team_players: Vec<&ParticipantDetail> = participants
                            .iter()
                            .filter(|participant| participant.team_id == team_id)
                            .collect();
                        team_players.sort_by_key(|participant| participant.participant_id);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for index in 0..5 {
                                let participant = team_players.get(index).copied();
                                if let Some(query) = draw_player_slot(
                                    ui,
                                    participant,
                                    assets_cache,
                                    self_puuid,
                                    p,
                                    icons_visible,
                                ) {
                                    hovered_player = Some(query);
                                }
                            }
                        });
                    }
                },
            );
            ui.add_space(12.0);
            // 5) chevron 26
            ui.allocate_ui_with_layout(
                Vec2::new(26.0, 75.0),
                Layout::top_down(Align::Center),
                |ui| {
                    // 箭头与卡高同一水平中线：(75-16)/2 ≈ 29。
                    ui.add_space(29.0);
                    ui.label(
                        RichText::new(
                            if state.expanded.as_deref() == Some(row.match_id.as_str()) {
                                "︿"
                            } else {
                                "﹀"
                            },
                        )
                        .font(theme::bold(16.0))
                        .color(if hovered {
                            p.text_secondary
                        } else {
                            p.text_tertiary
                        }),
                    );
                },
            );
        });
    });
    let response = ui.interact(
        frame_response.response.rect,
        ui.scope_id().with(("rp-mh-row", row.id)),
        Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let clicked_player =
        hovered_player.filter(|_| response.clicked() && response.interact_pointer_pos().is_some());
    if let Some(query) = clicked_player {
        actions.push(Action::LookupSummoner(query));
    } else if response.clicked() {
        state.rune_expanded = None;
        if state.expanded.as_deref() == Some(row.match_id.as_str()) {
            // 再点当前展开卡：只收起，不滑动。
            state.expanded = None;
            state.pin_target = None;
        } else {
            begin_pin(state, Some(row.match_id.clone()));
            ui.ctx().request_repaint();
        }
    }
    frame_response.response.rect
}

#[allow(clippy::too_many_arguments)]
fn expanded_detail(
    ui: &mut Ui,
    p: &Palette,
    row: &MatchRecordRow,
    state: &mut MatchHistoryUiState,
    actions: &mut Vec<Action>,
    detail: Option<&MatchDetail>,
    detail_fetch: DetailFetchState,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
) {
    let augment_catalog = state.augment_catalog.clone();
    // 旧版 inline-match-detail：margin-top 8、padding 10、radius 8、暗底（rgba(12,18,28,0.68)）。
    // 旧实测展开卡 x296..1342，与 history-shell 内容同宽（shell padding18 已提供左右 18）；
    // 故 panel 直接铺满 shell 内容宽，不再额外左右各缩 20。
    ui.add_space(8.0);
    // A：panel 外缘与列表卡对齐（卡 fill x296..1342，shell 内容宽 1048 → 减 2px）。
    // The profile and match rows have an intrinsic minimum width. Do not
    // let them push the RP controls outside the visible scroll viewport.
    let available = if state.detail_tab == DetailTab::Rp {
        ui.available_width()
            .min(ui.clip_rect().right() - ui.next_widget_position().x - 32.)
    } else {
        ui.available_width()
    };
    let detail_width = (available - 2.0).clamp(320.0, 1342.0);
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(detail_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                // 旧版 .inline-match-detail 暗底 = rgba(12,18,28,0.68) 叠在页面底上
                // → 旧图实测 (17,21,29)；表体再叠 rgba(255,255,255,0.035) = (25,29,37)。
                let (panel_fill, panel_border) = if ui.visuals().dark_mode {
                    (
                        theme::blend(p.panel, Color32::from_rgb(12, 18, 28), 168),
                        p.border,
                    )
                } else {
                    (
                        theme::blend(p.card, Color32::from_rgb(246, 249, 253), 240),
                        Color32::from_rgba_unmultiplied(24, 35, 54, 31),
                    )
                };
                egui::Frame::new()
                    .fill(panel_fill)
                    .stroke(Stroke::new(1.0, panel_border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let ranked_row = is_ranked_row(row);
                        let mut tabs: Vec<(DetailTab, &str)> = vec![(DetailTab::Overview, "总览")];
                        let sea_row = row.queue_id == Some(2400);
                        if ranked_row || sea_row {
                            tabs.push((DetailTab::Rp, "RP指数"));
                        }
                        tabs.push((DetailTab::Runes, "符文"));
                        if ranked_row {
                            tabs.push((DetailTab::Chart, "线图"));
                        }
                        ui.horizontal(|ui| {
                            // 旧版 .inline-detail-tabs：gap 6；tab 高 28、padding 0 12、radius 6、12px/700。
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.spacing_mut().button_padding = Vec2::new(12.0, 0.0);
                            for (tab, label) in tabs {
                                let active = state.detail_tab == tab;
                                let (fill, stroke_color, text_color) = if active {
                                    (
                                        theme::blend(p.card, p.accent, 14),
                                        theme::tint(p.accent, 97),
                                        p.accent,
                                    )
                                } else {
                                    (
                                        theme::blend(p.card, Color32::from_rgb(124, 139, 164), 8),
                                        Color32::from_rgba_unmultiplied(124, 139, 164, 41),
                                        p.text_secondary,
                                    )
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(label)
                                                .font(theme::bold(12.0))
                                                .color(text_color),
                                        )
                                        .fill(fill)
                                        .stroke(Stroke::new(1.0, stroke_color))
                                        .corner_radius(CornerRadius::same(6))
                                        .min_size(Vec2::new(0.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    if state.detail_tab != tab {
                                        state.rune_initialized = false;
                                        state.rune_expanded = None;
                                    }
                                    state.detail_tab = tab;
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                // 旧版 .postgame-ai-action：高 28、padding 0 11、12px/800、
                                // accent 9.5% 底 + 24% 边；右侧顺序 赛后复盘 → 夸夸机。
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.spacing_mut().button_padding = Vec2::new(11.0, 0.0);
                                let action_fill = theme::blend(p.card, p.accent, 10);
                                let action_stroke = theme::tint(p.accent, 61);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("夸夸机")
                                                .font(theme::bold(12.0))
                                                .color(p.text),
                                        )
                                        .fill(action_fill)
                                        .stroke(Stroke::new(1.0, action_stroke))
                                        .corner_radius(CornerRadius::same(6))
                                        .min_size(Vec2::new(0.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    actions.push(Action::ShowToast(
                                        "夸夸机待迁移（FEATURES）".to_owned(),
                                    ));
                                }
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("赛后复盘")
                                                .font(theme::bold(12.0))
                                                .color(p.text),
                                        )
                                        .fill(action_fill)
                                        .stroke(Stroke::new(1.0, action_stroke))
                                        .corner_radius(CornerRadius::same(6))
                                        .min_size(Vec2::new(0.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    actions.push(Action::ShowToast(
                                        "赛后复盘待迁移（FEATURES）".to_owned(),
                                    ));
                                }
                            });
                        });
                        ui.add_space(10.0);
                        let Some(detail) = detail else {
                            egui::Frame::new()
                                .fill(p.elevated)
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(16, 24))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new(match detail_fetch {
                                                DetailFetchState::Loading => {
                                                    "正在加载完整对局详情…"
                                                }
                                                DetailFetchState::Failed => {
                                                    "完整对局详情加载失败。"
                                                }
                                                DetailFetchState::Idle => "暂无可读对局详情。",
                                            })
                                            .font(theme::font(12.0))
                                            .color(p.text_tertiary),
                                        );
                                    });
                                });
                            return;
                        };
                        if detail.source
                            == rp_store::legacy_match_detail::MatchDetailSource::MatchSummary
                        {
                            ui.label(
                                RichText::new(match detail_fetch {
                                    DetailFetchState::Loading => {
                                        "正在加载完整对局详情，先显示列表中的基础数据。"
                                    }
                                    DetailFetchState::Failed => {
                                        "完整详情加载失败，已显示列表中的基础数据。"
                                    }
                                    DetailFetchState::Idle => "当前显示列表中的基础数据。",
                                })
                                .font(theme::font(11.0))
                                .color(p.text_tertiary),
                            );
                            ui.add_space(4.0);
                        }
                        if !ranked_row
                            && (state.detail_tab == DetailTab::Chart
                                || (!sea_row && state.detail_tab == DetailTab::Rp))
                        {
                            state.detail_tab = DetailTab::Overview;
                        }
                        // RESUME：详情自然高度，不做内部滚动/高度包装；整页只保留外层一根滚动条。
                        ui.set_width(ui.available_width());
                        detail_tab_body(
                            ui,
                            row,
                            p,
                            state,
                            detail,
                            catalog,
                            assets_cache,
                            self_puuid,
                            &augment_catalog,
                            actions,
                        );
                        // 素材缓存 LRU 只有 ~180 条：行内表格的强化/装备/双召如果在本帧很早请求，
                        // 会被后面的头像/装备挤出缓存，异步结果回来时条目已不存在 → 永远显示空槽。
                        // 这里在绘制完成后再“补请求”一遍详情用到的图标（本帧最后入队，下一帧优先命中）。
                        prefetch_detail_assets(ui, assets_cache, detail, catalog, &augment_catalog);
                    });
            },
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn detail_tab_body(
    ui: &mut Ui,
    row: &MatchRecordRow,
    p: &Palette,
    state: &mut MatchHistoryUiState,
    detail: &MatchDetail,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    augment_catalog: &HashMap<u64, AugmentInfo>,
    actions: &mut Vec<Action>,
) {
    match state.detail_tab {
        DetailTab::Overview => overview_tab(
            state.sea_game.as_deref(),
            ui,
            p,
            detail,
            catalog,
            assets_cache,
            self_puuid,
            augment_catalog,
            actions,
        ),
        DetailTab::Runes => runes_tab(
            ui,
            p,
            state,
            detail,
            catalog,
            assets_cache,
            self_puuid,
            augment_catalog,
        ),
        DetailTab::Rp if row.queue_id == Some(2400) => {
            let current = find_self_participant(detail, self_puuid, row).map(|q| q.participant_id);
            super::rp_panel::sea(
                ui,
                p,
                assets_cache,
                detail,
                state.sea_game.as_deref(),
                current,
                &mut state.sea_selected,
            );
        }
        DetailTab::Rp | DetailTab::Chart => {
            let show_rp = state.detail_tab == DetailTab::Rp;
            let current = find_self_participant(detail, self_puuid, row)
                .and_then(|q| u64::try_from(q.participant_id).ok());
            if !ranked_charts::show(
                ui,
                p,
                &mut state.ranked_charts,
                detail,
                current,
                show_rp,
                assets_cache,
            ) {
                timeline_placeholder(ui, p, show_rp);
            }
        }
    }
}

/// 详情图标补请求（见 expanded_detail 内注释）：只入队，不绘制。
fn prefetch_detail_assets(
    ui: &Ui,
    assets_cache: &mut crate::asset_cache::AssetCache,
    detail: &MatchDetail,
    catalog: &GameCatalog,
    augment_catalog: &HashMap<u64, AugmentInfo>,
) {
    for participant in &detail.participants {
        if let Some(id) = participant.champion_id.filter(|id| *id > 0) {
            let _ = assets_cache.get_by_id(ui.ctx(), AssetKind::Champion, id);
        }
        for id in [participant.spell1_id, participant.spell2_id]
            .into_iter()
            .flatten()
        {
            let _ =
                assets_cache.get_by_id_with(ui.ctx(), AssetKind::Spell, id, catalog.spell_path(id));
        }
        let augments = participant.augments.clone().unwrap_or_default();
        if augments.is_empty() {
            for perk in participant.perks.unwrap_or([0; 6]).into_iter().chain(
                [participant.perk_primary_style, participant.perk_sub_style]
                    .into_iter()
                    .flatten(),
            ) {
                let _ = assets_cache.get_by_id_with(
                    ui.ctx(),
                    AssetKind::Perk,
                    perk,
                    catalog.perk_path(perk),
                );
            }
        } else {
            for augment in augments {
                let path = augment_asset_path(catalog, augment_catalog, augment);
                let _ = assets_cache.get_by_id_with(
                    ui.ctx(),
                    AssetKind::Augment,
                    augment,
                    path.as_deref(),
                );
            }
        }
        for item in participant.items.unwrap_or([0; 7]) {
            if item > 0 {
                let _ = assets_cache.get_by_id_with(
                    ui.ctx(),
                    AssetKind::Item,
                    item,
                    catalog.item_path(item),
                );
            }
        }
    }
}

/// 战绩查询（他人）复用同一份行内对局详情：入口只传合成后的 MatchRecordRow 与本地详情。
/// 缺详情时由 expanded_detail 显示旧版兜底文案（不伪造）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_shared_match_detail(
    ui: &mut Ui,
    p: &Palette,
    row: &MatchRecordRow,
    state: &mut MatchHistoryUiState,
    actions: &mut Vec<Action>,
    detail: Option<&MatchDetail>,
    detail_fetch: DetailFetchState,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
) {
    ensure_augment_catalog(state);
    expanded_detail(
        ui,
        p,
        row,
        state,
        actions,
        detail,
        detail_fetch,
        catalog,
        assets_cache,
        self_puuid,
    );
}

/// 对局缺少可绘制的时间线时保留空态。
fn timeline_placeholder(ui: &mut Ui, p: &Palette, rp: bool) {
    egui::Frame::new()
        .fill(theme::tint(Color32::WHITE, 9))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(14, 18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                let (title, body) = if rp {
                    (
                        "RP 数据不足",
                        "仅支持 10 分钟以上、完整五路对位且有时间线的排位对局",
                    )
                } else {
                    ("暂无时间线数据", "该场对局没有可用的时间线数据。")
                };
                ui.label(RichText::new(title).font(theme::bold(13.0)).color(p.text));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(body)
                        .font(theme::font(11.0))
                        .color(p.text_secondary),
                );
            });
        });
}

/// 旧版总览表列宽（旧 CSS grid 权重 1.55/0.62/0.7/0.7/0.32/0.38/(视野 0.38)/0.9，gap 8，行左右 padding 10）。
#[derive(Clone, Copy)]
struct TableColumns {
    player: f32,
    kda: f32,
    damage: f32,
    taken: f32,
    cs: f32,
    gold: f32,
    vision: Option<f32>,
    items: f32,
}

impl TableColumns {
    /// 旧图（1395×800）实测列宽：详情内滚条占位后内容宽 994、gap 8、行左右 padding 10。
    /// 无视野：PLAYER/KDA/伤害/承伤/补刀/金币/装备 = 286/113/129/128/59/70/161；
    /// 有视野（排位）：263/104/119/118/54/65/64(视野)/151。
    /// 目标表头文字左缘：旧实测 KDA611/伤害732/承伤869/补刀1005/金币1072/装备1150。
    fn new(width: f32, with_vision: bool) -> Self {
        const REF_NO_VISION: [f32; 7] = [285.0, 113.0, 129.0, 128.0, 59.0, 70.0, 162.0];
        const REF_VISION: [f32; 8] = [263.0, 104.0, 119.0, 118.0, 54.0, 65.0, 64.0, 151.0];
        // 调用方 width = 内容宽 + 左右 padding 20；参考内容宽 994（已含滚条占位）。
        let content = (width - 20.0).max(280.0);
        let reference: &[f32] = if with_vision {
            &REF_VISION
        } else {
            &REF_NO_VISION
        };
        let gap = 8.0_f32;
        let gaps = gap * (reference.len() as f32 - 1.0);
        let available = (content - gaps).max(120.0);
        let ref_sum: f32 = reference.iter().sum();
        let scale = available / ref_sum;
        let mut widths = vec![0.0_f32; reference.len()];
        let mut used = 0.0_f32;
        for index in 0..reference.len() - 1 {
            widths[index] = reference[index] * scale;
            used += widths[index];
        }
        let last = reference.len() - 1;
        widths[last] = (available - used).max(reference[last] * 0.5);
        let mut columns = TableColumns {
            player: widths[0],
            kda: widths[1],
            damage: widths[2],
            taken: widths[3],
            cs: widths[4],
            gold: widths[5],
            vision: None,
            items: widths[last],
        };
        if with_vision {
            columns.vision = Some(widths[6]);
        }
        columns
    }

    const GAP: f32 = 8.0;
}

#[derive(Clone, Copy, Default)]
struct MetricMax {
    damage: i64,
    taken: i64,
    gold: i64,
    kills: i64,
    deaths: i64,
    assists: i64,
}

#[derive(Clone, Copy)]
enum TopIcon {
    Damage,
    Taken,
    Gold,
}

fn player_score(g: &rp_client::bp_strength::SeaGame, p: &ParticipantDetail) -> Option<f64> {
    sea_player(g, p).map(|q| q.score())
}
pub(super) fn sea_player<'a>(
    g: &'a rp_client::bp_strength::SeaGame,
    p: &ParticipantDetail,
) -> Option<&'a rp_client::bp_strength::SeaPlayer> {
    if let Some(uid) = p.puuid.as_deref().filter(|s| !s.is_empty()) {
        return g.player(uid);
    }
    let mut same = g
        .players
        .values()
        .filter(|q| q.team_id == p.team_id && Some(q.champion_id) == p.champion_id);
    let first = same.next()?;
    same.next().is_none().then_some(first)
}
pub(super) fn score_text(score: Option<f64>) -> String {
    score
        .map(|x| format!("{x:.1}"))
        .unwrap_or_else(|| "—".into())
}
pub(super) fn score_color(p: &Palette, score: Option<f64>, dark: bool) -> Color32 {
    match score {
        Some(x) if x >= 9. => {
            if dark {
                Color32::from_rgb(255, 196, 85)
            } else {
                Color32::from_rgb(157, 87, 0)
            }
        }
        Some(x) if x >= 8. => {
            if dark {
                Color32::from_rgb(60, 224, 165)
            } else {
                Color32::from_rgb(0, 115, 86)
            }
        }
        Some(_) => p.text,
        None => p.text_secondary,
    }
}
pub(crate) fn sea_badge(ui: &mut Ui, p: &Palette, queue: Option<i64>, score: Option<f64>) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(74., 75.), Sense::hover());
    if queue != Some(2400) || !ui.is_rect_visible(rect) {
        return;
    }
    let color = score_color(p, score, ui.visuals().dark_mode);
    ui.painter().text(
        rect.center() - Vec2::new(0., 13.),
        egui::Align2::CENTER_CENTER,
        "RP 指数",
        theme::bold(11.),
        p.text_secondary,
    );
    ui.painter().text(
        rect.center() + Vec2::new(0., 8.),
        egui::Align2::CENTER_CENTER,
        score_text(score),
        theme::bold(21.),
        color,
    );
    response.on_hover_text(if score.is_some() {
        "海斗单局表现 · 0 到 10 分，按英雄、出装和对局时长校准"
    } else {
        "暂无法评分。短局、重开或数据不完整时不计分。"
    });
}

fn player_query(participant: &ParticipantDetail) -> Option<String> {
    let game_name = participant.game_name.as_deref()?.trim();
    let tag_line = participant.tag_line.as_deref()?.trim();
    if game_name.is_empty() || tag_line.is_empty() {
        return None;
    }
    Some(format!("{game_name}#{tag_line}"))
}

pub(super) fn player_display_name(participant: &ParticipantDetail) -> String {
    let name = player_query(participant)
        .or_else(|| participant.full_name.clone())
        .unwrap_or_else(|| format!("未知玩家 {}", participant.participant_id));
    // 隐私模式：对局详情参与者名按 participant.puuid 掩码（hover 文案也走这里）。
    crate::privacy::mask_display(&name, participant.puuid.as_deref())
}

/// 强化图标路径：优先 GameCatalog（cherry-augments.json 的 iconPath），
/// 老代码里 catalog 请求的是旧路径 augments.json（404），所以再用本地数据包的 iconSmall 兜底。
fn augment_asset_path(
    catalog: &GameCatalog,
    augments: &HashMap<u64, AugmentInfo>,
    id: i64,
) -> Option<String> {
    if let Some(path) = catalog.augment_path(id) {
        return Some(path.to_owned());
    }
    let info = augments.get(&(id as u64))?;
    let icon = info.icon_small.as_deref()?.trim();
    if icon.is_empty() {
        return None;
    }
    // 旧版 LCU 资源：Cherry 为 1xxx 强化，Kiwi（海斗）为 2xxx 强化。
    let family = if id as u64 >= 2000 { "Kiwi" } else { "Cherry" };
    Some(format!(
        "/lol-game-data/assets/ASSETS/UX/{family}/Augments/Icons/{icon}"
    ))
}

fn fetch_augment_texture(
    ui: &Ui,
    assets_cache: &mut crate::asset_cache::AssetCache,
    catalog: &GameCatalog,
    augments: &HashMap<u64, AugmentInfo>,
    id: i64,
) -> Option<egui::TextureHandle> {
    let path = augment_asset_path(catalog, augments, id);
    assets_cache.get_by_id_with(ui.ctx(), AssetKind::Augment, id, path.as_deref())
}

fn augment_rarity_color(rarity: u8) -> Color32 {
    // 旧版 main.css augment-rarity-* 边框色：silver/gold/prismatic/bronze。
    match rarity {
        1 => Color32::from_rgb(198, 211, 226),
        2 => Color32::from_rgb(220, 174, 82),
        3 => Color32::from_rgb(218, 157, 255),
        4 => Color32::from_rgb(187, 124, 70),
        _ => Color32::from_rgb(124, 139, 164),
    }
}

fn augment_at(participant: &ParticipantDetail, index: usize) -> Option<i64> {
    match participant.augment_slots.as_ref() {
        Some(slots) => slots.get(index).copied().flatten(),
        None => participant.augments.as_ref()?.get(index).copied(),
    }
}

/// 强化可见 id（供总览强化 strip / 符文页行与列表使用；ui 不要自行硬编码 4/6）：
/// 按 playerAugment1..6 原始槽序返回**全部非空**强化（4/5/6 均保留），中间空槽不移动位置。
/// 卡片 3x2 网格的固定槽位请用 augment_at(participant, index)。
pub(crate) fn augment_display_ids(participant: &ParticipantDetail) -> Vec<i64> {
    let mut ids = Vec::new();
    if let Some(slots) = participant.augment_slots.as_ref() {
        for slot in slots.iter().flatten() {
            ids.push(*slot);
        }
    } else if let Some(augments) = participant.augments.as_ref() {
        ids.extend(augments.iter().copied());
    }
    ids
}

fn augment_tone(catalog: &GameCatalog, local: &HashMap<u64, AugmentInfo>, id: i64) -> Option<u8> {
    catalog.augment_rarity_tone(id).or_else(|| {
        let rarity = local.get(&u64::try_from(id).ok()?)?.rarity;
        // 本地数据包使用 0/1/2，素材目录使用 1/2/3。
        (rarity <= 2).then(|| rarity + 1)
    })
}

fn paint_augment_slot(
    ui: &Ui,
    slot: egui::Rect,
    texture: Option<&egui::TextureHandle>,
    tone: Option<u8>,
    neutral_fill: Color32,
) {
    // 旧版 main.css 的银、金、棱彩和铜强化槽配色。
    let rgba = Color32::from_rgba_unmultiplied;
    let (fill, border, inner) = match tone {
        Some(1) => (
            rgba(53, 60, 73, 211),
            rgba(198, 211, 226, 199),
            rgba(236, 242, 248, 41),
        ),
        Some(2) => (
            rgba(72, 52, 24, 214),
            rgba(220, 174, 82, 219),
            rgba(244, 202, 112, 41),
        ),
        Some(3) => (
            rgba(67, 38, 100, 217),
            rgba(218, 157, 255, 214),
            rgba(255, 183, 233, 41),
        ),
        Some(4) => (
            rgba(63, 39, 24, 214),
            rgba(187, 124, 70, 209),
            rgba(230, 155, 92, 36),
        ),
        _ => (neutral_fill, rgba(124, 139, 164, 36), Color32::TRANSPARENT),
    };
    let rounding = CornerRadius::same(4);
    ui.painter().rect_filled(slot, rounding, fill);
    if let Some(texture) = texture {
        draw_icon(ui, texture, slot.shrink(1.0), 1.0);
    }
    ui.painter().rect_stroke(
        slot,
        rounding,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if inner != Color32::TRANSPARENT {
        ui.painter().rect_stroke(
            slot.shrink(1.0),
            CornerRadius::same(3),
            Stroke::new(1.0, inner),
            egui::StrokeKind::Inside,
        );
    }
}

fn is_ranked_detail(detail: &MatchDetail) -> bool {
    if matches!(detail.queue_id, Some(420) | Some(440)) {
        return true;
    }
    detail
        .queue_name
        .as_deref()
        .map(|name| {
            name.contains("单双排")
                || name.contains("灵活组排")
                || name.to_ascii_uppercase().contains("RANKED")
        })
        .unwrap_or(false)
}

fn is_ranked_row(row: &MatchRecordRow) -> bool {
    if matches!(row.queue_id, Some(420) | Some(440)) {
        return true;
    }
    row.queue_name
        .as_deref()
        .map(|name| {
            name.contains("单双排")
                || name.contains("灵活组排")
                || name.to_ascii_uppercase().contains("RANKED")
        })
        .unwrap_or(false)
}

fn team_bottom_border(ui: &Ui, p: &Palette, rect: egui::Rect) {
    let color = if ui.visuals().dark_mode {
        theme::tint(p.border, 120)
    } else {
        Color32::from_rgba_unmultiplied(124, 139, 164, 31)
    };
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.bottom()),
            egui::pos2(rect.right(), rect.bottom()),
        ],
        Stroke::new(1.0, color),
    );
}

#[allow(clippy::too_many_arguments)]
fn overview_tab(
    sea: Option<&rp_client::bp_strength::SeaGame>,
    ui: &mut Ui,
    p: &Palette,
    detail: &MatchDetail,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    augments: &HashMap<u64, AugmentInfo>,
    actions: &mut Vec<Action>,
) {
    let ranked = is_ranked_detail(detail);
    let with_vision = ranked
        && detail
            .participants
            .iter()
            .any(|participant| participant.vision_score.unwrap_or(0) > 0);
    let is_sea = detail.queue_id == Some(2400) || sea.is_some();
    let columns = TableColumns::new(ui.available_width(), with_vision || is_sea);
    let maxes = MetricMax {
        damage: max_metric(detail, |participant| participant.damage_to_champions).unwrap_or(0),
        taken: max_metric(detail, |participant| participant.damage_taken).unwrap_or(0),
        gold: max_metric(detail, |participant| participant.gold_earned).unwrap_or(0),
        kills: max_metric(detail, |participant| participant.kills).unwrap_or(0),
        deaths: max_metric(detail, |participant| participant.deaths).unwrap_or(0),
        assists: max_metric(detail, |participant| participant.assists).unwrap_or(0),
    };
    let mut teams: Vec<&rp_store::legacy_match_detail::TeamDetail> = detail.teams.iter().collect();
    teams.sort_by_key(|team| team.team_id);
    for (index, team) in teams.iter().enumerate() {
        if index > 0 {
            ui.add_space(10.0);
        }
        team_table(
            is_sea,
            sea,
            ui,
            p,
            team,
            detail,
            &columns,
            &maxes,
            ranked,
            catalog,
            assets_cache,
            self_puuid,
            augments,
            actions,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn team_table(
    is_sea: bool,
    sea: Option<&rp_client::bp_strength::SeaGame>,
    ui: &mut Ui,
    p: &Palette,
    team: &rp_store::legacy_match_detail::TeamDetail,
    detail: &MatchDetail,
    columns: &TableColumns,
    maxes: &MetricMax,
    ranked: bool,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    augments: &HashMap<u64, AugmentInfo>,
    actions: &mut Vec<Action>,
) {
    let dark = ui.visuals().dark_mode;
    let fill = theme::tint(Color32::WHITE, if dark { 9 } else { 189 });
    let border = if dark {
        p.border
    } else {
        Color32::from_rgba_unmultiplied(124, 139, 164, 36)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            let header = egui::Frame::new()
                .inner_margin(Margin {
                    left: 10,
                    right: 10,
                    // 旧图：列标签文字 y244–252、首行伤害条中心 294；此前标签 y254 起，
                    // 队伍头上下 padding 8→3 整体上移 10px 对齐（实测 244/294.5）。
                    top: 3,
                    bottom: 3,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let win = team.win == Some(true);
                    // 旧图实测：队伍标题为浅色（text-primary），不是胜负色。
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                if win { "胜利" } else { "失败" },
                                if team.team_id == 100 {
                                    "蓝色方"
                                } else {
                                    "红色方"
                                }
                            ))
                            .font(theme::bold(12.0))
                            .color(p.text),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{}/{}/{}",
                                team.kills.unwrap_or(0),
                                team.deaths.unwrap_or(0),
                                team.assists.unwrap_or(0)
                            ))
                            .font(theme::font(12.0))
                            .color(p.text_secondary),
                        );
                        if ranked {
                            if let Some(objectives) = team.objectives.as_ref() {
                                for (label, value) in [
                                    ("塔", objectives.turret_kills),
                                    ("龙", objectives.dragon_kills),
                                    ("男爵", objectives.baron_kills),
                                    ("先锋", objectives.herald_kills),
                                    ("虫", objectives.void_grub_kills),
                                ] {
                                    if let Some(value) = value.filter(|value| *value > 0) {
                                        ui.label(
                                            RichText::new(format!("{label}{value}"))
                                                .font(theme::font(10.5))
                                                .color(p.text_tertiary),
                                        );
                                    }
                                }
                            }
                        }
                    });
                });
            team_bottom_border(ui, p, header.response.rect);

            let labels = egui::Frame::new()
                .inner_margin(Margin {
                    left: 10,
                    right: 10,
                    top: 5,
                    bottom: 5,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = TableColumns::GAP;
                        column_label(ui, "PLAYER", p, columns.player);
                        column_label(ui, "KDA", p, columns.kda);
                        column_label(ui, "伤害", p, columns.damage);
                        column_label(ui, "承伤", p, columns.taken);
                        column_label(ui, "补刀", p, columns.cs);
                        column_label(ui, "金币", p, columns.gold);
                        if let Some(vision) = columns.vision {
                            column_label(ui, if is_sea { "RP 指数" } else { "视野" }, p, vision);
                        }
                        column_label(ui, "装备", p, columns.items);
                    });
                });
            team_bottom_border(ui, p, labels.response.rect);

            let mut participants: Vec<&ParticipantDetail> = detail
                .participants
                .iter()
                .filter(|participant| participant.team_id == team.team_id)
                .collect();
            participants.sort_by_key(|participant| participant.participant_id);
            let last_index = participants.len().saturating_sub(1);
            for (row_index, participant) in participants.iter().enumerate() {
                team_row(
                    is_sea,
                    sea.and_then(|g| player_score(g, participant)),
                    ui,
                    p,
                    participant,
                    team_kills_for(Some(detail), Some(participant)),
                    maxes,
                    columns,
                    catalog,
                    assets_cache,
                    self_puuid,
                    augments,
                    actions,
                    row_index == last_index,
                );
            }
        });
}

fn column_label(ui: &mut Ui, text: &str, p: &Palette, width: f32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 16.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.label(
                RichText::new(text)
                    .font(theme::bold(10.0))
                    .color(p.text_tertiary),
            );
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn team_row(
    is_sea: bool,
    sea_score: Option<f64>,
    ui: &mut Ui,
    p: &Palette,
    participant: &ParticipantDetail,
    team_kills: Option<i64>,
    maxes: &MetricMax,
    columns: &TableColumns,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    augments: &HashMap<u64, AugmentInfo>,
    actions: &mut Vec<Action>,
    is_last: bool,
) {
    // 旧图（1395×800）实测：行距 50（伤害条中心 294/344/394/444/494）；行高 48 + 1px 分割。
    let height = 48.0_f32;
    let row_rect = egui::Rect::from_min_size(
        ui.next_widget_position(),
        Vec2::new(ui.available_width(), height),
    );
    let is_self = !self_puuid.is_empty() && participant.puuid.as_deref() == Some(self_puuid);
    if is_self {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(0), theme::tint(p.accent, 28));
        ui.painter().rect_filled(
            egui::Rect::from_min_size(row_rect.min, Vec2::new(2.0, height)),
            CornerRadius::same(0),
            p.accent,
        );
    } else if ui.rect_contains_pointer(row_rect) {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(0), theme::tint(p.accent, 20));
    }
    let visible = ui.is_rect_visible(row_rect);
    let content = egui::Frame::new()
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 5,
            bottom: 5,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // 旧图行距 50：行 fr 内容 37 + 上下 padding10 + 1px 分割 = 48；
            // 用 min_height 补到 50（内容顶部不动，只加行高）。
            ui.set_min_height(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = TableColumns::GAP;
                player_cell(
                    ui,
                    p,
                    participant,
                    columns.player,
                    catalog,
                    assets_cache,
                    augments,
                    visible,
                    is_self,
                );
                kda_cell(ui, p, participant, columns.kda, maxes, team_kills);
                metric_cell(
                    ui,
                    p,
                    compact_number(participant.damage_to_champions),
                    participant.damage_to_champions.unwrap_or(0) as f32
                        / maxes.damage.max(1) as f32,
                    participant.damage_to_champions.unwrap_or(0) == maxes.damage
                        && maxes.damage > 0,
                    TopIcon::Damage,
                    columns.damage,
                );
                metric_cell(
                    ui,
                    p,
                    compact_number(participant.damage_taken),
                    participant.damage_taken.unwrap_or(0) as f32 / maxes.taken.max(1) as f32,
                    participant.damage_taken.unwrap_or(0) == maxes.taken && maxes.taken > 0,
                    TopIcon::Taken,
                    columns.taken,
                );
                number_cell(
                    ui,
                    compact_number(participant.cs_total),
                    p,
                    columns.cs,
                    p.text_secondary,
                );
                let gold_top = participant.gold_earned.unwrap_or(0) == maxes.gold && maxes.gold > 0;
                gold_cell(ui, participant, columns.gold, gold_top);
                if let Some(vision) = columns.vision {
                    if is_sea {
                        number_cell(
                            ui,
                            score_text(sea_score),
                            p,
                            vision,
                            score_color(p, sea_score, ui.visuals().dark_mode),
                        );
                    } else {
                        number_cell(
                            ui,
                            participant.vision_score.unwrap_or(0).to_string(),
                            p,
                            vision,
                            p.text_secondary,
                        );
                    }
                }
                items_cell(
                    ui,
                    p,
                    participant,
                    columns.items,
                    catalog,
                    assets_cache,
                    visible,
                );
            });
        });
    if !is_last {
        team_bottom_border(ui, p, content.response.rect);
    }
    let response = ui.interact(
        row_rect,
        ui.scope_id()
            .with(("rp-mh-team-row", participant.participant_id)),
        Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        if let Some(query) = player_query(participant) {
            actions.push(Action::LookupSummoner(query));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn player_cell(
    ui: &mut Ui,
    p: &Palette,
    participant: &ParticipantDetail,
    width: f32,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    augments: &HashMap<u64, AugmentInfo>,
    visible: bool,
    is_self: bool,
) {
    // 旧版海克斯列：首个图标左缘固定（列宽按最多 6 格预留，实际数量由 store 提供）。
    // 名称长度/标签/数量都不改变图标起点；短 ID 留空、长 ID 截断+悬停全名。
    const CHAMPION: f32 = 30.0;
    const GAP: f32 = 6.0;
    const SPELLS: f32 = 15.0;
    const TRAITS: f32 = 15.0;
    const AUG_SLOT: f32 = 16.0;
    const AUG_GAP: f32 = 2.0;
    const MAX_AUGMENTS: usize = 6;
    // store helper：playerAugment1..6 原槽序、全部非空（4/5/6 保留，不截断）。
    let augment_ids: Vec<i64> = augment_display_ids(participant);
    let has_augments = !augment_ids.is_empty();
    let perks = perk_pair(Some(participant));
    let strip_width = MAX_AUGMENTS as f32 * AUG_SLOT + (MAX_AUGMENTS - 1) as f32 * AUG_GAP;
    let name_width = (width - CHAMPION - SPELLS - TRAITS - strip_width - GAP * 5.0).max(40.0);
    ui.allocate_ui_with_layout(
        Vec2::new(width, 30.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.spacing_mut().item_spacing.x = 0.0;
            let (champion_rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
            let champion_texture = if visible {
                participant
                    .champion_id
                    .filter(|id| *id > 0)
                    .and_then(|id| assets_cache.get_by_id(ui.ctx(), AssetKind::Champion, id))
            } else {
                None
            };
            match champion_texture {
                Some(texture) => draw_icon(ui, &texture, champion_rect, 1.0),
                None => {
                    ui.painter().rect_filled(
                        champion_rect,
                        CornerRadius::same(6),
                        theme::blend(p.card, p.text_tertiary, 24),
                    );
                }
            }
            // 旧版 .champion-level：头像右下角 14×14（min-width14、padding 1px 3px、9px 白字、
            // 深色半透明底、左上角 4px 圆角）。champion_level 由数据接线提供；无数据不画。
            if let Some(level) = participant.champion_level.filter(|level| *level > 0) {
                let text = level.to_string();
                let galley = ui
                    .painter()
                    .layout_no_wrap(text, theme::bold(9.0), Color32::WHITE);
                // 旧几何：头像右下角 14×14（offset 18 = 30px 头像 - 14px 角标 + 2px 图文内距）。
                let badge_width = 14.0_f32;
                let badge_height = 14.0_f32;
                let badge_rect = egui::Rect::from_min_max(
                    egui::pos2(
                        champion_rect.right() - badge_width,
                        champion_rect.bottom() - badge_height,
                    ),
                    champion_rect.right_bottom(),
                );
                ui.painter().rect_filled(
                    badge_rect,
                    CornerRadius {
                        nw: 4,
                        ne: 0,
                        sw: 0,
                        se: 0,
                    },
                    Color32::from_rgba_unmultiplied(0, 0, 0, 184),
                );
                ui.painter().galley(
                    egui::pos2(
                        badge_rect.center().x - galley.size().x / 2.0,
                        badge_rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    Color32::WHITE,
                );
            }
            // 召唤师技能（旧版 player-cell 里 15px 竖排两枚）。
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for spell in [participant.spell1_id, participant.spell2_id] {
                    let (slot, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                    let texture = if visible {
                        spell.and_then(|id| {
                            assets_cache.get_by_id_with(
                                ui.ctx(),
                                AssetKind::Spell,
                                id,
                                catalog.spell_path(id),
                            )
                        })
                    } else {
                        None
                    };
                    match texture {
                        Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                        None => {
                            ui.painter().rect_filled(
                                slot,
                                CornerRadius::same(4),
                                theme::blend(p.card, p.text_tertiary, 18),
                            );
                        }
                    }
                }
            });
            ui.add_space(GAP);
            // trait 列固定占位（无强化时显示 2 个符文；有强化也保留同一列宽，保证后续列起点一致）。
            if !has_augments {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for perk in perks {
                        let (slot, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                        let texture = if visible {
                            assets_cache.get_by_id_with(
                                ui.ctx(),
                                AssetKind::Perk,
                                perk,
                                catalog.perk_path(perk),
                            )
                        } else {
                            None
                        };
                        match texture {
                            Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                            None => {
                                ui.painter().rect_filled(
                                    slot,
                                    CornerRadius::same(4),
                                    theme::blend(p.card, p.text_tertiary, 18),
                                );
                            }
                        }
                    }
                });
            } else {
                ui.allocate_exact_size(Vec2::new(TRAITS, 30.0), Sense::hover());
            }
            ui.add_space(GAP);
            let name = player_display_name(participant);
            let name_chars = ((name_width / 12.0).floor() as usize).clamp(4, 14);
            ui.allocate_ui_with_layout(
                Vec2::new(name_width, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(name_width);
                    ui.add(
                        egui::Label::new(
                            RichText::new(truncate_player_name(&name, name_chars))
                                .font(theme::bold(12.0))
                                .color(if is_self { p.accent } else { p.text }),
                        )
                        .truncate(),
                    )
                    .on_hover_text(name);
                },
            );
            ui.add_space(GAP);
            if has_augments {
                ui.allocate_ui_with_layout(
                    Vec2::new(strip_width, 30.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(strip_width);
                        ui.spacing_mut().item_spacing.x = AUG_GAP;
                        for augment_id in &augment_ids {
                            let (slot, response) =
                                ui.allocate_exact_size(Vec2::splat(AUG_SLOT), Sense::hover());
                            let texture = if visible {
                                fetch_augment_texture(
                                    ui,
                                    assets_cache,
                                    catalog,
                                    augments,
                                    *augment_id,
                                )
                            } else {
                                None
                            };
                            let tone = augment_tone(catalog, augments, *augment_id);
                            paint_augment_slot(
                                ui,
                                slot,
                                texture.as_ref(),
                                tone,
                                theme::blend(p.card, p.text_tertiary, 16),
                            );
                            let label = augments
                                .get(&(*augment_id as u64))
                                .map(|info| info.name.clone())
                                .unwrap_or_else(|| format!("强化 #{augment_id}"));
                            response.on_hover_text(label);
                        }
                    },
                );
            }
        },
    );
}

fn kda_cell(
    ui: &mut Ui,
    p: &Palette,
    participant: &ParticipantDetail,
    width: f32,
    maxes: &MetricMax,
    team_kills: Option<i64>,
) {
    let [kill_color, death_color, assist_color, separator] = if ui.visuals().dark_mode {
        [
            Color32::from_rgb(0xef, 0x6f, 0x7a),
            Color32::from_rgb(0xf0, 0xc0, 0x5a),
            Color32::from_rgb(0x62, 0xd4, 0x9e),
            Color32::from_rgba_unmultiplied(255, 255, 255, 153),
        ]
    } else {
        [
            p.error,
            Color32::from_rgb(0x82, 0x5c, 0x15),
            p.success,
            p.text_tertiary,
        ]
    };
    let top_color = |value: i64, max: i64, color: Color32| {
        if max > 0 && value == max {
            color
        } else {
            p.text
        }
    };
    ui.allocate_ui_with_layout(Vec2::new(width, 30.0), Layout::top_down(Align::Min), |ui| {
        ui.set_min_width(width);
        ui.spacing_mut().item_spacing = Vec2::new(2.0, 3.0);
        ui.horizontal(|ui| {
            // 旧版 .player-kda-score gap:1px，斜杠继承 800 字重、text-secondary*0.75。
            ui.spacing_mut().item_spacing.x = 1.0;
            let kills = participant.kills.unwrap_or(0);
            let deaths = participant.deaths.unwrap_or(0);
            let assists = participant.assists.unwrap_or(0);
            ui.label(
                RichText::new(kills.to_string())
                    .font(theme::bold(12.0))
                    .color(top_color(kills, maxes.kills, kill_color)),
            );
            ui.label(RichText::new("/").font(theme::bold(12.0)).color(separator));
            ui.label(
                RichText::new(deaths.to_string())
                    .font(theme::bold(12.0))
                    .color(top_color(deaths, maxes.deaths, death_color)),
            );
            ui.label(RichText::new("/").font(theme::bold(12.0)).color(separator));
            ui.label(
                RichText::new(assists.to_string())
                    .font(theme::bold(12.0))
                    .color(top_color(assists, maxes.assists, assist_color)),
            );
        });
        ui.label(
            RichText::new(format!(
                "参团 {}",
                participation_text(Some(participant), team_kills)
            ))
            .font(theme::font(10.5))
            .color(p.text_secondary),
        );
    });
}

fn draw_top_icon(ui: &mut Ui, icon: TopIcon) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
    match icon {
        TopIcon::Damage => {
            let color = Color32::from_rgb(0xff, 0x7a, 0x45);
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(rect.center().x, rect.top() + 1.0),
                    egui::pos2(rect.right() - 1.0, rect.bottom() - 1.0),
                    egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        TopIcon::Taken => {
            let color = Color32::from_rgb(0x7b, 0xb7, 0xff);
            ui.painter()
                .rect_filled(rect.shrink(1.0), CornerRadius::same(3), color);
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                CornerRadius::same(3),
                Stroke::new(1.0, Color32::BLACK.gamma_multiply(0.35)),
                egui::StrokeKind::Inside,
            );
        }
        TopIcon::Gold => {
            let color = Color32::from_rgb(0xf0, 0xc0, 0x5a);
            ui.painter()
                .circle_filled(rect.center(), rect.width() * 0.45, color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn metric_cell(
    ui: &mut Ui,
    p: &Palette,
    text: String,
    ratio: f32,
    top: bool,
    icon: TopIcon,
    width: f32,
) {
    let bar_color = match icon {
        TopIcon::Damage => Color32::from_rgba_premultiplied(210, 87, 99, 199),
        TopIcon::Taken => Color32::from_rgba_premultiplied(92, 163, 234, 184),
        TopIcon::Gold => Color32::from_rgb(0xd7, 0xa6, 0x4b),
    };
    let track_color = if ui.visuals().dark_mode {
        theme::tint(p.border, 45)
    } else {
        Color32::from_rgba_unmultiplied(124, 139, 164, 31)
    };

    ui.allocate_ui_with_layout(Vec2::new(width, 30.0), Layout::top_down(Align::Min), |ui| {
        ui.set_min_width(width);
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(RichText::new(text).font(theme::bold(11.0)).color(p.text));
            if top {
                draw_top_icon(ui, icon);
            }
        });
        let track_width = (width * 0.74).max(24.0);
        let (track, _) = ui.allocate_exact_size(Vec2::new(track_width, 4.0), Sense::hover());
        ui.painter()
            .rect_filled(track, CornerRadius::same(2), track_color);
        let mut fill = track;
        fill.set_width(track.width() * ratio.clamp(0.0, 1.0));
        ui.painter()
            .rect_filled(fill, CornerRadius::same(2), bar_color);
    });
}

fn number_cell(ui: &mut Ui, text: String, p: &Palette, width: f32, color: Color32) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 30.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.label(RichText::new(text).font(theme::bold(11.0)).color(color));
            let _ = p;
        },
    );
}

fn gold_cell(ui: &mut Ui, participant: &ParticipantDetail, width: f32, top: bool) {
    let color = if ui.visuals().dark_mode {
        Color32::from_rgb(0xd7, 0xa6, 0x4b)
    } else {
        Color32::from_rgb(0x82, 0x5c, 0x15)
    };
    ui.allocate_ui_with_layout(
        Vec2::new(width, 30.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                RichText::new(compact_number(participant.gold_earned))
                    .font(theme::bold(11.0))
                    .color(color),
            );
            if top {
                draw_top_icon(ui, TopIcon::Gold);
            }
        },
    );
}

fn items_cell(
    ui: &mut Ui,
    p: &Palette,
    participant: &ParticipantDetail,
    width: f32,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    visible: bool,
) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 30.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.spacing_mut().item_spacing.x = 3.0;
            for item in participant.items.unwrap_or([0; 7]) {
                let (slot, response) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                let texture = if visible {
                    assets_cache.get_by_id_with(
                        ui.ctx(),
                        AssetKind::Item,
                        item,
                        catalog.item_path(item),
                    )
                } else {
                    None
                };
                match texture {
                    Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                    None => {
                        ui.painter().rect_filled(
                            slot,
                            CornerRadius::same(4),
                            theme::blend(p.card, p.text_tertiary, 16),
                        );
                    }
                }
                if item > 0 {
                    response.on_hover_text(format!("装备 #{item}"));
                }
            }
        },
    );
}

/// 旧版 utils/matchDetailMetrics.ts formatNumber（v1.6.1，151-164 行）：
/// 不小于 1e6 → toFixed(1) 后仅去尾部 ".0"；不小于 1e4 → toFixed(1) 去 ".0"；
/// 1e3..1e4 → toFixed(2) 去 ".0"；小于 1e3 原样。JS toFixed 为四舍五入（half-up），
/// 如 35250 → 35.3k、18953 → 19k、44001 → 44k。
fn js_to_fixed(value: f64, decimals: u32) -> String {
    let factor = 10f64.powi(decimals as i32);
    let rounded = (value * factor + 0.5).floor() / factor;
    format!("{rounded:.decimals$}", decimals = decimals as usize)
}

fn strip_dot_zero(text: String) -> String {
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

fn compact_number(value: Option<i64>) -> String {
    let Some(value) = value else {
        return "—".to_owned();
    };
    let value = value.max(0);
    if value >= 1_000_000 {
        format!(
            "{}m",
            strip_dot_zero(js_to_fixed(value as f64 / 1_000_000.0, 1))
        )
    } else if value >= 1_000 {
        let decimals = if value >= 10_000 { 1 } else { 2 };
        format!(
            "{}k",
            strip_dot_zero(js_to_fixed(value as f64 / 1000.0, decimals))
        )
    } else {
        value.to_string()
    }
}

/// 玩家名截断（旧版表格按列宽截断，hover 显示全名）。
fn truncate_player_name(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_owned();
    }
    let mut truncated: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

#[allow(clippy::too_many_arguments)]
fn runes_tab(
    ui: &mut Ui,
    p: &Palette,
    state: &mut MatchHistoryUiState,
    detail: &MatchDetail,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    augments: &HashMap<u64, AugmentInfo>,
) {
    // 旧版「符文」页：两张队伍卡（蓝/红描边），逐人一行（头像+双召+名字，右侧强化/符文大槽；
    // 强化数量取实际非空槽 4/5/6，不截断），
    // 点行展开详情；本人行默认展开（显示强化名称）。
    let self_participant_id = detail
        .participants
        .iter()
        .find(|participant| {
            !self_puuid.is_empty() && participant.puuid.as_deref() == Some(self_puuid)
        })
        .map(|participant| participant.participant_id);
    if !state.rune_initialized && self_participant_id.is_some() {
        state.rune_expanded = self_participant_id;
        state.rune_initialized = true;
    }
    let mut teams: Vec<&rp_store::legacy_match_detail::TeamDetail> = detail.teams.iter().collect();
    teams.sort_by_key(|team| team.team_id);
    let mut any_data = false;
    for (index, team) in teams.iter().enumerate() {
        if index > 0 {
            ui.add_space(8.0);
        }
        let side_color = if team.team_id == 100 {
            Color32::from_rgb(0x5c, 0xa3, 0xea)
        } else {
            Color32::from_rgb(0xde, 0x6f, 0x6f)
        };
        egui::Frame::new()
            .fill(theme::tint(Color32::WHITE, 9))
            .stroke(Stroke::new(1.0, theme::tint(side_color, 60)))
            .corner_radius(CornerRadius::same(7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let header = egui::Frame::new()
                    // 旧图符文队伍头背景 = (26,41,59) = 表体(25,29,37) 叠 accent 10%。
                    .fill(theme::tint(p.accent, 26))
                    .inner_margin(Margin {
                        left: 10,
                        right: 10,
                        top: 8,
                        bottom: 8,
                    })
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(if team.team_id == 100 {
                                "蓝色方"
                            } else {
                                "红色方"
                            })
                            .font(theme::bold(12.0))
                            // 旧版 .rune-team-header strong 用 text-primary（不是胜负色）。
                            .color(p.text),
                        );
                    });
                team_bottom_border(ui, p, header.response.rect);
                let mut participants: Vec<&ParticipantDetail> = detail
                    .participants
                    .iter()
                    .filter(|participant| participant.team_id == team.team_id)
                    .collect();
                participants.sort_by_key(|participant| participant.participant_id);
                for participant in participants.iter() {
                    let expanded = state.rune_expanded == Some(participant.participant_id);
                    if rune_player_row(
                        ui,
                        p,
                        state,
                        participant,
                        catalog,
                        assets_cache,
                        self_puuid,
                        augments,
                        expanded,
                    ) {
                        any_data = true;
                    }
                }
            });
    }
    if !any_data {
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "该场对局无符文/强化数据（海斗等模式旧库常为 0；排位摘要才有符文，详情缺失时无法展示）。",
            )
            .font(theme::font(11.0))
            .color(p.text_tertiary),
        );
    }
}

/// 符文页单行：返回是否有可展开的符文/强化数据。点击行切换展开（旧版行为）。
#[allow(clippy::too_many_arguments)]
fn rune_player_row(
    ui: &mut Ui,
    p: &Palette,
    state: &mut MatchHistoryUiState,
    participant: &ParticipantDetail,
    catalog: &GameCatalog,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    augments: &HashMap<u64, AugmentInfo>,
    expanded: bool,
) -> bool {
    let is_self = !self_puuid.is_empty() && participant.puuid.as_deref() == Some(self_puuid);
    let augment_ids = augment_display_ids(participant);
    let is_augment_branch = !augment_ids.is_empty();
    let perks = participant.perks.unwrap_or([0; 6]);
    let filled = is_augment_branch || perks.iter().any(|perk| *perk > 0);
    let height = 44.0_f32;
    let row_rect = egui::Rect::from_min_size(
        ui.next_widget_position(),
        Vec2::new(ui.available_width(), height),
    );
    if is_self || expanded {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(0), theme::tint(p.accent, 24));
        // 旧版 .rune-player-row.me：左侧 2px accent 内描边。
        if is_self {
            ui.painter().rect_filled(
                egui::Rect::from_min_size(row_rect.min, Vec2::new(2.0, row_rect.height())),
                CornerRadius::ZERO,
                p.accent,
            );
        }
    } else if ui.rect_contains_pointer(row_rect) {
        ui.painter()
            .rect_filled(row_rect, CornerRadius::same(0), theme::tint(p.accent, 16));
    }
    let visible = ui.is_rect_visible(row_rect);
    let content = egui::Frame::new()
        .inner_margin(Margin {
            left: 10,
            right: 10,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                // 旧版 .rune-player-row：grid minmax(180px,0.9fr) / minmax(0,1.4fr)、gap10；
                // 右列（强化/符文槽）左缘固定，不随名字长度漂移。
                let available = ui.available_width();
                // 旧图实测：强化/符文槽列左缘固定 x=713（行内容左缘 316 + 左列 387 + gap10）。
                // 详情内滚条占位后 available≈998，fr 0.9/2.3 算出 ≈387；左列必须 set_min_width，
                // 否则 allocate_ui 会按内容宽度收缩，导致槽列随名字长度漂移。
                let player_width = ((available - 10.0) * 0.9 / 2.3).max(180.0);
                let traits_width = (available - 10.0 - player_width).max(0.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(player_width, 30.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(player_width);
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (champion_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                        let champion_texture = if visible {
                            participant.champion_id.filter(|id| *id > 0).and_then(|id| {
                                assets_cache.get_by_id(ui.ctx(), AssetKind::Champion, id)
                            })
                        } else {
                            None
                        };
                        match champion_texture {
                            Some(texture) => draw_icon(ui, &texture, champion_rect, 1.0),
                            None => {
                                ui.painter().rect_filled(
                                    champion_rect,
                                    CornerRadius::same(6),
                                    theme::blend(p.card, p.text_tertiary, 24),
                                );
                            }
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for spell in [participant.spell1_id, participant.spell2_id] {
                                let (slot, _) =
                                    ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                                let texture = if visible {
                                    spell.and_then(|id| {
                                        assets_cache.get_by_id_with(
                                            ui.ctx(),
                                            AssetKind::Spell,
                                            id,
                                            catalog.spell_path(id),
                                        )
                                    })
                                } else {
                                    None
                                };
                                match texture {
                                    Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                                    None => {
                                        ui.painter().rect_filled(
                                            slot,
                                            CornerRadius::same(4),
                                            theme::blend(p.card, p.text_tertiary, 18),
                                        );
                                    }
                                }
                            }
                        });
                        let name = player_display_name(participant);
                        ui.label(
                            RichText::new(truncate_player_name(&name, 16))
                                .font(theme::bold(12.0))
                                .color(if is_self { p.accent } else { p.text }),
                        )
                        .on_hover_text(name);
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(traits_width, 24.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        // 旧图步距 28 = 24 槽 + 4 间隙；只保留这一处间距
                        // （外层 horizontal 的 item_spacing.x 不能继承到这里）。
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if is_augment_branch {
                            for augment_id in &augment_ids {
                                let (slot, response) =
                                    ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                                let texture = if visible {
                                    fetch_augment_texture(
                                        ui,
                                        assets_cache,
                                        catalog,
                                        augments,
                                        *augment_id,
                                    )
                                } else {
                                    None
                                };
                                let tone = augment_tone(catalog, augments, *augment_id);
                                paint_augment_slot(
                                    ui,
                                    slot,
                                    texture.as_ref(),
                                    tone,
                                    theme::blend(p.card, p.text_tertiary, 16),
                                );
                                let label = augments
                                    .get(&(*augment_id as u64))
                                    .map(|info| info.name.clone())
                                    .unwrap_or_else(|| format!("强化 #{augment_id}"));
                                response.on_hover_text(label);
                            }
                        } else {
                            // 旧版符文行只画实际选中的符文（主系 4 + 副系 2 中的非空项）。
                            for perk in perks.iter().copied().filter(|perk| *perk > 0) {
                                let (slot, response) =
                                    ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                                let texture = if visible {
                                    assets_cache.get_by_id_with(
                                        ui.ctx(),
                                        AssetKind::Perk,
                                        perk,
                                        catalog.perk_path(perk),
                                    )
                                } else {
                                    None
                                };
                                match texture {
                                    Some(texture) => draw_icon(ui, &texture, slot, 1.0),
                                    None => {
                                        ui.painter().rect_filled(
                                            slot,
                                            CornerRadius::same(5),
                                            theme::blend(p.card, p.text_tertiary, 16),
                                        );
                                    }
                                }
                                ui.painter().rect_stroke(
                                    slot,
                                    CornerRadius::same(5),
                                    Stroke::new(1.0, Color32::from_rgb(0x7c, 0x8b, 0xa4)),
                                    egui::StrokeKind::Inside,
                                );
                                if perk > 0 {
                                    response.on_hover_text(catalog.perk_name(perk));
                                }
                            }
                        }
                    },
                );
            });
            if expanded {
                ui.add_space(6.0);
                ui.horizontal_top(|ui| {
                    if is_augment_branch {
                        // 旧版 .rune-augment-list：grid repeat(auto-fit,minmax(220px,1fr))、gap 8，
                        // 4 张等宽铺满（旧实测卡片左缘 318/569/821/1072、宽≈241、gap≈10）。
                        let gap = 10.0_f32;
                        let count = augment_ids.len() as f32;
                        let available = ui.available_width();
                        let card_width =
                            ((available - gap * (count - 1.0)) / count.max(1.0)).max(120.0);
                        ui.spacing_mut().item_spacing.x = gap;
                        for augment_id in &augment_ids {
                            let info = augments.get(&(*augment_id as u64));
                            let name = info
                                .map(|info| info.name.clone())
                                .unwrap_or_else(|| format!("强化 #{augment_id}"));
                            let rarity = augment_tone(catalog, augments, *augment_id).unwrap_or(0);
                            // 旧版 .rune-detail-item：padding 8/10、radius6、icon28、name12、gap8。
                            ui.allocate_ui_with_layout(
                                Vec2::new(card_width, 44.0),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.set_min_width(card_width);
                                    egui::Frame::new()
                                        .fill(theme::blend(
                                            p.card,
                                            Color32::from_rgb(124, 139, 164),
                                            7,
                                        ))
                                        .stroke(Stroke::new(1.0, augment_rarity_color(rarity)))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = 8.0;
                                                let (icon_rect, _) = ui.allocate_exact_size(
                                                    Vec2::splat(28.0),
                                                    Sense::hover(),
                                                );
                                                if let Some(texture) = fetch_augment_texture(
                                                    ui,
                                                    assets_cache,
                                                    catalog,
                                                    augments,
                                                    *augment_id,
                                                ) {
                                                    draw_icon(ui, &texture, icon_rect, 1.0);
                                                }
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(name)
                                                            .font(theme::font(12.0))
                                                            .color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                            });
                                        });
                                },
                            );
                        }
                    } else {
                        rune_breakdown(ui, p, participant, assets_cache, catalog);
                    }
                });
            }
        });
    if !expanded {
        team_bottom_border(ui, p, content.response.rect);
    }
    let response = ui.interact(
        row_rect,
        ui.scope_id()
            .with(("rp-mh-rune-row", participant.participant_id)),
        Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        state.rune_expanded = if expanded {
            None
        } else {
            Some(participant.participant_id)
        };
    }
    filled
}

fn max_metric(
    detail: &MatchDetail,
    metric: impl Fn(&ParticipantDetail) -> Option<i64>,
) -> Option<i64> {
    detail.participants.iter().filter_map(metric).max()
}

pub(super) fn achievement_tags(
    detail: Option<&MatchDetail>,
    participant: Option<&ParticipantDetail>,
    dark: bool,
) -> Vec<(String, Color32)> {
    let Some(participant) = participant else {
        return Vec::new();
    };
    let mut tags: Vec<(String, Color32)> = Vec::new();
    let [gold, blue, red, green] = if dark {
        [
            Color32::from_rgb(0xd8, 0xb9, 0x78),
            Color32::from_rgb(0x7e, 0xc6, 0xff),
            Color32::from_rgb(0xe0, 0x8a, 0x8a),
            Color32::from_rgb(0x7f, 0xd0, 0x9a),
        ]
    } else {
        [
            Color32::from_rgb(0x79, 0x55, 0x15),
            Color32::from_rgb(0x18, 0x5f, 0x91),
            Color32::from_rgb(0x8c, 0x36, 0x41),
            Color32::from_rgb(0x1a, 0x67, 0x44),
        ]
    };
    if participant.penta_kills.unwrap_or(0) > 0 {
        tags.push(("五杀".to_owned(), gold));
    } else if participant.quadra_kills.unwrap_or(0) > 0 {
        tags.push(("四杀".to_owned(), gold));
    } else if participant.triple_kills.unwrap_or(0) > 0 {
        tags.push(("三杀".to_owned(), gold));
    } else if participant.double_kills.unwrap_or(0) > 0 {
        tags.push(("双杀".to_owned(), gold));
    }
    if participant.largest_killing_spree.unwrap_or(0) >= 8
        || participant.legendary_count.unwrap_or(0) > 0
    {
        tags.push(("超神".to_owned(), green));
    }
    if let Some(detail) = detail {
        if detail.participants.len() >= 10 {
            if let Some(max) = max_metric(detail, |item| item.damage_to_champions) {
                if max > 0 && participant.damage_to_champions == Some(max) {
                    tags.push(("伤害第一".to_owned(), blue));
                }
            }
            if let Some(max) = max_metric(detail, |item| item.deaths) {
                if max > 0 && participant.deaths == Some(max) {
                    tags.push(("死亡第一".to_owned(), red));
                }
            }
            if let Some(max) = max_metric(detail, |item| item.assists) {
                if max > 0 && participant.assists == Some(max) {
                    tags.push(("助攻第一".to_owned(), green));
                }
            }
            if let Some(max) = max_metric(detail, |item| item.gold_earned) {
                if max > 0 && participant.gold_earned == Some(max) {
                    tags.push(("打钱第一".to_owned(), gold));
                }
            }
        }
    }
    tags
}

fn draw_icon(ui: &Ui, texture: &egui::TextureHandle, rect: egui::Rect, alpha: f32) {
    ui.painter().image(
        texture.id(),
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::from_white_alpha((alpha * 255.0) as u8),
    );
}

pub(super) fn draw_player_slot(
    ui: &mut Ui,
    participant: Option<&ParticipantDetail>,
    assets_cache: &mut crate::asset_cache::AssetCache,
    self_puuid: &str,
    p: &Palette,
    icons_visible: bool,
) -> Option<String> {
    // D：阵容头像 24×24（23–24 规范）、radius5、1px slot-border；行 gap4、行间6。
    let (slot, response) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
    let is_self = participant
        .and_then(|participant| participant.puuid.as_deref())
        .map(|puuid| !self_puuid.is_empty() && puuid == self_puuid)
        .unwrap_or(false);
    let slot_texture = if icons_visible {
        participant
            .and_then(|participant| participant.champion_id)
            .and_then(|id| assets_cache.get_by_id(ui.ctx(), AssetKind::Champion, id))
    } else {
        None
    };
    match slot_texture {
        Some(texture) => draw_icon(ui, &texture, slot, 1.0),
        None => {
            // 旧 .mini-champion.empty：整格 opacity .55。
            let empty = Color32::from_rgba_unmultiplied(
                p.elevated.r(),
                p.elevated.g(),
                p.elevated.b(),
                140,
            );
            ui.painter().rect_filled(slot, CornerRadius::same(5), empty);
        }
    }
    ui.painter().rect_stroke(
        slot,
        CornerRadius::same(5),
        Stroke::new(1.0, p.border_subtle),
        egui::StrokeKind::Inside,
    );
    if is_self {
        // 旧 .mini-champion.active：outline 2px accent、-2 offset（内侧）。
        ui.painter().rect_stroke(
            slot,
            CornerRadius::same(5),
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Inside,
        );
    }
    // The whole card owns the click. This hover-only child supplies its hit target.
    if ui.rect_contains_pointer(slot) {
        let player = participant?;
        response.on_hover_text(player_display_name(player));
        return player_query(player);
    }
    None
}

fn find_self_participant<'a>(
    detail: &'a MatchDetail,
    self_puuid: &str,
    row: &MatchRecordRow,
) -> Option<&'a ParticipantDetail> {
    if !self_puuid.is_empty() {
        if let Some(participant) = detail
            .participants
            .iter()
            .find(|participant| participant.puuid.as_deref() == Some(self_puuid))
        {
            return Some(participant);
        }
    }
    detail.participants.iter().find(|participant| {
        participant.champion_id == row.champion_id && participant.win == row.win.map(|win| win == 1)
    })
}

fn format_number(value: Option<i64>) -> String {
    match value {
        Some(value) if value >= 1000 => format!("{:.1}k", value as f64 / 1000.0),
        Some(value) => value.to_string(),
        None => "—".to_owned(),
    }
}

fn team_kills_for(
    detail: Option<&MatchDetail>,
    participant: Option<&ParticipantDetail>,
) -> Option<i64> {
    let detail = detail?;
    let team_id = participant?.team_id;
    detail
        .teams
        .iter()
        .find(|team| team.team_id == team_id)
        .filter(|team| {
            detail.source != rp_store::legacy_match_detail::MatchDetailSource::MatchSummary
                || team.participant_ids.len() > 1
        })
        .and_then(|team| team.kills)
}

fn participation_text(participant: Option<&ParticipantDetail>, team_kills: Option<i64>) -> String {
    let Some(participant) = participant else {
        return "—".to_owned();
    };
    let team_kills = team_kills.unwrap_or(0);
    if team_kills <= 0 {
        return "—".to_owned();
    }
    let Some(involvement) = participant
        .kills
        .unwrap_or(0)
        .checked_add(participant.assists.unwrap_or(0))
        .filter(|value| (0..=team_kills).contains(value))
    else {
        return "—".to_owned();
    };
    format!("{:.0}%", involvement as f64 / team_kills as f64 * 100.0)
}

pub(super) fn perk_pair(participant: Option<&ParticipantDetail>) -> [i64; 2] {
    let Some(q) = participant else { return [0; 2] };
    let ids = q.perks.unwrap_or_default();
    let other = [
        q.perk_sub_style.unwrap_or_default(),
        ids[5],
        ids[4],
        q.perk_primary_style.unwrap_or_default(),
    ]
    .into_iter()
    .find(|id| *id > 0)
    .unwrap_or_default();
    [ids[0], other]
}

fn rune_effect(id: i64, vars: [i64; 3]) -> String {
    let first = vars.iter().copied().find(|v| *v > 0).unwrap_or_default();
    let [a, b, c] = vars;
    let entries: &[(&str, i64)] = match id {
        8005 | 8014 => &[("额外伤害", a)],
        8010 => &[("治疗", first)],
        8128 => &[("灵魂", a), ("额外伤害", b)],
        8214 => &[("伤害", a), ("护盾", b)],
        8226 => &[("法力回复", a)],
        8237 => &[("伤害", a)],
        8304 => &[("节省金币", a)],
        8321 => &[("返还金币", first)],
        8345 => &[("治疗", a), ("法力回复", b)],
        8437 => &[("伤害", a), ("治疗", b), ("最大生命值", c)],
        8463 => &[("防御塔伤害", a)],
        8473 => &[("减伤", first)],
        9111 => &[("治疗", a), ("金币", b)],
        _ => &[],
    };
    entries
        .iter()
        .filter(|(_, n)| *n > 0)
        .map(|(k, n)| format!("{k} {n}"))
        .collect::<Vec<_>>()
        .join("  ·  ")
}
fn rune_breakdown(
    ui: &mut Ui,
    p: &Palette,
    q: &ParticipantDetail,
    cache: &mut crate::asset_cache::AssetCache,
    catalog: &GameCatalog,
) {
    let ids = q.perks.unwrap_or_default();
    if !ids.iter().any(|id| *id > 0) {
        ui.label(RichText::new("未取得符文详情").color(p.text_secondary));
        return;
    }
    ui.spacing_mut().item_spacing.x = 12.;
    let w = (ui.available_width() - 24.) / 3.;
    let shards = q
        .stat_perks
        .as_ref()
        .map(|s| [s.offense, s.flex, s.defense])
        .unwrap_or_default();
    for (column, title, style) in [
        (0, "主系", q.perk_primary_style),
        (1, "副系", q.perk_sub_style),
        (2, "属性碎片", None),
    ] {
        ui.allocate_ui_with_layout(Vec2::new(w, 0.), Layout::top_down(Align::Min), |ui| {
            ui.set_width(w);
            ui.spacing_mut().item_spacing.y = 5.;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                if let Some(id) = style {
                    if let Some(tex) =
                        cache.get_by_id_with(ui.ctx(), AssetKind::Perk, id, catalog.perk_path(id))
                    {
                        ui.add(egui::Image::new(&tex).fit_to_exact_size(Vec2::splat(18.)));
                    }
                }
                let heading = style
                    .map(|id| format!("{title}  ·  {}", catalog.perk_name(id)))
                    .unwrap_or_else(|| title.to_owned());
                ui.label(
                    RichText::new(heading)
                        .font(theme::bold(13.))
                        .color(p.text_secondary),
                );
            });
            let range = match column {
                0 => 0..4,
                1 => 4..6,
                _ => 6..9,
            };
            for slot in range {
                let (id, effect) = if slot < 6 {
                    (ids[slot], rune_effect(ids[slot], q.perk_vars[slot]))
                } else {
                    (shards[slot - 6].unwrap_or_default(), String::new())
                };
                if id <= 0 {
                    continue;
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.;
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(26.), Sense::hover());
                    if let Some(tex) =
                        cache.get_by_id_with(ui.ctx(), AssetKind::Perk, id, catalog.perk_path(id))
                    {
                        draw_icon(ui, &tex, r, 1.);
                    }
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.;
                        ui.label(
                            RichText::new(catalog.perk_name(id))
                                .font(theme::bold(12.))
                                .color(p.text),
                        );
                        if !effect.is_empty() {
                            ui.label(
                                RichText::new(effect)
                                    .font(theme::font(11.))
                                    .color(p.text_secondary),
                            );
                        }
                    });
                });
            }
            if column == 2 && shards.iter().all(Option::is_none) {
                ui.label(
                    RichText::new("无碎片数据")
                        .font(theme::font(12.))
                        .color(p.text_tertiary),
                );
            }
        });
    }
}

fn stat_perk(stat: Option<i64>) -> String {
    stat.map(|value| value.to_string())
        .unwrap_or_else(|| "—".to_owned())
}

fn icon_fade(ui: &Ui, row_id: i64) -> f32 {
    let id = ui.scope_id().with(("rp-mh-champion-icon", row_id));
    let value = ui.ctx().animate_bool_with_time(id, true, 0.2);
    if value < 1.0 {
        ui.ctx().request_repaint();
    }
    value
}

pub(super) fn champion_label(row: &MatchRecordRow) -> String {
    row.champion_id
        .filter(|id| *id > 0)
        .map(|id| crate::champions::display_name(id as u64))
        .unwrap_or_else(|| "未知英雄".to_owned())
}

pub(super) fn queue_label(row: &MatchRecordRow) -> String {
    row.queue_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| match row.queue_id {
            Some(420) => Some("单双排".to_owned()),
            Some(440) => Some("灵活组排".to_owned()),
            Some(2400) => Some("海克斯大乱斗".to_owned()),
            _ => None,
        })
        .unwrap_or_else(|| "未知队列".to_owned())
}

pub(super) fn kda_text(row: &MatchRecordRow) -> String {
    format!(
        "{} / {} / {}",
        row.kills.unwrap_or(0),
        row.deaths.unwrap_or(0),
        row.assists.unwrap_or(0)
    )
}

pub(super) fn kda_ratio(row: &MatchRecordRow) -> String {
    let kills = row.kills.unwrap_or(0) as f64;
    let deaths = row.deaths.unwrap_or(0) as f64;
    let assists = row.assists.unwrap_or(0) as f64;
    format!("{:.1}", (kills + assists) / deaths.max(1.0))
}

pub(super) fn match_time(row: &MatchRecordRow) -> String {
    // legacy started_at/gameCreation=0 视为缺失：不能显示 1970 的 01/01 08:00。
    let Some(creation) = row.game_creation.filter(|creation| *creation > 0) else {
        return "—".to_owned();
    };
    let text = rp_business::time::format_iso8601_utc(creation.saturating_add(8 * 3_600_000));
    // YYYY-MM-DD HH:MM UTC -> MMDD HH:MM
    text.get(5..7)
        .zip(text.get(8..10))
        .zip(text.get(11..16))
        .map(|((month, day), time)| format!("{month}/{day} {time}"))
        .unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rp_store::{parse_match_detail_json, MatchDetailSource};
    use std::collections::HashMap;

    #[test]
    fn home_link_resets_stale_filters_and_pins_only_the_selected_match() {
        let mut state = MatchHistoryUiState::default();
        state.champion_filter = Some(22);
        state.queue_filter = Some("420".into());
        state.expanded = Some("previous".into());
        state.request_auto_open_latest("postgame");
        state.open_from_home(Some("chosen".into()));
        assert_eq!(state.pin_target.as_deref(), Some("chosen"));
        assert!(state.expanded.is_none() && state.auto_open_token.is_none());
        assert!(state.champion_filter.is_none() && state.queue_filter.is_none());
        state.open_from_home(None);
        assert!(state.pin_target.is_none());
    }

    #[test]
    fn sea_score_zero_and_missing_are_distinct() {
        assert_eq!(score_text(Some(0.)), "0.0");
        assert_eq!(score_text(Some(10.)), "10.0");
        assert_eq!(score_text(None), "—");
    }
    #[test]
    #[ignore = "requires connected client with recent sea matches"]
    fn live_sea_score_parity() {
        let c = rp_client::sidecar::LcuSidecar::connect().unwrap();
        let me = c.current_summoner().unwrap();
        let profile = rp_client::bp_strength::lookup_profile(&c, &me.puuid).unwrap();
        let game = profile.recent.first().unwrap();
        let raw = c.sgp_game_detail(game.id, "").unwrap();
        let detail = parse_match_detail_json(&raw, None, MatchDetailSource::MatchDetails).unwrap();
        let mut cache = crate::match_detail_ui::MatchDetailUi::new();
        let id = game.id.to_string();
        cache.finish_request(
            DetailKey {
                puuid: me.puuid.clone(),
                match_id: id.clone(),
            },
            Some(detail),
        );
        let cached = cache.sea_game(&me.puuid, &id).unwrap();
        let detail = cache.get(&me.puuid, &id).unwrap();
        assert_eq!(detail.participants.len(), 10);
        for p in &detail.participants {
            let expected = player_score(game, p);
            assert!(expected.is_some() && player_score(&cached, p) == expected);
        }
        println!(
            "10/10 equal, RP values {:?}",
            detail
                .participants
                .iter()
                .map(|p| score_text(player_score(game, p)))
                .collect::<Vec<_>>()
        );
    }
    #[test]
    fn pinning_stops_at_the_same_top_in_both_directions_and_at_the_end() {
        let context = egui::Context::default();
        let mut state = MatchHistoryUiState::default();
        let matches = ["1", "2", "3", "4", "5", "6", "7"];
        let mut time = 0.0;

        for target in ["3", "5", "2", "7"] {
            begin_pin(&mut state, Some(target.to_owned()));
            assert!(
                state.expanded.is_none(),
                "close the old detail before layout"
            );
            let mut distance = f32::INFINITY;
            for _ in 0..40 {
                time += 1.0 / 60.0;
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(400.0, 320.0),
                        )),
                        time: Some(time),
                        ..Default::default()
                    },
                    |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let inset = ui.spacing().item_spacing.y;
                                ui.vertical(|ui| {
                                    ui.add_space(170.0);
                                    let mut selected = egui::Rect::NOTHING;
                                    for id in matches {
                                        let (_, rect) = ui.allocate_space(Vec2::new(350.0, 65.0));
                                        if id == target {
                                            selected = rect;
                                        }
                                        if state.expanded.as_deref() == Some(id) {
                                            ui.add_space(110.0);
                                        }
                                    }
                                    distance = selected.top() - ui.clip_rect().top() - inset;
                                    position_active_match(ui, &mut state, target, selected, inset);
                                    if state.expanded.is_some() {
                                        assert!(
                                            distance.abs() <= 1.0,
                                            "expanded before reaching top"
                                        );
                                    }
                                });
                            });
                    },
                );
                output.textures_delta.clear();
            }
            assert_eq!(state.expanded.as_deref(), Some(target), "pin {target}");
            assert!(distance.abs() <= 1.0, "pin {target} drifted by {distance}");
        }
    }

    #[test]
    fn participation_needs_team_totals_and_stays_within_a_valid_range() {
        let raw = r#"{
            "gameId":123,"queueId":2400,
            "teams":[{"teamId":100,"win":"Win"},{"teamId":200,"win":"Fail"}],
            "participants":[{"participantId":1,"teamId":100,"championId":103,
                "stats":{"kills":13,"assists":19,"win":true}}]
        }"#;
        let match_summary =
            parse_match_detail_json(raw, None, MatchDetailSource::MatchSummary).unwrap();
        let self_participant = match_summary.participants.first();
        let kills = team_kills_for(Some(&match_summary), self_participant);
        assert_eq!(participation_text(self_participant, kills), "—");
        assert_eq!(participation_text(self_participant, Some(31)), "—");
        assert_eq!(participation_text(self_participant, Some(46)), "70%");
    }

    fn augment_participant(raw: &str) -> rp_store::legacy_match_detail::ParticipantDetail {
        let detail = parse_match_detail_json(raw, None, MatchDetailSource::MatchDetails)
            .expect("parse detail");
        detail.participants.into_iter().next().expect("participant")
    }

    #[test]
    fn augment_display_ids_keep_slot_order_and_skip_middle_empty_slots() {
        let participant = augment_participant(
            r#"{"gameId":1,"queueId":2400,"participants":[{"participantId":1,"teamId":100,
                "stats":{"playerAugment1":11,"playerAugment2":0,"playerAugment5":33,
                         "extraFields":{"playerAugment6":44}}}],
                "participantIdentities":[{"participantId":1,"player":{"puuid":"p1"}}]}"#,
        );
        assert_eq!(
            participant.augment_slots,
            Some([Some(11), None, None, None, Some(33), Some(44)])
        );
        // 中间空槽不移动位置：非空 id 保持槽序，返回全部非空项（不截断）。
        assert_eq!(augment_display_ids(&participant), vec![11, 33, 44]);
    }

    #[test]
    fn augment_display_ids_keep_all_six_slots() {
        let participant = augment_participant(
            r#"{"gameId":2,"queueId":2400,"participants":[{"participantId":1,"teamId":100,
                "stats":{"playerAugment1":1,"playerAugment2":2,"playerAugment3":3,
                         "playerAugment4":4,"playerAugment5":5,"playerAugment6":6}}]}"#,
        );
        assert_eq!(
            participant.augment_slots,
            Some([Some(1), Some(2), Some(3), Some(4), Some(5), Some(6)])
        );
        assert_eq!(augment_display_ids(&participant), vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(augment_at(&participant, 5), Some(6));
    }

    #[test]
    fn augment_display_ids_keep_all_six_filled_slots_in_order() {
        // 六槽全填夹具（沿用真实 id）：顺序/槽位/稀有度都必须保持，不被截断或重排。
        let participant = augment_participant(
            r#"{"gameId":5,"queueId":2400,"participants":[{"participantId":1,"teamId":100,
                "stats":{"playerAugment1":1243,"playerAugment2":2009,"playerAugment3":2132,
                         "playerAugment4":3059,"playerAugment5":1150,"playerAugment6":3116}}]}"#,
        );
        let expected = [1243_i64, 2009, 2132, 3059, 1150, 3116];
        assert_eq!(
            participant.augment_slots,
            Some([
                Some(1243),
                Some(2009),
                Some(2132),
                Some(3059),
                Some(1150),
                Some(3116)
            ])
        );
        let display = augment_display_ids(&participant);
        assert_eq!(display.len(), 6, "六槽全填时可见槽数必须是 6");
        assert_eq!(display, expected.to_vec());
        for (index, expected_id) in expected.iter().enumerate() {
            assert_eq!(
                augment_at(&participant, index),
                Some(*expected_id),
                "第 {} 槽顺序必须保持",
                index + 1
            );
        }
        // 稀有度跟随 id（本地数据包 rarity 0/1/2 → tone 1/2/3）：P,S,G,S,G,G。
        let catalog = GameCatalog::default();
        let mut local = HashMap::new();
        for (id, rarity) in [
            (1243_u64, 2_u8),
            (2009, 0),
            (2132, 1),
            (3059, 0),
            (1150, 1),
            (3116, 1),
        ] {
            local.insert(
                id,
                AugmentInfo {
                    name: String::new(),
                    rarity,
                    icon_small: None,
                },
            );
        }
        let tones: Vec<u8> = expected
            .iter()
            .map(|id| augment_tone(&catalog, &local, *id).expect("tone"))
            .collect();
        assert_eq!(tones, vec![3, 1, 2, 1, 2, 2]);
    }

    #[test]
    fn augment_display_ids_keep_all_four_slots_from_real_match_11516536167() {
        let participant = augment_participant(
            r#"{"gameId":9000000199,"queueId":2400,"participants":[{"participantId":1,"teamId":100,
                "stats":{"playerAugment1":1071,"playerAugment2":3085,
                         "playerAugment3":3116,"playerAugment4":3129}}]}"#,
        );
        assert_eq!(
            participant.augment_slots,
            Some([Some(1071), Some(3085), Some(3116), Some(3129), None, None])
        );
        assert_eq!(
            augment_display_ids(&participant),
            vec![1071, 3085, 3116, 3129]
        );
        assert_eq!(augment_at(&participant, 4), None);
    }

    #[test]
    fn augment_display_ids_keep_all_five_slots_from_real_match_11515672800() {
        // 实样 9000000197 自身：槽 1..5 = [1243,2009,2132,3059,1150]，槽 6 空；
        // 真实非空数 = 5，总览/符文列表显示 5 个（第 5 个必须 = 1150），卡片第 5 格同样画 1150。
        let participant = augment_participant(
            r#"{"gameId":4,"queueId":2400,"participants":[{"participantId":1,"teamId":100,
                "stats":{"playerAugment1":1243,"playerAugment2":2009,"playerAugment3":2132,
                         "playerAugment4":3059,"playerAugment5":1150}}]}"#,
        );
        assert_eq!(
            participant.augment_slots,
            Some([
                Some(1243),
                Some(2009),
                Some(2132),
                Some(3059),
                Some(1150),
                None
            ])
        );
        assert_eq!(
            augment_display_ids(&participant),
            vec![1243, 2009, 2132, 3059, 1150]
        );
        assert_eq!(
            augment_display_ids(&participant)[4],
            1150,
            "第 5 个强化必须是 1150"
        );
        assert_eq!(augment_at(&participant, 4), Some(1150));
        assert_eq!(augment_at(&participant, 5), None);
    }

    #[test]
    fn augment_tone_matches_legacy_rarity_for_known_augments() {
        // 期望 tone 由 inventory 从 live sqlite 只读解析提供：
        // 9000000199 [1071,3085,3116,3129] → G,S,G,G（2,1,2,2）
        // 9000000197 [1243,2009,2132,3059,1150] → P,S,G,S,G（3,1,2,1,2）
        // 离线环境无 LCU catalog，走本地数据包 definitions.rarity(0/1/2)+1 兜底；
        // 线上运行时 catalog.augment_rarity_tone 优先（LCU cherry-augments）。
        let catalog = GameCatalog::default();
        let mut local = HashMap::new();
        for (id, rarity) in [
            (1071_u64, 1_u8),
            (3085, 0),
            (3116, 1),
            (3129, 1),
            (1243, 2),
            (2009, 0),
            (2132, 1),
            (3059, 0),
            (1150, 1),
        ] {
            local.insert(
                id,
                AugmentInfo {
                    name: String::new(),
                    rarity,
                    icon_small: None,
                },
            );
        }
        let tones: Vec<u8> = [1071, 3085, 3116, 3129, 1243, 2009, 2132, 3059, 1150]
            .iter()
            .map(|id| augment_tone(&catalog, &local, *id).expect("tone"))
            .collect();
        assert_eq!(tones, vec![2, 1, 2, 2, 3, 1, 2, 1, 2]);
    }

    #[test]
    fn augment_display_ids_empty_when_no_augment_fields() {
        let participant = augment_participant(
            r#"{"gameId":3,"queueId":420,"participants":[{"participantId":1,"teamId":100,
                "stats":{"perk0":8005}}]}"#,
        );
        assert!(augment_display_ids(&participant).is_empty());
    }

    #[test]
    fn compact_number_matches_legacy_format_number() {
        // 旧 utils/matchDetailMetrics.ts formatNumber：44.001k→44k、35.25k→35.3k、
        // 18.953k→19k、105.346k→105.3k、31.954k→32k、1.5k→1.50k。
        assert_eq!(compact_number(Some(44_001)), "44k");
        assert_eq!(compact_number(Some(35_250)), "35.3k");
        assert_eq!(compact_number(Some(18_953)), "19k");
        assert_eq!(compact_number(Some(105_346)), "105.3k");
        assert_eq!(compact_number(Some(31_954)), "32k");
        assert_eq!(compact_number(Some(1_500)), "1.50k");
        assert_eq!(compact_number(Some(999)), "999");
        assert_eq!(compact_number(Some(1_000_000)), "1m");
    }

    fn stats_row(
        match_id: &str,
        queue_id: Option<i64>,
        game_creation: Option<i64>,
        game_duration: Option<i64>,
        kills: Option<i64>,
        deaths: Option<i64>,
        assists: Option<i64>,
        win: Option<i64>,
        gold_earned: Option<i64>,
        damage: Option<i64>,
        team_kills: Option<i64>,
    ) -> MatchRecordRow {
        MatchRecordRow {
            id: 0,
            region: String::new(),
            match_id: match_id.to_owned(),
            account_puuid: "old-account".to_owned(),
            queue_id,
            queue_name: None,
            game_mode: None,
            game_version: None,
            game_creation,
            game_duration,
            champion_id: Some(103),
            win,
            kills,
            deaths,
            assists,
            lane: None,
            role: None,
            fetched_at: String::new(),
            updated_at: String::new(),
            gold_earned,
            total_damage_dealt_to_champions: damage,
            team_kills,
        }
    }

    #[test]
    fn profile_chips_use_the_viewed_accounts_ranked_window() {
        let tags = |rows: &[MatchRecordRow]| {
            crate::pages::profile_tags::tags(rows.iter().collect(), "old-account", |_| None).chips
        };
        let mut history: Vec<_> = (1..=50)
            .map(|i| {
                stats_row(
                    &i.to_string(),
                    Some(2400),
                    Some(i),
                    Some(900),
                    Some(1),
                    Some(2),
                    Some(3),
                    Some(1),
                    None,
                    None,
                    None,
                )
            })
            .collect();
        assert_eq!(tags(&history)[0].name, "娱乐玩家");
        history[49].queue_id = Some(420);
        history[49].game_duration = Some(100);
        assert!(tags(&history).is_empty());
        for r in &mut history[40..49] {
            r.queue_id = Some(440);
        }
        assert!(tags(&history).iter().any(|t| t.name.ends_with("绝活哥")));
        for r in &mut history {
            r.account_puuid = "someone-else".into();
        }
        assert!(tags(&history).is_empty());
    }
    fn stats_state(rows: Vec<MatchRecordRow>) -> MatchesUiState {
        MatchesUiState {
            load: MatchesLoad::Ready(Box::new(crate::legacy_matches::MatchesData {
                source_path: std::path::PathBuf::new(),
                copy_path: std::path::PathBuf::new(),
                accounts: Vec::new(),
                account: Some(rp_store::legacy_sqlite::AccountRow {
                    id: 1,
                    region: String::new(),
                    puuid: "old-account".to_owned(),
                    game_name: Some("Old".to_owned()),
                    tag_line: Some("0001".to_owned()),
                    summoner_name: None,
                    display_name: Some("Old#0001".to_owned()),
                    profile_icon_id: None,
                    summoner_level: Some(100),
                    last_selected: 1,
                    created_at: String::new(),
                    updated_at: String::new(),
                }),
                matches: rows,
                total_rows: 0,
                db_bytes: 0,
                wal_bytes: 0,
                loaded_at_unix_ms: 0,
                warnings: Vec::new(),
            })),
            refreshing: false,
        }
    }

    fn stats_snapshot(puuid: Option<&str>) -> ClientSnapshot {
        ClientSnapshot {
            summoner: puuid.map(|puuid| rp_core::client::SummonerInfo {
                puuid: puuid.to_owned(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn profile_stats_share_ranked_sample_and_follow_current_account() {
        let mut rows = vec![
            stats_row(
                "m3",
                Some(420),
                Some(3003),
                Some(1200),
                Some(4),
                Some(2),
                Some(6),
                Some(1),
                Some(3000),
                Some(6000),
                Some(20),
            ),
            stats_row(
                "m2",
                Some(440),
                Some(3002),
                Some(1200),
                Some(1),
                Some(3),
                Some(5),
                Some(0),
                Some(2000),
                Some(3000),
                Some(10),
            ),
            stats_row(
                "m1",
                Some(420),
                Some(3001),
                Some(1200),
                Some(0),
                Some(0),
                Some(4),
                Some(1),
                Some(1000),
                Some(2000),
                Some(20),
            ),
            // 非排位与 remake 不进入样本，即使数值夸张。
            stats_row(
                "aram",
                Some(2400),
                Some(3004),
                Some(1200),
                Some(99),
                Some(0),
                Some(99),
                Some(1),
                Some(99999),
                Some(99999),
                Some(1),
            ),
            stats_row(
                "remake",
                Some(420),
                Some(3005),
                Some(180),
                Some(99),
                Some(0),
                Some(99),
                Some(1),
                Some(99999),
                Some(99999),
                Some(1),
            ),
        ];
        let state = stats_state(rows.clone());
        let stats = profile_stats(&state, &stats_snapshot(Some("old-account")));
        assert_eq!(stats.sample_count, 3);
        assert_eq!(stats.kda, Some(4.0));
        assert!((stats.win_rate.unwrap() - 200.0 / 3.0).abs() < 1e-9);
        assert_eq!(stats.average_gold, Some(2000.0));
        assert!((stats.average_damage.unwrap() - 11_000.0 / 3.0).abs() < 1e-9);
        assert!(
            (stats.average_participation.unwrap() - (0.5 + 0.6 + 0.2) / 3.0 * 100.0).abs() < 1e-9
        );
        let values = performance_stat_values(&stats);
        assert_eq!(values[0], ("KDA", "4.0".to_owned()));
        assert_eq!(values[1], ("胜率", "67%".to_owned()));
        assert_eq!(values[2], ("伤害", "3.7k".to_owned()));
        assert_eq!(values[3], ("金币", "2k".to_owned()));
        assert_eq!(values[4], ("参团", "43%".to_owned()));

        // 切号瞬间快照已是新账号、数据仍是旧账号：不展示旧账号统计。
        let stale = profile_stats(&state, &stats_snapshot(Some("new-account")));
        assert_eq!(stale, RecentPerformanceStats::default());
        assert_eq!(performance_stat_values(&stale)[0], ("KDA", "--".to_owned()));
        // 离线快照无 summoner 时沿用已加载账号（data.account）的样本。
        let offline = profile_stats(&state, &stats_snapshot(None));
        assert_eq!(offline.sample_count, 3);

        // 任一样本缺 teamKills 或伤害：对应项整体 --，不把缺项当 0。
        rows[0].team_kills = None;
        rows[1].total_damage_dealt_to_champions = None;
        let state = stats_state(rows);
        let stats = profile_stats(&state, &stats_snapshot(Some("old-account")));
        assert_eq!(stats.sample_count, 3);
        assert_eq!(stats.average_participation, None);
        assert_eq!(stats.average_damage, None);
        assert_eq!(stats.average_gold, Some(2000.0));
        let values = performance_stat_values(&stats);
        assert_eq!(values[2], ("伤害", "--".to_owned()));
        assert_eq!(values[4], ("参团", "--".to_owned()));
    }

    #[test]
    fn auto_open_token_must_match_latest_match_id() {
        assert_eq!(
            auto_open_decision(false, Some("100"), Some("100")),
            AutoOpenDecision::OpenLatest
        );
        // 列表还没刷到目标场次（最新仍是旧局）：保持待处理，不消费。
        assert_eq!(
            auto_open_decision(false, Some("101"), Some("100")),
            AutoOpenDecision::Wait
        );
        assert_eq!(
            auto_open_decision(false, Some("101"), None),
            AutoOpenDecision::Wait
        );
        assert_eq!(
            auto_open_decision(true, Some("100"), Some("100")),
            AutoOpenDecision::Idle
        );
        assert_eq!(
            auto_open_decision(false, None, Some("100")),
            AutoOpenDecision::Idle
        );
        assert_eq!(
            auto_open_decision(false, Some("  "), Some("100")),
            AutoOpenDecision::Idle
        );
    }
}
