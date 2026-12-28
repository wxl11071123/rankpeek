//! The client reads only one compact patch snapshot, with no player identifiers.
use super::{champion_matches_search, rarity_label, rarity_tint};
use crate::{
    asset_cache::AssetCache,
    asset_local::Kind,
    champions,
    game_catalog::GameCatalog,
    theme::{self, Palette},
};
use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, Layout, Rect, RichText, Sense, Stroke, StrokeKind,
    Ui, UiBuilder,
};
use rp_recommend::{catalog as data, ResultSet, Summary as Hero, Weights};
struct Build {
    ids: Vec<u32>,
    n: u32,
    wins: u32,
    delta: f64,
}
#[derive(Default)]
pub(super) struct Selection {
    search: String,
    by_win: bool,
    has_four: bool,
    hero: usize,
    size: usize,
    row: usize,
    chosen: Vec<u16>,
    filter: String,
    engine: Option<rp_recommend::Hero>,
    rows: Vec<Build>,
    result: Option<ResultSet>,
    weights: Weights,
}
impl Selection {
    fn choose(&mut self, index: usize) {
        let search = std::mem::take(&mut self.search);
        *self = Self {
            search,
            by_win: self.by_win,
            hero: index,
            ..Default::default()
        };
    }
    fn refresh(&mut self) {
        let Some(h) = &self.engine else {
            return;
        };
        let base = h.recommend(&self.chosen, self.weights);
        self.rows = if self.size == 7 {
            base.candidates
                .iter()
                .take(20)
                .map(|e| Build {
                    ids: vec![e.id],
                    n: e.count.n,
                    wins: e.count.w,
                    delta: e.delta,
                })
                .collect()
        } else {
            h.featured(self.size, 3)
                .into_iter()
                .map(|(ids, c)| Build {
                    ids: ids.into_iter().map(u32::from).collect(),
                    n: c.n,
                    wins: c.w,
                    delta: c.rate() - h.base.rate(),
                })
                .collect()
        };
        self.result = if self.size == 7 {
            Some(base)
        } else {
            self.rows.get(self.row).map(|b| {
                h.featured_build(
                    &b.ids.iter().map(|&id| id as u16).collect::<Vec<_>>(),
                    self.weights,
                )
            })
        };
    }
    fn set(&mut self, size: usize) {
        self.size = size;
        self.row = 0;
        self.refresh();
    }
}
pub(super) fn source() -> String {
    let d = data();
    let patch = d.patch.split('.').take(2).collect::<Vec<_>>().join(".");
    format!(
        "历史版本 {patch}   ·   自采 {:.1} 万场",
        d.games as f64 / 10000.
    )
}
fn rate(wins: u32, n: u32) -> f64 {
    f64::from(wins) * 100. / f64::from(n.max(1))
}
fn count(n: u32) -> String {
    if n >= 10000 {
        format!("{:.1} 万", n as f64 / 10000.)
    } else {
        n.to_string()
    }
}

fn panel(ui: &Ui, rect: Rect, bg: Color32, border: Color32, round: u8) {
    ui.painter()
        .rect(rect, round, bg, Stroke::new(1., border), StrokeKind::Inside);
}
fn center(ui: &Ui, x: f32, y: f32, s: impl ToString, size: f32, color: Color32) {
    ui.painter().text(
        pos2(x, y),
        Align2::CENTER_CENTER,
        s,
        theme::bold(size),
        color,
    );
}
fn left(ui: &Ui, x: f32, y: f32, s: impl ToString, size: f32, color: Color32) {
    ui.painter()
        .text(pos2(x, y), Align2::LEFT_CENTER, s, theme::bold(size), color);
}
fn short(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_owned();
    }
    format!(
        "{}…",
        name.chars().take(max.saturating_sub(1)).collect::<String>()
    )
}
struct Icons<'a> {
    cache: &'a mut AssetCache,
    catalog: &'a GameCatalog,
}
impl Icons<'_> {
    fn draw(&mut self, ui: &Ui, kind: Kind, id: i64, r: Rect, label: &str) {
        let path = match kind {
            Kind::Item => self.catalog.item_path(id),
            Kind::Augment => self.catalog.augment_path(id),
            _ => None,
        };
        if let Some(tex) = self.cache.get_by_id_with(ui.ctx(), kind, id, path) {
            egui::Image::new(&tex).corner_radius(6).paint_at(ui, r);
        } else {
            ui.painter()
                .rect_filled(r, 6, Color32::from_rgb(50, 62, 82));
            center(
                ui,
                r.center().x,
                r.center().y,
                short(label, 2),
                11.,
                Color32::WHITE,
            );
        }
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    s: &mut Selection,
    cache: &mut AssetCache,
    catalog: &GameCatalog,
    weights: Weights,
) {
    let d = data();
    let mut icons = Icons { cache, catalog };
    let width = ui.available_width();
    let narrow = width < 800.;
    let side = if narrow {
        0.
    } else {
        (width * 0.225).clamp(192., 252.)
    };
    let height = (ui.clip_rect().height() - 90.).clamp(588., 740.);
    if narrow {
        egui::ComboBox::from_id_salt("hero-compact")
            .width(width - 8.)
            .selected_text(format!(
                "选择英雄     {}",
                champions::display_name(d.heroes[s.hero].id)
            ))
            .show_ui(ui, |ui| {
                chooser(ui, p, s, &mut icons, 380.);
            });
    }
    let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let mut detail = area;
    if !narrow {
        let sidebar = Rect::from_min_size(area.min, vec2(side, height));
        panel(ui, sidebar, p.card, p.border, 14);
        let mut list = ui.new_child(
            UiBuilder::new()
                .max_rect(sidebar.shrink(12.))
                .layout(Layout::top_down(Align::Min)),
        );
        chooser(&mut list, p, s, &mut icons, height - 24.);
        detail.min.x += side + 14.;
    }
    if s.engine.is_none() {
        match rp_recommend::load(d.heroes[s.hero].id as u16) {
            Ok(e) => {
                s.has_four = !e.featured(4, 1).is_empty();
                s.engine = Some(e);
                s.weights = weights;
                s.refresh();
            }
            Err(msg) => {
                ui.label(msg);
                return;
            }
        }
    } else if weights != s.weights {
        s.weights = weights;
        s.refresh();
    }
    let h = &d.heroes[s.hero];
    let mut head = detail;
    head.max.y = head.top() + 94.;
    summary(ui, p, &mut icons, head, h);
    let mut bottom = detail;
    bottom.min.y = detail.bottom() - height * 0.31;
    let mut mid = detail;
    mid.min.y = head.bottom() + 12.;
    mid.max.y = bottom.top() - 12.;
    panel(ui, mid, p.card, p.border, 14);
    let x = mid.left() + 18.;
    let y = mid.top() + 31.;
    let has_four = s.has_four;
    let narrow = mid.width() < 590.;
    if !narrow {
        left(ui, x, y, "海克斯搭配", 17., p.text);
    }
    let mut strip = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(if narrow { x } else { x + 112. }, y - 16.),
                pos2(mid.right() - 12., y + 20.),
            ))
            .layout(Layout::right_to_left(Align::Center)),
    );
    strip.spacing_mut().item_spacing.x = 5.;
    for (k, label) in [
        (7, "自由搭配"),
        (4, "四个"),
        (3, "三个"),
        (2, "两个"),
        (1, "单个"),
        (0, "精选"),
    ] {
        if k == 4 && !has_four {
            continue;
        }
        if strip
            .add(theme::ghost_button(label, p, s.size == k))
            .clicked()
        {
            s.set(k);
        }
    }
    let free = s.size == 7;
    let mut top = mid.top() + 54.;
    if free {
        let mut edit = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    pos2(x, top),
                    vec2(mid.width() - 36., 34.),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let mut pick = None;
        egui::ComboBox::from_id_salt("augment-picker")
            .width(126.)
            .selected_text("＋ 添加海克斯")
            .show_ui(&mut edit, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut s.filter)
                        .hint_text("输入名称或 ID")
                        .desired_width(170.),
                );
                for (&id, (name, _)) in &d.augments {
                    if (!s.filter.is_empty()
                        && !name.contains(&s.filter)
                        && !id.to_string().contains(&s.filter))
                        || s.chosen.contains(&(id as u16))
                    {
                        continue;
                    }
                    if ui.selectable_label(false, name).clicked() {
                        pick = Some(id as u16);
                    }
                }
            });
        if let Some(id) = pick {
            if s.chosen.len() < 6 {
                s.chosen.push(id);
                s.filter.clear();
                s.refresh();
            }
        }
        if edit.small_button("清空").clicked() {
            s.chosen.clear();
            s.refresh();
        }
        let mut remove = None;
        egui::ScrollArea::horizontal()
            .id_salt("chosen")
            .show(&mut edit, |ui| {
                for (i, &id) in s.chosen.iter().enumerate() {
                    if ui
                        .button(format!("{} ×", d.augments[&u32::from(id)].0))
                        .clicked()
                    {
                        remove = Some(i);
                    }
                }
            });
        if let Some(i) = remove {
            s.chosen.remove(i);
            s.refresh();
        }
        top += 42.;
        if let Some(result) = &s.result {
            let names = result
                .candidate_core
                .iter()
                .map(|id| d.augments[&u32::from(*id)].0.as_str())
                .collect::<Vec<_>>()
                .join(" + ");
            let info = if result.candidate_core.len() < s.chosen.len() {
                format!(
                    "候选参考 {}",
                    if names.is_empty() {
                        "英雄总体"
                    } else {
                        &names
                    }
                )
            } else {
                "当前组合".to_owned()
            };
            left(
                ui,
                x,
                top + 6.,
                format!(
                    "{}  {:.2}%   ·   {} 场    点击候选继续添加",
                    short(&info, 22),
                    result.candidate_base.rate() * 100.,
                    result.candidate_base.n
                ),
                12.,
                p.text_secondary,
            );
        }
        top += 24.;
    }
    if s.rows.is_empty() {
        center(
            ui,
            mid.center().x,
            top + 30.,
            "暂无更多符合样本门槛的组合",
            14.,
            p.text_secondary,
        );
    }
    let mut list = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                pos2(mid.left() + 14., top),
                pos2(mid.right() - 14., mid.bottom() - 8.),
            ))
            .layout(Layout::top_down(Align::Min)),
    );
    list.spacing_mut().item_spacing.y = 5.;
    let mut click = None;
    let rh = if free {
        58.
    } else {
        ((mid.bottom() - top - 8.) / s.rows.len().max(1) as f32 - 5.).clamp(56., 98.)
    };
    egui::ScrollArea::vertical()
        .id_salt(("choices", s.hero, s.size, s.chosen.clone()))
        .show(&mut list, |ui| {
            for (index, b) in s.rows.iter().enumerate() {
                let (r, res) =
                    ui.allocate_exact_size(vec2(ui.available_width() - 8., rh), Sense::click());
                if res.clicked() {
                    click = Some(index);
                }
                if ui.is_rect_visible(r) {
                    combo(
                        ui,
                        p,
                        &mut icons,
                        r,
                        b,
                        !free && s.row == index,
                        res.hovered(),
                    );
                }
                res.on_hover_text(format!(
                    "{}   {} 胜 / {} 场",
                    b.ids
                        .iter()
                        .map(|id| d.augments[id].0.as_str())
                        .collect::<Vec<_>>()
                        .join(" + "),
                    b.wins,
                    b.n
                ));
            }
        });
    if let Some(i) = click {
        if free {
            s.chosen.push(s.rows[i].ids[0] as u16);
        } else {
            s.row = i;
        }
        s.refresh();
        ui.ctx().request_repaint();
    }
    if let Some(r) = &s.result {
        equipment(ui, p, &mut icons, bottom, r);
    }
}
fn chooser(ui: &mut Ui, p: &Palette, s: &mut Selection, icons: &mut Icons<'_>, height: f32) {
    ui.spacing_mut().item_spacing = vec2(4., 6.);
    let before = s.by_win;
    let mut edited = false;
    let mut submit = false;
    egui::Frame::new()
        .fill(p.elevated)
        .corner_radius(8)
        .inner_margin(8)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let search = ui.add(
                    egui::TextEdit::singleline(&mut s.search)
                        .hint_text("搜索英雄 / 外号")
                        .font(theme::font(14.))
                        .frame(egui::Frame::NONE)
                        .desired_width(ui.available_width() - 28.),
                );
                edited = search.changed();
                submit = search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !s.search.is_empty() && ui.small_button("×").clicked() {
                    s.search.clear();
                    edited = true;
                }
            });
        });
    ui.horizontal(|ui| {
        for (label, flag) in [("热门", false), ("胜率", true)] {
            let color = if s.by_win == flag {
                p.accent
            } else {
                p.text_secondary
            };
            if ui
                .add(
                    egui::Button::new(RichText::new(label).font(theme::bold(13.)).color(color))
                        .frame(false),
                )
                .clicked()
            {
                s.by_win = flag;
            }
        }
    });
    let mut matches: Vec<_> = data()
        .heroes
        .iter()
        .enumerate()
        .filter(|(_, h)| champion_matches_search(h.id, &s.search))
        .collect();
    if s.by_win {
        matches.sort_by(|(_, a), (_, b)| rate(b.wins, b.n).total_cmp(&rate(a.wins, a.n)));
    }
    if matches.is_empty() {
        ui.label("没有匹配的英雄");
        return;
    }
    if submit || (edited && matches.len() == 1) {
        s.choose(matches[0].0);
    }
    let mut scroll = egui::ScrollArea::vertical()
        .id_salt("haidou-heroes")
        .max_height(height - 80.)
        .auto_shrink([false, false]);
    if edited || before != s.by_win {
        scroll = scroll.vertical_scroll_offset(0.);
    }
    scroll.show_rows(ui, 40., matches.len(), |ui, range| {
        for i in range {
            let (idx, h) = matches[i];
            let (r, res) =
                ui.allocate_exact_size(vec2(ui.available_width() - 6., 40.), Sense::click());
            let res = res.on_hover_cursor(egui::CursorIcon::PointingHand);
            if res.clicked() {
                s.choose(idx);
            }
            let active = idx == s.hero;
            if active || res.hovered() {
                ui.painter().rect_filled(
                    r,
                    8,
                    if active {
                        theme::blend(p.card, p.accent, 44)
                    } else {
                        p.hover
                    },
                );
            }
            let name = champions::display_name(h.id);
            let y = r.center().y;
            icons.draw(
                ui,
                Kind::Champion,
                h.id as i64,
                Rect::from_center_size(pos2(r.left() + 21., y), vec2(30., 30.)),
                &name,
            );
            left(
                ui,
                r.left() + 45.,
                y,
                short(&name, ((r.width() - 94.) / 13.) as usize),
                13.,
                if active { p.accent } else { p.text },
            );
            ui.painter().text(
                pos2(r.right() - 6., y),
                Align2::RIGHT_CENTER,
                format!("{:.1}%", rate(h.wins, h.n)),
                theme::bold(12.),
                p.text_secondary,
            );
            res.on_hover_text(format!("{}   {} 场", name, h.n));
        }
    });
}

fn summary(ui: &Ui, p: &Palette, icons: &mut Icons<'_>, r: Rect, h: &Hero) {
    panel(
        ui,
        r,
        theme::blend(p.card, p.accent, 16),
        theme::blend(p.border, p.accent, 65),
        14,
    );
    let y = r.center().y;
    let name = champions::display_name(h.id);
    icons.draw(
        ui,
        Kind::Champion,
        h.id as i64,
        Rect::from_center_size(pos2(r.left() + 51., y), vec2(64., 64.)),
        &name,
    );
    left(ui, r.left() + 100., y - 12., name, 22., p.text);
    left(
        ui,
        r.left() + 100.,
        y + 16.,
        champions::title(h.id).unwrap_or_default(),
        13.,
        p.text_secondary,
    );
    let step = if r.width() > 620. { 135. } else { 100. };
    for (i, (title, val)) in [
        ("英雄胜率", format!("{:.1}%", rate(h.wins, h.n))),
        ("样本场次", count(h.n)),
    ]
    .iter()
    .enumerate()
    {
        let x = r.right() - step * (1.5 - i as f32);
        center(ui, x, y - 14., title, 12., p.text_secondary);
        center(ui, x, y + 12., val, 21., p.text);
    }
}

fn combo(
    ui: &Ui,
    p: &Palette,
    icons: &mut Icons<'_>,
    r: Rect,
    b: &Build,
    selected: bool,
    hovered: bool,
) {
    let d = data();
    let y = r.center().y;
    let bg = if selected {
        theme::blend(p.card, p.accent, 26)
    } else if hovered {
        p.hover
    } else {
        p.elevated
    };
    panel(ui, r, bg, if selected { p.accent } else { p.border }, 10);
    let width = (r.width() - 176.) / b.ids.len() as f32;
    for (j, id) in b.ids.iter().enumerate() {
        let (name, rarity) = &d.augments[id];
        let x = r.left() + 14. + width * j as f32;
        let sz = if width < 140. { 32. } else { 38. };
        let icon = Rect::from_center_size(pos2(x + sz / 2., y), vec2(sz, sz));
        let tint = rarity_tint(Some(*rarity), p);
        panel(
            ui,
            icon.expand(1.),
            theme::blend(Color32::from_rgb(23, 28, 38), tint, 48),
            tint,
            7,
        );
        icons.draw(ui, Kind::Augment, i64::from(*id), icon, name);
        let max = ((width - sz - 26.) / 14.) as usize;
        if max >= 2 {
            left(ui, x + sz + 9., y - 9., short(name, max), 14., p.text);
            left(
                ui,
                x + sz + 9.,
                y + 11.,
                rarity_label(Some(*rarity)),
                11.,
                if p.card.r() < 128 {
                    tint
                } else {
                    p.text_secondary
                },
            );
        }
        if j + 1 < b.ids.len() {
            center(ui, x + width - 14., y, "+", 16., p.text_secondary);
        }
    }
    let x = r.right() - 55.;
    center(
        ui,
        x - 86.,
        y,
        format!("{:+.2}", b.delta * 100.),
        13.,
        tint(p, b.delta),
    );
    center(
        ui,
        x,
        y - 10.,
        format!("{:.2}%", rate(b.wins, b.n)),
        20.,
        if selected { p.accent } else { p.text },
    );
    center(ui, x, y + 12., format!("{} 场", b.n), 12., p.text_secondary);
}

fn tint(p: &Palette, delta: f64) -> Color32 {
    if delta < 0. {
        Color32::from_rgb(229, 86, 98)
    } else if p.card.r() < 128 {
        Color32::from_rgb(68, 213, 153)
    } else {
        Color32::from_rgb(11, 139, 81)
    }
}
fn equipment(ui: &mut Ui, p: &Palette, icons: &mut Icons<'_>, r: Rect, b: &ResultSet) {
    let d = data();
    panel(ui, r, p.card, p.border, 14);
    left(ui, r.left() + 18., r.top() + 26., "常用成装", 18., p.text);
    let hint = if r.width() > 545. {
        format!(
            "{} 场  ·  红绿数字对比英雄胜率（百分点）  ·  蓝条为出场率",
            b.current.n
        )
    } else {
        "蓝条为出场率".to_owned()
    };
    ui.painter().text(
        pos2(r.right() - 18., r.top() + 26.),
        Align2::RIGHT_CENTER,
        hint,
        theme::font(12.),
        p.text_secondary,
    );
    let step = (r.width() - 24.) / 6.;
    let sz = (r.height() * 0.265).min(step - 10.);
    let y = r.top() + r.height() * 0.425;
    for (idx, entry) in b.gear.iter().enumerate() {
        let id = &entry.id;
        let times = &entry.count.n;
        let x = r.left() + 12. + (idx as f32 + 0.5) * step;
        let rect = Rect::from_center_size(pos2(x, y), vec2(sz, sz));
        let name = &d.items[id];
        icons.draw(ui, Kind::Item, i64::from(*id), rect, name);
        let pct = rate(*times, b.current.n);
        let badge = Rect::from_center_size(pos2(x + sz * 0.38, rect.top() + 3.), vec2(49., 17.));
        ui.painter().rect_filled(badge, 5, p.elevated);
        center(
            ui,
            badge.center().x,
            badge.center().y,
            format!("{:+.2}", entry.delta * 100.),
            11.,
            tint(p, entry.delta),
        );
        center(
            ui,
            x,
            rect.bottom() + 17.,
            short(name, ((step - 6.) / 13.) as usize),
            13.,
            p.text,
        );
        center(
            ui,
            x,
            rect.bottom() + 38.,
            format!("{pct:.1}%"),
            13.,
            p.text_secondary,
        );
        let mut track = Rect::from_center_size(pos2(x, rect.bottom() + 55.), vec2(step * 0.66, 4.));
        ui.painter().rect_filled(track, 2, p.border);
        track.set_width(track.width() * pct as f32 / 100.);
        ui.painter().rect_filled(track, 2, p.accent);
        let hit = Rect::from_min_max(
            pos2(x - step / 2., rect.top()),
            pos2(x + step / 2., r.bottom() - 4.),
        );
        ui.interact(hit, ui.scope_id().with(("gear", idx)), Sense::hover())
            .on_hover_text(format!(
                "{name}   {times} / {} 场    胜率 {:.2}%",
                b.current.n,
                entry.count.rate() * 100.
            ));
    }
}
