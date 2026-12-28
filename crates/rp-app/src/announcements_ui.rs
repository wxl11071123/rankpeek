//! 公告中心面板 + 启动公告弹窗（按 RP 1.6.1 还原创稿）。
//!
//! 默认从公告接口异步拉取，显式指定夹具时可离线测试。
//! 旧版交互：铃铛打开面板并全部标记已读；display=modal 的公告启动时弹一次，可忽略。
//!
//! 视觉对照 old-1.6.1/17-announcement-center.png / 05b-announcement-modal.png 与
//! AnnouncementCenter.vue / AppAnnouncements.vue(9d960b9)：
//! - 面板：半透明遮罩（点遮罩关闭）、760 宽、84vh 上限、radius 14、header 17px/按钮 28 高、
//!   卡片 bg-primary + 1px border-subtle、未读 accent 边框、标题 14/700 + “普通 · MM/DD HH:mm”、
//!   正文 14px/1.65，标题 15/750 带下边框，条目圆点悬挂缩进；
//! - 弹窗：560 宽、深色 surface-elevated、accent 边框、标题 18px + 红色公告图标、
//!   正文 13.5/1.75、右下 “查看”（accent 16% 底）+ “知道了”（描边）。

#![allow(deprecated)] // Area 使用稳定 Id::new（egui 0.37 标记 deprecated，但语义稳定）

use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Ui,
    UiBuilder, Vec2,
};
use rp_business::http::UreqTransport;
use rp_business::legacy_frontend::{
    parse_announcement_body, Announcement, AnnouncementCenter, AnnouncementDisplay,
    AnnouncementLevel, AnnouncementSnapshot, AnnouncementSource, AnnouncementView,
};

use crate::assets::UiAssets;
use crate::theme::{self, Palette};

const PANEL_WIDTH: f32 = 760.0;
const PANEL_MAX_HEIGHT: f32 = 671.0;
const MODAL_WIDTH: f32 = 560.0;
const MODAL_MAX_HEIGHT: f32 = 514.0;
const PANEL_MARGIN_TOP: f32 = 56.0;
/// 面板滚动区留白高度（header 49 + 1px 分隔线 + 上下 margin）。
const PANEL_HEADER_HEIGHT: f32 = 50.0;

const BODY_FONT_SIZE: f32 = 14.0;

/// 公告 UI 状态（App 持有）。
pub struct AnnouncementsUi {
    center: Arc<AnnouncementCenter<UreqTransport>>,
    snapshot: Option<AnnouncementSnapshot>,
    /// 面板是否打开。
    pub open: bool,
    /// 启动弹窗（display=modal 的未忽略公告）。
    startup_modal: Option<AnnouncementView>,
    startup_checked: bool,
    refreshing: Option<std::thread::JoinHandle<()>>,
    /// 验收/截图用：RANKPEEK_ANNOUNCEMENT_OPEN=1 自动打开面板。
    auto_open: bool,
    /// 验收/截图用：RANKPEEK_ANNOUNCEMENT_FORCE_MODAL=1 用第一条本地公告模拟启动弹窗
    /// （离线夹具没有 display=modal 的公告；正常产品路径不触发）。
    force_modal: bool,
    /// 上一帧面板实际矩形（遮罩点击判定用）。
    panel_rect: Option<egui::Rect>,
    /// 验收/截图用：RANKPEEK_ANNOUNCEMENT_TEST_CASE=empty|all-read|many|long|two
    /// 用合成快照覆盖 UI 数据（隔离夹具，正常产品路径不触发；不联网/不写盘）。
    test_case: Option<String>,
}

impl AnnouncementsUi {
    pub fn new(center: Arc<AnnouncementCenter<UreqTransport>>) -> Self {
        Self {
            center,
            snapshot: None,
            open: false,
            startup_modal: None,
            startup_checked: false,
            refreshing: None,
            auto_open: env_flag("RANKPEEK_ANNOUNCEMENT_OPEN"),
            force_modal: env_flag("RANKPEEK_ANNOUNCEMENT_FORCE_MODAL"),
            panel_rect: None,
            test_case: std::env::var("RANKPEEK_ANNOUNCEMENT_TEST_CASE")
                .ok()
                .map(|value| value.trim().to_ascii_lowercase())
                .filter(|value| !value.is_empty()),
        }
    }

    /// 每帧同步 business 快照；首次拿到数据时决定是否弹启动公告。
    pub fn sync(&mut self) {
        let mut current = self.center.current();
        if let Some(case) = self.test_case.as_deref() {
            current = if self.startup_checked {
                self.snapshot.clone()
            } else {
                test_snapshot(case)
            };
        }
        if let Some(snapshot) = current.as_ref() {
            if !self.startup_checked {
                self.startup_checked = true;
                self.startup_modal = snapshot.modal.clone();
                if self.startup_modal.is_none() && self.force_modal {
                    self.startup_modal = snapshot.active.first().cloned();
                }
            }
        }
        let read_on_arrival = self.open
            && self.test_case.is_none()
            && current.as_ref().is_some_and(|s| s.unread_count > 0)
            && self.snapshot.as_ref().map(|s| s.fetched_at_ms)
                != current.as_ref().map(|s| s.fetched_at_ms);
        self.snapshot = current;
        if read_on_arrival {
            self.open_panel();
        }
        if self.auto_open && !self.open {
            self.auto_open = false;
            self.open_panel();
        }
    }

    /// 未读数（角标）。
    pub fn unread(&self) -> usize {
        self.snapshot
            .as_ref()
            .map(|snapshot| snapshot.unread_count)
            .unwrap_or_else(|| self.center.unread_count())
    }

    /// 打开公告中心（旧版打开即全部已读）。
    pub fn open_panel(&mut self) {
        self.open = true;
        self.startup_modal = None;
        if self.test_case.is_some() {
            if let Some(mut snapshot) = self.snapshot.clone() {
                for view in &mut snapshot.active {
                    view.read = true;
                }
                snapshot.unread_count = 0;
                self.snapshot = Some(snapshot);
            }
            return;
        }
        let _ = self.center.mark_all_read();
        self.snapshot = self.center.current();
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        if self.snapshot.is_none()
            || self.test_case.is_some()
            || self
                .refreshing
                .as_ref()
                .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let center = self.center.clone();
        let ctx = ctx.clone();
        self.refreshing = Some(std::thread::spawn(move || {
            center.refresh();
            ctx.request_repaint();
        }));
    }

    /// 忽略一条公告（启动弹窗的“知道了”）。
    pub fn dismiss(&mut self, id: &str) {
        if self.test_case.is_some() {
            if let Some(mut snapshot) = self.snapshot.clone() {
                for view in &mut snapshot.active {
                    if view.announcement.id == id {
                        view.dismissed = true;
                    }
                }
                snapshot.unread_count = snapshot
                    .active
                    .iter()
                    .filter(|view| view.is_unread())
                    .count();
                snapshot.modal = None;
                self.snapshot = Some(snapshot);
            }
            self.startup_modal = None;
            return;
        }
        let _ = self.center.dismiss(id);
        self.snapshot = self.center.current();
        if self
            .startup_modal
            .as_ref()
            .map(|modal| modal.announcement.id == id)
            .unwrap_or(false)
        {
            self.startup_modal = None;
        }
    }

    /// 渲染面板/弹窗（前景层，覆盖整个客户区）。
    pub fn show(&mut self, ctx: &egui::Context, p: &Palette, assets: &UiAssets) {
        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.open = false;
            self.startup_modal = None;
        }
        if let Some(modal) = self.startup_modal.clone() {
            self.show_modal(ctx, p, assets, &modal);
        }
        if self.open {
            self.show_panel(ctx, p, assets);
        }
    }

    fn show_panel(&mut self, ctx: &egui::Context, p: &Palette, assets: &UiAssets) {
        let screen = ctx.content_rect();
        let width = PANEL_WIDTH.min(screen.width() - 40.0);
        let max_height = PANEL_MAX_HEIGHT.min(screen.height() - 40.0);
        let views = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.panel_announcements())
            .unwrap_or_default();
        // 旧版 .ac-card 是 max-height + 内容自适应：空态/少量公告时面板变矮并垂直居中。
        let content_height = estimate_panel_height(&views, width);
        let panel_height = content_height.min(max_height).max(120.0);
        let origin = egui::pos2(
            screen.center().x - width / 2.0,
            (screen.center().y - panel_height / 2.0).max(screen.top() + PANEL_MARGIN_TOP - 8.0),
        );
        let mut close = false;
        let mut refresh = false;
        let mut dismiss: Option<String> = None;
        let mut panel_rect = self.panel_rect.unwrap_or(egui::Rect::NOTHING);

        egui::Area::new(egui::Id::new("rp-announcement-panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                // 旧版 .ac-overlay：rgba(0,0,0,.5) 遮罩，点遮罩关闭。
                let backdrop = ui.allocate_rect(screen, Sense::click());
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha(128),
                );
                let pointer = ui.input(|input| input.pointer.interact_pos());
                let panel_origin = origin;
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(egui::Rect::from_min_size(
                            panel_origin,
                            Vec2::new(width, panel_height),
                        ))
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        let frame = Frame::new()
                            .fill(p.card)
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(Margin::ZERO)
                            .show(ui, |ui| {
                                ui.set_width(width);
                                ui.spacing_mut().item_spacing = Vec2::ZERO;
                                // header：17px 标题 + 28 高按钮（刷新/关闭），底部细线。
                                Frame::new().inner_margin(Margin::symmetric(20, 16)).show(
                                    ui,
                                    |ui| {
                                        ui.set_width(width - 40.0);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("公告中心")
                                                    .font(theme::bold(17.0))
                                                    .color(p.text),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if panel_action_button(ui, p, "关闭").clicked()
                                                    {
                                                        close = true;
                                                    }
                                                    ui.add_space(6.0);
                                                    if panel_action_button(ui, p, "刷新").clicked()
                                                    {
                                                        refresh = true;
                                                    }
                                                },
                                            );
                                        });
                                    },
                                );
                                let separator_y = ui.cursor().top();
                                ui.painter().hline(
                                    ui.max_rect().x_range(),
                                    separator_y,
                                    Stroke::new(1.0, p.border_subtle),
                                );
                                let list_height = (panel_height - PANEL_HEADER_HEIGHT).max(80.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(width, list_height),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_min_size(Vec2::new(width, list_height));
                                        egui::ScrollArea::vertical()
                                            .max_height(list_height)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                Frame::new()
                                                    .inner_margin(Margin::symmetric(16, 12))
                                                    .show(ui, |ui| {
                                                        ui.set_width(width - 32.0);
                                                        if self.snapshot.as_ref().is_some_and(|s| !s.errors.is_empty()) {
                                                            ui.weak("部分公告刷新失败，内容可能来自缓存");
                                                        }
                                                        ui.spacing_mut().item_spacing.y = 8.0;
                                                        if views.is_empty() {
                                                            ui.add_space(48.0);
                                                            ui.vertical_centered(|ui| {
                                                                ui.label(
                                                                    RichText::new(match self.snapshot.as_ref() {None => "正在加载公告…", Some(s) if !s.errors.is_empty() => "公告加载失败，请刷新重试", _ => "暂无公告"})
                                                                        .font(theme::font(14.0))
                                                                        .color(p.text_tertiary),
                                                                );
                                                            });
                                                            return;
                                                        }
                                                        for view in views.iter() {
                                                            if announcement_card(
                                                                ui, p, assets, view,
                                                            ) {
                                                                dismiss = Some(
                                                                    view.announcement.id.clone(),
                                                                );
                                                            }
                                                        }
                                                    });
                                            });
                                    },
                                );
                            });
                        panel_rect = frame.response.rect;
                    },
                );
                if backdrop.clicked() {
                    if let Some(position) = pointer {
                        if !panel_rect.contains(position) {
                            close = true;
                        }
                    }
                }
            });

        self.panel_rect = Some(panel_rect);
        if close {
            self.open = false;
            self.panel_rect = None;
        }
        if refresh {
            self.refresh(ctx);
        }
        if let Some(id) = dismiss {
            self.dismiss(&id);
        }
    }

    fn show_modal(
        &mut self,
        ctx: &egui::Context,
        p: &Palette,
        _assets: &UiAssets,
        modal: &AnnouncementView,
    ) {
        let screen = ctx.content_rect();
        let width = MODAL_WIDTH.min(screen.width() - 40.0);
        let max_height = MODAL_MAX_HEIGHT.min(screen.height() - 80.0);
        let origin = egui::pos2(
            screen.center().x - width / 2.0,
            (screen.center().y - max_height / 2.0).max(screen.top() + 60.0),
        );
        let mut open_panel = false;
        let mut dismiss = false;
        let mut modal_rect = egui::Rect::NOTHING;
        egui::Area::new(egui::Id::new("rp-announcement-modal"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                let backdrop = ui.allocate_rect(screen, Sense::click());
                // 旧版 .announcement-modal-overlay：rgba(6,9,16,.62)（backdrop-filter blur 2 不能直接做）。
                ui.painter().rect_filled(
                    screen,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(6, 9, 16, 158),
                );
                let pointer = ui.input(|input| input.pointer.interact_pos());
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(egui::Rect::from_min_size(
                            origin,
                            Vec2::new(width, max_height),
                        ))
                        .layout(Layout::top_down(Align::Min)),
                    |ui| {
                        let frame = Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(16, 21, 32, 250))
                            .stroke(Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(41, 151, 255, 87),
                            ))
                            .corner_radius(CornerRadius::same(12))
                            .inner_margin(Margin::symmetric(24, 22))
                            .show(ui, |ui| {
                                ui.set_width(width - 48.0);
                                ui.spacing_mut().item_spacing = Vec2::ZERO;
                                // 标题：红色公告图标 + 18px 标题。
                                ui.horizontal(|ui| {
                                    let (icon_rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                                    announcement_bell_icon(ui.painter(), icon_rect.center(), 15.0);
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(&modal.announcement.title)
                                            .font(theme::bold(18.0))
                                            .color(p.text),
                                    );
                                });
                                ui.add_space(12.0);
                                let body_height = (max_height - 150.0).max(180.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(ui.available_width(), body_height),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_min_height(body_height);
                                        egui::ScrollArea::vertical()
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                modal_body(ui, p, &modal.announcement.body);
                                            });
                                    },
                                );
                                ui.add_space(20.0);
                                ui.spacing_mut().button_padding = Vec2::new(18.0, 8.0);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    // 旧版顺序（左→右）：查看（accent 16% 底）、知道了（描边）。
                                    if modal_button(ui, p, "知道了", false).clicked() {
                                        dismiss = true;
                                    }
                                    ui.add_space(10.0);
                                    if modal_button(ui, p, "查看", true).clicked() {
                                        open_panel = true;
                                    }
                                });
                            });
                        modal_rect = frame.response.rect;
                    },
                );
                if backdrop.clicked() {
                    if let Some(position) = pointer {
                        if !modal_rect.contains(position) {
                            dismiss = true;
                        }
                    }
                }
            });
        if open_panel {
            self.open_panel();
        } else if dismiss {
            self.dismiss(&modal.announcement.id);
        }
    }
}

/// 估算面板内容高度（旧版 max-height 自适应）：按正文 block 行数与宽度换行估算。
fn estimate_panel_height(views: &[AnnouncementView], panel_width: f32) -> f32 {
    let card_inner_width = (panel_width - 32.0 - 24.0).max(120.0);
    let mut height = PANEL_HEADER_HEIGHT + 12.0 + 16.0;
    if views.is_empty() {
        return height + 68.0;
    }
    for (index, view) in views.iter().enumerate() {
        let mut card = 24.0 + 42.0 + 6.0; // card padding + head(title/meta) + gap
        for block in parse_announcement_body(Some(&view.announcement.body)) {
            let (size, line_height) = match block.kind.as_str() {
                "title" => (15.0, 24.0),
                "heading" => (13.5, 22.0),
                _ => (14.0, 23.0),
            };
            let width: f32 = block
                .text
                .chars()
                .map(|ch| if ch.is_ascii() { size * 0.56 } else { size })
                .sum();
            let lines = (width / card_inner_width).ceil().max(1.0);
            card += lines * line_height + 7.0;
        }
        height += card;
        if index + 1 < views.len() {
            height += 8.0;
        }
    }
    height
}

/// 验收/截图用的合成公告（不联网、不写盘，仅 UI 呈现测试）。
fn test_announcement(
    id: &str,
    title: &str,
    body: &str,
    read: bool,
    starts_at: &str,
    is_update: bool,
) -> AnnouncementView {
    AnnouncementView {
        announcement: Announcement {
            id: id.to_owned(),
            title: title.to_owned(),
            body: body.to_owned(),
            level: AnnouncementLevel::Info,
            link_url: None,
            starts_at: Some(starts_at.to_owned()),
            ends_at: None,
            display: AnnouncementDisplay::Panel,
            is_update,
            created_at: Some(starts_at.to_owned()),
        },
        read,
        dismissed: false,
    }
}

fn test_snapshot(case: &str) -> Option<AnnouncementSnapshot> {
    let (active, unread) = match case {
        "empty" => (Vec::new(), 0),
        "all-read" => (
            vec![
                test_announcement(
                    "t-read-1",
                    "RankPeek 1.6.1 更新公告",
                    "本次更新\n· 首页 RP 指数\n· 抽个签",
                    true,
                    "2026-11-28T19:47:37+08:00",
                    true,
                ),
                test_announcement(
                    "t-read-2",
                    "RankPeek 1.6.0 海斗测试公告",
                    "本次更新\n· 新版海克斯推荐",
                    true,
                    "2026-11-21T10:00:00+08:00",
                    true,
                ),
            ],
            0,
        ),
        "many" => {
            let mut items = Vec::new();
            for index in 0..12 {
                items.push(test_announcement(
                    &format!("t-many-{index}"),
                    &format!("第 {} 条测试公告 · 公告中心滚动检查", index + 1),
                    "本次更新\n· 测试条目一\n· 测试条目二\n· 测试条目三",
                    false,
                    "2026-11-30T12:00:00+08:00",
                    false,
                ));
            }
            (items, 12)
        }
        "long" => {
            let long_title = "超长标题检查：RankPeek 公告中心标题应在单行内截断显示并且不能撑破卡片宽度（这是一段故意超过可用宽度的标题）".repeat(2);
            let long_body = format!(
                "{}\n\n本次更新\n· 这是一段很长的正文，用来检查换行是否限制在卡片宽度内，不能溢出卡片边界或遮住右侧内容。\n· 长英文串：{}\n· 结尾条目。",
                "正文第一段：公告正文需要按卡片宽度自动换行，长段落与长英文串都必须被正确折行。",
                "A".repeat(160)
            );
            (
                vec![
                    test_announcement(
                        "t-long",
                        &long_title,
                        &long_body,
                        false,
                        "2026-12-01T09:30:00+08:00",
                        false,
                    ),
                    test_announcement(
                        "t-long-2",
                        "第二条普通公告",
                        "短正文。",
                        false,
                        "2026-11-30T08:00:00+08:00",
                        false,
                    ),
                ],
                2,
            )
        }
        "two" => (
            vec![
                test_announcement(
                    "t-two-1",
                    "RankPeek 1.6.1 更新公告",
                    "本次更新\n· 首页 RP 指数\n· 抽个签",
                    false,
                    "2026-11-28T19:47:37+08:00",
                    true,
                ),
                test_announcement(
                    "t-two-2",
                    "维护通知",
                    "服务器维护：\n· 11 月 30 日 02:00-04:00",
                    false,
                    "2026-11-30T00:00:00+08:00",
                    false,
                ),
            ],
            2,
        ),
        "two-modal" => {
            let mut snapshot = test_snapshot("two")?;
            snapshot.modal = snapshot.active.first().cloned();
            return Some(snapshot);
        }
        _ => return None,
    };
    Some(AnnouncementSnapshot {
        active,
        archive: Vec::new(),
        unread_count: unread,
        modal: None,
        source: AnnouncementSource::Fixture,
        errors: Vec::new(),
        fetched_at_ms: 0,
    })
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|value| matches!(value.trim(), "1" | "true" | "on" | "yes"))
        .unwrap_or(false)
}

fn panel_action_button(ui: &mut Ui, p: &Palette, text: &str) -> egui::Response {
    // 旧版 .ac-header-actions button：min-height 28、padding 0 10、radius-sm 5、
    // bg-primary(#000)、border-subtle、12px secondary；hover accent。
    let button = egui::Button::new(
        RichText::new(text)
            .font(theme::font(12.0))
            .color(p.text_secondary),
    )
    .fill(p.bg)
    .stroke(Stroke::new(1.0, p.border_subtle))
    .corner_radius(CornerRadius::same(5))
    .min_size(Vec2::new(0.0, 28.0));
    ui.add(button)
}

fn modal_button(ui: &mut Ui, p: &Palette, text: &str, primary: bool) -> egui::Response {
    // 旧版 .announcement-modal-primary：accent 16% 底 + accent .5 边框 + accent 文字；
    // .announcement-modal-close：透明底 + border-color 边框 + text-primary。
    let (fill, stroke, color) = if primary {
        (
            theme::blend(
                Color32::from_rgba_unmultiplied(16, 21, 32, 250),
                p.accent,
                41,
            ),
            Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 128),
            p.accent,
        )
    } else {
        (Color32::TRANSPARENT, p.border, p.text)
    };
    let button = egui::Button::new(RichText::new(text).font(theme::font(13.0)).color(color))
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(8))
        .min_size(Vec2::new(0.0, 32.0));
    ui.add(button)
}

/// 旧版公告卡：bg-primary、1px 边框；未读 accent 边框；重要/紧急有对应色调。
fn announcement_card(ui: &mut Ui, p: &Palette, assets: &UiAssets, view: &AnnouncementView) -> bool {
    let level = view.announcement.level;
    let unread = view.is_unread();
    let stroke = match level {
        AnnouncementLevel::Critical => {
            Color32::from_rgba_unmultiplied(p.error.r(), p.error.g(), p.error.b(), 115)
        }
        AnnouncementLevel::Warning => {
            Color32::from_rgba_unmultiplied(p.warning.r(), p.warning.g(), p.warning.b(), 115)
        }
        AnnouncementLevel::Info if unread => {
            Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 107)
        }
        AnnouncementLevel::Info => p.border_subtle,
    };
    let fill = match level {
        AnnouncementLevel::Critical => theme::blend(p.bg, p.error, 18),
        AnnouncementLevel::Warning => theme::blend(p.bg, p.warning, 18),
        _ => p.bg,
    };
    let meta = format!(
        "{} · {}",
        level.label(),
        format_announcement_date(view.announcement.starts_at.as_deref())
    );
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.horizontal(|ui| {
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::new(16.0, 20.0), Sense::hover());
                announcement_bell_icon(ui.painter(), icon_rect.center(), 13.0);
                ui.add_space(6.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    ui.add(
                        egui::Label::new(
                            RichText::new(&view.announcement.title)
                                .font(theme::bold(14.0))
                                .color(p.text),
                        )
                        .truncate(),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&meta)
                            .font(theme::font(12.0))
                            .color(p.text_tertiary),
                    );
                });
            });
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 7.0;
            for block in parse_announcement_body(Some(&view.announcement.body)) {
                match block.kind.as_str() {
                    "title" => {
                        ui.label(
                            RichText::new(block.text)
                                .font(theme::bold(15.0))
                                .color(p.text),
                        );
                        ui.add_space(7.0);
                        let y = ui.cursor().top();
                        ui.painter().hline(
                            ui.max_rect().x_range(),
                            y,
                            Stroke::new(1.0, p.border_subtle),
                        );
                        ui.add_space(7.0);
                    }
                    "heading" => {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(block.text)
                                .font(theme::bold(13.0))
                                .color(p.text),
                        );
                    }
                    "item" => announcement_item(ui, p, &block.text),
                    _ => {
                        ui.label(
                            RichText::new(block.text)
                                .font(theme::font(BODY_FONT_SIZE))
                                .color(p.text_secondary),
                        );
                    }
                }
            }
            if let Some(link) = view.announcement.link_url.as_ref() {
                ui.add_space(4.0);
                if link.starts_with("https://") && !link.chars().any(char::is_whitespace) {
                    ui.hyperlink_to(
                        RichText::new(link).font(theme::font(12.0)).color(p.accent),
                        link,
                    );
                }
            }
        });
    let _ = assets;
    false
}

fn announcement_item(ui: &mut Ui, p: &Palette, text: &str) {
    // 旧版 .ac-body-item：圆点 5x5 + 悬挂缩进 17px，换行对齐到文字。
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(17.0, 20.0), Sense::hover());
        ui.painter().circle_filled(
            egui::pos2(dot_rect.left() + 6.0, dot_rect.center().y),
            2.5,
            Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 191),
        );
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::font(BODY_FONT_SIZE))
                    .color(p.text_secondary),
            )
            .wrap(),
        );
    });
}

fn modal_body(ui: &mut Ui, p: &Palette, body: &str) {
    // 弹窗正文：13.5px / line-height 1.75；标题、分类标题仍分层次（旧版更新公告的实际观感）。
    ui.spacing_mut().item_spacing.y = 7.0;
    for block in parse_announcement_body(Some(body)) {
        match block.kind.as_str() {
            "title" => {
                ui.label(
                    RichText::new(block.text)
                        .font(theme::bold(15.0))
                        .color(p.text),
                );
                ui.add_space(7.0);
                let y = ui.cursor().top();
                ui.painter().hline(
                    ui.max_rect().x_range(),
                    y,
                    Stroke::new(1.0, p.border_subtle),
                );
                ui.add_space(7.0);
            }
            "heading" => {
                ui.label(
                    RichText::new(block.text)
                        .font(theme::bold(13.5))
                        .color(p.text),
                );
            }
            "item" => announcement_item(ui, p, &block.text),
            _ => {
                ui.label(
                    RichText::new(block.text)
                        .font(theme::font(13.5))
                        .color(p.text_secondary),
                );
            }
        }
    }
}

/// 红色公告/铃铛图标（旧版公告卡与启动弹窗标题左侧的实心红色图标）。
fn announcement_bell_icon(painter: &egui::Painter, center: egui::Pos2, size: f32) {
    let red = Color32::from_rgb(0xf0, 0x4b, 0x4b);
    let s = size;
    painter.circle_filled(center + Vec2::new(0.0, -0.18 * s), 0.30 * s, red);
    painter.rect_filled(
        egui::Rect::from_center_size(
            center + Vec2::new(0.0, 0.02 * s),
            Vec2::new(0.62 * s, 0.34 * s),
        ),
        CornerRadius::same((0.05 * s) as u8),
        red,
    );
    painter.add(egui::Shape::convex_polygon(
        vec![
            center + Vec2::new(-0.33 * s, 0.13 * s),
            center + Vec2::new(-0.45 * s, 0.29 * s),
            center + Vec2::new(0.45 * s, 0.29 * s),
            center + Vec2::new(0.33 * s, 0.13 * s),
        ],
        red,
        Stroke::NONE,
    ));
    painter.circle_filled(center + Vec2::new(0.0, 0.39 * s), 0.09 * s, red);
}

/// ISO 时间 → 旧版 formatDate 的 "MM/DD HH:mm"（本地时区按字符串原样展示，离线夹具为 +08:00）。
fn format_announcement_date(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return String::new();
    };
    let bytes = raw.as_bytes();
    if raw.len() >= 16
        && bytes.get(4) == Some(&b'-')
        && bytes.get(7) == Some(&b'-')
        && bytes.get(10) == Some(&b'T')
        && raw.is_char_boundary(16)
    {
        format!(
            "{}/{} {}:{}",
            &raw[5..7],
            &raw[8..10],
            &raw[11..13],
            &raw[14..16]
        )
    } else {
        String::new()
    }
}
