//! 首页展示当前账号、趋势与今日签，以及可跳转的最近战绩。
//! 趋势曲线由当前账号的 ctx.matches（MatchesLoad 摘要行）+ ctx.match_detail 详情驱动；
//! 对拍夹具仅存在于单元测试，绝不在运行时回退样本或上一账号数据。

use std::collections::HashMap;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, Vec2,
};
use rp_business::legacy_frontend::tier_map::{format_rank_division_label, get_tier_short};
use rp_business::legacy_frontend::trends::{
    aggregate_trend, TrendLane, TrendMetric, TrendOptions, TrendPoint, TrendQueue,
};
use rp_core::client::{ClientSnapshot, RankedInfo};

use crate::legacy_matches::{MatchesLoad, MatchesUiState};
use crate::theme::{self, Palette};

use super::Action;
use crate::home_state::{trend_empty_text, TrendUiState};

/// 首页跨帧状态。
pub struct HomeUiState {
    banner: super::artwork::Banner,
    sea_mode: bool,
    sea_metric: usize,
    pub queue: TrendQueue,
    pub lane: TrendLane,
    pub metric: TrendMetric,
    /// 当前账号趋势状态/条目（仅由 ctx.matches + ctx.match_detail 构建；隔离开关见 home_state）。
    pub trend: TrendUiState,
    rp_scores: HashMap<(String, i64), (Option<i64>, Option<f64>)>,
    pending_trend: bool,
    /// 仅手动抽签时记录卷轴开始时间。
    fortune_anim: Option<f64>,
}

impl HomeUiState {
    pub(crate) fn bridge_pool(&self) -> bool {
        self.banner.bridge
    }
}

impl Default for HomeUiState {
    fn default() -> Self {
        Self {
            banner: Default::default(),
            sea_mode: std::env::var("RANKPEEK_HOME_SEA").as_deref() == Ok("1"),
            sea_metric: 0,
            queue: TrendQueue::Solo,
            lane: TrendLane::All,
            metric: TrendMetric::RpIndex,
            rp_scores: HashMap::new(),
            pending_trend: false,
            trend: TrendUiState::default(),
            fortune_anim: None,
        }
    }
}

fn recent_rows<'a>(
    data: &'a crate::legacy_matches::MatchesData,
    who: &'a str,
) -> impl Iterator<Item = &'a rp_store::legacy_sqlite::MatchRecordRow> {
    data.matches
        .iter()
        .filter(move |row| row.account_puuid.is_empty() || row.account_puuid == who)
        .take(3)
}

/// Share one background queue for recent ranked results and the visible trend.
/// A chart filter must not hide the score on a recent game.
fn hydrate_trend(ctx: &mut super::PageCtx<'_>, actions: &mut Vec<Action>) {
    use crate::{
        match_detail_ui::DetailFetchState,
        match_history_data::DetailKey,
        timeline_data::{self, TimelineStatus},
    };
    let home = &mut *ctx.home;
    home.pending_trend = false;
    let chart_needs_details = !home.sea_mode
        && matches!(
            home.metric,
            TrendMetric::RpIndex | TrendMetric::GoldDiff15 | TrendMetric::VisionScore
        );
    let Some(puuid) = home.trend.account().map(str::to_owned) else {
        return;
    };
    let MatchesLoad::Ready(data) = &ctx.matches.load else {
        return;
    };
    let queue = home.queue.queue_id();
    let lane = home.lane;
    let recent: Vec<i64> = recent_rows(data, &puuid)
        .filter(|r| matches!(r.queue_id, Some(420 | 440)))
        .filter_map(|r| r.match_id.parse().ok())
        .collect();
    let mut calculated = false;
    if !chart_needs_details && recent.is_empty() {
        return;
    }
    let mut remaining = if chart_needs_details { 10 } else { 0 };
    for entry in home.trend.entries_mut() {
        let id = entry.game_id;
        if id <= 0 {
            continue;
        }
        let in_chart = remaining > 0
            && entry.queue_id == queue
            && (lane == TrendLane::All || entry.lane == lane);
        if in_chart {
            remaining -= 1;
        }
        let in_recent = recent.contains(&id);
        if !in_chart && !in_recent {
            continue;
        }
        let key = DetailKey {
            puuid: puuid.clone(),
            match_id: id.to_string(),
        };
        let status = ctx.match_detail.fetch_state(&key);
        let detail = ctx.match_detail.get(&puuid, &key.match_id);
        let Some(detail) = detail.filter(|d| d.source == rp_store::MatchDetailSource::MatchDetails)
        else {
            if !home.pending_trend && status != DetailFetchState::Failed {
                if status == DetailFetchState::Idle {
                    let Some(row) = data.matches.iter().find(|r| {
                        r.match_id == key.match_id
                            && (r.account_puuid.is_empty() || r.account_puuid == puuid)
                    }) else {
                        continue;
                    };
                    actions.push(Action::FetchMatchDetail(key, row.region.clone()));
                }
                home.pending_trend = true;
            }
            continue;
        };
        if (!in_recent && home.metric != TrendMetric::RpIndex)
            || !detail
                .participants
                .iter()
                .any(|p| p.puuid.as_deref() == Some(&puuid))
        {
            continue;
        }
        let region = detail.region.as_deref().unwrap_or_default();
        let cache_key = (region.to_owned(), id);
        let (stamp, external) = if detail.ranked_source.is_some() {
            (None, None)
        } else {
            let mut timelines = timeline_data::global(ctx.ui.ctx());
            timelines.drain();
            match timelines.status(region, id) {
                TimelineStatus::Idle => {
                    if !home.pending_trend {
                        timelines.ensure(region, id, false);
                        home.pending_trend = true;
                    }
                    continue;
                }
                TimelineStatus::Loading => {
                    home.pending_trend = true;
                    continue;
                }
                TimelineStatus::Failed(_) => continue,
                TimelineStatus::Ready | TimelineStatus::Stale(_) => (
                    timelines.fetched_at_unix_ms(region, id),
                    timelines.shared_payload(region, id),
                ),
            }
        };
        if let Some((_, score)) = home
            .rp_scores
            .get(&cache_key)
            .filter(|(ts, _)| *ts == stamp)
        {
            entry.rp_index = *score;
            continue;
        }
        if calculated {
            home.pending_trend = true;
            ctx.ui.ctx().request_repaint();
            continue;
        }
        calculated = true;
        entry.rp_index = super::ranked_charts::home_rp_score(detail, &puuid, external.as_deref());
        home.rp_scores.insert(cache_key, (stamp, entry.rp_index));
    }
}

/// 渲染首页。
pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    // 趋势只认当前账号：非 Ready/断开/换号/失败时立即清空并渲染对应空态。
    let connected = ctx.snapshot.state.is_connected();
    let snapshot_puuid = ctx
        .snapshot
        .summoner
        .as_ref()
        .map(|summoner| summoner.puuid.as_str());
    if !connected || ctx.home.trend.account() != snapshot_puuid {
        ctx.home.rp_scores.clear();
    }
    ctx.home
        .trend
        .sync(connected, snapshot_puuid, ctx.matches, ctx.match_detail);
    ctx.home
        .banner
        .sync(ctx.ui.ctx(), ctx.home.trend.account(), ctx.matches);
    hydrate_trend(ctx, &mut actions);
    let has_recent_sea = match (&ctx.matches.load, ctx.home.trend.account()) {
        (MatchesLoad::Ready(data), Some(who)) => {
            recent_rows(data, who).any(|row| row.queue_id == Some(2400))
        }
        _ => false,
    };
    let sea = (ctx.home.sea_mode || has_recent_sea)
        .then(|| ctx.hextech.sea.badge(ctx.ui.ctx(), ctx.snapshot, None));
    let p = *ctx.p;
    let ui = &mut *ctx.ui;
    let assets_cache = &mut *ctx.assets_cache;
    ui.spacing_mut().item_spacing = Vec2::new(8.0, 16.0);
    let width = ui.available_width().min(1180.0);
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        account_card(
            ui,
            &p,
            ctx.snapshot,
            ctx.avatar,
            &ctx.home.banner,
            ctx.refresh_pending,
            &mut actions,
        );
        let width = ui.available_width();
        let mut chart = |ui: &mut Ui, home: &mut HomeUiState| {
            chart_card(
                ui,
                &p,
                ctx.matches,
                home,
                assets_cache,
                sea.as_ref(),
                snapshot_puuid.unwrap_or_default(),
            );
        };
        if width >= 578. {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 16.;
                let fortune_width = (width * 0.264).clamp(216., 287.);
                ui.allocate_ui_with_layout(
                    Vec2::new(width - fortune_width - 16., 318.),
                    Layout::top_down(Align::Min),
                    |ui| chart(ui, ctx.home),
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(fortune_width, 318.),
                    Layout::top_down(Align::Min),
                    |ui| fortune_card(ui, &p, ctx.fortune_label, ctx.home, &mut actions),
                );
            });
        } else {
            chart(ui, ctx.home);
            fortune_card(ui, &p, ctx.fortune_label, ctx.home, &mut actions);
        }
        recent_card(
            ui,
            &p,
            ctx.matches,
            ctx.home,
            ctx.match_detail,
            assets_cache,
            sea.as_ref(),
            &mut actions,
        );
    });
    actions
}

// ---------------------------------------------------------------------------
// 账号卡
// ---------------------------------------------------------------------------

fn account_card(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &ClientSnapshot,
    avatar: Option<&egui::TextureHandle>,
    banner: &super::artwork::Banner,
    refresh_pending: bool,
    actions: &mut Vec<Action>,
) {
    let connected = snapshot.state == rp_core::client::ConnectionState::Connected
        && snapshot.summoner.is_some();
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(22, 22));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            if connected {
                if let Some(texture) = avatar {
                    ui.add(
                        egui::Image::new(texture)
                            .fit_to_exact_size(Vec2::splat(88.0))
                            .corner_radius(CornerRadius::same(20)),
                    );
                } else {
                    avatar_fallback(ui, p, snapshot);
                }
                ui.add_space(18.0);
                // 留出刷新按钮的宽度，窄窗沿用标题栏的连接状态。
                let compact = ui.available_width() < 600.;
                let name_width = ui.available_width() - 100. - if compact { 0. } else { 118. };
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        let name = display_name(snapshot);
                        let label = egui::Label::new(
                            RichText::new(&name)
                                .font(theme::bold(if compact { 24. } else { 30. }))
                                .color(p.text),
                        )
                        .truncate();
                        ui.scope(|ui| {
                            ui.set_max_width(name_width.max(110.));
                            ui.add(label).on_hover_text(name);
                        });
                        if !compact {
                            ui.add_space(10.);
                            connection_pill(ui, p, true);
                        }
                    });
                    ui.add_space(8.0);
                    rank_row(ui, p, snapshot);
                });
                let available = ui.available_rect_before_wrap();
                banner.paint(
                    ui,
                    egui::Rect::from_center_size(
                        available.center(),
                        Vec2::new(available.width(), 128.),
                    ),
                    available.left(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    refresh_button(ui, p, refresh_pending, actions);
                });
            } else {
                disconnected_panel(ui, p, snapshot, refresh_pending, actions);
            }
        });
    });
}

fn display_name(snapshot: &ClientSnapshot) -> String {
    if let Some(summoner) = snapshot.summoner.as_ref() {
        // 旧版 gameStore.summonerName 为 gameName#tagLine；display_name 不含 tag 时补齐。
        let raw = if !summoner.game_name.trim().is_empty() && !summoner.tag_line.trim().is_empty() {
            format!("{}#{}", summoner.game_name.trim(), summoner.tag_line.trim())
        } else if !summoner.display_name.trim().is_empty() {
            summoner.display_name.clone()
        } else if !summoner.game_name.trim().is_empty() {
            summoner.game_name.clone()
        } else {
            return "未识别到账号".to_owned();
        };
        // 旧版首页账号卡显示 gameStore 掩码后的 summonerName（privacyMode）。
        return crate::privacy::mask_display(&raw, Some(summoner.puuid.as_str()));
    }
    "未识别到账号".to_owned()
}

fn avatar_fallback(ui: &mut Ui, p: &Palette, snapshot: &ClientSnapshot) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(88.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(20), p.elevated);
    let initial = display_name(snapshot)
        .chars()
        .next()
        .map(|ch| ch.to_string())
        .unwrap_or_else(|| "?".to_owned());
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        theme::bold(38.0),
        p.text_secondary,
    );
}

fn connection_pill(ui: &mut Ui, p: &Palette, connected: bool) {
    let (fill, color, text) = if connected {
        (p.success_bg, p.success, "客户端已连接")
    } else {
        (p.error_bg, p.error, "未连接")
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(theme::bold(13.0)).color(color));
        });
}

fn disconnected_panel(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &ClientSnapshot,
    refresh_pending: bool,
    actions: &mut Vec<Action>,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(88.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(20), p.elevated);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(20),
        Stroke::new(1.0, p.warning),
        egui::StrokeKind::Inside,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "!",
        theme::bold(42.0),
        p.warning,
    );
    ui.add_space(18.0);
    ui.vertical(|ui| {
        connection_pill(ui, p, false);
        ui.add_space(8.0);
        ui.label(
            RichText::new("未检测到游戏客户端")
                .font(theme::bold(23.0))
                .color(p.text),
        );
        ui.add_space(4.0);
        let body = snapshot
            .last_error
            .as_deref()
            .unwrap_or("请先启动英雄联盟客户端，然后刷新连接状态。");
        ui.label(
            RichText::new(body)
                .font(theme::font(14.0))
                .color(p.text_secondary),
        );
    });
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        refresh_button(ui, p, refresh_pending, actions);
    });
}

fn refresh_button(ui: &mut Ui, p: &Palette, pending: bool, actions: &mut Vec<Action>) {
    let text = if pending {
        "刷新中…"
    } else {
        "刷新连接"
    };
    let response = ui.add(theme::primary_button(text, p, !pending));
    if response.clicked() && !pending {
        actions.push(Action::RefreshConnection);
    }
}

// ---------------------------------------------------------------------------
// 段位徽章（business tier_map 中文段位 + 旧版 CSS 颜色）
// ---------------------------------------------------------------------------

fn rank_row(ui: &mut Ui, p: &Palette, snapshot: &ClientSnapshot) {
    ui.horizontal(|ui| {
        for queue in [TrendQueue::Solo, TrendQueue::Flex] {
            let ranked = snapshot
                .ranked
                .iter()
                .find(|info| info.queue == ranked_queue_name(queue));
            rank_badge(ui, p, queue.label_zh(), ranked);
            ui.add_space(12.0);
        }
    });
}

fn ranked_queue_name(queue: TrendQueue) -> &'static str {
    match queue {
        TrendQueue::Solo => "RANKED_SOLO_5x5",
        TrendQueue::Flex => "RANKED_FLEX_SR",
    }
}

fn rank_badge(ui: &mut Ui, p: &Palette, queue_label: &str, ranked: Option<&RankedInfo>) {
    let (border, fill_rgb) = rank_colors(ranked.map(|info| info.tier.as_str()).unwrap_or(""));
    // 浅色主题：旧版用 --rank-border-light + 深色文字，避免段位徽章发白。
    let light = p.bg.r() > 128;
    let border = if light {
        Color32::from_rgb(
            (u16::from(border.r()) * 60 / 100) as u8,
            (u16::from(border.g()) * 60 / 100) as u8,
            (u16::from(border.b()) * 60 / 100) as u8,
        )
    } else {
        border
    };
    let fill_alpha = if light { 44 } else { 31 };
    let text_color = ranked
        .map(|_| {
            if light {
                Color32::from_rgb(0x2c, 0x2c, 0x2c)
            } else {
                // 旧版段位胶囊正文为亮白（#f5f5f7），不是灰色 secondary。
                Color32::from_rgb(0xf2, 0xf2, 0xf5)
            }
        })
        .unwrap_or(p.text_secondary);
    let tier_label = ranked
        .and_then(|info| get_tier_short(Some(info.tier.as_str())))
        .unwrap_or("未定级");
    let division_label = ranked
        .map(|info| {
            format_rank_division_label(Some(info.division.as_str()))
                .trim()
                .to_owned()
        })
        .unwrap_or_default();
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            fill_rgb.0, fill_rgb.1, fill_rgb.2, fill_alpha,
        ))
        .stroke(Stroke::new(1.0, border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(11.0), Sense::hover());
                let center = rect.center();
                let points: Vec<egui::Pos2> = vec![
                    center + Vec2::new(0.0, -5.5),
                    center + Vec2::new(5.5, 0.0),
                    center + Vec2::new(0.0, 5.5),
                    center + Vec2::new(-5.5, 0.0),
                ];
                ui.painter().add(egui::Shape::convex_polygon(
                    points,
                    Color32::from_rgba_unmultiplied(fill_rgb.0, fill_rgb.1, fill_rgb.2, 80),
                    Stroke::new(1.0, border),
                ));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("{queue_label}："))
                        .font(theme::bold(13.0))
                        .color(text_color),
                );
                ui.label(
                    RichText::new(tier_label)
                        .font(theme::bold(13.0))
                        .color(text_color),
                );
                if !division_label.is_empty() {
                    // 旧版「翡翠IV / 铂金I」中间无空格。
                    ui.label(
                        RichText::new(division_label)
                            .font(theme::serif_latin(13.0))
                            .color(text_color),
                    );
                }
            });
        });
}

fn rank_colors(tier: &str) -> (Color32, (u8, u8, u8)) {
    match tier.trim().to_ascii_uppercase().as_str() {
        "IRON" => (Color32::from_rgb(0xa8, 0x84, 0x62), (140, 107, 74)),
        "BRONZE" => (Color32::from_rgb(0xbe, 0xc8, 0xd5), (169, 180, 194)),
        "SILVER" => (Color32::from_rgb(0xc7, 0xd0, 0xd9), (176, 184, 193)),
        "GOLD" => (Color32::from_rgb(0xd2, 0xb8, 0x62), (196, 167, 71)),
        "PLATINUM" => (Color32::from_rgb(0x78, 0xc7, 0xc4), (93, 168, 166)),
        "EMERALD" => (Color32::from_rgb(0x72, 0xdc, 0x94), (80, 200, 120)),
        "DIAMOND" => (Color32::from_rgb(0x83, 0xaa, 0xf1), (91, 140, 233)),
        "MASTER" => (Color32::from_rgb(0xb5, 0xaa, 0xd7), (155, 142, 196)),
        "GRANDMASTER" => (Color32::from_rgb(0xe1, 0xc4, 0x5e), (196, 167, 71)),
        "CHALLENGER" => (Color32::from_rgb(0xe2, 0xc5, 0x67), (212, 175, 55)),
        _ => (Color32::from_rgb(0x8a, 0x94, 0xa3), (122, 132, 148)),
    }
}

#[allow(clippy::too_many_arguments)]
fn recent_card(
    ui: &mut Ui,
    p: &Palette,
    matches: &MatchesUiState,
    home: &HomeUiState,
    details: &mut crate::match_detail_ui::MatchDetailUi,
    assets: &mut crate::asset_cache::AssetCache,
    sea: Option<&super::hextech::sea::Badge>,
    actions: &mut Vec<Action>,
) {
    use super::match_history as history;
    use egui::{pos2, vec2, Align2, Rect};
    theme::card_with_margin(ui, p, Margin::symmetric(18, 10), |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("最近战绩")
                    .font(theme::bold(21.))
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("全部战绩  ›")
                                .font(theme::bold(14.))
                                .color(p.accent),
                        )
                        .frame(false)
                        .min_size(vec2(84., 34.)),
                    )
                    .clicked()
                {
                    actions.push(Action::OpenHistory(None));
                }
            });
        });
        ui.add_space(6.);
        let empty = match &matches.load {
            MatchesLoad::Loading => "正在读取战绩…",
            MatchesLoad::Failed(_) => "战绩暂不可用，请到「我的战绩」刷新",
            MatchesLoad::Ready(_) if home.trend.account().is_none() => "连接客户端后查看最近战绩",
            _ => "暂无最近战绩",
        };
        let (MatchesLoad::Ready(data), Some(who)) = (&matches.load, home.trend.account()) else {
            ui.label(RichText::new(empty).color(p.text_secondary));
            return;
        };
        let mut rows = recent_rows(data, who).peekable();
        if rows.peek().is_none() {
            ui.label(RichText::new(empty).color(p.text_secondary));
            return;
        }
        for row in rows {
            let (r, response) =
                ui.allocate_exact_size(vec2(ui.available_width(), 59.), Sense::click());
            let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                actions.push(Action::OpenHistory(Some(row.match_id.clone())));
            }
            if !ui.is_rect_visible(r) {
                continue;
            }
            let painter = ui.painter();
            if response.hovered() {
                painter.rect_filled(r, 6., p.hover);
            }
            painter.hline(r.x_range(), r.top(), Stroke::new(1., p.border_subtle));
            let mid = r.center().y;
            let avatar = Rect::from_center_size(pos2(r.left() + 25., mid), Vec2::splat(40.));
            let hero = history::champion_label(row);
            if let Some(tex) = row
                .champion_id
                .filter(|id| *id > 0)
                .and_then(|id| assets.get_by_id(ui.ctx(), crate::asset_local::Kind::Champion, id))
            {
                egui::Image::new(&tex)
                    .corner_radius(6.)
                    .paint_at(ui, avatar);
            } else {
                painter.rect_filled(avatar, 6., p.elevated);
                painter.text(
                    avatar.center(),
                    Align2::CENTER_CENTER,
                    hero.chars().next().unwrap_or('?'),
                    theme::bold(16.),
                    p.text_secondary,
                );
            }
            let (result, color) = match row.win {
                Some(1) => ("胜利", p.success),
                Some(0) => ("失败", p.error),
                _ => ("—", p.text_secondary),
            };
            let label = |x: f32, y: f32, text: &str, color: Color32, bold: bool| {
                painter.text(
                    pos2(x, mid + y),
                    Align2::LEFT_CENTER,
                    text,
                    if bold {
                        theme::bold(15.)
                    } else {
                        theme::font(12.)
                    },
                    color,
                );
            };
            label(r.left() + 58., -10., result, color, true);
            label(r.left() + 58., 10., &hero, p.text_secondary, false);
            let mode = r.left() + r.width() * 0.30;
            let kda = r.left() + r.width() * 0.58;
            label(mode, -10., &history::queue_label(row), p.text, true);
            label(
                mode,
                10.,
                &history::match_time(row),
                p.text_secondary,
                false,
            );
            label(kda, -10., &history::kda_text(row), p.text, true);
            label(
                kda,
                10.,
                &format!("KDA {}", history::kda_ratio(row)),
                p.text_secondary,
                false,
            );
            let score = match row.queue_id {
                Some(2400) => sea
                    .and_then(|b| b.game(&row.match_id, who))
                    .or_else(|| details.sea_game(who, &row.match_id))
                    .and_then(|g| g.player(who).map(|pl| pl.score())),
                Some(420 | 440) => row.match_id.parse::<i64>().ok().and_then(|id| {
                    home.trend
                        .entries()
                        .iter()
                        .find(|e| e.game_id == id)?
                        .rp_index
                }),
                _ => None,
            };
            if matches!(row.queue_id, Some(2400 | 420 | 440)) {
                let center = pos2(r.right() - 72., mid);
                painter.text(
                    center - vec2(0., 10.),
                    Align2::CENTER_CENTER,
                    "RP 指数",
                    theme::font(12.),
                    p.text_secondary,
                );
                painter.text(
                    center + vec2(0., 10.),
                    Align2::CENTER_CENTER,
                    history::score_text(score),
                    theme::bold(18.),
                    history::score_color(p, score, ui.visuals().dark_mode),
                );
            }
            let tip = pos2(r.right() - 12., mid);
            painter.line(
                vec![tip - vec2(5., 5.), tip, tip + vec2(-5., 5.)],
                Stroke::new(1.5, p.text_secondary),
            );
        }
    });
}

/// slot-spin 关键帧线性近似（单位：item 高度）。
fn slot_offset(t: f32) -> f32 {
    let keys = [
        (0.0, 0.0),
        (0.42, -4.0),
        (0.70, -7.0),
        (0.88, -0.28),
        (1.0, 0.0),
    ];
    if t <= 0.0 {
        return 0.0;
    }
    for pair in keys.windows(2) {
        let (t0, v0) = pair[0];
        let (t1, v1) = pair[1];
        if t <= t1 {
            let local = (t - t0) / (t1 - t0);
            return v0 + (v1 - v0) * local;
        }
    }
    0.0
}

fn fortune_card(
    ui: &mut Ui,
    p: &Palette,
    fortune_label: Option<&str>,
    state: &mut HomeUiState,
    actions: &mut Vec<Action>,
) {
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin {
            left: 20,
            right: 20,
            top: 27,
            bottom: 9,
        });
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(280.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        // 旧版 .fortune-card 文本居中，eyebrow 22/800。
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.label(
                RichText::new("抽个签")
                    .font(theme::bold(22.0))
                    .color(p.text),
            );
        });
        let slip = fortune_label
            .and_then(|title| crate::home_state::BOOK.iter().find(|f| f.title == title));
        let drawn = slip.is_some();
        // 旧版：卡片 318，padding 18×20；标题 22/28 高；剩余 254 内垂直居中
        // （内容 72 slot + 16 gap + 42 button = 130 → 上留 62）。
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 254.0),
            Layout::top_down(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if let Some(f) = slip {
                    ui.add_space(5.);
                    ui.label(
                        RichText::new(format!("第 {:03} 签   ·   {}", f.number, f.grade))
                            .font(theme::bold(14.))
                            .color(p.text_secondary),
                    );
                    ui.add_space(6.);
                } else {
                    ui.add_space(62.0);
                }
                let slot_width = ui.available_width().min(204.0);
                let (slot, _) = ui.allocate_exact_size(Vec2::new(slot_width, 72.0), Sense::hover());
                ui.painter().rect_filled(
                    slot,
                    CornerRadius::same(14),
                    Color32::from_rgb(0x0c, 0x0d, 0x11),
                );
                ui.painter().rect_stroke(
                    slot,
                    CornerRadius::same(14),
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(232, 221, 186, 64)),
                    egui::StrokeKind::Inside,
                );
                let center_text = fortune_label.unwrap_or("✦");
                let color = if drawn {
                    Color32::from_rgb(0xee, 0xd0, 0x70)
                } else {
                    p.gold
                };
                // 旧版 slot-spin：1.18s cubic-bezier(0.25,1,0.5,1)，
                // 关键帧 translateY 0 → -4h → -7h → -0.28h → 0（item 高度 72）。
                let now = ui.input(|input| input.time);
                let mut animating = false;
                if let Some(start) = state.fortune_anim.filter(|_| drawn) {
                    let elapsed = now - start;
                    if elapsed < 1.18 {
                        animating = true;
                        let t = (elapsed / 1.18) as f32;
                        let offset = slot_offset(t) * 72.0;
                        let painter = ui.painter().with_clip_rect(slot);
                        for index in -1..=8 {
                            let text = if index == 0 {
                                center_text
                            } else {
                                let pool = &crate::home_state::BOOK;
                                pool[(index as i32).rem_euclid(pool.len() as i32) as usize].title
                            };
                            painter.text(
                                slot.center() + Vec2::new(0.0, offset + index as f32 * 72.0),
                                egui::Align2::CENTER_CENTER,
                                text,
                                theme::serif(22.0),
                                Color32::from_rgba_unmultiplied(
                                    color.r(),
                                    color.g(),
                                    color.b(),
                                    170,
                                ),
                            );
                        }
                        ui.ctx().request_repaint();
                    }
                }
                if !animating {
                    ui.painter().text(
                        slot.center(),
                        egui::Align2::CENTER_CENTER,
                        center_text,
                        theme::serif(22.0),
                        color,
                    );
                }
                if let Some(f) = slip {
                    if !animating {
                        ui.add_space(10.);
                        for line in f.poem {
                            ui.label(RichText::new(line).font(theme::serif(19.)).color(p.text));
                        }
                        ui.add_space(10.);
                        for (mark, value, c) in
                            [("宜", f.good, p.success), ("忌", f.avoid, p.error)]
                        {
                            ui.horizontal(|ui| {
                                let x = ui.available_width() * 0.5 - 56.;
                                ui.add_space(x.max(0.));
                                ui.label(RichText::new(mark).font(theme::bold(14.)).color(c));
                                ui.add_space(9.);
                                ui.label(
                                    RichText::new(value)
                                        .font(theme::font(14.))
                                        .color(p.text_secondary),
                                );
                            });
                        }
                    }
                } else {
                    ui.add_space(16.);
                    if ui
                        .add_sized([160., 42.], theme::primary_button("抽取今日运势", p, true))
                        .clicked()
                    {
                        state.fortune_anim = Some(now);
                        actions.push(Action::DrawFortune);
                    }
                }
            },
        );
        if drawn {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("每日一签，仅供娱乐。")
                        .font(theme::font(11.0))
                        .color(p.text_secondary),
                );
            });
        }
    });
}

// ---------------------------------------------------------------------------
// 战绩趋势（RP 指数；数据来自 business 对拍夹具 / 本地旧库）
// ---------------------------------------------------------------------------

const SEA_METRICS: [&str; 7] = [
    "RP 指数",
    "伤害占比",
    "伤害转化率",
    "参团率",
    "承伤与减伤占比",
    "控制占比",
    "保护占比",
];
type Portraits = HashMap<i64, (Option<i64>, bool)>;
#[derive(Default)]
struct SeaTrend {
    points: Vec<TrendPoint>,
    portraits: Portraits,
    summary: String,
}
fn sea_trend(badge: &super::hextech::sea::Badge, who: &str, metric: usize) -> SeaTrend {
    let mut result = SeaTrend::default();
    let recent: Vec<_> = badge
        .recent
        .iter()
        .filter_map(|g| Some((g, g.player(who)?)))
        .take(10)
        .collect();
    let n = recent.len();
    if n == 0 {
        return result;
    }
    let mut wins = 0;
    let mut total = 0.;
    let (mut ka, mut deaths) = (0u64, 0u64);
    for (g, p) in recent.into_iter().rev() {
        total += p.score();
        wins += usize::from(p.win);
        ka += u64::from(p.kills) + u64::from(p.assists);
        deaths += u64::from(p.deaths);
        let value = if metric == 0 {
            p.score()
        } else if let Some(v) = p.percentages[metric - 1] {
            f64::from(v) / 100.
        } else {
            continue;
        };
        result.points.push(TrendPoint {
            game_id: g.id,
            game_creation: g.created,
            value,
        });
        result
            .portraits
            .insert(g.created, (Some(p.champion_id), p.win));
    }
    result.summary = format!(
        "近 {n} 场有效对局      平均 RP  {:.2}      胜率  {:.0}%      KDA  {:.2}",
        total / n as f64,
        wins as f64 * 100. / n as f64,
        ka as f64 / deaths.max(1) as f64
    );
    if !result.points.is_empty() && result.points.len() < n {
        result
            .summary
            .push_str(&format!("      本项有数据 {} 场", result.points.len()));
    }
    result
}

fn chart_card(
    ui: &mut Ui,
    p: &Palette,
    matches: &MatchesUiState,
    state: &mut HomeUiState,
    assets_cache: &mut crate::asset_cache::AssetCache,
    sea: Option<&super::hextech::sea::Badge>,
    who: &str,
) {
    theme::card_with_margin(ui, p, Margin::symmetric(18, 16), |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let top = ui.cursor().top();
        let title = RichText::new(if state.sea_mode {
            "海斗趋势"
        } else {
            "战绩趋势"
        })
        .font(theme::bold(21.))
        .color(p.text);
        let compact = ui.available_width() < 622.;
        ui.horizontal(|ui| {
            ui.label(title);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !compact {
                    chart_filters(ui, p, state);
                    ui.add_space(10.);
                }
                queue_tabs(ui, p, state);
            });
        });
        if compact {
            ui.add_space(6.);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    chart_filters(ui, p, state)
                });
            });
        }
        ui.add_space(if compact { 8. } else { 12. });
        let trend = sea
            .filter(|_| state.sea_mode)
            .map(|b| sea_trend(b, who, state.sea_metric))
            .unwrap_or_default();
        if !trend.summary.is_empty() {
            let narrow = ui.available_width() < 510.;
            let summary = if narrow {
                trend
                    .summary
                    .replace("      ", "  ")
                    .replace("有效对局", "")
                    .replace("平均 RP", "RP")
            } else {
                trend.summary.clone()
            };
            ui.add(
                egui::Label::new(
                    RichText::new(summary)
                        .font(theme::bold(if narrow { 12. } else { 14. }))
                        .color(p.text_secondary),
                )
                .truncate(),
            )
            .on_hover_text(&trend.summary);
            ui.add_space(if compact { 6. } else { 12. });
        }
        // 图表和今日签等高，海斗摘要及窄屏工具栏占用图表上方的空间。
        let svg_height = (318. - 34. - (ui.cursor().top() - top) - 24.).max(132.);
        egui::Frame::new()
            .fill(p.elevated)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                let (points, portraits, metric, empty_text) = if state.sea_mode {
                    let empty =
                        trend
                            .points
                            .is_empty()
                            .then(|| match sea.map(|b| b.text.as_str()) {
                                None | Some("分析中…") => "正在加载海斗对局…",
                                Some("未连接") => "连接客户端后查看海斗趋势",
                                Some("暂无数据") => "海斗数据暂不可用",
                                _ if trend.summary.is_empty() => "近期暂无有效海斗对局",
                                _ => "近期海斗对局暂无该项数据",
                            });
                    (
                        trend.points,
                        trend.portraits,
                        if state.sea_metric == 0 {
                            TrendMetric::RpIndex
                        } else {
                            TrendMetric::DamageRate
                        },
                        empty,
                    )
                } else {
                    let options = TrendOptions {
                        queue: state.queue,
                        lane: state.lane,
                        metric: state.metric,
                        display_limit: 10,
                        win_rate_window: 10,
                    };
                    let series = aggregate_trend(state.trend.entries(), &options);
                    let empty_text = if state.pending_trend && series.points.is_empty() {
                        Some("正在加载排位数据…")
                    } else {
                        trend_empty_text(state.trend.phase(), &series)
                    };
                    (
                        series.points,
                        champion_map(matches),
                        state.metric,
                        empty_text,
                    )
                };
                let (rect, response) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), svg_height),
                    Sense::hover(),
                );
                if let Some(text) = empty_text {
                    // 旧 HomeChart emptyText：断开/加载/失败/无排位/指标无点各有独立文案；
                    // 非 Ready 或账号不一致时 state.trend 为空，绝不显示夹具或上一账号。
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        text,
                        theme::bold(18.0),
                        p.text_secondary,
                    );
                } else {
                    draw_chart(
                        ui,
                        p,
                        &portraits,
                        metric,
                        &points,
                        state.sea_mode.then(|| SEA_METRICS[state.sea_metric]),
                        rect,
                        &response,
                        assets_cache,
                    );
                }
            });
    });
}

fn chart_filters(ui: &mut Ui, p: &Palette, state: &mut HomeUiState) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 38.0;
        ui.visuals_mut().widgets.inactive.bg_fill = p.card;
        ui.visuals_mut().widgets.inactive.weak_bg_fill = p.card;
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
        ui.visuals_mut().widgets.inactive.corner_radius = CornerRadius::same(8);
        ui.visuals_mut().widgets.hovered.bg_fill = p.hover;
        ui.visuals_mut().widgets.hovered.weak_bg_fill = p.hover;
        ui.visuals_mut().widgets.hovered.bg_stroke = Stroke::new(1.0, p.border);
        ui.visuals_mut().widgets.hovered.corner_radius = CornerRadius::same(8);
        ui.visuals_mut().widgets.open.bg_fill = p.elevated;
        ui.visuals_mut().widgets.open.weak_bg_fill = p.elevated;
        ui.visuals_mut().widgets.open.bg_stroke = Stroke::new(1.0, p.border);
        ui.visuals_mut().widgets.open.corner_radius = CornerRadius::same(8);
        if state.sea_mode {
            egui::ComboBox::from_id_salt("rp-home-sea-metric")
                .selected_text(
                    RichText::new(SEA_METRICS[state.sea_metric])
                        .font(theme::bold(13.))
                        .color(p.text),
                )
                .width(144.)
                .show_ui(ui, |ui| {
                    for (i, label) in SEA_METRICS.iter().enumerate() {
                        ui.selectable_value(&mut state.sea_metric, i, *label);
                    }
                });

            return;
        }
        egui::ComboBox::from_id_salt("rp-home-lane")
            .selected_text(
                RichText::new(state.lane.label_zh())
                    .font(theme::bold(13.0))
                    .color(p.text),
            )
            .width(100.0)
            .show_ui(ui, |ui| {
                for lane in [
                    TrendLane::All,
                    TrendLane::Top,
                    TrendLane::Jungle,
                    TrendLane::Mid,
                    TrendLane::Bottom,
                    TrendLane::Support,
                ] {
                    ui.selectable_value(&mut state.lane, lane, lane.label_zh());
                }
            });
        ui.add_space(10.0);
        egui::ComboBox::from_id_salt("rp-home-metric")
            .selected_text(
                RichText::new(state.metric.label_zh())
                    .font(theme::bold(13.0))
                    .color(p.text),
            )
            .width(154.0)
            .show_ui(ui, |ui| {
                for metric in [
                    TrendMetric::RpIndex,
                    TrendMetric::Kills,
                    TrendMetric::Deaths,
                    TrendMetric::Assists,
                    TrendMetric::Gold,
                    TrendMetric::DamageRate,
                    TrendMetric::GoldDiff15,
                    TrendMetric::VisionScore,
                    TrendMetric::WinRate,
                ] {
                    ui.selectable_value(&mut state.metric, metric, metric.label_zh());
                }
            });
    });
}

fn queue_tabs(ui: &mut Ui, p: &Palette, state: &mut HomeUiState) {
    let width = ui.available_width().clamp(180., 218.);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 38.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(255), p.card);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(255),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    let seg_width = (width - 8.) / 3.;
    for (index, queue) in [Some(TrendQueue::Solo), Some(TrendQueue::Flex), None]
        .into_iter()
        .enumerate()
    {
        let selected = queue == (!state.sea_mode).then_some(state.queue);
        let seg = egui::Rect::from_min_size(
            rect.min + Vec2::new(4.0 + index as f32 * seg_width, 4.0),
            Vec2::new(seg_width, 30.0),
        );
        let response = ui.interact(
            seg,
            ui.scope_id().with(("rp-queue-tab", index)),
            Sense::click(),
        );
        if selected {
            let fill = egui::Rect::from_min_size(
                seg.min + Vec2::new(0.5, 0.0),
                Vec2::new(seg_width - 1., 30.0),
            );
            ui.painter().rect_filled(
                fill,
                CornerRadius::same(255),
                Color32::from_rgba_unmultiplied(33, 196, 255, 199),
            );
        }
        ui.painter().text(
            seg.center(),
            egui::Align2::CENTER_CENTER,
            queue.map(|q| q.label_zh()).unwrap_or("海斗"),
            theme::bold(13.0),
            if selected { Color32::WHITE } else { p.text },
        );
        if response.clicked() {
            state.sea_mode = queue.is_none();
            if let Some(q) = queue {
                state.queue = q;
            }
            ui.ctx().request_repaint();
        }
    }
}

const CHART_BLUE: Color32 = Color32::from_rgb(0x21, 0xC4, 0xFF);

#[allow(clippy::too_many_arguments)]
fn draw_chart(
    ui: &mut Ui,
    p: &Palette,
    record_map: &Portraits,
    metric: TrendMetric,
    points: &[TrendPoint],
    sea_label: Option<&str>,
    rect: egui::Rect,
    response: &egui::Response,
    assets_cache: &mut crate::asset_cache::AssetCache,
) {
    if points.is_empty() {
        // 正常情况下 chart_card 已按阶段/指标给出空态文案；此处仅防御。
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "暂无数据",
            theme::bold(18.0),
            p.text_secondary,
        );
        return;
    }
    // 旧版 svg viewBox 0 0 760 280；CHART_LEFT=74/TOP=28/WIDTH-RIGHT=734/BOTTOM=236。
    let scale = (rect.width() / 760.).clamp(0.9, 1.05);
    let axis_padding = (57. - rect.width() * 74. / 760.).max(0.);
    let sx = |value: f32| rect.left() + axis_padding + value * (rect.width() - axis_padding) / 760.;
    let sy = |value: f32| rect.top() + value * rect.height() / 280.;

    let values: Vec<f64> = points.iter().map(|point| point.value).collect();
    // 旧 HomeChart.vue createDomain：min/max 各留 8% 边距（相等时 ±15% 或 ±1）；
    // RP 指数/击杀/死亡/助攻/经济/视野（以及新增胜率）锚定 0；伤害转化率/15 分钟经济差保留
    // 原始 min（不锚 0）。旧实现不设 1000 上限——经济可上万，网格标签按旧 formatAxisValue。
    let sea_rp = sea_label.is_some() && metric == TrendMetric::RpIndex;
    let (domain_min, domain_max) = if sea_rp {
        (0., 10.)
    } else {
        chart_domain(&values, metric)
    };
    let domain_range = (domain_max - domain_min).max(1.0);
    let guide = Color32::from_rgba_unmultiplied(255, 255, 255, 16);
    let label_color = theme::tint(CHART_BLUE, 209);
    let intervals = if sea_rp { 5 } else { 3 };
    for step in 0..=intervals {
        let ratio = step as f32 / intervals as f32;
        let line_y = 28.0 + 208.0 * ratio;
        ui.painter()
            .hline(sx(74.0)..=sx(734.0), sy(line_y), Stroke::new(1.0, guide));
        let value = domain_max - ratio as f64 * domain_range;
        let axis_text = format_axis_value(metric, value);
        ui.painter().text(
            egui::pos2(sx(74.) - 16., sy(line_y)),
            egui::Align2::RIGHT_CENTER,
            axis_text,
            theme::black(13.0 * scale),
            label_color,
        );
    }
    let axis = Stroke::new(2.0 * scale, CHART_BLUE);
    ui.painter().line_segment(
        [
            egui::pos2(sx(74.0), sy(28.0)),
            egui::pos2(sx(74.0), sy(236.0)),
        ],
        axis,
    );
    ui.painter().line_segment(
        [
            egui::pos2(sx(74.0), sy(236.0)),
            egui::pos2(sx(734.0), sy(236.0)),
        ],
        axis,
    );

    let count = points.len();
    let x_at = |index: usize| -> f32 {
        if count <= 1 {
            404.0
        } else {
            74.0 + 660.0 * index as f32 / (count - 1) as f32
        }
    };
    let y_at = |value: f64| -> f32 { 236.0 - 208.0 * ((value - domain_min) / domain_range) as f32 };
    let hit_points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(index, value)| egui::pos2(sx(x_at(index)), sy(y_at(*value))))
        .collect();
    if hit_points.len() > 1 {
        ui.painter().add(egui::Shape::line(
            hit_points.clone(),
            Stroke::new(2.5 * scale, CHART_BLUE),
        ));
    }
    let hovered_index = response.hover_pos().and_then(|position| {
        if !rect.contains(position) {
            return None;
        }
        let mut nearest = 0usize;
        let mut best = f32::INFINITY;
        for (index, point) in hit_points.iter().enumerate() {
            let distance = (point.x - position.x).abs();
            if distance < best {
                best = distance;
                nearest = index;
            }
        }
        Some(nearest)
    });
    for (index, center) in hit_points.iter().enumerate() {
        let record = record_map.get(&points[index].game_creation);
        let win = record.map(|record| record.1).unwrap_or(false);
        let hovered = hovered_index == Some(index);
        let ring_size = if hovered { 28.0 } else { 22.0 } * scale;
        let ring = egui::Rect::from_center_size(*center, Vec2::splat(ring_size));
        let avatar = egui::Rect::from_center_size(*center, Vec2::splat(20.0 * scale));
        // 旧版图表点是英雄头像；异步素材缓存加载前先画胜负色块。
        let champion_texture = record
            .and_then(|record| record.0)
            .filter(|id| *id > 0)
            .and_then(|id| {
                assets_cache.get_by_id(ui.ctx(), crate::asset_local::Kind::Champion, id)
            });
        match champion_texture {
            Some(texture) => {
                ui.painter().image(
                    texture.id(),
                    avatar,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            None => {
                ui.painter().rect_filled(
                    avatar,
                    CornerRadius::same((5.0 * scale) as u8),
                    if win { p.success } else { p.error },
                );
                let champion = record
                    .and_then(|record| record.0)
                    .filter(|id| *id > 0)
                    .map(|id| crate::champions::display_name(id as u64))
                    .unwrap_or_default();
                if let Some(ch) = champion.chars().next() {
                    ui.painter().text(
                        *center,
                        egui::Align2::CENTER_CENTER,
                        ch,
                        theme::bold(10.0 * scale),
                        Color32::WHITE,
                    );
                }
            }
        }
        ui.painter().rect_stroke(
            ring,
            CornerRadius::same((6.0 * scale) as u8),
            Stroke::new(
                if hovered { 2.0 * scale } else { 1.0 * scale },
                if hovered { CHART_BLUE } else { p.card },
            ),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            egui::pos2(center.x, sy(260.0) - 6.0),
            egui::Align2::CENTER_CENTER,
            if sea_rp {
                format!("{:.1}", points[index].value)
            } else if sea_label.is_some() {
                format!("{:.1}%", points[index].value)
            } else {
                (index + 1).to_string()
            },
            theme::black(13.0 * scale),
            label_color,
        );
    }
    if let Some(index) = hovered_index {
        let point = &points[index];
        let record = record_map.get(&point.game_creation);
        let champion = record
            .and_then(|record| record.0)
            .filter(|id| *id > 0)
            .map(|id| crate::champions::display_name(id as u64))
            .unwrap_or_else(|| "未知英雄".to_owned());
        let win = record.map(|record| record.1).unwrap_or(false);
        let panel = egui::Rect::from_min_size(
            egui::pos2(sx(760.0) - 214.0 * scale, sy(280.0) - 76.0 * scale),
            Vec2::new(196.0 * scale, 60.0 * scale),
        );
        ui.painter()
            .rect_filled(panel, CornerRadius::same(10), p.card);
        ui.painter().rect_stroke(
            panel,
            CornerRadius::same(10),
            Stroke::new(1.0, CHART_BLUE),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            panel.left_top() + Vec2::new(12.0 * scale, 18.0 * scale),
            egui::Align2::LEFT_CENTER,
            format!("{}  {}", champion, if win { "胜" } else { "负" }),
            theme::bold(13.0 * scale),
            p.text,
        );
        ui.painter().text(
            panel.left_top() + Vec2::new(12.0 * scale, 40.0 * scale),
            egui::Align2::LEFT_CENTER,
            format!(
                "{}：{}",
                sea_label.unwrap_or_else(|| metric.label_zh()),
                format_value(metric, point.value)
            ),
            theme::bold(12.0 * scale),
            label_color,
        );
    }
}

/// 旧 HomeChart.createDomain：min/max 各留 8% 边距（相等时 ±15% 或 ±1）；
/// RP 指数/击杀/死亡/助攻/经济/视野（以及新增胜率）锚定 0；伤害转化率/15 分钟经济差
/// 保留原始 min（不锚 0）。旧实现不设 1000 上限。
fn chart_domain(values: &[f64], metric: TrendMetric) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 1.0);
    }
    let raw_min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let raw_max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (mut domain_min, domain_max) = if (raw_max - raw_min).abs() < f64::EPSILON {
        let padding = if raw_min == 0.0 {
            1.0
        } else {
            raw_min.abs() * 0.15
        };
        (raw_min - padding, raw_max + padding)
    } else {
        let padding = (raw_max - raw_min) * 0.08;
        (raw_min - padding, raw_max + padding)
    };
    let anchor_zero = matches!(
        metric,
        TrendMetric::RpIndex
            | TrendMetric::WinRate
            | TrendMetric::Kills
            | TrendMetric::Deaths
            | TrendMetric::Assists
            | TrendMetric::Gold
            | TrendMetric::VisionScore
    );
    if anchor_zero && raw_min >= 0.0 {
        domain_min = 0.0;
    }
    (domain_min, domain_max)
}

/// 旧 HomeChart.formatMetricValue（RP 1 位、伤害转化率 2 位%、15 分钟经济差带符号、
/// 其余整数千分位；胜率为新增指标，按 1 位小数百分比）。
fn format_value(metric: TrendMetric, value: f64) -> String {
    match metric {
        TrendMetric::RpIndex => format!("{value:.1}"),
        TrendMetric::WinRate => format!("{:.1}%", value * 100.0),
        TrendMetric::DamageRate => format!("{value:.2}%"),
        TrendMetric::GoldDiff15 => {
            let rounded = value.round() as i64;
            let sign = if rounded > 0 { "+" } else { "" };
            format!("{sign}{}", format_grouped_int(rounded))
        }
        _ => format_grouped_int(value.round() as i64),
    }
}

/// 旧 HomeChart.formatAxisValue：RP 1 位、伤害转化率 1 位%、15 分钟经济差带符号、
/// 经济 >=1000 用 k、其余整数千分位；胜率新增按整数百分比。
fn format_axis_value(metric: TrendMetric, value: f64) -> String {
    match metric {
        TrendMetric::RpIndex => format!("{value:.1}"),
        TrendMetric::WinRate => format!("{:.0}%", value * 100.0),
        TrendMetric::DamageRate => format!("{value:.1}%"),
        TrendMetric::GoldDiff15 => {
            let rounded = value.round() as i64;
            let sign = if rounded > 0 { "+" } else { "" };
            format!("{sign}{}", format_grouped_int(rounded))
        }
        TrendMetric::Gold if value.abs() >= 1000.0 => format!("{:.0}k", value / 1000.0),
        _ => format_grouped_int(value.round() as i64),
    }
}

fn format_grouped_int(value: i64) -> String {
    let negative = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut grouped = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if negative {
        format!("-{grouped}")
    } else {
        grouped
    }
}

fn champion_map(matches: &MatchesUiState) -> Portraits {
    let MatchesLoad::Ready(data) = &matches.load else {
        return HashMap::new();
    };
    data.matches
        .iter()
        .filter_map(|row| {
            row.game_creation
                .map(|creation| (creation, (row.champion_id, row.win == Some(1))))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sea_chart_keeps_zero_latest_ten_and_omits_unknown_percentages() {
        use rp_client::bp_strength::{SeaGame, SeaPlayer};
        use std::sync::Arc;
        let mut b = super::super::hextech::sea::Badge::default();
        b.recent = (1..=12)
            .rev()
            .map(|id| {
                let p = SeaPlayer {
                    champion_id: 22,
                    win: id % 2 == 0,
                    team_id: 100,
                    tenths: if id == 12 { 0 } else { 80 },
                    kills: 6,
                    assists: 5,
                    deaths: 2,
                    comparison: [None; 11],
                    percentages: [Some(1250), None, None, None, None, None],
                };
                Arc::new(SeaGame {
                    id,
                    created: id * 1000,
                    players: HashMap::from([("me".into(), p)]),
                })
            })
            .collect::<Vec<_>>()
            .into();
        let chart = sea_trend(&b, "me", 0);
        assert_eq!(chart.points.len(), 10);
        assert_eq!(chart.points[0].game_id, 3);
        assert_eq!(chart.points[9].value, 0.);
        assert!(chart.summary.contains("7.20"));
        assert_eq!(sea_trend(&b, "me", 1).points[0].value, 12.5);
        assert!(sea_trend(&b, "me", 6).points.is_empty());
        assert!(sea_trend(&b, "another", 0).points.is_empty());
    }
    #[test]
    fn chart_domain_matches_old_home_chart_rules() {
        // 灵活组排经济 9800/13200：锚 0，max=13200+0.08*(13200-9800)=13472，不再被 1000 截断。
        let (min, max) = chart_domain(&[9800.0, 13200.0], TrendMetric::Gold);
        assert_eq!(min, 0.0);
        assert!((max - 13472.0).abs() < 1e-9);
        // 单双排击杀 3/25/3：锚 0，max=25+0.08*(25-3)=26.76。
        let (min, max) = chart_domain(&[3.0, 25.0, 3.0], TrendMetric::Kills);
        assert_eq!(min, 0.0);
        assert!((max - 26.76).abs() < 1e-9);
        // 胜率 0/0.5：锚 0，范围 0..0.54。
        let (min, max) = chart_domain(&[0.0, 0.5], TrendMetric::WinRate);
        assert_eq!(min, 0.0);
        assert!((max - 0.54).abs() < 1e-9);
        // 伤害转化率不锚 0：60/186/208 → 两端各扩 8%。
        let (min, max) = chart_domain(&[60.0, 186.0, 208.0], TrendMetric::DamageRate);
        assert!((min - 48.16).abs() < 1e-9);
        assert!((max - 219.84).abs() < 1e-9);
        // 15 分钟经济差有负值：-1100/80 → 两端各扩 8%。
        let (min, max) = chart_domain(&[-1100.0, 80.0], TrendMetric::GoldDiff15);
        assert!((min + 1194.4).abs() < 1e-9);
        assert!((max - 174.4).abs() < 1e-9);
        // 全 0 胜率：相等且为 0 → ±1，再锚 0 → 0..1。
        let (min, max) = chart_domain(&[0.0, 0.0], TrendMetric::WinRate);
        assert_eq!(min, 0.0);
        assert_eq!(max, 1.0);
        // 单点非 0：相等 → ±15%。
        let (min, max) = chart_domain(&[25.0], TrendMetric::Kills);
        assert_eq!(min, 0.0);
        assert!((max - 28.75).abs() < 1e-9);
        // 空输入防御。
        assert_eq!(chart_domain(&[], TrendMetric::Kills), (0.0, 1.0));
    }

    #[test]
    fn chart_value_and_axis_formatting_match_old_chart() {
        assert_eq!(format_value(TrendMetric::RpIndex, 6.25), "6.2");
        assert_eq!(format_value(TrendMetric::WinRate, 0.5), "50.0%");
        assert_eq!(format_value(TrendMetric::DamageRate, 59.9629), "59.96%");
        assert_eq!(format_value(TrendMetric::GoldDiff15, 80.4), "+80");
        assert_eq!(format_value(TrendMetric::GoldDiff15, -380.0), "-380");
        assert_eq!(format_value(TrendMetric::Gold, 13200.0), "13,200");
        assert_eq!(format_value(TrendMetric::Kills, 25.0), "25");
        assert_eq!(format_axis_value(TrendMetric::RpIndex, 7.82), "7.8");
        assert_eq!(format_axis_value(TrendMetric::WinRate, 0.54), "54%");
        assert_eq!(format_axis_value(TrendMetric::DamageRate, 219.84), "219.8%");
        assert_eq!(
            format_axis_value(TrendMetric::GoldDiff15, -1194.4),
            "-1,194"
        );
        assert_eq!(format_axis_value(TrendMetric::Gold, 13472.0), "13k");
        assert_eq!(format_axis_value(TrendMetric::Gold, 950.0), "950");
        assert_eq!(format_axis_value(TrendMetric::Kills, 26.76), "27");
    }
}
