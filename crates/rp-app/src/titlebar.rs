//! 旧版 38px 自定义标题栏：连接状态、召唤师名、公告铃铛、最小/最大/关闭。
//!
//! frameless 窗口：标题栏空白区域按住可拖动窗口（ViewportCommand::StartDrag），
//! 双击切换最大化；右侧三个 46×38 控制按钮由本模块自绘。

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, Sense, Stroke, Ui, Vec2};
use rp_core::client::{ClientSnapshot, ConnectionState};

use crate::assets::UiAssets;
use crate::theme::{self, tint, Palette};

/// 标题栏动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// 最小化窗口。
    Minimize,
    /// 最大化/还原窗口。
    ToggleMaximize,
    /// 关闭窗口。
    Close,
    /// 打开公告中心（当前还原中）。
    ShowAnnouncements,
}

/// 连接状态文案与颜色。
pub fn connection_status(snapshot: &ClientSnapshot, p: &Palette) -> (&'static str, Color32) {
    match snapshot.state {
        ConnectionState::Connected => ("已连接", p.success),
        ConnectionState::Connecting => ("连接中", p.warning),
        ConnectionState::Reconnecting => ("重连中", p.warning),
        ConnectionState::Disconnected => ("未连接", p.text_tertiary),
    }
}

/// 召唤师显示名（优先 display_name，缺失回退 game_name）。
pub fn summoner_name(snapshot: &ClientSnapshot) -> Option<String> {
    let summoner = snapshot.summoner.as_ref()?;
    if !summoner.display_name.trim().is_empty() {
        Some(summoner.display_name.clone())
    } else if !summoner.game_name.trim().is_empty() {
        Some(summoner.game_name.clone())
    } else {
        None
    }
}

/// 标题栏显示名：昵称#TAG（旧版 1.6.1 顶部账号胶囊口径；tag 缺失时退化为昵称）。
///
/// 隐私模式开启时只显示掩码（旧版 TitleBar 显示被 gameStore 掩码后的名字，不带 #TAG）。
pub fn summoner_name_with_tag(snapshot: &ClientSnapshot) -> Option<String> {
    let summoner = snapshot.summoner.as_ref()?;
    let name = summoner_name(snapshot)?;
    Some(crate::privacy::title_name(
        &name,
        &summoner.tag_line,
        Some(summoner.puuid.as_str()),
    ))
}

/// 渲染标题栏内容。
pub fn show(
    ui: &mut Ui,
    p: &Palette,
    assets: &UiAssets,
    snapshot: &ClientSnapshot,
    unread: u32,
    maximized: bool,
    actions: &mut Vec<Action>,
) {
    let ctx = ui.ctx().clone();
    let rect = ui.max_rect();
    let controls_width = 46.0 * 3.0;
    let drag_rect = egui::Rect::from_min_max(
        rect.left_top(),
        egui::pos2(rect.right() - controls_width, rect.bottom()),
    );
    let drag = ui.interact(
        drag_rect,
        ui.scope_id().with("rp-titlebar-drag"),
        Sense::click_and_drag(),
    );
    if drag.drag_started() {
        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    if drag.double_clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
    }

    ui.horizontal_centered(|ui| {
        ui.add_space(16.0);
        let (label, color) = connection_status(snapshot, p);
        title_status_pill(ui, label, color, p.elevated, 23.0);
        if let Some(name) = summoner_name_with_tag(snapshot) {
            ui.add_space(4.0);
            title_pill(
                ui,
                &name,
                tint(p.accent, 38),
                Color32::from_rgb(0x21, 0x7b, 0xff),
                9.0,
                23.0,
            );
        }
        ui.add_space(6.0);
        bell(ui, p, assets, unread, actions);

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            window_button(ui, p, WindowButton::Close, actions);
            window_button(ui, p, WindowButton::Maximize(maximized), actions);
            window_button(ui, p, WindowButton::Minimize, actions);
        });
    });

    ui.painter().hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, p.border_subtle),
    );
}

/// 共享标题栏文本 pill（OP.GG 等独立窗口可直接复用；圆角全圆、固定高）。
///
/// 参数：文本、底色、文字色、左右内距、固定高度；返回 hover 响应。
pub fn title_pill(
    ui: &mut Ui,
    text: &str,
    fill: Color32,
    text_color: Color32,
    left_pad: f32,
    height: f32,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), theme::font(12.0), text_color);
    let width = left_pad * 2.0 + galley.size().x;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(255), fill);
    ui.painter().galley(
        egui::pos2(
            rect.left() + left_pad,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        text_color,
    );
    response
}

/// 共享标题栏「状态 dot + 文本」pill（左距 11、dot 7、dot 间距 4）。
pub fn title_status_pill(
    ui: &mut Ui,
    label: &str,
    dot_color: Color32,
    fill: Color32,
    height: f32,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::font(12.0),
        Color32::from_rgb(0x9e, 0x9e, 0xa3),
    );
    let width = 11.0 + 7.0 + 4.0 + galley.size().x + 11.0;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(255), fill);
    let dot = egui::pos2(rect.left() + 13.5, rect.center().y);
    ui.painter().circle_filled(dot, 6.0, tint(dot_color, 40));
    ui.painter().circle_filled(dot, 3.5, dot_color);
    ui.painter().galley(
        egui::pos2(rect.left() + 21.0, rect.center().y - galley.size().y / 2.0),
        galley,
        Color32::from_rgb(0x9e, 0x9e, 0xa3),
    );
    response
}

fn bell(ui: &mut Ui, p: &Palette, assets: &UiAssets, unread: u32, actions: &mut Vec<Action>) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.hover);
    }
    let icon_rect = egui::Rect::from_center_size(rect.center(), Vec2::splat(17.0));
    ui.painter().image(
        assets.bell.id(),
        icon_rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        p.text_secondary,
    );
    if unread > 0 {
        let badge_center = rect.right_top() + Vec2::new(-2.0, 3.0);
        ui.painter().circle_filled(badge_center, 7.0, p.error);
        ui.painter().text(
            badge_center,
            egui::Align2::CENTER_CENTER,
            unread.min(99).to_string(),
            theme::bold(9.0),
            Color32::WHITE,
        );
    }
    if response.clicked() {
        actions.push(Action::ShowAnnouncements);
    }
    response.on_hover_text("公告中心");
}

#[derive(Clone, Copy)]
enum WindowButton {
    Minimize,
    Maximize(bool),
    Close,
}

fn window_button(ui: &mut Ui, p: &Palette, kind: WindowButton, actions: &mut Vec<Action>) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(46.0, 38.0), Sense::click());
    let is_close = matches!(kind, WindowButton::Close);
    let bg = if response.hovered() {
        if is_close {
            p.error
        } else {
            p.hover
        }
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::ZERO, bg);
    let color = if is_close && response.hovered() {
        Color32::WHITE
    } else if response.hovered() {
        p.text
    } else {
        p.text_tertiary
    };
    let center = rect.center();
    let stroke = Stroke::new(1.2, color);
    let painter = ui.painter();
    match kind {
        WindowButton::Minimize => {
            painter.hline(center.x - 5.0..=center.x + 5.0, center.y, stroke);
        }
        WindowButton::Maximize(maximized) => {
            if maximized {
                let a =
                    egui::Rect::from_center_size(center + Vec2::new(1.0, 1.0), Vec2::splat(8.0));
                let b =
                    egui::Rect::from_center_size(center + Vec2::new(-1.0, -1.0), Vec2::splat(8.0));
                painter.rect_stroke(a, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
                painter.rect_stroke(b, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
            } else {
                let a = egui::Rect::from_center_size(center, Vec2::splat(10.0));
                painter.rect_stroke(a, CornerRadius::ZERO, stroke, egui::StrokeKind::Inside);
            }
        }
        WindowButton::Close => {
            painter.line_segment(
                [center + Vec2::new(-5.0, -5.0), center + Vec2::new(5.0, 5.0)],
                stroke,
            );
            painter.line_segment(
                [center + Vec2::new(5.0, -5.0), center + Vec2::new(-5.0, 5.0)],
                stroke,
            );
        }
    }
    if response.clicked() {
        match kind {
            WindowButton::Minimize => actions.push(Action::Minimize),
            WindowButton::Maximize(_) => actions.push(Action::ToggleMaximize),
            WindowButton::Close => actions.push(Action::Close),
        }
    }
    let tooltip = match kind {
        WindowButton::Minimize => "最小化",
        WindowButton::Maximize(_) => "最大化",
        WindowButton::Close => "关闭",
    };
    response.on_hover_text(tooltip);
}
