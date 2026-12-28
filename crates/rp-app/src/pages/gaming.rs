//! 对战信息页（RP 1.6.1）：状态 chips + OP.GG + 刷新 + 我方/敌方队伍卡。
//!
//! 空闲/大厅/选人/对局/重连/结算按旧版 GamingView + gamingSessionFlow 状态机切换队伍来源：
//! - 选人阶段复用 watcher 的 ChampSelectSnapshot，并经 rp-client::LcuSidecar 后台补全昵称/等级/双段位；
//! - 大厅阶段经 sidecar 读取 /lol-lobby/v2/lobby（蓝色=我方大厅成员，红色空）；
//! - GameStart/InProgress 经 sidecar 读取 /lol-gameflow/v1/session 双方队伍（缺队伍时用选人会话补齐，我方强制在左）；
//! - Reconnect/空闲/结算清空队伍；切号/退房/重复事件/失败暂停等由 session 状态机处理（见 gaming_session.rs）。
//! 右上角 OP.GG 按钮打开独立窗口（crate::opgg_window，980×720，离线夹具标注待联调）。

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, Rect, RichText, Sense, Stroke, Ui,
    UiBuilder, Vec2,
};
use rp_core::client::ClientSnapshot;
use rp_core::game::GameflowPhase;

use crate::theme::{self, Palette};

use super::Action;

/// 队伍色（旧版蓝/红）。
const BLUE: Color32 = Color32::from_rgb(0x5c, 0xa3, 0xea);
const RED: Color32 = Color32::from_rgb(0xde, 0x6f, 0x6f);

/// 对战信息页跨帧状态。
#[derive(Default)]
pub struct GamingUiState {
    pub blue_auto_analysis: bool,
    pub red_auto_analysis: bool,
    pub(crate) scout: bp_scout::Scout,
    session: GamingSession,
}

#[path = "bp_scout.rs"]
mod bp_scout;

#[path = "gaming_session.rs"]
mod session;

#[path = "gaming_tags.rs"]
pub(super) mod tags;

use session::{GamingSession, PlayerRow};

/// 渲染对战信息页。
pub fn render(ctx: &mut super::PageCtx<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let p = *ctx.p;
    let ui = &mut *ctx.ui;
    let snapshot = ctx.snapshot;
    let assets_cache = &mut *ctx.assets_cache;
    let state = &mut *ctx.gaming;
    let egui_ctx = ui.ctx().clone();
    sync_session(state, snapshot, &egui_ctx);
    let (blue_players, red_players) = state.session.teams(snapshot);
    ui.spacing_mut().item_spacing.y = 16.0;
    // 旧版 02-gaming.png 实测内容宽 1094（276..1370，左右留白 24/25）。
    let width = ui.available_width().clamp(1094.0, 1180.0);
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
        header(ui, &p, snapshot, state, &mut actions);
        if !state.scout.team.summary.is_empty() {
            ui.label(&state.scout.team.summary);
        }
        teams(
            ui,
            &p,
            state,
            &blue_players,
            &red_players,
            assets_cache,
            &mut actions,
        );
    });
    actions
}

/// 驱动会话状态机：回收后台结果、按阶段/切号/刷新/暂停决定下一任务并唤醒重绘。
fn sync_session(state: &mut GamingUiState, snapshot: &ClientSnapshot, ctx: &egui::Context) {
    let now = std::time::Instant::now();
    if let Some(job) = state.session.tick(snapshot, now) {
        let wake = ctx.clone();
        state.session.spawn(job, move || wake.request_repaint());
    }
    if let Some(delay) = state.session.next_repaint_at(now) {
        ctx.request_repaint_after(delay);
    }
}

fn header(
    ui: &mut Ui,
    p: &Palette,
    snapshot: &ClientSnapshot,
    state: &mut GamingUiState,
    actions: &mut Vec<Action>,
) {
    if state.session.is_paused() || state.session.error().is_some() {
        connection_bar(ui, p, state);
    }
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(12, 13));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.horizontal(|ui| {
                let (phase_label, phase_tint) = phase_badge(snapshot);
                chip(ui, p, phase_label, phase_tint, true);
                let (queue_label, queue_tint) = queue_chip(snapshot);
                chip(ui, p, queue_label, queue_tint, false);
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hover = if state.session.loading() {
                    "刷新中..."
                } else {
                    "刷新"
                };
                if circle_button(ui, p, hover).clicked() {
                    state.session.request_refresh();
                    actions.push(Action::RefreshConnection);
                }
                // 旧图：刷新环左缘到 OP.GG 右缘 14px；egui RTL 下按钮含内部边距，实测用 6 对齐。
                ui.add_space(6.0);
                if opgg_button(ui, p).clicked() {
                    actions.push(Action::OpenOpggWindow);
                }
            });
        });
    });
}

/// 旧版 connection-bar：连接失败/自动刷新暂停时显示，可手动恢复。
fn connection_bar(ui: &mut Ui, p: &Palette, state: &mut GamingUiState) {
    let message = if state.session.is_paused() {
        "连接中断，自动刷新已暂停".to_owned()
    } else {
        state
            .session
            .error()
            .map(str::to_owned)
            .unwrap_or_else(|| "刷新失败".to_owned())
    };
    egui::Frame::new()
        .fill(p.elevated)
        .stroke(Stroke::new(
            1.0,
            blend(p.card, Color32::from_rgb(0xde, 0x6f, 0x6f), 120),
        ))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(message).font(theme::font(12.0)).color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("重新连接")
                                    .font(theme::bold(12.0))
                                    .color(p.text),
                            )
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(255)),
                        )
                        .clicked()
                    {
                        state.session.resume();
                    }
                });
            });
        });
}

fn phase_badge(snapshot: &ClientSnapshot) -> (&'static str, Color32) {
    let idle = Color32::from_rgb(0xc7, 0xe6, 0xff);
    match snapshot.phase {
        GameflowPhase::ChampSelect => ("英雄选择", BLUE),
        GameflowPhase::GameStart | GameflowPhase::InProgress => {
            ("对局中", Color32::from_rgb(0x3d, 0x9b, 0x7a))
        }
        GameflowPhase::Reconnect => ("重连中", Color32::from_rgb(0xff, 0x9f, 0x0a)),
        GameflowPhase::Lobby => ("大厅", idle),
        GameflowPhase::Matchmaking => ("匹配中", idle),
        GameflowPhase::ReadyCheck => ("确认阶段", idle),
        GameflowPhase::PreEndOfGame => ("即将结束", idle),
        GameflowPhase::WaitingForStats => ("结算中", idle),
        GameflowPhase::EndOfGame => ("游戏结束", idle),
        _ => ("等待对局", idle),
    }
}

fn queue_chip(snapshot: &ClientSnapshot) -> (&'static str, Color32) {
    let unknown = ("未知队列", Color32::from_rgb(0xc7, 0xe6, 0xff));
    let idle = ("未进入房间", Color32::from_rgb(0xc7, 0xe6, 0xff));
    let queue_phase = matches!(
        snapshot.phase,
        GameflowPhase::ChampSelect
            | GameflowPhase::GameStart
            | GameflowPhase::InProgress
            | GameflowPhase::Reconnect
            | GameflowPhase::Lobby
            | GameflowPhase::Matchmaking
            | GameflowPhase::ReadyCheck
    );
    if !queue_phase {
        return idle;
    }
    let by_id = match snapshot.queue_id {
        Some(420) => Some("单双排"),
        Some(440) => Some("灵活组排"),
        Some(2400) | Some(3270) if snapshot.is_haidou() => Some("海克斯大乱斗"),
        _ => None,
    };
    if let Some(label) = by_id {
        return (label, BLUE);
    }
    if snapshot.is_haidou() {
        return ("海克斯大乱斗", BLUE);
    }
    if matches!(
        snapshot.phase,
        GameflowPhase::ChampSelect
            | GameflowPhase::GameStart
            | GameflowPhase::InProgress
            | GameflowPhase::Reconnect
    ) {
        return unknown;
    }
    if snapshot.queue_id.is_some() {
        return unknown;
    }
    idle
}

fn chip(ui: &mut Ui, p: &Palette, text: &str, tint: Color32, active: bool) {
    let fill = if active {
        p.elevated
    } else {
        Color32::TRANSPARENT
    };
    let color = if active {
        p.text
    } else {
        theme::tint(tint, 200)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.label(RichText::new(text).font(theme::bold(12.0)).color(color));
        });
}

fn opgg_button(ui: &mut Ui, p: &Palette) -> egui::Response {
    // 旧图 bbox：x1242..1309（67 宽）、y76..109（33 高）；白字+蓝描边。
    let button = egui::Button::new(RichText::new("OP.GG").font(theme::bold(12.0)).color(p.text))
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0, theme::tint(p.accent, 150)))
        .corner_radius(CornerRadius::same(255))
        .min_size(Vec2::new(67.0, 33.0));
    ui.add(button).on_hover_text("OP.GG 独立窗口")
}

fn circle_button(ui: &mut Ui, p: &Palette, hover: &str) -> egui::Response {
    // 旧图刷新按钮：40×40 圆环，内部顺时针环形箭头约 17×17。
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    let bg = if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(255), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(255),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
    let center = rect.center();
    let radius = 8.0;
    let stroke = Stroke::new(2.0, p.text_secondary);
    let painter = ui.painter();
    let mut points = Vec::new();
    for step in 0..=34 {
        let t = step as f32 / 34.0;
        let angle = -0.55 + t * std::f32::consts::TAU * 0.82;
        points.push(egui::pos2(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        ));
    }
    painter.add(egui::Shape::line(points, stroke));
    // 箭头（指向顺时针方向）
    let tip = egui::pos2(
        center.x + radius * (-0.55f32).cos(),
        center.y + radius * (-0.55f32).sin(),
    );
    painter.line_segment([tip, tip + Vec2::new(-5.0, -2.0)], stroke);
    painter.line_segment([tip, tip + Vec2::new(1.5, -5.0)], stroke);
    response.on_hover_text(hover)
}

fn teams(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GamingUiState,
    blue_players: &[Option<PlayerRow>],
    red_players: &[Option<PlayerRow>],
    assets_cache: &mut crate::asset_cache::AssetCache,
    actions: &mut Vec<Action>,
) {
    let gap = 16.0;
    let column = (ui.available_width() - gap) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(Vec2::new(column, 0.0), Layout::top_down(Align::Min), |ui| {
            team_panel(
                ui,
                p,
                TeamSide::Blue,
                blue_players,
                &mut state.blue_auto_analysis,
                assets_cache,
                actions,
            );
        });
        ui.add_space(gap);
        ui.allocate_ui_with_layout(Vec2::new(column, 0.0), Layout::top_down(Align::Min), |ui| {
            team_panel(
                ui,
                p,
                TeamSide::Red,
                red_players,
                &mut state.red_auto_analysis,
                assets_cache,
                actions,
            );
        });
    });
}

#[derive(Clone, Copy)]
enum TeamSide {
    Blue,
    Red,
}

impl TeamSide {
    fn color(self) -> Color32 {
        match self {
            Self::Blue => BLUE,
            Self::Red => RED,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Blue => "我方队伍",
            Self::Red => "敌方队伍",
        }
    }

    fn analysis_label(self) -> &'static str {
        match self {
            Self::Blue => "队友成分",
            Self::Red => "赛前分析",
        }
    }
}

fn blend(base: Color32, accent: Color32, alpha: u8) -> Color32 {
    let alpha = u16::from(alpha);
    let mix = |a: u8, b: u8| -> u8 {
        ((u16::from(a) * (255 - alpha) + u16::from(b) * alpha) / 255) as u8
    };
    Color32::from_rgb(
        mix(base.r(), accent.r()),
        mix(base.g(), accent.g()),
        mix(base.b(), accent.b()),
    )
}

fn is_light(p: &Palette) -> bool {
    p.card.r() > 128
}

/// 在同一个圆角轮廓内着色，避免渐变端点露出直边或竖条。
fn paint_team_header(ui: &Ui, p: &Palette, color: Color32, rect: Rect) {
    let light = is_light(p);
    let radius = CornerRadius::same(12);
    let fill = egui::epaint::RectShape::filled(rect, radius, Color32::WHITE);
    let options = ui.ctx().tessellation_options(|options| *options);
    let mut tessellator =
        egui::epaint::Tessellator::new(ui.ctx().pixels_per_point(), options, [1, 1], vec![]);
    let mut mesh = egui::epaint::Mesh::default();
    tessellator.tessellate_rect(&fill, &mut mesh);
    let (start, end) = if light { (70.0, 35.0) } else { (60.0, 25.0) };
    for vertex in &mut mesh.vertices {
        let t = ((vertex.pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let fill = theme::blend(p.card, color, (start + (end - start) * t) as u8);
        vertex.color = fill.gamma_multiply(f32::from(vertex.color.a()) / 255.0);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    let border = theme::blend(p.card, color, if light { 120 } else { 77 });
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
}

fn team_panel(
    ui: &mut Ui,
    p: &Palette,
    side: TeamSide,
    players: &[Option<PlayerRow>],
    auto_analysis: &mut bool,
    assets_cache: &mut crate::asset_cache::AssetCache,
    actions: &mut Vec<Action>,
) {
    let color = side.color();
    let count = players.iter().filter(|slot| slot.is_some()).count();
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0, blend(p.card, color, 45)))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::same(10));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        // 旧版 5 行玩家卡连续排列（行高 54、无间隙）。
        ui.spacing_mut().item_spacing.y = 0.0;
        // 队伍头：旧版 .team-header padding12 / gap12 / radius12 / 135° accent 25%→10% 渐变 + accent30% 边框；高 58。
        let header_width = ui.available_width();
        let (header_rect, _) =
            ui.allocate_exact_size(Vec2::new(header_width, 58.0), Sense::hover());
        paint_team_header(ui, p, color, header_rect);
        ui.scope_builder(
            UiBuilder::new().max_rect(header_rect.shrink2(Vec2::new(12.0, 12.0))),
            |ui| {
                ui.horizontal(|ui| {
                    let (bar, _) = ui.allocate_exact_size(Vec2::new(3.0, 30.0), Sense::hover());
                    ui.painter()
                        .rect_filled(bar, CornerRadius::same(255), color);
                    ui.add_space(11.0);
                    ui.label(
                        RichText::new(format!("{} {}/5", side.title(), count))
                            .font(theme::bold(21.0))
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let light = is_light(p);
                        let analysis = egui::Button::new(
                            RichText::new(side.analysis_label())
                                .font(theme::bold(13.0))
                                .color(if light {
                                    p.text_secondary
                                } else {
                                    Color32::from_rgb(0xc7, 0xe6, 0xff)
                                }),
                        )
                        .fill(if light {
                            p.card
                        } else {
                            theme::tint(p.accent, 17)
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if light {
                                theme::blend(p.card, Color32::from_rgb(86, 109, 134), 60)
                            } else {
                                Color32::from_rgba_unmultiplied(126, 198, 255, 122)
                            },
                        ))
                        .corner_radius(CornerRadius::same(9))
                        .min_size(Vec2::new(92.0, 32.0));
                        if ui.add(analysis).clicked() {
                            actions.push(Action::ShowToast(format!(
                                "{}待迁移（FEATURES）",
                                side.analysis_label()
                            )));
                        }
                        ui.add_space(10.0);
                        auto_analysis_toggle(ui, p, auto_analysis);
                    });
                });
            },
        );
        // 旧图行区：表头可见底 208 到首行内容 230；行区 gap 17。
        ui.add_space(22.0);
        for (index, slot) in players.iter().enumerate() {
            player_row(ui, p, color, slot.as_ref(), assets_cache);
            if index + 1 < players.len() {
                ui.add_space(7.0);
            }
        }
        ui.add_space(1.0);
    });
}

fn auto_analysis_toggle(ui: &mut Ui, p: &Palette, enabled: &mut bool) {
    // 旧版 .pregame-auto-analysis-toggle：108×32，track 36×20，knob16，text13。
    let light = is_light(p);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(108.0, 32.0), Sense::click());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(255),
        if light {
            p.elevated
        } else {
            Color32::from_rgba_unmultiplied(15, 23, 42, 92)
        },
    );
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(255),
        Stroke::new(
            1.0,
            if light {
                theme::blend(p.card, Color32::from_rgb(148, 163, 184), 80)
            } else {
                Color32::from_rgba_unmultiplied(148, 163, 184, 61)
            },
        ),
        egui::StrokeKind::Inside,
    );
    let track = egui::Rect::from_min_size(
        rect.left_center() + Vec2::new(5.0, -10.0),
        Vec2::new(36.0, 20.0),
    );
    ui.painter().rect_filled(
        track,
        CornerRadius::same(255),
        if light {
            Color32::from_rgba_unmultiplied(148, 163, 184, 87)
        } else {
            Color32::from_rgba_unmultiplied(2, 6, 23, 107)
        },
    );
    ui.painter().rect_stroke(
        track,
        CornerRadius::same(255),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(148, 163, 184, 41)),
        egui::StrokeKind::Inside,
    );
    let knob_x = if *enabled {
        track.right() - 10.0
    } else {
        track.left() + 10.0
    };
    ui.painter().circle_filled(
        egui::pos2(knob_x, track.center().y),
        8.0,
        if *enabled {
            Color32::from_rgb(0xe0, 0xf7, 0xff)
        } else {
            Color32::from_rgb(0x94, 0xa3, 0xb8)
        },
    );
    ui.painter().text(
        rect.left_center() + Vec2::new(49.0, 0.0),
        egui::Align2::LEFT_CENTER,
        "自动分析",
        theme::bold(13.0),
        p.text_secondary,
    );
    if response.clicked() {
        *enabled = !*enabled;
    }
    response.on_hover_text("自动赛前分析（子功能待迁移）");
}

/// 空闲槽位旧版实测色（slot opacity 0.84 后的合成值；仅空闲态使用）。
fn idle_fill(color: Color32, light: bool) -> (Color32, Color32, Color32) {
    if !light {
        return if color == BLUE {
            (
                Color32::from_rgb(37, 45, 55),
                Color32::from_rgb(39, 52, 65),
                Color32::from_rgb(36, 45, 56),
            )
        } else {
            (
                Color32::from_rgb(50, 37, 39),
                Color32::from_rgb(60, 42, 44),
                Color32::from_rgb(50, 38, 40),
            )
        };
    }
    if color == BLUE {
        (
            Color32::from_rgb(236, 244, 253),
            Color32::from_rgb(227, 240, 252),
            Color32::from_rgb(236, 244, 253),
        )
    } else {
        (
            Color32::from_rgb(252, 239, 239),
            Color32::from_rgb(250, 232, 232),
            Color32::from_rgb(252, 240, 240),
        )
    }
}

fn has_player_labels(row: &PlayerRow) -> bool {
    row.pre_group.is_some()
        || row.record_status.banner().is_some()
        || !row.tags.is_empty()
        || row.metrics.is_some()
}

fn format_metrics(metrics: &tags::ScoutMetrics) -> String {
    let scope = if metrics.champion_scope {
        "当前英雄  "
    } else {
        ""
    };
    let kda = metrics
        .kda
        .map(|value| format!("{value:.1}"))
        .unwrap_or_else(|| "--".to_owned());
    let damage = metrics
        .damage_rate
        .map(|value| format!("{value:.1}%"))
        .unwrap_or_else(|| "--".to_owned());
    let win = metrics
        .win_rate
        .map(|value| format!("{value:.1}%"))
        .unwrap_or_else(|| "--".to_owned());
    format!(
        "{scope}KDA {kda} · 伤转率 {damage} · 胜率 {win} · 样本 {}场",
        metrics.sample
    )
}

fn player_row(
    ui: &mut Ui,
    p: &Palette,
    color: Color32,
    row: Option<&PlayerRow>,
    assets_cache: &mut crate::asset_cache::AssetCache,
) {
    let labels = row.map(has_player_labels).unwrap_or(false);
    // 空闲骨架保持 47px（旧版对齐基准）；会话有非 AI 标签/指标时只给该行加一条 19px 信息行。
    let height = if labels { 66.0 } else { 47.0 };
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    // 旧版：行底仍是卡片深色，仅边框/头像/骨架条带队伍 tint。
    ui.painter()
        .rect_filled(rect, CornerRadius::same(8), p.card);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, blend(p.card, color, if is_light(p) { 55 } else { 43 })),
        egui::StrokeKind::Inside,
    );
    let avatar = egui::Rect::from_min_size(
        egui::pos2(
            rect.left() + 10.0,
            rect.top() + if labels { 10.0 } else { 9.5 },
        ),
        Vec2::splat(28.0),
    );
    let champion_texture = row.and_then(|row| row.champion_id).and_then(|champion| {
        assets_cache.get_by_id(
            ui.ctx(),
            crate::asset_local::Kind::Champion,
            champion as i64,
        )
    });
    match champion_texture {
        Some(texture) => {
            let id = ui
                .scope_id()
                .with(("rp-gaming-champion", row.and_then(|row| row.champion_id)));
            let alpha = ui.ctx().animate_bool_with_time(id, true, 0.2);
            if alpha < 1.0 {
                ui.ctx().request_repaint();
            }
            ui.painter().image(
                texture.id(),
                avatar,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::from_white_alpha((alpha * 255.0) as u8),
            );
        }
        None => {
            let (avatar_fill, _, _) = idle_fill(color, is_light(p));
            ui.painter()
                .rect_filled(avatar, CornerRadius::same(6), avatar_fill);
        }
    }
    let content_clip = Rect::from_min_max(
        egui::pos2(rect.left() + 5.0, rect.top() + 2.0),
        egui::pos2(rect.right() - 5.0, rect.bottom() - 2.0),
    );
    let painter = ui.painter().with_clip_rect(content_clip);
    if let Some(row) = row {
        let name_pos = avatar.right_center() + Vec2::new(10.0, -7.0);
        painter.text(
            name_pos,
            egui::Align2::LEFT_CENTER,
            &row.label,
            theme::bold(12.0),
            p.text,
        );
        if let Some(pre_group) = &row.pre_group {
            let label_width = ui
                .painter()
                .layout_no_wrap(row.label.clone(), theme::bold(12.0), p.text)
                .size()
                .x;
            let tint = match pre_group.kind {
                "success" => Color32::from_rgb(0x3d, 0x9b, 0x7a),
                "warning" => Color32::from_rgb(0xff, 0x9f, 0x0a),
                "error" => p.error,
                _ => BLUE,
            };
            let text_width = ui
                .painter()
                .layout_no_wrap(pre_group.name.clone(), theme::bold(9.5), tint)
                .size()
                .x;
            let badge = Rect::from_min_size(
                egui::pos2(name_pos.x + label_width + 6.0, name_pos.y - 8.0),
                Vec2::new(text_width + 10.0, 16.0),
            );
            painter.rect_filled(
                badge,
                CornerRadius::same(8),
                Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 34),
            );
            painter.text(
                badge.center(),
                egui::Align2::CENTER_CENTER,
                &pre_group.name,
                theme::bold(9.5),
                tint,
            );
        }
        painter.text(
            avatar.right_center() + Vec2::new(10.0, 8.0),
            egui::Align2::LEFT_CENTER,
            &row.detail,
            theme::font(10.5),
            p.text_secondary,
        );
        if labels {
            let x0 = avatar.right() + 10.0;
            let max_x = rect.right() - 10.0;
            let line_y = rect.bottom() - 11.5;
            if let Some(banner) = row.record_status.banner() {
                let tone = match banner.kind {
                    "private" => Color32::from_rgb(0xff, 0x9f, 0x0a),
                    "empty" => p.text_secondary,
                    _ => p.error,
                };
                painter.text(
                    egui::pos2(x0, line_y),
                    egui::Align2::LEFT_CENTER,
                    banner.label,
                    theme::bold(10.0),
                    tone,
                );
                let label_width = ui
                    .painter()
                    .layout_no_wrap(banner.label.to_owned(), theme::bold(10.0), tone)
                    .size()
                    .x;
                painter.text(
                    egui::pos2(x0 + label_width + 6.0, line_y),
                    egui::Align2::LEFT_CENTER,
                    banner.hint,
                    theme::font(10.0),
                    p.text_secondary,
                );
            } else {
                let metrics_text = row.metrics.as_ref().map(format_metrics);
                let metrics_width = metrics_text
                    .as_ref()
                    .map(|text| {
                        ui.painter()
                            .layout_no_wrap(text.clone(), theme::font(10.0), p.text_secondary)
                            .size()
                            .x
                    })
                    .unwrap_or(0.0);
                if let Some(text) = &metrics_text {
                    painter.text(
                        egui::pos2(max_x, line_y),
                        egui::Align2::RIGHT_CENTER,
                        text,
                        theme::font(10.0),
                        p.text_secondary,
                    );
                }
                let tags_right = max_x
                    - if metrics_width > 0.0 {
                        metrics_width + 8.0
                    } else {
                        0.0
                    };
                let mut x = x0;
                let mut hidden = 0usize;
                for (index, tag) in row.tags.iter().enumerate() {
                    let tint = match tag.good {
                        Some(true) => Color32::from_rgb(0x3d, 0x9b, 0x7a),
                        Some(false) => p.error,
                        None => p.text_secondary,
                    };
                    let text_width = ui
                        .painter()
                        .layout_no_wrap(tag.name.clone(), theme::bold(9.5), tint)
                        .size()
                        .x;
                    let chip_width = text_width + 10.0;
                    if x + chip_width > tags_right {
                        hidden = row.tags.len() - index;
                        break;
                    }
                    let chip = Rect::from_min_size(
                        egui::pos2(x, line_y - 7.5),
                        Vec2::new(chip_width, 15.0),
                    );
                    painter.rect_filled(
                        chip,
                        CornerRadius::same(7),
                        Color32::from_rgba_unmultiplied(tint.r(), tint.g(), tint.b(), 30),
                    );
                    painter.text(
                        chip.center(),
                        egui::Align2::CENTER_CENTER,
                        &tag.name,
                        theme::bold(9.5),
                        tint,
                    );
                    x += chip_width + 4.0;
                }
                if hidden > 0 {
                    let more = format!("+{hidden}");
                    let width = 24.0;
                    if x + width <= tags_right {
                        let chip = Rect::from_min_size(
                            egui::pos2(x, line_y - 7.5),
                            Vec2::new(width, 15.0),
                        );
                        painter.rect_filled(
                            chip,
                            CornerRadius::same(7),
                            Color32::from_rgba_unmultiplied(255, 255, 255, 24),
                        );
                        painter.text(
                            chip.center(),
                            egui::Align2::CENTER_CENTER,
                            more,
                            theme::bold(9.5),
                            p.text_secondary,
                        );
                    }
                }
            }
        }
    } else {
        let (_, title_fill, subtitle_fill) = idle_fill(color, is_light(p));
        let bar1 = egui::Rect::from_min_size(
            egui::pos2(avatar.right() + 10.0, rect.center().y - 9.0),
            Vec2::new(106.0, 8.0),
        );
        ui.painter()
            .rect_filled(bar1, CornerRadius::same(4), title_fill);
        let bar2 = egui::Rect::from_min_size(
            egui::pos2(avatar.right() + 10.0, rect.center().y + 1.0),
            Vec2::new(66.0, 8.0),
        );
        ui.painter()
            .rect_filled(bar2, CornerRadius::same(4), subtitle_fill);
    }
    if let Some(row) = row {
        let mut hints: Vec<String> = Vec::new();
        if let Some(pre_group) = &row.pre_group {
            hints.push(format!("{}：最近多次与当前队友同队", pre_group.name));
        }
        for tag in &row.tags {
            if !tag.desc.is_empty() {
                hints.push(format!("{}：{}", tag.name, tag.desc));
            }
        }
        if let Some(banner) = row.record_status.banner() {
            hints.push(format!("{}：{}", banner.label, banner.hint));
        }
        if !hints.is_empty() {
            response.on_hover_text(hints.join("\n"));
        }
    }
}

#[cfg(test)]
mod gaming_tests {
    use super::*;
    use crate::pages::gaming::session::{position_zh, rank_summary, tier_zh};
    use rp_core::client::RankedInfo;

    fn ranked(queue: &str, tier: &str, division: &str, lp: i32) -> RankedInfo {
        RankedInfo {
            queue: queue.to_owned(),
            tier: tier.to_owned(),
            division: division.to_owned(),
            league_points: lp,
            wins: 10,
            losses: 5,
        }
    }

    #[test]
    fn rank_summary_prefers_solo_queue() {
        let ranked = vec![
            ranked("RANKED_FLEX_SR", "PLATINUM", "I", 11),
            ranked("RANKED_SOLO_5x5", "EMERALD", "IV", 0),
        ];
        assert_eq!(rank_summary(&ranked), "翡翠 IV 0LP");
        assert_eq!(rank_summary(&[]), "未定级");
    }

    #[test]
    fn tier_and_position_labels_are_chinese() {
        assert_eq!(tier_zh("EMERALD"), "翡翠");
        assert_eq!(tier_zh("GRANDMASTER"), "宗师");
        assert_eq!(tier_zh("UNRANKED"), "未定级");
        assert_eq!(position_zh("mid"), "中单");
        assert_eq!(position_zh("jungle"), "打野");
        assert_eq!(position_zh("adc"), "ADC");
        assert_eq!(position_zh(""), "—");
    }

    #[test]
    fn metrics_text_formats_missing_as_dashes() {
        let empty = tags::ScoutMetrics::default();
        assert_eq!(
            format_metrics(&empty),
            "KDA -- · 伤转率 -- · 胜率 -- · 样本 0场"
        );
        let champion = tags::ScoutMetrics {
            kda: Some(4.2),
            damage_rate: Some(98.5),
            win_rate: Some(60.0),
            sample: 20,
            champion_scope: true,
        };
        assert_eq!(
            format_metrics(&champion),
            "当前英雄  KDA 4.2 · 伤转率 98.5% · 胜率 60.0% · 样本 20场"
        );
    }

    #[test]
    fn gaming_state_defaults_to_idle_skeleton() {
        let state = GamingUiState::default();
        assert!(!state.blue_auto_analysis);
        assert!(!state.red_auto_analysis);
        assert!(!state.session.loading());
        let snapshot = ClientSnapshot::default();
        let (blue, red) = state.session.teams(&snapshot);
        assert_eq!(blue.len(), 5);
        assert_eq!(red.len(), 5);
        assert!(blue.iter().chain(red.iter()).all(Option::is_none));
    }
}
