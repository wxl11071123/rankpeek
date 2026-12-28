//! 旧版侧栏：252px 宽（可拖 200-340）、品牌区 76、7 个 223×66 导航项、底部版本号。
//!
//! 导航图标来自旧版 SVG 的 3x 离屏渲染（白色），按默认金 / hover / 选中深蓝三种状态 tint。

use eframe::egui::{self, Color32, CornerRadius, Sense, Stroke, Ui, Vec2};
use rp_core::client::ClientSnapshot;

use crate::assets::UiAssets;
use crate::pages::PageId;
use crate::theme::{self, Palette};

/// 侧栏宽度范围与默认值。
pub const DEFAULT_WIDTH: f32 = 252.0;
/// 最小宽度。
pub const MIN_WIDTH: f32 = 200.0;
/// 最大宽度。
pub const MAX_WIDTH: f32 = 340.0;
/// 导航项高度。
const ITEM_HEIGHT: f32 = 66.0;
/// 导航项间距。
const ITEM_GAP: f32 = 6.0;

/// 侧栏动作。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    /// 切换页面。
    SetPage(PageId),
    /// 拖动调整宽度（每帧更新）。
    SetWidth(f32),
    /// 结束拖动，持久化宽度。
    PersistWidth,
}

impl Action {
    /// 页面跳转动作。
    pub fn go(page: PageId) -> Self {
        Self::SetPage(page)
    }
}

/// 渲染侧栏内容。
pub fn show(
    ui: &mut Ui,
    p: &Palette,
    assets: &UiAssets,
    current: PageId,
    _width: f32,
    _snapshot: &ClientSnapshot,
    actions: &mut Vec<Action>,
) {
    let full = ui.max_rect();
    // 背景与右侧分隔线由本函数画（panel frame 只有底色）。
    ui.painter().rect_filled(full, CornerRadius::ZERO, p.panel);
    ui.painter().vline(
        full.right() - 0.5,
        full.y_range(),
        Stroke::new(1.0, p.border_subtle),
    );

    // 品牌区：高 76，padding 20 22 14，logo 36 圆角 8，名称 18/750。
    let brand_rect = egui::Rect::from_min_size(full.left_top(), Vec2::new(full.width(), 76.0));
    ui.painter().image(
        assets.logo.id(),
        egui::Rect::from_min_size(
            brand_rect.left_top() + Vec2::new(22.0, 20.0),
            Vec2::splat(36.0),
        ),
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    ui.painter().text(
        brand_rect.left_top() + Vec2::new(70.0, 38.0),
        egui::Align2::LEFT_CENTER,
        "RankPeek",
        theme::bold(18.0),
        p.text,
    );

    // 导航项：宽 = sidebar - 28，x=14，高 66，间距 6。
    let item_width = (full.width() - 28.0).max(120.0);
    // 旧版：侧栏 y=38 起，品牌区 76、导航列表从侧栏顶部 +82 开始（屏幕 y=120）。
    let mut top = 82.0;
    for page in PageId::ALL {
        let item_rect = egui::Rect::from_min_size(
            egui::pos2(full.left() + 14.0, full.top() + top),
            Vec2::new(item_width, ITEM_HEIGHT),
        );
        let response = ui.interact(
            item_rect,
            ui.scope_id().with(("rp-nav", page)),
            Sense::click(),
        );
        let active = page == current;
        let hovered = response.hovered();
        let bg = if active {
            p.accent
        } else if hovered {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(item_rect, CornerRadius::same(8), bg);
        let icon_color = if active {
            p.nav_icon_active
        } else if hovered {
            p.nav_icon_hover
        } else {
            p.nav_icon
        };
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(item_rect.left() + 35.0, item_rect.center().y),
            Vec2::splat(25.0),
        );
        ui.painter().image(
            assets.nav_icon(page.icon_index()).id(),
            icon_rect,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            icon_color,
        );
        let text_color = if active {
            Color32::WHITE
        } else if hovered {
            p.text
        } else {
            p.text_secondary
        };
        ui.painter().text(
            // 旧版导航文字 x=78（item left 14 + 64），字号 16 bold。
            egui::pos2(item_rect.left() + 68.0, item_rect.center().y - 2.5),
            egui::Align2::LEFT_CENTER,
            page.title(),
            theme::bold(17.0),
            text_color,
        );
        if response.clicked() {
            actions.push(Action::SetPage(page));
        }
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        top += ITEM_HEIGHT + ITEM_GAP;
    }

    // 底部版本号：高 52，居中 13px mono，顶部 1px 分隔线。
    let footer_top = full.bottom() - 52.0;
    if footer_top > full.top() + 100.0 {
        ui.painter().hline(
            full.x_range(),
            footer_top,
            Stroke::new(1.0, p.border_subtle),
        );
        ui.painter().text(
            egui::pos2(full.center().x, footer_top + 26.0),
            egui::Align2::CENTER_CENTER,
            concat!("v", env!("CARGO_PKG_VERSION")),
            theme::mono(13.0),
            p.text_tertiary,
        );
    }

    // 拖拽手柄：右边缘 7px，宽 200-340。
    let handle = egui::Rect::from_min_max(
        egui::pos2(full.right() - 7.0, full.top()),
        egui::pos2(full.right(), full.bottom()),
    );
    let response = ui.interact(
        handle,
        ui.scope_id().with("rp-sidebar-resize"),
        Sense::click_and_drag(),
    );
    if response.hovered() || response.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if response.dragged() {
        if let Some(pos) = ui.ctx().pointer_interact_pos() {
            actions.push(Action::SetWidth(pos.x.clamp(MIN_WIDTH, MAX_WIDTH)));
        }
    }
    if response.drag_stopped() {
        actions.push(Action::PersistWidth);
    }
}
