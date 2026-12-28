//! overlay 内容绘制（egui）。
//!
//! 三个布局：选人 BP、局内三/四卡、TAB 预览条。数据全部来自 [`OverlayInput`]
//! （Mock 或 rp-client/rp-ocr 推送），本模块不查任何外部数据源。
//!
//! 坐标约定：egui 使用逻辑点（point），窗口物理尺寸 = 逻辑尺寸 × DPI 缩放；
//! 本模块只按逻辑点排版，缩放由 winit/egui 处理。

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Rect, Stroke, StrokeKind, Vec2,
};

use crate::input::OverlayInput;
use crate::state::{OverlayController, OverlayState};
use crate::window::WindowInfo;

/// Shared by the Haidou page and the live panel. Unknown tiers use the caller's theme.
pub fn augment_rarity_tint(rarity: u8) -> Option<Color32> {
    match rarity {
        0 => Some(Color32::from_rgb(0x9e, 0xab, 0xb8)),
        1 => Some(Color32::from_rgb(0xd8, 0xb9, 0x78)),
        2 => Some(Color32::from_rgb(0xb9, 0x8c, 0xff)),
        _ => None,
    }
}

/// 默认逻辑宽度（点）。
pub const LOGICAL_WIDTH: f32 = 1000.0;
/// 默认逻辑高度（点）。
pub const LOGICAL_HEIGHT: f32 = 340.0;

/// 各状态的推荐窗口逻辑尺寸（点）。
pub fn preferred_logical_size(state: OverlayState) -> (f32, f32) {
    match state {
        OverlayState::ChampSelect => (LOGICAL_WIDTH, 380.0),
        OverlayState::TabPeek => (LOGICAL_WIDTH, 190.0),
        _ => (LOGICAL_WIDTH, LOGICAL_HEIGHT),
    }
}

/// 面板底色（半透明，透出下层游戏/桌面）。
pub fn background() -> Color32 {
    Color32::from_rgba_unmultiplied(14, 16, 22, 232)
}

/// 卡片/次级面板底色。
pub fn panel_fill() -> Color32 {
    Color32::from_rgba_unmultiplied(26, 30, 40, 236)
}

/// 更亮的卡片底色（推荐第一名）。
pub fn panel_fill_hot() -> Color32 {
    Color32::from_rgba_unmultiplied(24, 44, 74, 240)
}

/// 边框色。
pub fn border() -> Color32 {
    Color32::from_rgba_unmultiplied(120, 132, 158, 90)
}

/// 主文字。
pub fn text_primary() -> Color32 {
    Color32::from_rgb(238, 242, 250)
}

/// 次文字。
pub fn text_secondary() -> Color32 {
    Color32::from_rgb(158, 168, 188)
}

/// 更暗的文字（页脚/提示）。
pub fn text_dim() -> Color32 {
    Color32::from_rgb(112, 122, 142)
}

/// 强调色（与 rp-app 深色主题一致）。
pub fn accent() -> Color32 {
    Color32::from_rgb(41, 151, 255)
}

/// 成功色。
pub fn success() -> Color32 {
    Color32::from_rgb(64, 200, 120)
}

/// 警告色。
pub fn warning() -> Color32 {
    Color32::from_rgb(240, 180, 60)
}

/// 危险/红方色。
pub fn danger() -> Color32 {
    Color32::from_rgb(238, 100, 110)
}

/// 从系统字体目录加载 CJK 字体（与 rp-app 相同策略：不随包分发）。
pub fn install_fonts(ctx: &egui::Context) -> Option<&'static str> {
    const CANDIDATES: &[&str] = &[
        "C:\\Windows\\Fonts\\msyhbd.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\Deng.ttf",
        "C:\\Windows\\Fonts\\msyh.ttf",
        "C:\\Windows\\Fonts\\simsun.ttf",
    ];
    for path in CANDIDATES {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let mut fonts = egui::FontDefinitions::default();
        fonts
            .font_data
            .insert("cjk".to_owned(), egui::FontData::from_owned(bytes).into());
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push("cjk".to_owned());
        }
        ctx.set_fonts(fonts);
        return Some(path);
    }
    None
}

/// 绘制输入（只读）。
pub struct OverlayView<'a> {
    /// 当前实际状态（5 态之一）。
    pub state: OverlayState,
    /// 状态机（读取开关/TAB 状态）。
    pub controller: &'a OverlayController,
    /// 只读输入快照。
    pub input: &'a OverlayInput,
    /// 窗口信息（页脚诊断）。
    pub info: &'a WindowInfo,
    /// 帧计数。
    pub frames: u64,
    /// 是否 Mock 数据。
    pub mock: bool,
    /// 已加载字体。
    pub font: Option<&'static str>,
}

/// 估算文本宽度（CJK 全宽，ASCII 半宽）。
fn text_width(text: &str, size: f32) -> f32 {
    let mut width = 0.0;
    for ch in text.chars() {
        let code = ch as u32;
        let is_wide = code >= 0x2E80;
        width += if is_wide { size } else { size * 0.55 };
    }
    width
}

/// 按像素宽度截断文本（超出加省略号）。
fn truncate_to_width(text: &str, size: f32, max_width: f32) -> String {
    if text_width(text, size) <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut width = 0.0;
    for ch in text.chars() {
        let code = ch as u32;
        let char_width = if code >= 0x2E80 { size } else { size * 0.55 };
        if width + char_width > max_width - size {
            break;
        }
        out.push(ch);
        width += char_width;
    }
    out.push('…');
    out
}

fn text_at(
    painter: &egui::Painter,
    pos: egui::Pos2,
    anchor: Align2,
    value: &str,
    size: f32,
    color: Color32,
) {
    painter.text(
        pos,
        anchor,
        value,
        FontId::new(size, FontFamily::Proportional),
        color,
    );
}

/// 画一个圆角面板。
fn draw_panel(painter: &egui::Painter, rect: Rect, fill: Color32, stroke: Option<Color32>) {
    painter.rect_filled(rect, CornerRadius::same(10), fill);
    if let Some(stroke_color) = stroke {
        painter.rect_stroke(
            rect.shrink(0.5),
            CornerRadius::same(10),
            Stroke::new(1.0, stroke_color),
            StrokeKind::Inside,
        );
    }
}

/// 画进度条。
fn draw_bar(painter: &egui::Painter, rect: Rect, ratio: f32, color: Color32) {
    let ratio = ratio.clamp(0.0, 1.0);
    painter.rect_filled(
        rect,
        CornerRadius::same(3),
        Color32::from_rgba_unmultiplied(255, 255, 255, 22),
    );
    let fill = Rect::from_min_size(
        rect.min,
        Vec2::new((rect.width() * ratio).max(2.0), rect.height()),
    );
    painter.rect_filled(fill, CornerRadius::same(3), color);
}

/// 顶部标题行：标题 + 状态 chip + 右侧开关 chip，返回下一行 y。
fn draw_header(
    painter: &egui::Painter,
    rect: Rect,
    view: &OverlayView<'_>,
    title: &str,
    subtitle: &str,
) -> f32 {
    let left = rect.left() + 20.0;
    let top = rect.top() + 14.0;
    text_at(
        painter,
        egui::pos2(left, top),
        Align2::LEFT_TOP,
        title,
        19.0,
        text_primary(),
    );
    let title_width = text_width(title, 19.0);
    text_at(
        painter,
        egui::pos2(left + title_width + 10.0, top + 4.0),
        Align2::LEFT_TOP,
        subtitle,
        12.5,
        text_secondary(),
    );

    // 右侧：交互/常驻/TAB 状态 chip。
    let flags = view.controller.flags();
    let mut chips: Vec<(&str, Color32)> = Vec::new();
    chips.push((
        if flags.interactive {
            "可交互"
        } else {
            "点透"
        },
        if flags.interactive {
            Color32::from_rgba_unmultiplied(64, 200, 120, 55)
        } else {
            Color32::from_rgba_unmultiplied(120, 132, 158, 55)
        },
    ));
    if flags.pinned {
        chips.push(("常驻", Color32::from_rgba_unmultiplied(240, 180, 60, 55)));
    }
    if !flags.tab_enabled {
        chips.push(("TAB 关", Color32::from_rgba_unmultiplied(238, 100, 110, 50)));
    }
    if view.state == OverlayState::TabPeek {
        chips.push((
            "TAB 按住",
            Color32::from_rgba_unmultiplied(41, 151, 255, 70),
        ));
    }
    let mut right = rect.right() - 20.0;
    for (label, fill) in chips.iter().rev() {
        let width = text_width(label, 12.0) + 16.0;
        right -= width;
        let chip_rect = Rect::from_min_size(egui::pos2(right, top + 1.0), Vec2::new(width, 22.0));
        painter.rect_filled(chip_rect, CornerRadius::same(6), *fill);
        painter.text(
            chip_rect.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::new(12.0, FontFamily::Proportional),
            text_primary(),
        );
        right -= 6.0;
    }
    top + 34.0
}

/// 页脚：Mock 标记 + DPI/句柄诊断（真机数据接入后移除）。
fn draw_footer(painter: &egui::Painter, rect: Rect, view: &OverlayView<'_>) {
    let y = rect.bottom() - 18.0;
    let text = format!(
        "{} · dpi={:.0}% · hwnd=0x{:X} · {} · frames={}",
        if view.mock {
            "模拟数据（无真实对局）"
        } else {
            "实时数据"
        },
        view.info.scale * 100.0,
        view.info.hwnd,
        view.state.label_zh(),
        view.frames
    );
    text_at(
        painter,
        egui::pos2(rect.left() + 20.0, y),
        Align2::LEFT_BOTTOM,
        &text,
        11.0,
        text_dim(),
    );
    if let Some(font) = view.font {
        let font_name = font.rsplit('\\').next().unwrap_or(font);
        text_at(
            painter,
            egui::pos2(rect.right() - 20.0, y),
            Align2::RIGHT_BOTTOM,
            &format!("font={font_name}"),
            11.0,
            text_dim(),
        );
    }
}

/// 主绘制入口。
pub fn draw(ui: &mut egui::Ui, view: &OverlayView<'_>) {
    let rect = ui.max_rect();
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(12), background());
    painter.rect_stroke(
        rect.shrink(0.5),
        CornerRadius::same(12),
        Stroke::new(1.0, border()),
        StrokeKind::Inside,
    );
    match view.state {
        OverlayState::Hidden => {
            text_at(
                painter,
                rect.center(),
                Align2::CENTER_CENTER,
                "overlay 隐藏中（应不可见）",
                16.0,
                text_secondary(),
            );
        }
        OverlayState::ChampSelect => draw_champ_select(painter, rect, view),
        OverlayState::InGameThree | OverlayState::InGameFour => draw_in_game(painter, rect, view),
        OverlayState::TabPeek => draw_tab_peek(painter, rect, view),
    }
    draw_footer(painter, rect, view);
}

/// 英雄名查表（Mock/占位；真实名称后续由数据包提供）。
pub fn champion_name(champion_id: i32) -> String {
    const NAMES: &[(i32, &str)] = &[
        (1, "亚索"),
        (2, "盲僧"),
        (3, "阿狸"),
        (4, "金克丝"),
        (5, "盖伦"),
        (11, "劫"),
        (12, "锤石"),
        (13, "卢锡安"),
        (14, "奥恩"),
        (15, "悠米"),
        (16, "卡莎"),
        (17, "佛耶戈"),
        (18, "艾克"),
        (19, "猫咪"),
    ];
    NAMES
        .iter()
        .find(|(id, _)| *id == champion_id)
        .map(|(_, name)| (*name).to_string())
        .unwrap_or_else(|| format!("#{champion_id}"))
}

/// 选人 BP 面板（数据来自 rp-core `ChampSelectSnapshot`）。
fn draw_champ_select(painter: &egui::Painter, rect: Rect, view: &OverlayView<'_>) {
    let left = rect.left() + 20.0;
    let snapshot = view.input.champ_select.as_ref();
    let subtitle = match snapshot {
        Some(snapshot) => format!(
            "{} · 剩余 {:.0}s{}",
            snapshot.timer_phase,
            snapshot.adjusted_time_left_ms as f64 / 1000.0,
            if snapshot.is_pick_in_progress {
                " · 选人中"
            } else {
                ""
            }
        ),
        None => "等待 rp-client 选人快照…".to_string(),
    };
    let mut y = draw_header(painter, rect, view, "选人 · BP", &subtitle);
    y += 6.0;

    let column_width = 230.0;
    let row_height = 26.0;
    let teams: [(
        &str,
        Color32,
        &[rp_core::champ_select::ChampSelectPlayer],
        &[i64],
    ); 2] = match snapshot {
        Some(snapshot) => [
            ("我方", accent(), &snapshot.my_team, &snapshot.bans.my_team),
            (
                "对方",
                danger(),
                &snapshot.their_team,
                &snapshot.bans.their_team,
            ),
        ],
        None => [("我方", accent(), &[], &[]), ("对方", danger(), &[], &[])],
    };

    for (team_index, (title, color, players, bans)) in teams.iter().enumerate() {
        let x = left + team_index as f32 * (column_width + 16.0);
        text_at(
            painter,
            egui::pos2(x, y),
            Align2::LEFT_TOP,
            title,
            13.0,
            *color,
        );
        let mut row_y = y + 22.0;
        for slot_index in 0..5 {
            let row = Rect::from_min_size(
                egui::pos2(x, row_y),
                Vec2::new(column_width, row_height - 3.0),
            );
            draw_panel(
                painter,
                row,
                if slot_index % 2 == 0 {
                    panel_fill()
                } else {
                    Color32::from_rgba_unmultiplied(22, 25, 33, 230)
                },
                None,
            );
            let player = players.get(slot_index);
            let champion_id = player
                .map(|player| {
                    if player.champion_id != 0 {
                        player.champion_id
                    } else {
                        player.champion_pick_intent
                    }
                })
                .unwrap_or(0);
            let is_local = snapshot
                .map(|snapshot| {
                    player
                        .map(|player| player.cell_id == snapshot.local_player_cell_id)
                        .unwrap_or(false)
                })
                .unwrap_or(false);
            if champion_id != 0 {
                text_at(
                    painter,
                    egui::pos2(row.left() + 10.0, row.center().y),
                    Align2::LEFT_CENTER,
                    &format!("{}. {}", slot_index + 1, champion_name(champion_id)),
                    13.5,
                    if is_local { accent() } else { text_primary() },
                );
                if is_local {
                    text_at(
                        painter,
                        egui::pos2(row.right() - 10.0, row.center().y),
                        Align2::RIGHT_CENTER,
                        "你",
                        11.0,
                        accent(),
                    );
                }
            } else {
                text_at(
                    painter,
                    egui::pos2(row.left() + 10.0, row.center().y),
                    Align2::LEFT_CENTER,
                    &format!("{}. —", slot_index + 1),
                    13.5,
                    text_dim(),
                );
            }
            row_y += row_height;
        }
        let ban_text = format!(
            "BAN：{}",
            if bans.is_empty() {
                "—".to_string()
            } else {
                bans.iter()
                    .map(|id| champion_name(*id as i32))
                    .collect::<Vec<_>>()
                    .join(" / ")
            }
        );
        text_at(
            painter,
            egui::pos2(x, row_y + 2.0),
            Align2::LEFT_TOP,
            &truncate_to_width(&ban_text, 11.5, column_width),
            11.5,
            text_dim(),
        );
    }

    // 推荐列（右侧）。
    let rec_x = left + 2.0 * (column_width + 16.0) + 8.0;
    let rec_width = rect.right() - 20.0 - rec_x;
    text_at(
        painter,
        egui::pos2(rec_x, y),
        Align2::LEFT_TOP,
        "选人推荐",
        13.0,
        accent(),
    );
    let mut rec_y = y + 22.0;
    for (index, recommendation) in view.input.top_recommendations(4).iter().enumerate() {
        let row = Rect::from_min_size(egui::pos2(rec_x, rec_y), Vec2::new(rec_width, 34.0));
        draw_panel(painter, row, panel_fill(), None);
        let badge = Rect::from_min_size(
            egui::pos2(row.left() + 8.0, row.center().y - 9.0),
            Vec2::new(18.0, 18.0),
        );
        painter.rect_filled(
            badge,
            CornerRadius::same(9),
            if index == 0 {
                accent()
            } else {
                Color32::from_rgba_unmultiplied(120, 132, 158, 70)
            },
        );
        text_at(
            painter,
            badge.center(),
            Align2::CENTER_CENTER,
            &format!("{}", index + 1),
            11.0,
            text_primary(),
        );
        text_at(
            painter,
            egui::pos2(row.left() + 34.0, row.center().y),
            Align2::LEFT_CENTER,
            &truncate_to_width(&recommendation.name, 13.5, rec_width - 100.0),
            13.5,
            text_primary(),
        );
        text_at(
            painter,
            egui::pos2(row.right() - 10.0, row.center().y),
            Align2::RIGHT_CENTER,
            &format!("{:.1}", recommendation.score),
            13.0,
            accent(),
        );
        rec_y += 40.0;
    }
    let _ = rec_y;
}

/// 局内三卡/四卡面板。
fn draw_in_game(painter: &egui::Painter, rect: Rect, view: &OverlayView<'_>) {
    let cards = if view.state == OverlayState::InGameFour {
        4
    } else {
        3
    };
    let left = rect.left() + 20.0;
    let mut y = draw_header(
        painter,
        rect,
        view,
        if cards == 4 {
            "局内 · 四选一"
        } else {
            "局内 · 三选一"
        },
        &format!(
            "识别 {} 张 · {} · 置信度 {}%",
            view.input.card_count().max(cards),
            view.input.context(),
            (view
                .input
                .recognition
                .as_ref()
                .map(
                    |result| result.cards.iter().map(|card| card.confidence).sum::<f32>()
                        / result.cards.len().max(1) as f32
                )
                .unwrap_or(0.0)
                * 100.0)
                .round() as i32
        ),
    );
    y += 2.0;

    let sidebar_width = 250.0;
    let cards_width = rect.right() - 20.0 - sidebar_width - 16.0 - left;
    let gap = 10.0;
    let card_width = (cards_width - gap * (cards as f32 - 1.0)) / cards as f32;
    let card_height = rect.bottom() - 34.0 - y;

    for slot in 0..cards {
        let card_rect = Rect::from_min_size(
            egui::pos2(left + slot as f32 * (card_width + gap), y),
            Vec2::new(card_width, card_height),
        );
        draw_card(painter, card_rect, view, slot as u8);
    }

    // 推荐侧栏。
    let rec_x = left + cards_width + 16.0;
    let rec_rect = Rect::from_min_size(egui::pos2(rec_x, y), Vec2::new(sidebar_width, card_height));
    draw_panel(painter, rec_rect, panel_fill(), Some(border()));
    text_at(
        painter,
        egui::pos2(rec_rect.left() + 12.0, rec_rect.top() + 10.0),
        Align2::LEFT_TOP,
        "推荐指数 TOP",
        12.5,
        accent(),
    );
    let mut row_y = rec_rect.top() + 34.0;
    for (index, recommendation) in view.input.top_recommendations(4).iter().enumerate() {
        if row_y + 40.0 > rec_rect.bottom() - 6.0 {
            break;
        }
        text_at(
            painter,
            egui::pos2(rec_rect.left() + 12.0, row_y),
            Align2::LEFT_TOP,
            &format!(
                "{}. {}",
                index + 1,
                truncate_to_width(&recommendation.name, 12.5, 110.0)
            ),
            12.5,
            text_primary(),
        );
        text_at(
            painter,
            egui::pos2(rec_rect.right() - 12.0, row_y),
            Align2::RIGHT_TOP,
            &format!("{:.0}", recommendation.score),
            12.5,
            accent(),
        );
        let bar_rect = Rect::from_min_size(
            egui::pos2(rec_rect.left() + 12.0, row_y + 19.0),
            Vec2::new(rec_rect.width() - 24.0, 4.0),
        );
        draw_bar(
            painter,
            bar_rect,
            (recommendation.score / 100.0) as f32,
            accent(),
        );
        row_y += 40.0;
    }
    let _ = y;
    y = row_y;
    let _ = y;
}

/// 单张强化卡。
fn draw_card(painter: &egui::Painter, rect: Rect, view: &OverlayView<'_>, slot: u8) {
    let card = view.input.card(slot);
    let recommendation = view
        .input
        .recommendation_for(card.and_then(|card| card.augment_id.as_deref()));
    let is_best = recommendation.map(|item| item.rank == 1).unwrap_or(false);
    draw_panel(
        painter,
        rect,
        if is_best {
            panel_fill_hot()
        } else {
            panel_fill()
        },
        Some(if is_best { accent() } else { border() }),
    );

    // 顶部：卡序号 + 最推荐角标。
    text_at(
        painter,
        egui::pos2(rect.left() + 12.0, rect.top() + 10.0),
        Align2::LEFT_TOP,
        &format!("卡 {}", slot + 1),
        11.5,
        text_dim(),
    );
    if is_best {
        let badge_width = text_width("最推荐", 11.0) + 14.0;
        let badge = Rect::from_min_size(
            egui::pos2(rect.right() - 12.0 - badge_width, rect.top() + 9.0),
            Vec2::new(badge_width, 19.0),
        );
        painter.rect_filled(badge, CornerRadius::same(6), accent());
        text_at(
            painter,
            badge.center(),
            Align2::CENTER_CENTER,
            "最推荐",
            11.0,
            text_primary(),
        );
    }

    // 强化名。
    let name = card
        .and_then(|card| card.name.clone())
        .unwrap_or_else(|| "识别中…".to_string());
    text_at(
        painter,
        egui::pos2(rect.left() + 12.0, rect.top() + 38.0),
        Align2::LEFT_TOP,
        &truncate_to_width(&name, 20.0, rect.width() - 24.0),
        20.0,
        if card.is_some() {
            text_primary()
        } else {
            text_dim()
        },
    );

    // 推荐分。
    match recommendation {
        Some(recommendation) => {
            text_at(
                painter,
                egui::pos2(rect.left() + 12.0, rect.top() + 70.0),
                Align2::LEFT_TOP,
                &format!("{:.1}", recommendation.score),
                34.0,
                accent(),
            );
            text_at(
                painter,
                egui::pos2(
                    rect.left()
                        + 12.0
                        + text_width(&format!("{:.1}", recommendation.score), 34.0)
                        + 6.0,
                    rect.top() + 88.0,
                ),
                Align2::LEFT_TOP,
                "分",
                13.0,
                text_secondary(),
            );
            let bar_rect = Rect::from_min_size(
                egui::pos2(rect.left() + 12.0, rect.top() + 116.0),
                Vec2::new(rect.width() - 24.0, 5.0),
            );
            draw_bar(
                painter,
                bar_rect,
                (recommendation.score / 100.0) as f32,
                accent(),
            );

            let mut reason_y = rect.top() + 130.0;
            for reason in recommendation.reasons.iter().take(3) {
                if reason_y + 16.0 > rect.bottom() - 24.0 {
                    break;
                }
                text_at(
                    painter,
                    egui::pos2(rect.left() + 12.0, reason_y),
                    Align2::LEFT_TOP,
                    &truncate_to_width(reason, 12.0, rect.width() - 24.0),
                    12.0,
                    text_secondary(),
                );
                reason_y += 17.0;
            }
        }
        None => {
            text_at(
                painter,
                egui::pos2(rect.left() + 12.0, rect.top() + 76.0),
                Align2::LEFT_TOP,
                "无推荐",
                16.0,
                text_dim(),
            );
        }
    }

    // 底部置信度。
    if let Some(card) = card {
        text_at(
            painter,
            egui::pos2(rect.left() + 12.0, rect.bottom() - 18.0),
            Align2::LEFT_BOTTOM,
            &format!("置信度 {:.0}%", card.confidence * 100.0),
            11.0,
            text_dim(),
        );
    }
}

/// TAB 按住预览条（紧凑布局）。
fn draw_tab_peek(painter: &egui::Painter, rect: Rect, view: &OverlayView<'_>) {
    let left = rect.left() + 20.0;
    let mut y = draw_header(
        painter,
        rect,
        view,
        "TAB 预览",
        "松开 TAB 隐藏（常驻开启时恢复常驻显示）",
    );
    y += 4.0;
    let cards = view.controller.effective_cards().unwrap_or(3);
    let gap = 10.0;
    let card_width = (rect.width() - 40.0 - gap * (cards as f32 - 1.0)) / cards as f32;
    let card_height = rect.bottom() - 28.0 - y;
    for slot in 0..cards {
        let card_rect = Rect::from_min_size(
            egui::pos2(left + slot as f32 * (card_width + gap), y),
            Vec2::new(card_width, card_height),
        );
        draw_panel(painter, card_rect, panel_fill(), Some(border()));
        let card = view.input.card(slot as u8);
        let recommendation = view
            .input
            .recommendation_for(card.and_then(|card| card.augment_id.as_deref()));
        let name = card
            .and_then(|card| card.name.clone())
            .unwrap_or_else(|| "—".to_string());
        text_at(
            painter,
            egui::pos2(card_rect.left() + 12.0, card_rect.center().y - 12.0),
            Align2::LEFT_TOP,
            &truncate_to_width(&name, 16.0, card_width - 70.0),
            16.0,
            text_primary(),
        );
        if let Some(recommendation) = recommendation {
            text_at(
                painter,
                egui::pos2(card_rect.right() - 12.0, card_rect.center().y),
                Align2::RIGHT_CENTER,
                &format!("{:.1}", recommendation.score),
                22.0,
                accent(),
            );
        }
    }
    let _ = y;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferred_sizes_are_positive() {
        for state in OverlayState::ALL {
            let (width, height) = preferred_logical_size(state);
            assert!(width >= 320.0);
            assert!(height >= 120.0);
        }
    }

    #[test]
    fn text_width_handles_cjk() {
        assert!(text_width("双重大招", 14.0) > text_width("abcd", 14.0));
        let truncated = truncate_to_width("这是一个很长的强化名称需要被截断", 14.0, 60.0);
        assert!(truncated.ends_with('…'));
    }
}
