//! Haidou champion select. Position in physical pixels, layout in logical points.
use super::*;
use std::time::{Duration, Instant};

fn place(client: Option<PhysicalRect>, work: PhysicalRect, dpi: f64) -> PhysicalRect {
    let px = |n: f64| (n * dpi).round() as i32;
    let w = px(300.).min(work.width);
    let right = work.x + work.width - w;
    let (x, y, height) = match client {
        Some(c) => {
            let left = c.x - w;
            (
                if left >= work.x { left } else { c.x + c.width },
                c.y,
                c.height,
            )
        }
        None => (right - px(16.), work.y + px(96.), px(680.)),
    };
    let h = height.min(work.height);
    PhysicalRect {
        x: x.clamp(work.x, right),
        y: y.clamp(work.y, work.y + work.height - h),
        width: w,
        height: h,
    }
}

#[cfg(windows)]
fn client_bounds() -> Option<(PhysicalRect, PhysicalRect, f64)> {
    use win32::HWND;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowExW(parent: HWND, after: HWND, class: *const u16, title: *const u16) -> HWND;
        fn IsIconic(hwnd: HWND) -> i32;
    }
    let rect = |r: win32::RECT| PhysicalRect {
        x: r.left,
        y: r.top,
        width: r.width(),
        height: r.height(),
    };
    let class: Vec<_> = "RCLIENT\0".encode_utf16().collect();
    let mut hwnd = std::ptr::null_mut();
    for _ in 0..32 {
        // SAFETY: Top-level enumeration, NUL-terminated class, no title filter.
        hwnd =
            unsafe { FindWindowExW(std::ptr::null_mut(), hwnd, class.as_ptr(), std::ptr::null()) };
        if hwnd.is_null() {
            break;
        }
        if !win32::is_visible(hwnd) || unsafe { IsIconic(hwnd) } != 0 {
            continue;
        }
        let r = rect(win32::window_rect(hwnd));
        if r.width < 600 || r.height < 400 {
            continue;
        }
        if let Some(info) = win32::monitor_info(hwnd) {
            return Some((
                r,
                rect(info.work),
                win32::dpi_for_window(hwnd).max(96) as f64 / 96.,
            ));
        }
    }
    None
}
#[cfg(not(windows))]
fn client_bounds() -> Option<(PhysicalRect, PhysicalRect, f64)> {
    None
}

fn rates(id: u16) -> (String, String) {
    let db = catalog();
    db.heroes
        .iter()
        .find(|x| x.id == id as u64 && x.n > 0)
        .map(|x| {
            (
                format!("{:.2}%", 100. * x.wins as f64 / x.n as f64),
                format!("{:.2}%", 10. * x.n as f64 / db.games.max(1) as f64),
            )
        })
        .unwrap_or_else(|| ("—".into(), "—".into()))
}
fn hero_name(id: u16) -> &'static str {
    if id == 0 {
        "待选择"
    } else {
        rp_recommend::active().champion_name(id)
    }
}
#[derive(Debug)]
struct Layout {
    compact: bool,
    height: [f32; 3],
    row: f32,
    combo: f32,
}
fn layout(available: f32, bench: usize, combos: usize) -> Layout {
    let compact = bench > 0 && available < (bench as f32) * 29. + 178.;
    let n = if compact { bench.div_ceil(5) } else { bench } as f32;
    let k = combos as f32;
    let space = available.max(0.);
    // Expand the bench first. Shrink padding before introducing any scrollbars.
    let mut row = if compact { 52. } else { 34. };
    let mut combo = 74.;
    let mut team = 163.;
    let body = |n: f32, h: f32| if n == 0. { 26. } else { n * h };
    let mut spare = space - body(n, row) - body(k, combo) - team;
    if spare > 0. {
        let add = (spare / (k + 1.)).min(32.);
        if k > 0. {
            combo += add;
            spare -= add * k;
        }
        team += spare;
    } else {
        let shrink = (-spare / (n + k * 2.).max(1.)).min(5.);
        row -= shrink;
        combo -= 2. * shrink;
    }
    let mut height = [body(n, row), body(k, combo), team];
    let min = [26., if k > 0. { 64. } else { 26. }, 76.];
    let mut deficit = height.iter().sum::<f32>() - space;
    for i in [1, 2, 0] {
        let take = deficit.max(0.).min(height[i] - min[i]);
        height[i] -= take;
        deficit -= take;
    }
    if deficit > 0. {
        let scale = space / min.iter().sum::<f32>();
        height = min.map(|h| h * scale);
    }
    Layout {
        height,
        row,
        combo,
        compact,
    }
}

fn section(ui: &mut Ui, rect: Rect, title: &str, extra: &str, draw: impl FnOnce(&mut Ui)) {
    let head = rect.left_top() + vec2(0., 14.);
    caption(ui, head, Align2::LEFT_CENTER, title, 13., TITLE);
    caption(
        ui,
        pos2(rect.right(), head.y),
        Align2::RIGHT_CENTER,
        extra,
        11.,
        MUTED,
    );
    ui.painter()
        .hline(rect.x_range(), rect.top(), Stroke::new(1., EDGE));
    let body = Rect::from_min_max(rect.min + vec2(0., 28.), rect.max);
    if body.height() < 1. {
        return;
    }
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(body)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.shrink_clip_rect(body);
            ui.spacing_mut().item_spacing = vec2(0., 0.);
            egui::ScrollArea::vertical()
                .id_salt(title)
                .auto_shrink([false, false])
                .max_height(body.height())
                .show(ui, draw);
        },
    );
}
type ClientBounds = (PhysicalRect, PhysicalRect, f64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BpResolved {
    rect: PhysicalRect,
    placement: Option<(i32, i32, i32)>,
    client: Option<PhysicalRect>,
}

/// Snap a dragged panel to the client edges (16 logical px), returning the
/// persisted placement `(side, x, y)` for the proposed cursor position.
fn snap_drag(
    client: PhysicalRect,
    work: PhysicalRect,
    width: i32,
    dpi: f64,
    cursor: (i32, i32),
    drag: (i32, i32),
) -> (i32, i32, i32) {
    let x = cursor.0 - drag.0;
    let y = cursor.1 - drag.1;
    let snap = (16. * dpi).round() as i32;
    let side = if (x + width - client.x).abs() <= snap && client.x - width >= work.x {
        -1
    } else if (x - client.x - client.width).abs() <= snap
        && client.x + client.width + width <= work.x + work.width
    {
        1
    } else {
        0
    };
    (side, x, y)
}

/// Pure BP placement: dock to the League client, apply a dragged/saved
/// placement, and re-dock a manually moved panel when the client moves or
/// resizes (same lifecycle as the legacy `dockAssistantWindow` follower).
#[allow(clippy::too_many_arguments)]
fn resolve_bp(
    client: Option<ClientBounds>,
    dock: Option<PhysicalRect>,
    drag: Option<(i32, i32)>,
    cursor: (i32, i32),
    mut placement: Option<(i32, i32, i32)>,
    last_client: Option<PhysicalRect>,
    scale: f64,
    screen: (i32, i32),
) -> BpResolved {
    let (r, placement, next_client) = if let Some((c, w, d)) = client {
        let mut r = place(Some(c), w, d);
        let client_changed = last_client.is_some_and(|old| old != c);
        if client_changed && drag.is_none() && matches!(placement, Some((0, _, _))) {
            // Manual position lasts until the client moves/resizes; then re-dock.
            placement = None;
        }
        if let Some(drag) = drag {
            placement = Some(snap_drag(c, w, r.width, d, cursor, drag));
        }
        if let Some((side, x, y)) = placement {
            let edge = match side {
                -1 => c.x - r.width,
                1 => c.x + c.width,
                _ => x,
            };
            if side == 0 || (edge >= w.x && edge + r.width <= w.x + w.width) {
                r.x = edge.clamp(w.x, w.x + w.width - r.width);
                r.y = if side == 0 { y } else { c.y }.clamp(w.y, w.y + w.height - r.height);
            }
        }
        (r, placement, Some(c))
    } else {
        let r = dock.unwrap_or_else(|| {
            place(
                None,
                PhysicalRect {
                    x: 0,
                    y: 0,
                    width: screen.0,
                    height: screen.1,
                },
                scale,
            )
        });
        (r, placement, last_client)
    };
    BpResolved {
        rect: r,
        placement,
        client: next_client,
    }
}

impl Hud {
    pub(in crate::hud) fn bp_bounds(&mut self, scale: f64) -> PhysicalRect {
        let client = client_bounds();
        let client_changed =
            client.is_some_and(|(c, _, _)| self.last_client.is_some_and(|old| old != c));
        if let Some((t, r)) = self.dock {
            if self.drag.is_none() && t.elapsed() < Duration::from_millis(250) && !client_changed {
                return r;
            }
        }
        let screen = win32::screen_size();
        let cursor = if self.drag.is_some() {
            win32::cursor_pos()
        } else {
            (0, 0)
        };
        let resolved = resolve_bp(
            client,
            self.dock.map(|x| x.1),
            self.drag,
            cursor,
            self.placement,
            self.last_client,
            scale,
            screen,
        );
        if self.placement.is_some() && resolved.placement.is_none() {
            // The client moved/resized after a manual drag: drop the stale
            // saved manual position so the next launch also starts docked.
            write_pref("bp-position.json", Option::<(i32, i32, i32)>::None);
        }
        self.placement = resolved.placement;
        self.last_client = resolved.client;
        self.dock = Some((Instant::now(), resolved.rect));
        resolved.rect
    }
    pub(in crate::hud) fn draw_panel(&mut self, ui: &mut Ui, r: Rect) {
        let Some(spec) = self.spec.as_ref() else {
            return;
        };
        let id = spec.champion;

        let left = r.left() + 12.;
        let right = r.right() - 12.;
        let mut y = r.top() + 5.;
        tile(
            ui,
            r.shrink(0.5),
            Color32::from_rgba_premultiplied(12, 18, 25, 244),
            EDGE,
            9.,
        );
        caption(
            ui,
            pos2(left, y + 13.),
            Align2::LEFT_CENTER,
            "RankPeek   /   海斗",
            13.,
            TITLE,
        );
        let handle = ui
            .interact(
                Rect::from_min_max(pos2(left, y), pos2(right - 30., y + 25.)),
                ui.scope_id().with("move-bp"),
                Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::Grab);
        if handle.drag_started() {
            if let Some((_, rect)) = self.dock {
                let (x, y) = win32::cursor_pos();
                self.drag = Some((x - rect.x, y - rect.y));
            }
        }
        if self.drag.is_some() {
            ui.ctx().request_repaint();
            if handle.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                self.drag = None;
                if let Some(p) = self.placement {
                    write_pref("bp-position.json", p);
                }
            }
        }
        let close = Rect::from_min_size(pos2(right - 24., y), vec2(24., 24.));
        if ui
            .put(close, egui::Button::new("×").frame(false))
            .on_hover_text("关闭本次选人助手")
            .clicked()
        {
            self.dismissed = true;
            ui.ctx().request_repaint();
        }
        y += 27.;
        if spec.show_admin {
            let bar = Rect::from_min_max(pos2(left, y), pos2(right, y + 32.));
            tile(ui, bar, ACTIVE, EDGE, 5.);
            if !matches!(
                self.admin_restart,
                AdminRestart::Queued | AdminRestart::Waiting
            ) {
                let (message, action) = match self.admin_restart {
                    AdminRestart::Failed { denied: true } => ("未获得管理员权限", "重新授权"),
                    AdminRestart::Failed { denied: false } => ("重启失败，已保留当前窗口", "重试"),
                    _ => ("局内 TAB 看不到推荐？", "使用管理员权限"),
                };
                caption(
                    ui,
                    bar.left_center() + vec2(6., 0.),
                    Align2::LEFT_CENTER,
                    message,
                    11.,
                    TITLE,
                );
                let b = Rect::from_min_max(pos2(right - 106., y + 3.), pos2(right - 3., y + 29.));
                if ui
                    .put(
                        b,
                        egui::Button::new(RichText::new(action).size(12.).color(TEXT)).fill(INNER),
                    )
                    .on_hover_text("以管理员身份重启 RankPeek")
                    .clicked()
                {
                    self.admin_restart = AdminRestart::Queued;
                }
            }
            if matches!(
                self.admin_restart,
                AdminRestart::Queued | AdminRestart::Waiting
            ) {
                // Paint over the button on the click frame, before the parent opens UAC.
                tile(ui, bar, ACTIVE, EDGE, 5.);
                egui::Spinner::new().color(GOLD).paint_at(
                    ui,
                    Rect::from_center_size(bar.left_center() + vec2(18., 0.), vec2(16., 16.)),
                );
                caption(
                    ui,
                    bar.left_center() + vec2(34., 0.),
                    Align2::LEFT_CENTER,
                    "正在以管理员身份重启…",
                    12.,
                    TEXT,
                );
            }
            y += 36.;
        }
        let (win, pick) = rates(id);
        badge(
            ui,
            Rect::from_min_size(pos2(left, y + 7.), vec2(46., 46.)),
            &self.portrait,
            if id == 0 { "?" } else { hero_name(id) },
        );
        caption(
            ui,
            pos2(left + 56., y + 19.),
            Align2::LEFT_CENTER,
            shorten(hero_name(id), 8),
            16.,
            TEXT,
        );
        caption(
            ui,
            pos2(left + 56., y + 42.),
            Align2::LEFT_CENTER,
            format!("选取率  {pick}"),
            11.,
            MUTED,
        );
        caption(
            ui,
            pos2(right, y + 19.),
            Align2::RIGHT_CENTER,
            win,
            19.,
            TITLE,
        );
        caption(
            ui,
            pos2(right, y + 42.),
            Align2::RIGHT_CENTER,
            "英雄胜率",
            11.,
            MUTED,
        );
        y += 62.;
        let n = spec.bench.len();
        let layout = layout(
            r.bottom() - y - 3. * 28. - 10.,
            n,
            self.featured.len().min(3),
        );
        let mut block = |i: usize| {
            let top = y;
            y += 28. + layout.height[i];
            Rect::from_min_max(pos2(left, top), pos2(right, y))
        };
        section(
            ui,
            block(0),
            "可选英雄",
            &if layout.compact {
                format!("{n} 位 · 英雄胜率")
            } else {
                format!("{n} 位       胜率        选取率")
            },
            |ui| {
                if n == 0 {
                    let blank = row(ui, 26.);
                    caption(
                        ui,
                        blank.center(),
                        Align2::CENTER_CENTER,
                        "暂无可选英雄",
                        12.,
                        MUTED,
                    );
                }
                if layout.compact {
                    for group in spec.bench.chunks(5) {
                        let line = row(ui, layout.row);
                        for (i, &hero) in group.iter().enumerate() {
                            let x = line.left() + (i as f32 + 0.5) * line.width() / 5.;
                            icon(
                                &mut self.icons,
                                ui,
                                Rect::from_center_size(pos2(x, line.top() + 16.), vec2(28., 28.)),
                                hero.into(),
                                "champion",
                                hero_name(hero),
                            );
                            caption(
                                ui,
                                pos2(x, line.top() + 39.),
                                Align2::CENTER_CENTER,
                                rates(hero).0,
                                11.,
                                TEXT,
                            );
                        }
                    }
                    return;
                }
                for (index, &hero) in spec.bench.iter().enumerate() {
                    let line = row(ui, layout.row);
                    if !ui.is_rect_visible(line) {
                        continue;
                    }
                    if index % 2 == 0 {
                        ui.painter().rect_filled(line, 4., INNER);
                    }
                    let (w, p) = rates(hero);
                    let label = hero_name(hero);
                    icon(
                        &mut self.icons,
                        ui,
                        Rect::from_center_size(line.left_center() + vec2(17., 0.), vec2(24., 24.)),
                        hero.into(),
                        "champion",
                        label,
                    );
                    caption(
                        ui,
                        line.left_center() + vec2(36., 0.),
                        Align2::LEFT_CENTER,
                        shorten(label, 8),
                        12.,
                        TEXT,
                    );
                    caption(
                        ui,
                        line.right_center() - vec2(65., 0.),
                        Align2::RIGHT_CENTER,
                        w,
                        12.,
                        TEXT,
                    );
                    caption(
                        ui,
                        line.right_center() - vec2(8., 0.),
                        Align2::RIGHT_CENTER,
                        p,
                        11.,
                        MUTED,
                    );
                }
            },
        );

        section(
            ui,
            block(1),
            "精选组合",
            "胜率差按百分点计算",
            |ui| {
                if self.featured.is_empty() {
                    let line = row(ui, 26.);
                    caption(
                        ui,
                        line.center(),
                        Align2::CENTER_CENTER,
                        "暂无足够样本",
                        12.,
                        MUTED,
                    );
                }
                for (ids, c) in self.featured.iter().take(3) {
                    let line = row(ui, layout.combo);
                    if !ui.is_rect_visible(line) {
                        continue;
                    }
                    tile(ui, line.shrink2(vec2(0., 2.)), INNER, EDGE, 5.);
                    let dy = line.center().y;
                    let x = line.right() - 7.;
                    let base = self.hero.as_ref().map_or(0., |h| h.base.rate());
                    let d = (c.rate() - base) * 100.;
                    caption(
                        ui,
                        pos2(x, dy - 13.),
                        Align2::RIGHT_CENTER,
                        format!("{:.2}%", c.rate() * 100.),
                        15.,
                        TITLE,
                    );
                    caption(
                        ui,
                        pos2(x, dy + 5.),
                        Align2::RIGHT_CENTER,
                        format!("{d:+.2}"),
                        11.,
                        delta(d),
                    );
                    caption(
                        ui,
                        pos2(x, dy + 19.),
                        Align2::RIGHT_CENTER,
                        format!("{} 场", c.n),
                        10.,
                        MUTED,
                    );
                    let step = (line.width() - 72.) / ids.len().max(1) as f32;
                    for (j, &aug) in ids.iter().enumerate() {
                        let color = match catalog().augments.get(&(aug as u32)).map(|v| v.1) {
                            Some(0) => Color32::from_rgb(158, 171, 184),
                            Some(1) => TITLE,
                            Some(2) => Color32::from_rgb(185, 140, 255),
                            _ => EDGE,
                        };
                        let cx = line.left() + step * (j as f32 + 0.5);
                        let side = (layout.combo - 34.).min(40.);
                        let frame = Rect::from_center_size(pos2(cx, dy - 9.), vec2(side, side));
                        tile(ui, frame, DARK, color, 5.);
                        icon(
                            &mut self.augment_icons,
                            ui,
                            frame.shrink(3.),
                            aug.into(),
                            "augment",
                            name(aug),
                        );
                        caption(
                            ui,
                            pos2(cx, frame.bottom() + 10.),
                            Align2::CENTER_CENTER,
                            shorten(name(aug), ((step - 8.) / 11.) as usize),
                            11.,
                            TEXT,
                        );
                    }
                }
            },
        );
        section(
            ui,
            block(2),
            "对局分析",
            "近期海斗 · 最多 30 场",
            |ui| {
                for (i, player) in spec.analysis.players.iter().take(5).enumerate() {
                    let line = row(ui, 27.);
                    if player.can_lookup
                        && ui
                            .interact(
                                line,
                                ui.scope_id().with(("bp-profile", i)),
                                egui::Sense::click(),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("查看战绩")
                            .clicked()
                    {
                        self.request_lookup = Some(i as u8);
                        ui.ctx().request_repaint();
                    }
                    let y = line.center().y;
                    let c = match player.grade.as_str() {
                        "大腿" => Color32::from_rgb(200, 158, 255),
                        "强力" => GREEN,
                        "优秀" => BLUE,
                        "偏弱" => Color32::from_rgb(255, 185, 104),
                        "高风险" => Color32::from_rgb(255, 117, 121),
                        _ => MUTED,
                    };
                    tile(
                        ui,
                        line.shrink2(vec2(0., 1.)),
                        if player.me { ACTIVE } else { INNER },
                        if player.me { BLUE } else { EDGE },
                        5.,
                    );
                    let name = if player.me {
                        format!("我 · {}", shorten(&player.name, 8))
                    } else {
                        shorten(&player.name, 10)
                    };
                    caption(
                        ui,
                        pos2(line.left() + 7., y),
                        Align2::LEFT_CENTER,
                        name,
                        12.,
                        if player.me { BLUE } else { TEXT },
                    );
                    caption(
                        ui,
                        pos2(line.right() - 62., y),
                        Align2::RIGHT_CENTER,
                        &player.note,
                        11.,
                        MUTED,
                    );
                    let pill = Rect::from_center_size(pos2(line.right() - 30., y), vec2(48., 19.));
                    tile(ui, pill, c.gamma_multiply(0.12), c.gamma_multiply(0.35), 5.);
                    caption(
                        ui,
                        pill.center(),
                        Align2::CENTER_CENTER,
                        &player.grade,
                        11.,
                        c,
                    );
                }
                let info = row(ui, 28.);
                caption(
                    ui,
                    info.center(),
                    Align2::CENTER_CENTER,
                    if spec.analysis.summary.is_empty() {
                        "等待队伍信息"
                    } else {
                        &spec.analysis.summary
                    },
                    11.,
                    TITLE,
                );
            },
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn admin_request_is_opt_in_and_close_survives_swaps() {
        let ctx = egui::Context::default();
        let mut hud = Hud::default();
        let mut spec = HaidouInput {
            champion: 22,
            ..Default::default()
        };
        let click = |hud: &mut Hud, pos: egui::Pos2| {
            let mut labels = Vec::new();
            for events in [
                vec![],
                vec![egui::Event::PointerMoved(pos)],
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                }],
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                }],
            ] {
                let mut frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(300., 680.))),
                        events,
                        ..Default::default()
                    },
                    |ui| hud.draw(ui, OverlayState::ChampSelect, false),
                );
                labels = text_shapes(&frame);
                frame.textures_delta.clear();
            }
            labels
        };
        hud.configure(&ctx, Some(&spec), true);
        click(&mut hud, pos2(224., 48.));
        assert!(!hud.take_admin_request());
        spec.show_admin = true;
        hud.configure(&ctx, Some(&spec), true);
        let labels = click(&mut hud, pos2(224., 48.));
        assert!(labels.iter().any(|s| s == "正在以管理员身份重启…"));
        assert!(hud.take_admin_request());
        assert!(!hud.take_admin_request());
        spec.champion = 23;
        hud.configure(&ctx, Some(&spec), true);
        let labels = click(&mut hud, pos2(224., 48.));
        assert!(labels.iter().any(|s| s == "正在以管理员身份重启…"));
        assert!(!labels.iter().any(|s| s == "使用管理员权限"));
        assert!(!hud.take_admin_request());
        assert!(matches!(hud.admin_restart, AdminRestart::Waiting));
        for denied in [true, false] {
            hud.admin_restart_failed(denied);
            let labels = click(&mut hud, pos2(110., 48.));
            let retry = if denied { "重新授权" } else { "重试" };
            assert!(labels.iter().any(|s| s == retry));
            assert!(!labels.iter().any(|s| s == "正在以管理员身份重启…"));
            assert!(!hud.take_admin_request());
            click(&mut hud, pos2(224., 48.));
            assert!(hud.take_admin_request());
        }
        click(&mut hud, pos2(276., 17.));
        assert!(!hud.visible());
        spec.champion = 21;
        hud.configure(&ctx, Some(&spec), true);
        assert!(!hud.visible());
        hud.configure(&ctx, None, false);
        hud.configure(&ctx, Some(&spec), true);
        assert!(hud.visible());
        hud.admin_restart_failed(false);
        assert!(matches!(hud.admin_restart, AdminRestart::Idle));
    }
    #[test]
    fn bench_grows_before_scrolling() {
        for n in 0..=10 {
            for k in 0..=3 {
                for h in [400., 520., 680., 800., 900., 1440.] {
                    let space = h - 224.;
                    let l = layout(space, n, k);
                    assert!((l.height.iter().sum::<f32>() - space).abs() < 0.01);
                    if h >= 520. {
                        let rows = if l.compact { n.div_ceil(5) } else { n };
                        assert!(l.height[0] >= l.row * rows as f32 - 0.01);
                        assert!(l.height[2] >= 114.);
                        assert_eq!(l.compact, n > 0 && space < (n as f32) * 29. + 178.);
                    }
                    if h >= 900. {
                        assert!(l.height[1] >= l.combo * k as f32 - 0.01);
                    }
                }
            }
        }
    }
    #[test]
    fn docks_inside_monitor() {
        let work = PhysicalRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1040,
        };
        let c = PhysicalRect {
            x: -1600,
            y: 100,
            width: 1280,
            height: 720,
        };
        let r = place(Some(c), work, 1.);
        assert_eq!((r.x, r.y, r.width, r.height), (-1900, 100, 300, 720));
        let r = place(
            Some(PhysicalRect {
                x: -1900,
                y: 400,
                ..c
            }),
            work,
            1.5,
        );
        assert_eq!((r.x, r.y, r.width, r.height), (-620, 320, 450, 720));
    }

    #[test]
    fn bp_drag_snaps_and_manual_position_reattaches_when_client_moves() {
        let work = PhysicalRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let c1 = PhysicalRect {
            x: 600,
            y: 100,
            width: 1000,
            height: 700,
        };
        let base = resolve_bp(
            Some((c1, work, 1.)),
            None,
            None,
            (0, 0),
            None,
            None,
            1.,
            (2560, 1440),
        );
        assert_eq!(
            base.rect,
            PhysicalRect {
                x: 300,
                y: 100,
                width: 300,
                height: 700
            }
        );
        assert_eq!(base.client, Some(c1));

        // Drag near the client's left edge: right edge of the panel within 16px.
        let left = resolve_bp(
            Some((c1, work, 1.)),
            Some(base.rect),
            Some((0, 0)),
            (310, 200),
            None,
            base.client,
            1.,
            (2560, 1440),
        );
        assert_eq!(left.placement, Some((-1, 310, 200)));
        assert_eq!(
            left.rect,
            PhysicalRect {
                x: 300,
                y: 100,
                width: 300,
                height: 700
            }
        );

        // Drag near the client's right edge: left edge of the panel within 16px.
        let right = resolve_bp(
            Some((c1, work, 1.)),
            Some(base.rect),
            Some((0, 0)),
            (1595, 200),
            None,
            base.client,
            1.,
            (2560, 1440),
        );
        assert_eq!(right.placement, Some((1, 1595, 200)));
        assert_eq!(
            right.rect,
            PhysicalRect {
                x: 1600,
                y: 100,
                width: 300,
                height: 700
            }
        );

        // Drag far from either edge: manual position, clamped to the monitor.
        let far = resolve_bp(
            Some((c1, work, 1.)),
            Some(base.rect),
            Some((0, 0)),
            (800, 200),
            None,
            base.client,
            1.,
            (2560, 1440),
        );
        assert_eq!(far.placement, Some((0, 800, 200)));
        assert_eq!(
            far.rect,
            PhysicalRect {
                x: 800,
                y: 200,
                width: 300,
                height: 700
            }
        );

        // A manually moved panel stays put while the client is unchanged.
        let manual = resolve_bp(
            Some((c1, work, 1.)),
            Some(far.rect),
            None,
            (0, 0),
            far.placement,
            far.client,
            1.,
            (2560, 1440),
        );
        assert_eq!(
            manual.rect,
            PhysicalRect {
                x: 800,
                y: 200,
                width: 300,
                height: 700
            }
        );
        assert_eq!(manual.placement, Some((0, 800, 200)));

        // Client moves/resizes: re-dock instead of keeping the stale manual x/y.
        let c2 = PhysicalRect {
            x: 700,
            y: 110,
            width: 1000,
            height: 650,
        };
        let reattached = resolve_bp(
            Some((c2, work, 1.)),
            Some(manual.rect),
            None,
            (0, 0),
            manual.placement,
            manual.client,
            1.,
            (2560, 1440),
        );
        assert_eq!(
            reattached.rect,
            PhysicalRect {
                x: 400,
                y: 110,
                width: 300,
                height: 650
            }
        );
        assert_eq!(reattached.placement, None);
        assert_eq!(reattached.client, Some(c2));

        // A snapped panel follows the client edge without keeping stale side coords.
        let moved = resolve_bp(
            Some((c2, work, 1.)),
            Some(left.rect),
            None,
            (0, 0),
            left.placement,
            left.client,
            1.,
            (2560, 1440),
        );
        assert_eq!(
            moved.rect,
            PhysicalRect {
                x: 400,
                y: 110,
                width: 300,
                height: 650
            }
        );
        assert_eq!(moved.placement, Some((-1, 310, 200)));
    }

    #[test]
    fn bp_drag_snap_margin_and_width_scale_with_client_dpi() {
        let work = PhysicalRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let client = PhysicalRect {
            x: 1200,
            y: 150,
            width: 1000,
            height: 900,
        };
        for dpi in [1.0f64, 1.25, 1.5] {
            // Panel width and the 16 logical-px snap margin scale with client DPI;
            // panel height always follows the client.
            let width = (300. * dpi).round() as i32;
            let snap = (16. * dpi).round() as i32;
            let left = client.x - width;
            let inside = resolve_bp(
                Some((client, work, dpi)),
                None,
                Some((0, 0)),
                (left + snap, 200),
                None,
                None,
                dpi,
                (2560, 1440),
            );
            assert_eq!(inside.placement, Some((-1, left + snap, 200)), "dpi={dpi}");
            assert_eq!(
                inside.rect,
                PhysicalRect {
                    x: left,
                    y: 150,
                    width,
                    height: 900
                },
                "dpi={dpi}"
            );
            let outside_x = left - snap - 2;
            let outside = resolve_bp(
                Some((client, work, dpi)),
                None,
                Some((0, 0)),
                (outside_x, 200),
                None,
                None,
                dpi,
                (2560, 1440),
            );
            assert_eq!(outside.placement, Some((0, outside_x, 200)), "dpi={dpi}");
            assert_eq!(outside.rect.x, outside_x, "dpi={dpi}");
            assert_eq!(outside.rect.width, width, "dpi={dpi}");
        }
    }

    fn text_shapes(out: &egui::FullOutput) -> Vec<String> {
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn hero_swap_updates_hero_featured_bench_and_clears_old_picks() {
        let ctx = egui::Context::default();
        let pack = rp_recommend::bundled();
        let ids: Vec<u16> = pack
            .catalog
            .heroes
            .iter()
            .filter(|h| h.n > 0)
            .take(10)
            .map(|h| h.id as u16)
            .collect();
        let mut spec = HaidouInput {
            champion: 22,
            bench: ids[..2].to_vec(),
            ..Default::default()
        };
        let mut hud = Hud::default();
        hud.configure(&ctx, Some(&spec), true);
        assert_eq!(hud.hero.as_ref().map(|h| h.id), Some(22));
        hud.pick(0, Some(1007));
        assert!(!hud.selected.is_empty());
        let first_bench = hero_name(ids[0]);
        let draw = |hud: &mut Hud, spec: &HaidouInput| {
            hud.configure(&ctx, Some(spec), true);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(300., 680.))),
                    ..Default::default()
                },
                |ui| hud.draw(ui, OverlayState::ChampSelect, false),
            );
            out.textures_delta.clear();
            text_shapes(&out)
        };
        let before = draw(&mut hud, &spec);
        assert!(
            before
                .iter()
                .any(|t| t.contains(&shorten(hero_name(22), 8))),
            "current hero name should render: {before:?}"
        );
        assert!(
            before.iter().any(|t| t.contains(&shorten(first_bench, 8))),
            "bench hero should render"
        );

        // LCU bench/current-hero change: new hero, new featured builds, old round picks cleared.
        let swap = ids[3];
        spec.champion = swap;
        spec.bench = ids[4..8].to_vec();
        let after = draw(&mut hud, &spec);
        assert_eq!(hud.hero.as_ref().map(|h| h.id), Some(swap));
        assert!(
            hud.selected.is_empty(),
            "old hero picks must not leak into the swapped hero"
        );
        assert!(hud.visible(), "hero swap must keep the BP panel open");
        let expected_featured = crate::hud::featured_builds(&pack.hero(swap).unwrap());
        assert_eq!(hud.featured, expected_featured);
        assert!(
            after
                .iter()
                .any(|t| t.contains(&shorten(hero_name(swap), 8))),
            "new hero name should render"
        );
        assert!(
            !after.iter().any(|t| t.contains(&shorten(hero_name(22), 8))),
            "old hero name must be gone"
        );
    }

    #[test]
    fn bench_zero_to_ten_renders_without_losing_entries() {
        let ctx = egui::Context::default();
        let pack = rp_recommend::bundled();
        let ids: Vec<u16> = pack
            .catalog
            .heroes
            .iter()
            .filter(|h| h.n > 0)
            .take(10)
            .map(|h| h.id as u16)
            .collect();
        for n in 0..=10 {
            let spec = HaidouInput {
                champion: 22,
                bench: ids[..n].to_vec(),
                ..Default::default()
            };
            let mut hud = Hud::default();
            hud.configure(&ctx, Some(&spec), true);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(300., 900.))),
                    ..Default::default()
                },
                |ui| hud.draw(ui, OverlayState::ChampSelect, false),
            );
            out.textures_delta.clear();
            let texts = text_shapes(&out);
            if n == 0 {
                assert!(
                    texts.iter().any(|t| t.contains("暂无可选英雄")),
                    "n=0 must show empty bench hint: {texts:?}"
                );
            } else {
                assert!(
                    texts.iter().any(|t| t.contains(&format!("{n} 位"))),
                    "n={n} count should render: {texts:?}"
                );
                let last = shorten(hero_name(ids[n - 1]), 8);
                assert!(
                    texts.iter().any(|t| t.contains(&last)),
                    "n={n} last bench hero {last:?} must render: {texts:?}"
                );
            }
        }
    }
}
