//! 战绩查询页（RP 1.6.1）：按 Riot ID 查询他人基础资料/段位/最近对局。
//!
//! 查询在数据源后台线程执行（rp-client 0fd2307：lookup_account/summoner_profile/ranked_stats/recent_matches），
//! UI 只消费 LookupEvent（Ready/Failed）并渲染状态：Idle / Loading / 结果 / 查无此人 / 错误。
//! 列表与详情共享 SGP / LCU 符文解析结果。

use std::collections::{HashMap, HashSet};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};
use rp_business::legacy_frontend::tier_map::{format_rank_division_label, get_tier_short};
use rp_client::{MatchSummary, Profile};
use rp_core::client::RankedInfo;
use rp_store::legacy_match_detail::{MatchDetail, ParticipantDetail};
use rp_store::legacy_sqlite::MatchRecordRow;

use super::match_history::AugmentInfo;
use crate::asset_cache::AssetCache;
use crate::asset_local::Kind as AssetKind;
use crate::assets::UiAssets;
use crate::data::{LookupEvent, SummonerLookup, SummonerMatchPage};
use crate::game_catalog::GameCatalog;
use crate::legacy_matches::{RecentLookup, RecentLookupsFile, RecentLookupsStore};
use crate::match_detail_ui::DetailFetchState;
use crate::match_history_data::{
    performance_stat_values, recent_performance_stats, DetailKey, PerformanceSample,
    RecentPerformanceStats,
};
use crate::theme::{self, Palette};

use super::Action;

/// 查询状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SummonerQueryState {
    #[default]
    Idle,
    Loading,
    NoResult,
    Error(String),
}

/// 战绩查询页跨帧状态。
#[derive(Debug, Clone, Default)]
pub struct SummonerUiState {
    pub query: String,
    /// 最近查询（带身份，持久化到新数据根；与旧版 localStorage 结构兼容）。
    pub recent: Vec<RecentLookup>,
    /// 是否已从磁盘加载过查询历史（只加载一次）。
    pub recent_loaded: bool,
    /// 是否已尝试恢复上次查询（旧版进入页面自动重查）。
    pub auto_restored: bool,
    pub submitted: bool,
    pub champion_filter: Option<u64>,
    pub queue_filter: Option<i32>,
    pub state: SummonerQueryState,
    /// 已提交后台查询（避免每帧重复提交）。
    pub lookup_requested: bool,
    /// 验收 env（RECENT/QUERY/STATE）只应用一次，避免每帧覆盖 LCU 回填的真实身份。
    pub acceptance_env_applied: bool,
    /// 展开中的他人对局（null=全部收起）。
    pub expanded_match: Option<i64>,
    /// 复用「我的战绩」详情组件所需的状态（tab/展开行/强化目录）。
    pub detail_state: super::match_history::MatchHistoryUiState,
    /// 点击置顶：先滚到目标卡再展开。
    pub pin_match: Option<i64>,
    requested_detail: Option<i64>,
    visible_limit: usize,
    loading_more: bool,
    more_error: Option<String>,
    /// 验收截图用：仅消费一次 RANKPEEK_SUMMONER_EXPAND_MATCH_ID，避免每帧重置置顶。
    acceptance_expand_applied: bool,
}

impl SummonerUiState {
    pub(crate) fn begin_lookup(&mut self, query: &str) {
        self.query = query.to_owned();
        self.submitted = true;
        self.visible_limit = crate::data::SUMMONER_MATCH_PAGE_SIZE;
        self.lookup_requested = true;
        self.state = SummonerQueryState::Loading;
        self.loading_more = false;
        self.more_error = None;
        self.acceptance_expand_applied = false;
        self.begin_pin(None);
    }

    pub(crate) fn finish_match_page(
        &mut self,
        lookup: &mut SummonerLookup,
        result: Result<SummonerMatchPage, String>,
    ) {
        self.loading_more = false;
        let page = match result {
            Ok(page) => page,
            Err(message) => {
                self.more_error = Some(message);
                return;
            }
        };
        let mut seen: HashSet<_> = lookup.matches.iter().map(|row| row.game_id).collect();
        let old_count = lookup.matches.len();
        let parsed_count = page.matches.len();
        lookup.details.extend(page.details);
        lookup.matches.extend(
            page.matches
                .into_iter()
                .filter(|row| seen.insert(row.game_id)),
        );
        if parsed_count > 0 && lookup.matches.len() == old_count {
            self.more_error = Some("服务重复返回了已显示的对局".to_owned());
            return;
        }
        lookup.next_match_offset = page.next_offset;
        self.visible_limit = lookup.matches.len();
    }

    fn begin_pin(&mut self, target: Option<i64>) {
        self.expanded_match = None;
        self.pin_match = target;
        self.requested_detail = None;
        self.detail_state.reset_expansion();
        self.detail_state.detail_tab = super::match_history::DetailTab::Overview;
    }
}

/// 渲染战绩查询页。
pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let p = *ctx.p;
    let ui = &mut *ctx.ui;
    let assets = ctx.assets;
    let assets_cache = &mut *ctx.assets_cache;
    let catalog = ctx.catalog;
    let lookup = ctx.summoner_lookup;
    let badge = if let Some(LookupEvent::Ready(data)) = lookup {
        ctx.hextech
            .sea
            .badge(ui.ctx(), ctx.snapshot, Some(&data.profile.puuid))
    } else {
        Default::default()
    };
    let state = &mut *ctx.summoner;
    let match_detail = &mut *ctx.match_detail;
    init_recent_lookups(state);
    init_acceptance_state(state);
    sync_lookup_identity(state, lookup);
    if state.submitted
        && matches!(state.state, SummonerQueryState::Loading)
        && !state.lookup_requested
        && !state.query.trim().is_empty()
    {
        state.lookup_requested = true;
        actions.push(Action::LookupSummoner(state.query.trim().to_owned()));
    }
    let pin_top_inset = ui.spacing().item_spacing.y;
    let connected = ctx.snapshot.state.is_connected();
    ui.spacing_mut().item_spacing.y = 5.0;
    let width = ui.available_width().min(1180.0);
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        let prior_filters = (state.champion_filter, state.queue_filter);
        header(ui, &p, state, lookup, assets_cache, &mut actions);
        if prior_filters != (state.champion_filter, state.queue_filter) {
            state.begin_pin(None);
        }
        let active_header = result_card(
            ui,
            &p,
            state,
            lookup,
            assets,
            assets_cache,
            catalog,
            match_detail,
            connected,
            &badge,
            &mut actions,
        );
        if let Some((game_id, rect)) = active_header {
            position_active_match(ui, state, game_id, rect, pin_top_inset);
        }
    });
    actions
}

/// 加载持久化的查询历史（只加载一次）；缺失时尝试从 rp-store 迁移产物导入旧版历史。
fn init_recent_lookups(state: &mut SummonerUiState) {
    if state.recent_loaded {
        return;
    }
    state.recent_loaded = true;
    let file = RecentLookupsStore::default_path();
    let store = RecentLookupsStore::at(file);
    let loaded = store.load();
    if !loaded.summoners.is_empty() {
        state.recent = loaded.summoners;
    }
}

/// LCU 查询成功时，用真实身份补全最近查询条目（puuid/头像/等级）并持久化。
fn sync_lookup_identity(state: &mut SummonerUiState, lookup: Option<&LookupEvent>) {
    let Some(LookupEvent::Ready(data)) = lookup else {
        return;
    };
    let identity = RecentLookup {
        game_name: data.profile.game_name.clone(),
        tag_line: data.profile.tag_line.clone(),
        puuid: data.profile.puuid.clone(),
        profile_icon_id: data.profile.profile_icon_id,
        summoner_level: data.profile.level,
        summoner_id: data.profile.summoner_id,
    };
    let mut file = RecentLookupsFile {
        last_lookup_name: state
            .recent
            .first()
            .map(RecentLookup::display_name)
            .unwrap_or_default(),
        summoners: state.recent.clone(),
    };
    if !file.enrich(&identity) {
        // 查询名与 LCU 返回名可能大小写不同：按“查询文本”再匹配一次。
        if let Some(index) = state
            .recent
            .iter()
            .position(|item| item.display_name().eq_ignore_ascii_case(&data.query))
        {
            file.summoners[index] = identity;
        } else {
            file.remember(identity);
        }
    }
    file.last_lookup_name = file
        .summoners
        .first()
        .map(RecentLookup::display_name)
        .unwrap_or_default();
    if file.summoners != state.recent {
        state.recent = file.summoners.clone();
        let _ = RecentLookupsStore::at(RecentLookupsStore::default_path()).save(&file);
    }
}

/// 验收/截图用：RANKPEEK_SUMMONER_QUERY 预填并自动查询；RANKPEEK_SUMMONER_RECENT 覆盖历史；
/// RANKPEEK_SUMMONER_STATE 强制 UI 状态；RANKPEEK_SUMMONER_NO_AUTORESTORE 关闭自动重查。
fn init_acceptance_state(state: &mut SummonerUiState) {
    let mut force_state_applied = false;
    if let Ok(value) = std::env::var("RANKPEEK_SUMMONER_STATE") {
        state.state = match value.trim().to_ascii_lowercase().as_str() {
            "loading" => SummonerQueryState::Loading,
            "no-result" | "noresult" => SummonerQueryState::NoResult,
            "error" => SummonerQueryState::Error("查询失败：网络错误（示例状态）".to_owned()),
            _ => SummonerQueryState::Idle,
        };
        force_state_applied = !matches!(state.state, SummonerQueryState::Idle);
        if force_state_applied {
            state.submitted = true;
        }
    }
    if let Ok(value) = std::env::var("RANKPEEK_SUMMONER_RECENT") {
        let mut entries = Vec::new();
        for name in value
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            entries.push(RecentLookup::from_query(name));
        }
        if !entries.is_empty() {
            state.recent = entries;
        }
    }
    if let Ok(value) = std::env::var("RANKPEEK_SUMMONER_QUERY") {
        let value = value.trim().to_owned();
        if !value.is_empty() && !state.submitted {
            state.query = value.clone();
            remember_query(state, &value);
            state.submitted = true;
            state.state = SummonerQueryState::Loading;
            return;
        }
    }
    if state.submitted || force_state_applied {
        return;
    }
    // 外部带入的查询词（我的战绩行内详情/列表点玩家名字 → app 侧切页并写入 query）：
    // 直接提交查询，且不能被下面的“恢复上次查询”覆盖（旧版点名字就是立即查该玩家）。
    if !state.query.trim().is_empty() {
        state.submitted = true;
        state.state = SummonerQueryState::Loading;
        return;
    }
    // 旧版行为：进入战绩查询页时自动恢复上一次查询。
    if std::env::var_os("RANKPEEK_SUMMONER_NO_AUTORESTORE").is_some() || state.auto_restored {
        return;
    }
    state.auto_restored = true;
    let file = RecentLookupsStore::at(RecentLookupsStore::default_path()).load();
    let last = if file.last_lookup_name.trim().is_empty() {
        file.summoners
            .first()
            .map(RecentLookup::display_name)
            .unwrap_or_default()
    } else {
        file.last_lookup_name
    };
    if last.trim().is_empty() {
        return;
    }
    state.query = last.clone();
    state.submitted = true;
    state.state = SummonerQueryState::Loading;
}

/// 记录一次查询到最近历史并持久化。
fn remember_query(state: &mut SummonerUiState, query: &str) {
    let entry = state
        .recent
        .iter()
        .find(|entry| entry.display_name().eq_ignore_ascii_case(query))
        .cloned()
        .unwrap_or_else(|| RecentLookup::from_query(query));
    let mut file = RecentLookupsFile {
        last_lookup_name: String::new(),
        summoners: state.recent.clone(),
    };
    file.remember(entry);
    file.last_lookup_name = file
        .summoners
        .first()
        .map(RecentLookup::display_name)
        .unwrap_or_default();
    state.recent = file.summoners.clone();
    let _ = RecentLookupsStore::at(RecentLookupsStore::default_path()).save(&file);
}

fn header(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SummonerUiState,
    lookup: Option<&LookupEvent>,
    assets_cache: &mut AssetCache,
    actions: &mut Vec<Action>,
) {
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(20, 16));
    let mut search_focused = false;
    let frame_response = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("战绩查询")
                    .font(theme::bold(28.0))
                    .color(p.text),
            );
            ui.add_space(16.0);
            let mut enter_pressed = false;
            let search_fill = if ui.visuals().dark_mode { p.bg } else { p.card };
            egui::Frame::new()
                .fill(search_fill)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(9))
                .show(ui, |ui| {
                    let mut search = egui::TextEdit::singleline(&mut state.query)
                        .hint_text("名称#TAG（例：Player#12345）")
                        .desired_width(260.0)
                        .font(theme::font(13.0))
                        .text_color(p.text)
                        .margin(Margin::symmetric(10, 8));
                    if !ui.visuals().dark_mode {
                        search = search.background_color(search_fill);
                    }
                    let response = ui.add(search);
                    search_focused = response.has_focus();
                    enter_pressed = response.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                });
            if enter_pressed {
                submit(state, actions);
            }
            ui.add_space(6.0);
            if search_button(ui, p).clicked() {
                submit(state, actions);
            }
            let matches = lookup_matches(lookup);
            let champions = champion_options(matches);
            let queues = queue_options(matches);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if refresh_button(ui, p).clicked() {
                    submit(state, actions);
                }
                ui.add_space(10.0);
                queue_filter(ui, p, state, &queues);
                ui.add_space(10.0);
                champion_filter(ui, p, state, &champions);
            });
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if state.recent.is_empty() {
                ui.label(
                    RichText::new("最近查询：暂无")
                        .font(theme::font(11.0))
                        .color(p.text_tertiary),
                );
            }
            let recent = state.recent.clone();
            for entry in recent.iter().take(6) {
                let raw_name = entry.display_name();
                let entry_puuid = entry.puuid.trim();
                let entry_puuid = if entry_puuid.is_empty() {
                    None
                } else {
                    Some(entry_puuid)
                };
                let masked = crate::privacy::mask_display(&raw_name, entry_puuid);
                let name = masked
                    .split_once('#')
                    .map_or(masked.as_str(), |(nick, _)| nick);
                let selected = state.query == raw_name;
                let fill = if selected {
                    theme::tint(p.accent, 28)
                } else {
                    p.elevated
                };
                let stroke = if selected {
                    Stroke::new(1.0, theme::tint(p.accent, 120))
                } else {
                    Stroke::new(1.0, p.border)
                };
                // A single hit target includes the icon, nickname and padding.
                let color = if selected { p.text } else { p.text_secondary };
                let label = ui
                    .painter()
                    .layout_no_wrap(name.to_owned(), theme::bold(11.0), color);
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(41.0 + label.size().x, 30.0), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    15.,
                    if response.hovered() && !selected {
                        p.hover
                    } else {
                        fill
                    },
                );
                ui.painter()
                    .rect_stroke(rect, 15., stroke, egui::StrokeKind::Inside);
                let icon = egui::Rect::from_center_size(
                    rect.left_center() + egui::vec2(18., 0.),
                    Vec2::splat(18.),
                );
                if let Some(texture) = profile_icon(ui, assets_cache, entry.profile_icon_id) {
                    egui::Image::new((texture.id(), icon.size()))
                        .corner_radius(9)
                        .paint_at(ui, icon);
                } else {
                    ui.painter().circle_filled(icon.center(), 9., p.elevated);
                    ui.painter().text(
                        icon.center(),
                        egui::Align2::CENTER_CENTER,
                        name.chars().next().unwrap_or('?').to_string(),
                        theme::bold(9.),
                        p.text_secondary,
                    );
                }
                ui.painter().galley(
                    rect.left_center() + egui::vec2(32., -label.size().y / 2.),
                    label,
                    color,
                );
                if response
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    state.query = raw_name;
                    submit(state, actions);
                }
                ui.add_space(6.0);
            }
        });
    });
    if search_focused {
        ui.painter().rect_stroke(
            frame_response.response.rect.expand(1.0),
            CornerRadius::same(12),
            Stroke::new(1.0, theme::tint(p.accent, 110)),
            egui::StrokeKind::Outside,
        );
    }
}

fn submit(state: &mut SummonerUiState, actions: &mut Vec<Action>) {
    let query = state.query.trim().to_owned();
    if query.is_empty() {
        actions.push(Action::ShowToast("请输入 名称#TAG".to_owned()));
        return;
    }
    state.begin_lookup(&query);
    remember_query(state, &query);
    actions.push(Action::LookupSummoner(query));
}

fn lookup_matches(lookup: Option<&LookupEvent>) -> &[MatchSummary] {
    match lookup {
        Some(LookupEvent::Ready(data)) => &data.matches,
        _ => &[],
    }
}

fn champion_options(matches: &[MatchSummary]) -> Vec<(u64, String)> {
    let mut ids: Vec<u64> = matches
        .iter()
        .filter(|row| row.champion_id > 0)
        .map(|row| row.champion_id as u64)
        .collect();
    ids.sort();
    ids.dedup();
    ids.into_iter()
        .map(|id| (id, crate::champions::display_name(id)))
        .collect()
}

fn queue_options(matches: &[MatchSummary]) -> Vec<i32> {
    let mut queues: Vec<i32> = matches.iter().map(|row| row.queue_id).collect();
    queues.sort();
    queues.dedup();
    queues
}

fn queue_label(queue_id: i32) -> String {
    match queue_id {
        420 => "单双排".to_owned(),
        440 => "灵活组排".to_owned(),
        2400 => "海克斯大乱斗".to_owned(),
        400 => "匹配模式".to_owned(),
        430 => "匹配模式".to_owned(),
        450 => "大乱斗".to_owned(),
        490 => "快速匹配".to_owned(),
        1700 => "斗魂竞技场".to_owned(),
        1900 => "无限火力".to_owned(),
        0 => "未知队列".to_owned(),
        other => format!("队列 {other}"),
    }
}

fn search_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), p.hover);
    }
    let color = p.text_secondary;
    let center = rect.center();
    ui.painter()
        .circle_stroke(center + Vec2::new(-2.0, -2.0), 6.0, Stroke::new(1.8, color));
    ui.painter().line_segment(
        [center + Vec2::new(2.6, 2.6), center + Vec2::new(7.0, 7.0)],
        Stroke::new(2.0, color),
    );
    response.on_hover_text("查询")
}

fn refresh_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(255), p.card);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(255),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "↻",
        theme::bold(16.0),
        p.text_secondary,
    );
    response.on_hover_text("重新查询")
}

fn combo_style(ui: &mut Ui, p: &Palette) {
    ui.spacing_mut().interact_size.y = 34.0;
    ui.visuals_mut().widgets.inactive.bg_fill = p_card_color();
    ui.visuals_mut().widgets.inactive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgb(0x33, 0x33, 0x36));
    ui.visuals_mut().widgets.inactive.corner_radius = CornerRadius::same(9);
    ui.visuals_mut().widgets.hovered.bg_fill = Color32::from_rgb(0x26, 0x26, 0x29);
    ui.visuals_mut().widgets.open.bg_fill = Color32::from_rgb(0x1d, 0x1d, 0x1f);
    super::match_history::style_light_history_dropdown(ui, p);
}

fn p_card_color() -> Color32 {
    Color32::from_rgb(0x1d, 0x1d, 0x1f)
}

fn champion_filter(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SummonerUiState,
    options: &[(u64, String)],
) {
    ui.scope(|ui| {
        combo_style(ui, p);
        egui::ComboBox::from_id_salt("rp-summoner-champion")
            .selected_text(
                RichText::new(
                    state
                        .champion_filter
                        .map(crate::champions::display_name)
                        .unwrap_or_else(|| "全部英雄".to_owned()),
                )
                .font(theme::bold(12.0))
                .color(p.text),
            )
            .width(132.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.champion_filter.is_none(), "全部英雄")
                    .clicked()
                {
                    state.champion_filter = None;
                }
                for (champion, name) in options {
                    if ui
                        .selectable_label(state.champion_filter == Some(*champion), name)
                        .clicked()
                    {
                        state.champion_filter = Some(*champion);
                    }
                }
            });
    });
}

fn queue_filter(ui: &mut Ui, p: &Palette, state: &mut SummonerUiState, options: &[i32]) {
    ui.scope(|ui| {
        combo_style(ui, p);
        egui::ComboBox::from_id_salt("rp-summoner-queue")
            .selected_text(
                RichText::new(
                    state
                        .queue_filter
                        .map(queue_label)
                        .unwrap_or_else(|| "全部模式".to_owned()),
                )
                .font(theme::bold(12.0))
                .color(p.text),
            )
            .width(110.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(state.queue_filter.is_none(), "全部模式")
                    .clicked()
                {
                    state.queue_filter = None;
                }
                for queue in options {
                    if ui
                        .selectable_label(state.queue_filter == Some(*queue), queue_label(*queue))
                        .clicked()
                    {
                        state.queue_filter = Some(*queue);
                    }
                }
            });
    });
}

#[allow(clippy::too_many_arguments)]
fn result_card(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SummonerUiState,
    lookup: Option<&LookupEvent>,
    assets: &UiAssets,
    assets_cache: &mut AssetCache,
    catalog: &GameCatalog,
    match_detail: &mut crate::match_detail_ui::MatchDetailUi,
    connected: bool,
    badge: &super::hextech::sea::Badge,
    actions: &mut Vec<Action>,
) -> Option<(i64, egui::Rect)> {
    // history-shell：与我的战绩一致（16pt 圆角、18pt 内边距）。
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::symmetric(18, 18));
    frame
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            match &state.state {
                SummonerQueryState::NoResult => {
                    let name = masked_recent_name(state);
                    draw_unknown_result(ui, p, &name);
                    return None;
                }
                SummonerQueryState::Error(message) => {
                    if message.contains("查无此人") {
                        let name = masked_recent_name(state);
                        draw_unknown_result(ui, p, &name);
                    } else {
                        centered_message(ui, p, message, "可稍后重试或检查客户端连接。");
                    }
                    return None;
                }
                SummonerQueryState::Idle => {
                    centered_message(
                        ui,
                        p,
                        "输入 名称#TAG 查询其他召唤师",
                        "查询接口已就绪，回车即可查询。",
                    );
                    return None;
                }
                SummonerQueryState::Loading => {}
            }
            match lookup {
                Some(LookupEvent::Ready(data)) => {
                    return draw_result(
                        ui,
                        p,
                        state,
                        data,
                        assets,
                        assets_cache,
                        catalog,
                        match_detail,
                        connected,
                        badge,
                        actions,
                    )
                }
                Some(LookupEvent::Failed { message, .. }) => {
                    if message.contains("查无此人") {
                        draw_unknown_result(ui, p, state.query.trim());
                    } else {
                        centered_message(ui, p, "查询失败", message);
                    }
                }
                None | Some(LookupEvent::MoreMatches { .. }) => {
                    ui.vertical_centered(|ui| {
                        ui.add_space(44.0);
                        ui.spinner();
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("正在查询召唤师战绩…")
                                .font(theme::bold(14.0))
                                .color(p.text_secondary),
                        );
                        ui.add_space(44.0);
                    });
                }
            }
            None
        })
        .inner
}

/// 旧版查询结果卡的无数据形态（未定级 / 统计 -- / 暂无近期对局）。
/// 未知结果/最近记录里的展示名：隐私模式下按 recent puuid 掩码（旧版查询路由掩码）。
fn masked_recent_name(state: &SummonerUiState) -> String {
    match state.recent.first() {
        Some(entry) => {
            let entry_puuid = entry.puuid.trim();
            let entry_puuid = if entry_puuid.is_empty() {
                None
            } else {
                Some(entry_puuid)
            };
            crate::privacy::mask_display(&entry.display_name(), entry_puuid)
        }
        None => crate::privacy::mask_display(state.query.trim(), None),
    }
}

fn draw_unknown_result(ui: &mut Ui, p: &Palette, query: &str) {
    let (name, tag) = match query.split_once('#') {
        Some((name, tag)) => (name.trim().to_owned(), tag.trim().to_owned()),
        None => (query.trim().to_owned(), String::new()),
    };
    ui.horizontal(|ui| {
        let (avatar, _) = ui.allocate_exact_size(Vec2::splat(80.0), Sense::hover());
        ui.painter()
            .rect_filled(avatar, CornerRadius::same(18), p.elevated);
        ui.add_space(18.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(if tag.is_empty() {
                        name.clone()
                    } else {
                        format!("{name} #{tag}")
                    })
                    .font(theme::bold(20.0))
                    .color(p.text),
                );
            });
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(theme::tint(p.success, 32))
                .corner_radius(CornerRadius::same(255))
                .inner_margin(Margin::symmetric(8, 2))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("暂无战绩")
                            .font(theme::bold(11.0))
                            .color(p.success),
                    );
                });
        });
        ui.add_space(26.0);
        // 双段位“未定级”
        ui.horizontal(|ui| {
            for _ in 0..2 {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let (icon, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                        ui.painter()
                            .rect_filled(icon, CornerRadius::same(255), p.elevated);
                        ui.add_space(6.0);
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("未定级")
                                    .font(theme::bold(12.0))
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new("暂无排位数据")
                                    .font(theme::font(10.0))
                                    .color(p.text_tertiary),
                            );
                        });
                    });
                });
                ui.add_space(20.0);
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(400.0, 66.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    for label in ["KDA", "胜率", "伤害", "金币", "参团"] {
                        ui.allocate_ui_with_layout(
                            Vec2::new(64.0, 56.0),
                            Layout::top_down(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing = Vec2::ZERO;
                                ui.label(
                                    RichText::new(label)
                                        .font(theme::bold(11.0))
                                        .color(p.text_tertiary),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("--")
                                        .font(theme::bold(16.0))
                                        .color(p.text_secondary),
                                );
                            },
                        );
                        ui.add_space(16.0);
                    }
                },
            );
        });
    });
    let _ = tag;
    ui.add_space(6.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(
            RichText::new("已统计 0 局的数据")
                .font(theme::font(10.0))
                .color(p.text_tertiary),
        );
    });
    ui.add_space(14.0);
    egui::Frame::new()
        .fill(p.elevated)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("暂无近期对局")
                    .font(theme::bold(13.0))
                    .color(p.text),
            );
            ui.add_space(5.0);
            ui.label(
                RichText::new("近期可用战绩不足，暂时无法在这里展示。")
                    .font(theme::font(11.0))
                    .color(p.text_secondary),
            );
        });
}

fn centered_message(ui: &mut Ui, p: &Palette, title: &str, body: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(44.0);
        ui.label(RichText::new(title).font(theme::bold(15.0)).color(p.text));
        ui.add_space(6.0);
        ui.label(
            RichText::new(body)
                .font(theme::font(12.0))
                .color(p.text_tertiary),
        );
        ui.add_space(44.0);
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_result(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SummonerUiState,
    data: &SummonerLookup,
    assets: &UiAssets,
    assets_cache: &mut AssetCache,
    catalog: &GameCatalog,
    match_detail: &mut crate::match_detail_ui::MatchDetailUi,
    connected: bool,
    badge: &super::hextech::sea::Badge,
    actions: &mut Vec<Action>,
) -> Option<(i64, egui::Rect)> {
    let visible = state
        .visible_limit
        .max(crate::data::SUMMONER_MATCH_PAGE_SIZE)
        .min(data.matches.len());
    let matches = filtered_matches(state, &data.matches[..visible]);
    apply_acceptance_expand(state, data);
    let records: Vec<_> = data
        .matches
        .iter()
        .take(crate::match_history_data::OVERVIEW_LOOKBACK)
        .map(|r| lookup_match_record(r, &data.profile.puuid))
        .collect();
    let tags = super::profile_tags::tags(records.iter().collect(), &data.profile.puuid, |id| {
        data.details
            .get(&id)
            .map(AsRef::as_ref)
            .or_else(|| match_detail.cached(&data.profile.puuid, id))
    });
    query_profile_card(
        &tags.chips,
        ui,
        p,
        &data.profile,
        &data.ranked,
        &data.matches,
        badge,
        actions,
        assets,
        assets_cache,
    );
    tags.relationships(ui, p, assets_cache);
    ui.add_space(18.0);
    if matches.is_empty() {
        egui::Frame::new()
            .fill(p.elevated)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(16, 18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("暂无近期对局")
                        .font(theme::bold(14.0))
                        .color(p.text),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("该召唤师最近没有可展示的对局。")
                        .font(theme::font(12.0))
                        .color(p.text_secondary),
                );
            });
    }
    let looked_up_puuid = &data.profile.puuid;
    super::match_history::ensure_augment_catalog(&mut state.detail_state);
    let augment_catalog = state.detail_state.augment_catalog.clone();
    let active_match = state.pin_match.or(state.expanded_match);
    let mut active_header = None;
    let mut prefetch = None;
    let mut loading = false;
    for (index, row) in matches.iter().enumerate() {
        if index > 0 {
            ui.add_space(12.0);
        }
        let record = lookup_match_record(row, looked_up_puuid);
        let key = DetailKey::from(&record);
        let mut detail_fetch = match_detail.fetch_state(&key);
        let sea_game = if record.queue_id == Some(2400) {
            row.sea_game
                .clone()
                .or_else(|| badge.game(&record.match_id, looked_up_puuid))
                .or_else(|| match_detail.sea_game(&record.account_puuid, &record.match_id))
        } else {
            None
        };
        let batch = data.details.get(&row.game_id).map(AsRef::as_ref);
        let detail = batch
            .filter(|d| d.source == rp_store::MatchDetailSource::MatchDetails)
            .or_else(|| match_detail.get(&record.account_puuid, &record.match_id))
            .or(batch);
        let expanded = state.expanded_match == Some(row.game_id);
        let highlighted = state.pin_match == Some(row.game_id);
        let (rect, clicked) = query_match_row(
            actions,
            ui,
            p,
            &record,
            expanded,
            highlighted,
            assets_cache,
            catalog,
            &augment_catalog,
            detail,
            looked_up_puuid,
            sea_game
                .as_deref()
                .and_then(|g| g.player(looked_up_puuid))
                .map(|p| p.score()),
        );
        if clicked {
            state.begin_pin((!expanded).then_some(row.game_id));
            ui.ctx().request_repaint();
        }
        if active_match == Some(row.game_id) {
            active_header = Some((row.game_id, rect));
        }
        let still_expanded = expanded && state.expanded_match == Some(row.game_id);
        // Only when the batch was incomplete (e.g. LCU fallback), fill visible rows one at a time.
        loading |= detail_fetch == DetailFetchState::Loading;
        if prefetch.is_none()
            && needs_prefetch(
                connected,
                ui.is_rect_visible(rect),
                detail_fetch,
                detail.is_some_and(|d| d.source == rp_store::MatchDetailSource::MatchDetails),
            )
        {
            prefetch = Some(Action::FetchMatchDetail(key.clone(), record.region.clone()));
        }
        let wants_detail = still_expanded || highlighted;
        if connected && detail_fetch != DetailFetchState::Loading && wants_detail {
            let needs_full = detail
                .is_none_or(|detail| detail.source == rp_store::MatchDetailSource::MatchSummary);
            let first_request = state.requested_detail != Some(row.game_id);
            state.requested_detail = Some(row.game_id);
            if needs_full && first_request {
                loading = true;
                actions.push(Action::FetchMatchDetail(key, record.region.clone()));
                detail_fetch = DetailFetchState::Loading;
            }
        }
        if still_expanded {
            state.detail_state.sea_game = sea_game;
            super::match_history::render_shared_match_detail(
                ui,
                p,
                &record,
                &mut state.detail_state,
                actions,
                detail,
                detail_fetch,
                catalog,
                assets_cache,
                looked_up_puuid,
            );
        }
    }
    if !loading {
        actions.extend(prefetch);
    }
    history_footer(ui, p, state, data, actions);
    active_header
}

fn position_active_match(
    ui: &mut Ui,
    state: &mut SummonerUiState,
    game_id: i64,
    header: egui::Rect,
    top_inset: f32,
) {
    let pending = state.pin_match == Some(game_id);
    if !pending && state.expanded_match != Some(game_id) {
        return;
    }
    let viewport = ui.clip_rect();
    let distance = header.top() - viewport.top() - top_inset;
    let tail = viewport.bottom() + distance - ui.min_rect().bottom();
    if tail > 0.0 {
        ui.add_space(tail);
    }

    if pending {
        if distance.abs() <= 0.5 {
            state.expanded_match = state.pin_match.take();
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

/// 验收/截图用：RANKPEEK_SUMMONER_EXPAND_MATCH_ID 精确置顶并展开某局（仅消费一次）。
fn apply_acceptance_expand(state: &mut SummonerUiState, data: &SummonerLookup) {
    if state.acceptance_expand_applied {
        return;
    }
    let Ok(value) = std::env::var("RANKPEEK_SUMMONER_EXPAND_MATCH_ID") else {
        return;
    };
    let Ok(game_id) = value.trim().parse::<i64>() else {
        return;
    };
    if !data.matches.iter().any(|row| row.game_id == game_id) {
        return;
    }
    state.acceptance_expand_applied = true;
    state.begin_pin(Some(game_id));
    super::match_history::apply_acceptance_tab(&mut state.detail_state);
}

/// 验收/截图用：RANKPEEK_SUMMONER_AUTO_LOAD=<目标已加载场数> 自动触发「加载更多」，
/// 行为与点击 footer 按钮相同（每次一页，不并发）。
fn auto_load_more(state: &mut SummonerUiState, data: &SummonerLookup, actions: &mut Vec<Action>) {
    let Some(target) = std::env::var("RANKPEEK_SUMMONER_AUTO_LOAD")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
    else {
        return;
    };
    if state
        .visible_limit
        .max(crate::data::SUMMONER_MATCH_PAGE_SIZE)
        >= target
        || state.loading_more
        || state.more_error.is_some()
    {
        return;
    }
    request_next(state, data, actions);
}

fn request_next(state: &mut SummonerUiState, data: &SummonerLookup, actions: &mut Vec<Action>) {
    let size = crate::data::SUMMONER_MATCH_PAGE_SIZE;
    let shown = state.visible_limit.max(size);
    if shown < data.matches.len() {
        state.visible_limit = (shown + size).min(data.matches.len());
        return;
    }
    let Some(offset) = data.next_match_offset else {
        return;
    };
    state.loading_more = true;
    state.more_error = None;
    actions.push(Action::LoadMoreSummonerMatches {
        puuid: data.profile.puuid.clone(),
        offset,
    });
}

fn history_footer(
    ui: &mut Ui,
    p: &Palette,
    state: &mut SummonerUiState,
    data: &SummonerLookup,
    actions: &mut Vec<Action>,
) {
    let total = state
        .visible_limit
        .max(crate::data::SUMMONER_MATCH_PAGE_SIZE)
        .min(data.matches.len());
    auto_load_more(state, data, actions);
    if data.next_match_offset.is_some() || total < data.matches.len() {
        ui.add_space(12.0);
        let label = if state.loading_more {
            "正在加载更多战绩…".to_owned()
        } else if let Some(message) = &state.more_error {
            format!("加载更多失败：{message}，点击重试")
        } else {
            format!("已加载 {total} 场战绩，加载更多")
        };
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
                );
            });
        });
        if !state.loading_more {
            let response = ui
                .interact(
                    inner.response.rect,
                    ui.scope_id().with("rp-summoner-load-more"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                request_next(state, data, actions);
                ui.ctx().request_repaint();
            }
            if response.hovered() {
                ui.painter().rect_stroke(
                    response.rect,
                    CornerRadius::same(8),
                    Stroke::new(1.0, theme::tint(p.accent, 110)),
                    egui::StrokeKind::Inside,
                );
            }
        }
    } else if total > 0 {
        ui.add_space(12.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(format!("已加载 {total} 场战绩，没有更多了。"))
                    .font(theme::font(12.0))
                    .color(p.text_tertiary),
            );
        });
    }
}

/// 旧版队列 id → 展示名（查询结果里 LCU 只给 queueId）。
fn lookup_queue_label(queue_id: i32) -> &'static str {
    match queue_id {
        420 => "单排/双排",
        440 => "灵活组排",
        430 => "匹配模式",
        450 => "极地大乱斗",
        2400 => "海克斯大乱斗",
        2000 => "教程",
        _ => "其他",
    }
}

/// 把 LCU 查询结果的一条 MatchSummary 合成「我的战绩」行结构，复用其行内详情渲染。
fn needs_prefetch(connected: bool, visible: bool, fetch: DetailFetchState, full: bool) -> bool {
    connected && visible && fetch == DetailFetchState::Idle && !full
}

fn lookup_match_record(row: &MatchSummary, puuid: &str) -> MatchRecordRow {
    MatchRecordRow {
        id: row.game_id,
        region: String::new(),
        match_id: row.game_id.to_string(),
        account_puuid: puuid.to_owned(),
        queue_id: Some(i64::from(row.queue_id)),
        queue_name: Some(lookup_queue_label(row.queue_id).to_owned()),
        game_mode: None,
        game_version: None,
        game_creation: Some(row.game_creation_ms),
        game_duration: Some(i64::from(row.duration_seconds)),
        champion_id: Some(i64::from(row.champion_id)),
        win: Some(if row.win { 1 } else { 0 }),
        kills: Some(i64::from(row.kills)),
        deaths: Some(i64::from(row.deaths)),
        assists: Some(i64::from(row.assists)),
        lane: None,
        role: None,
        fetched_at: String::new(),
        updated_at: String::new(),
        gold_earned: row.gold_earned.map(i64::from),
        total_damage_dealt_to_champions: row.total_damage_dealt_to_champions.map(i64::from),
        // SGP 完整队伍可直接使用，单人摘要保持缺值。
        team_kills: row.team_kills,
    }
}

fn filtered_matches<'a>(
    state: &SummonerUiState,
    matches: &'a [MatchSummary],
) -> Vec<&'a MatchSummary> {
    matches
        .iter()
        .filter(|row| {
            state
                .champion_filter
                .map(|champion| row.champion_id as u64 == champion)
                .unwrap_or(true)
        })
        .filter(|row| {
            state
                .queue_filter
                .map(|queue| row.queue_id == queue)
                .unwrap_or(true)
        })
        .collect()
}
pub(super) fn profile_icon(
    ui: &Ui,
    cache: &mut AssetCache,
    id: u32,
) -> Option<egui::TextureHandle> {
    if id == 0 {
        return None;
    }
    cache.get_or_request(
        ui.ctx(),
        &format!("/lol-game-data/assets/v1/profile-icons/{id}.jpg"),
    )
}

fn draw_icon(ui: &Ui, texture: &egui::TextureHandle, rect: egui::Rect, alpha: f32) {
    ui.painter().image(
        texture.id(),
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::from_white_alpha((alpha * 255.0) as u8),
    );
}

fn format_time(epoch_ms: i64) -> String {
    let text = rp_business::time::format_iso8601_utc(epoch_ms + 8 * 3_600_000);
    match (text.get(5..7), text.get(8..10), text.get(11..16)) {
        (Some(month), Some(day), Some(time)) => format!("{month}{day} {time}"),
        _ => text,
    }
}

fn format_duration(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

// ===== QUERY PARITY: copied private visual primitives (match_history read-only) =====

fn query_player_query(participant: &ParticipantDetail) -> Option<String> {
    let game_name = participant.game_name.as_deref()?.trim();
    let tag_line = participant.tag_line.as_deref()?.trim();
    if game_name.is_empty() || tag_line.is_empty() {
        return None;
    }
    Some(format!("{game_name}#{tag_line}"))
}

fn query_player_display_name(participant: &ParticipantDetail) -> String {
    let name = query_player_query(participant)
        .or_else(|| participant.full_name.clone())
        .unwrap_or_else(|| format!("未知玩家 {}", participant.participant_id));
    // 隐私模式：对局详情参与者名按 participant.puuid 掩码（hover 文案也走这里）。
    crate::privacy::mask_display(&name, participant.puuid.as_deref())
}

/// 强化图标路径：优先 GameCatalog（cherry-augments.json 的 iconPath），
/// 老代码里 catalog 请求的是旧路径 augments.json（404），所以再用本地数据包的 iconSmall 兜底。
fn query_augment_asset_path(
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

fn query_fetch_augment_texture(
    ui: &Ui,
    assets_cache: &mut crate::asset_cache::AssetCache,
    catalog: &GameCatalog,
    augments: &HashMap<u64, AugmentInfo>,
    id: i64,
) -> Option<egui::TextureHandle> {
    let path = query_augment_asset_path(catalog, augments, id);
    assets_cache.get_by_id_with(ui.ctx(), AssetKind::Augment, id, path.as_deref())
}

fn query_augment_rarity_color(rarity: u8) -> Color32 {
    // 旧版 main.css augment-rarity-* 边框色：silver/gold/prismatic/bronze。
    match rarity {
        1 => Color32::from_rgb(198, 211, 226),
        2 => Color32::from_rgb(220, 174, 82),
        3 => Color32::from_rgb(218, 157, 255),
        4 => Color32::from_rgb(187, 124, 70),
        _ => Color32::from_rgb(124, 139, 164),
    }
}

fn query_augment_at(participant: &ParticipantDetail, index: usize) -> Option<i64> {
    match participant.augment_slots.as_ref() {
        Some(slots) => slots.get(index).copied().flatten(),
        None => participant.augments.as_ref()?.get(index).copied(),
    }
}

/// 强化稀有度 tone：catalog 优先，缺数据包时回退本地定义。
fn query_augment_tone(
    catalog: &GameCatalog,
    local: &HashMap<u64, AugmentInfo>,
    id: i64,
) -> Option<u8> {
    catalog.augment_rarity_tone(id).or_else(|| {
        let rarity = local.get(&u64::try_from(id).ok()?)?.rarity;
        // 本地数据包使用 0/1/2，素材目录使用 1/2/3。
        (rarity <= 2).then(|| rarity + 1)
    })
}

fn query_paint_augment_slot(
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

fn query_find_self_participant<'a>(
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

fn query_format_number(value: Option<i64>) -> String {
    match value {
        Some(value) if value >= 1000 => format!("{:.1}k", value as f64 / 1000.0),
        Some(value) => value.to_string(),
        None => "—".to_owned(),
    }
}

fn query_team_kills_for(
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

fn query_participation_text(
    participant: Option<&ParticipantDetail>,
    team_kills: Option<i64>,
) -> String {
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

fn query_stat_perk(stat: Option<i64>) -> String {
    stat.map(|value| value.to_string())
        .unwrap_or_else(|| "—".to_owned())
}

fn query_icon_fade(ui: &Ui, row_id: i64) -> f32 {
    let id = ui.scope_id().with(("rp-mh-champion-icon", row_id));
    let value = ui.ctx().animate_bool_with_time(id, true, 0.2);
    if value < 1.0 {
        ui.ctx().request_repaint();
    }
    value
}

fn query_champion_label(row: &MatchRecordRow) -> String {
    row.champion_id
        .filter(|id| *id > 0)
        .map(|id| crate::champions::display_name(id as u64))
        .unwrap_or_else(|| "未知英雄".to_owned())
}

fn query_record_queue_label(row: &MatchRecordRow) -> String {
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

fn query_kda_text(row: &MatchRecordRow) -> String {
    format!(
        "{} / {} / {}",
        row.kills.unwrap_or(0),
        row.deaths.unwrap_or(0),
        row.assists.unwrap_or(0)
    )
}

fn query_kda_ratio(row: &MatchRecordRow) -> String {
    let kills = row.kills.unwrap_or(0) as f64;
    let deaths = row.deaths.unwrap_or(0) as f64;
    let assists = row.assists.unwrap_or(0) as f64;
    format!("{:.1}", (kills + assists) / deaths.max(1.0))
}

fn query_match_time(row: &MatchRecordRow) -> String {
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

#[allow(clippy::too_many_arguments)]
fn query_match_row(
    actions: &mut Vec<Action>,
    ui: &mut Ui,
    p: &Palette,
    row: &MatchRecordRow,
    expanded: bool,
    highlighted: bool,
    assets_cache: &mut AssetCache,
    catalog: &GameCatalog,
    augment_catalog: &HashMap<u64, AugmentInfo>,
    detail: Option<&MatchDetail>,
    self_puuid: &str,
    sea_score: Option<f64>,
) -> (egui::Rect, bool) {
    // 旧版 MatchHistoryCard：98px 高、grid 86 | 1fr | 74 | auto(5+5 头像) | 26(chevron)，gap 12、padding 10/12。
    let dark = ui.visuals().dark_mode;
    let win = row.win == Some(1);
    let card_colors = super::match_history::match_card_colors(ui, p, win);
    let bg = card_colors.fill;
    let accent = card_colors.result;
    let estimated = egui::Rect::from_min_size(
        ui.next_widget_position(),
        Vec2::new(ui.available_width(), 98.0),
    );
    let hovered = ui.rect_contains_pointer(estimated);
    let pinned = highlighted;
    let icons_visible = ui.is_rect_visible(estimated);
    let self_participant =
        detail.and_then(|detail| query_find_self_participant(detail, self_puuid, row));
    let augment_ids = self_participant
        .and_then(|participant| participant.augments.as_deref())
        .unwrap_or_default();
    let perks = super::match_history::perk_pair(self_participant);
    let frame = egui::Frame::new()
        .fill(if pinned || hovered {
            card_colors.hover_fill
        } else {
            bg
        })
        .stroke(Stroke::new(
            1.0,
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
    let mut hovered_player = None;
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
                    RichText::new(query_record_queue_label(row))
                        .font(theme::font(11.0))
                        .color(p.text_secondary),
                );
                ui.label(
                    RichText::new(query_match_time(row))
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
                                                        query_augment_at(participant, index)
                                                    });
                                                let texture = if icons_visible {
                                                    augment_id.and_then(|id| {
                                                        query_fetch_augment_texture(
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
                                                query_paint_augment_slot(
                                                    ui,
                                                    slot,
                                                    texture.as_ref(),
                                                    augment_id.and_then(|id| {
                                                        query_augment_tone(
                                                            catalog,
                                                            augment_catalog,
                                                            id,
                                                        )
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
                                    RichText::new(query_kda_text(row))
                                        .font(theme::bold(18.0))
                                        .color(p.text),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(format!("KDA {}", query_kda_ratio(row)))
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
                                    RichText::new(query_participation_text(
                                        self_participant,
                                        query_team_kills_for(detail, self_participant),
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
                    let tags =
                        super::match_history::achievement_tags(detail, self_participant, dark);
                    if let Some(first_item) = first_item_rect.filter(|_| !tags.is_empty()) {
                        // 以装备的实际位置为锚点，标签的高度不参与主行布局。
                        let tags_start = first_item.left_bottom() + Vec2::new(0.0, 5.0);
                        let mut tags_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .id_salt("query_achievement_tags")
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
            super::match_history::sea_badge(ui, p, row.queue_id, sea_score);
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
                                if let Some(query) = super::match_history::draw_player_slot(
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
                        RichText::new(if expanded { "︿" } else { "﹀" })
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
    let clicked = clicked_player.is_none() && response.clicked();
    if let Some(query) = clicked_player {
        actions.push(Action::LookupSummoner(query));
    }
    (frame_response.response.rect, clicked)
}

/// 查询结果资料卡：按「我的战绩」profile_card 同视觉（身份/段位/5 列统计 + 样本数）。
#[allow(clippy::too_many_arguments)]
fn query_profile_card(
    tags: &[super::gaming::tags::TagChip],
    ui: &mut Ui,
    p: &Palette,
    profile: &Profile,
    ranked: &[RankedInfo],
    matches: &[MatchSummary],
    badge: &super::hextech::sea::Badge,
    actions: &mut Vec<Action>,
    assets: &UiAssets,
    assets_cache: &mut AssetCache,
) {
    let avail = ui.available_width();
    let gap = 17.0_f32;
    let rank_width = 230.0_f32;
    let identity_width = ((avail - gap * 2.0 - rank_width) * 328.0 / 786.0).max(210.0_f32);
    let stats_width = (avail - gap * 2.0 - rank_width - identity_width).max(330.0_f32);
    let row_height = 92.0_f32;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        // identity：头像 62 + 等级角标 + 名字/tag/状态 chip。
        ui.allocate_ui_with_layout(
            Vec2::new(identity_width, row_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.set_min_width(identity_width);
                let (avatar_rect, _) = ui.allocate_exact_size(Vec2::splat(62.0), Sense::hover());
                let avatar = profile_icon(ui, assets_cache, profile.profile_icon_id);
                super::match_history::paint_profile_avatar(ui, p, avatar.as_ref(), avatar_rect);
                // level-badge：right/bottom -5、min-width24、高20、11px/700、pill。
                let text = profile.level.to_string();
                let galley = ui
                    .painter()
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
                            let display = crate::privacy::mask_display(
                                &format!("{}#{}", profile.game_name, profile.tag_line),
                                Some(&profile.puuid),
                            );
                            super::profile_tags::copy_name(
                                ui,
                                p,
                                display,
                                Some(format!("{}#{}", profile.game_name, profile.tag_line)),
                                actions,
                            );
                        });
                        ui.add_space(5.0);
                        super::profile_tags::show(ui, p, tags);
                    },
                );
            },
        );
        // rank：左右分隔线、2 行 42+8。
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
        let rank_left = rank_rect.left() + 10.0;
        if ranked.is_empty() {
            ui.painter().text(
                egui::pos2(rank_left, rank_rect.center().y),
                egui::Align2::LEFT_CENTER,
                "未定级",
                theme::font(12.0),
                p.text_tertiary,
            );
        } else {
            let mut item_top = rank_rect.top();
            for ranked in ranked.iter().take(2) {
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
        // stats：5 列 + 底部 sample-count（最近 20 场排位非 remake 样本，不受筛选影响）。
        let (stats_rect, _) =
            ui.allocate_exact_size(Vec2::new(stats_width, row_height), Sense::hover());
        badge.paint(ui, p, stats_rect, actions);
        let stats = query_profile_stats(matches);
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
            if stats.sample_count == 0 {
                "暂无排位或海斗样本".into()
            } else {
                let ranked = matches
                    .iter()
                    .take(crate::match_history_data::OVERVIEW_LOOKBACK)
                    .any(|m| {
                        matches!(m.queue_id, 420 | 440)
                            && (m.duration_seconds == 0
                                || m.duration_seconds
                                    >= crate::match_history_data::REMAKE_DURATION_THRESHOLD_SECONDS
                                        as u32)
                    });
                format!(
                    "已统计 {} 局{}",
                    stats.sample_count,
                    if ranked { "排位" } else { "海斗" }
                )
            },
            theme::font(11.0),
            p.text_tertiary,
        );
    });
}

/// 查询页资料卡：最近 20 场排位（420/440，剔除 remake）样本，用户为被查询者。
/// 缺少完整队伍时不推算参团。
fn query_profile_stats(matches: &[MatchSummary]) -> RecentPerformanceStats {
    let samples: Vec<PerformanceSample> = matches
        .iter()
        .map(|row| PerformanceSample {
            queue_id: Some(i64::from(row.queue_id)),
            game_creation: Some(row.game_creation_ms),
            game_duration: Some(i64::from(row.duration_seconds)),
            win: Some(row.win),
            kills: Some(i64::from(row.kills)),
            deaths: Some(i64::from(row.deaths)),
            assists: Some(i64::from(row.assists)),
            gold_earned: row.gold_earned.map(i64::from),
            damage_to_champions: row.total_damage_dealt_to_champions.map(i64::from),
            team_kills: row.team_kills,
        })
        .collect();
    let ranked = recent_performance_stats(&samples);
    if ranked.sample_count != 0 {
        return ranked;
    }
    crate::match_history_data::performance_for_queues(&samples, &[2400])
}

#[test]
#[ignore = "requires isolated RANKPEEK_RECENT_LOOKUPS_FILE"]
fn recent_chip_clicks() {
    let path = RecentLookupsStore::default_path();
    assert!(path.starts_with(std::env::temp_dir()) && !path.exists());
    for x in [39., 82.] {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::ThemeChoice::Dark);
        let mut state = SummonerUiState::default();
        state.recent.push(RecentLookup::from_query("Example#12345"));
        let mut actions = vec![];
        let pos = egui::pos2(x, 79.);
        for down in [None, Some(true), Some(false)] {
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1100., 400.),
                )),
                ..Default::default()
            };
            input.events.push(egui::Event::PointerMoved(pos));
            if let Some(pressed) = down {
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let mut frame = ctx.run_ui(input, |ui| {
                header(
                    ui,
                    &theme::dark_palette(),
                    &mut state,
                    None,
                    &mut AssetCache::default(),
                    &mut actions,
                )
            });
            frame.textures_delta.clear();
        }
        assert_eq!(
            actions,
            vec![Action::LookupSummoner("Example#12345".into())],
            "x={x}"
        );
    }
}

#[cfg(test)]
mod profile_stats_tests {
    use super::*;

    fn summary(
        game_id: i64,
        queue_id: i32,
        game_creation_ms: i64,
        duration_seconds: u32,
        kills: u32,
        deaths: u32,
        assists: u32,
        win: bool,
        gold_earned: Option<u32>,
        damage: Option<u32>,
    ) -> MatchSummary {
        MatchSummary {
            scoreboard: None,
            sea_game: None,
            game_id,
            champion_id: 103,
            win,
            kills,
            deaths,
            assists,
            gold_earned,
            total_damage_dealt_to_champions: damage,
            team_kills: None,
            queue_id,
            duration_seconds,
            game_creation_ms,
            items: [0; 7],
            spells: [0; 2],
            perk_id: None,
            perk_primary_style: None,
            perk_sub_style: None,
            team_id: 100,
            champ_level: 15,
        }
    }

    #[test]
    fn query_profile_stats_use_recent_ranked_sample_as_the_looked_up_player() {
        let mut matches = Vec::new();
        // 旧排位、海斗、remake 都在回看范围内，但不能进入样本。
        for id in 1..=5 {
            matches.push(summary(
                id,
                420,
                id,
                1200,
                99,
                0,
                99,
                true,
                Some(1),
                Some(1),
            ));
        }
        for id in 6..=10 {
            matches.push(summary(
                id,
                2400,
                100 + id,
                1200,
                50,
                1,
                50,
                true,
                Some(1),
                Some(1),
            ));
        }
        for id in 11..=15 {
            matches.push(summary(
                id,
                420,
                110 + id,
                180,
                20,
                0,
                20,
                true,
                Some(1),
                Some(1),
            ));
        }
        // 最近 20 场排位（16..35），其中偶数场胜。
        for id in 16..=35 {
            let queue = if id % 2 == 0 { 420 } else { 440 };
            matches.push(summary(
                id,
                queue,
                200 + id,
                1200,
                3,
                2,
                5,
                id % 2 == 0,
                Some(2000 + id as u32 * 200),
                Some(10_000 + id as u32 * 200),
            ));
        }
        let stats = query_profile_stats(&matches);
        assert_eq!(stats.sample_count, 20);
        assert_eq!(stats.kda, Some(4.0));
        assert_eq!(stats.win_rate, Some(50.0));
        assert_eq!(stats.average_gold, Some(7100.0));
        assert_eq!(stats.average_damage, Some(15_100.0));
        // 查询摘要无 teamKills：参团保持缺值，不按 0 或 100% 臆造。
        assert_eq!(stats.average_participation, None);
        let values = performance_stat_values(&stats);
        assert_eq!(values[0], ("KDA", "4.0".to_owned()));
        assert_eq!(values[1], ("胜率", "50%".to_owned()));
        assert_eq!(values[2], ("伤害", "15.1k".to_owned()));
        assert_eq!(values[3], ("金币", "7.1k".to_owned()));
        assert_eq!(values[4], ("参团", "--".to_owned()));
    }

    #[test]
    fn query_profile_stats_keep_zero_kills_and_missing_metrics_explicit() {
        let mut matches = Vec::new();
        for id in 1..=20 {
            matches.push(summary(
                id,
                420,
                1000 + id,
                1200,
                0,
                0,
                4,
                false,
                Some(500 + id as u32 * 200),
                None,
            ));
        }
        let stats = query_profile_stats(&matches);
        assert_eq!(stats.sample_count, 20);
        assert_eq!(stats.kda, Some(80.0));
        assert_eq!(stats.win_rate, Some(0.0));
        assert_eq!(stats.average_damage, None);
        assert_eq!(stats.average_participation, None);
        let values = performance_stat_values(&stats);
        assert_eq!(values[0], ("KDA", "80.0".to_owned()));
        assert_eq!(values[1], ("胜率", "0%".to_owned()));
        assert_eq!(values[2], ("伤害", "--".to_owned()));
        assert_eq!(values[3], ("金币", "2.6k".to_owned()));
        assert_eq!(values[4], ("参团", "--".to_owned()));

        assert_eq!(
            performance_stat_values(&query_profile_stats(&[])),
            [
                ("KDA", "--".to_owned()),
                ("胜率", "--".to_owned()),
                ("伤害", "--".to_owned()),
                ("金币", "--".to_owned()),
                ("参团", "--".to_owned()),
            ]
        );
    }

    #[test]
    fn lookup_row_keeps_target_metrics_and_never_invents_team_kills() {
        let row = summary(
            42,
            3270,
            1_234_567,
            300,
            0,
            0,
            0,
            false,
            Some(12_345),
            Some(0),
        );
        let record = lookup_match_record(&row, "looked-up-puuid");
        assert_eq!(record.account_puuid, "looked-up-puuid");
        assert_eq!(record.kills, Some(0));
        assert_eq!(record.deaths, Some(0));
        assert_eq!(record.assists, Some(0));
        assert_eq!(record.win, Some(0));
        assert_eq!(record.gold_earned, Some(12_345));
        assert_eq!(record.total_damage_dealt_to_champions, Some(0));
        assert_eq!(record.team_kills, None);
    }

    #[test]
    fn summary_fallback_only_schedules_visible_idle_rows() {
        use DetailFetchState::*;
        assert!(needs_prefetch(true, true, Idle, false));
        assert!(!needs_prefetch(true, true, Idle, true));
        assert!(!needs_prefetch(false, true, Idle, false));
        assert!(!needs_prefetch(true, false, Idle, false));
        assert!(!needs_prefetch(true, true, Loading, false));
        assert!(!needs_prefetch(true, true, Failed, false));
    }

    #[test]
    fn sea_only_profile_shows_summary() {
        let matches = vec![summary(
            42,
            2400,
            120,
            1050,
            16,
            14,
            30,
            true,
            Some(1),
            Some(2),
        )];
        assert_eq!(query_profile_stats(&matches).sample_count, 1);
    }
}
