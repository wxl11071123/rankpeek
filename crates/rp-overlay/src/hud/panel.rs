//! Shared visual language for the draggable BP view and the narrow live panel.
use super::*;
use egui::{Frame, Margin, RichText, Sense, Stroke, StrokeKind};

const TEXT: Color32 = Color32::from_rgb(244, 236, 220);
const TITLE: Color32 = Color32::from_rgb(226, 195, 132);
const EDGE: Color32 = Color32::from_rgb(63, 58, 48);
const GREEN: Color32 = Color32::from_rgb(143, 216, 168);
const DARK: Color32 = Color32::from_rgb(12, 15, 20);
const INNER: Color32 = Color32::from_rgb(25, 30, 37);
const ACTIVE: Color32 = Color32::from_rgb(49, 42, 31);

fn augment_color(id: u32) -> Color32 {
    catalog()
        .augments
        .get(&id)
        .and_then(|&(_, rarity)| crate::ui::augment_rarity_tint(rarity))
        .unwrap_or(TEXT)
}

fn tile(ui: &Ui, r: Rect, bg: Color32, border: Color32, radius: f32) {
    ui.painter()
        .rect(r, radius, bg, Stroke::new(1., border), StrokeKind::Inside);
}
fn caption(
    ui: &Ui,
    pos: egui::Pos2,
    anchor: Align2,
    label: impl ToString,
    size: f32,
    color: Color32,
) {
    ui.painter()
        .text(pos, anchor, label, FontId::proportional(size), color);
}
fn row(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover())
        .0
}
fn basis(ids: &[u16]) -> String {
    if ids.is_empty() {
        "英雄总体".to_owned()
    } else {
        ids.iter()
            .map(|&id| name(id))
            .collect::<Vec<_>>()
            .join(" + ")
    }
}
fn badge(ui: &Ui, r: Rect, texture: &Option<TextureHandle>, fallback: &str) {
    if let Some(t) = texture {
        egui::Image::new(t)
            .corner_radius(r.width() * 0.16)
            .paint_at(ui, r);
    } else {
        ui.painter()
            .rect_filled(r, 4., Color32::from_rgb(41, 50, 59));
        caption(
            ui,
            r.center(),
            Align2::CENTER_CENTER,
            fallback,
            r.height() * 0.46,
            TITLE,
        );
    }
}
fn frequency_bar(ui: &Ui, rect: Rect, rate: f64) {
    ui.painter()
        .rect_filled(rect, 1., Color32::from_rgb(46, 60, 76));
    let w = rect.width() * rate.clamp(0., 1.) as f32;
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, vec2(w, rect.height())),
        1.,
        BLUE,
    );
}
fn icon(
    cache: &mut HashMap<u32, Option<TextureHandle>>,
    ui: &Ui,
    r: Rect,
    id: u32,
    category: &str,
    label: &str,
) {
    let tex = cache
        .entry(id)
        .or_insert_with(|| icon_for_kind(ui.ctx(), id, category));
    let short = label
        .chars()
        .take(if category == "augment" { 1 } else { 2 })
        .collect::<String>();
    badge(ui, r, tex, &short);
}
impl Hud {
    fn heading(&mut self, ui: &mut Ui, pinned: bool, scale: f32) {
        let p = |x: f32| x * scale;
        let rect = row(ui, p(32.));
        if let Some(hero) = &self.hero {
            let label = rp_recommend::active().champion_name(hero.id);
            let photo = Rect::from_min_size(rect.min, vec2(p(31.), p(31.)));
            badge(
                ui,
                photo,
                &self.portrait,
                &label.chars().take(2).collect::<String>(),
            );
            let x = rect.left() + p(38.);
            caption(
                ui,
                pos2(x, rect.top() + p(8.)),
                Align2::LEFT_CENTER,
                shorten(label, 8),
                p(13.),
                TEXT,
            );
            caption(
                ui,
                pos2(x, rect.top() + p(25.)),
                Align2::LEFT_CENTER,
                format!("英雄胜率 {:.2}%", hero.base.rate() * 100.),
                p(10.),
                MUTED,
            );
        } else {
            caption(
                ui,
                rect.left_center(),
                Align2::LEFT_CENTER,
                "等待英雄",
                p(12.),
                TITLE,
            );
        }
        let track =
            Rect::from_center_size(rect.right_center() - vec2(p(37.), 0.), vec2(p(74.), p(22.)));
        tile(ui, track, DARK, EDGE, p(11.));
        for (i, label) in ["自动", "常驻"].iter().enumerate() {
            let selected = (i == 1) == pinned;
            let seg = Rect::from_center_size(
                track.center() + vec2(p(i as f32 * 34. - 17.), 0.),
                vec2(p(34.), p(16.)),
            );
            if selected {
                ui.painter()
                    .rect_filled(seg, p(8.), if pinned { TITLE } else { GREEN });
            }
            caption(
                ui,
                seg.center(),
                Align2::CENTER_CENTER,
                label,
                p(10.),
                if selected { DARK } else { MUTED },
            );
            if ui
                .interact(seg, ui.scope_id().with(("pin", i)), Sense::click())
                .on_hover_text(if i == 0 {
                    "选牌时或按住 TAB 显示"
                } else {
                    "游戏内始终显示"
                })
                .clicked()
                && !selected
            {
                self.requested_pin = true;
                ui.ctx().request_repaint();
            }
        }
    }
    fn round_tiles(&mut self, ui: &mut Ui, scale: f32, round: Option<usize>) {
        let p = |x: f32| x * scale;
        for y in 0..2 {
            let line = row(ui, p(33.));
            let w = (line.width() - p(8.)) / 3.;
            for x in 0..3 {
                let i = y * 3 + x;
                let r = Rect::from_min_size(
                    line.min + vec2((w + p(4.)) * x as f32, 0.),
                    vec2(w, line.height()),
                );
                let hit = ui.interact(r, ui.scope_id().with(("round", i)), Sense::click());
                let pick = self.rounds.picks[i];
                let active = round == Some(i);
                let missed = pick.is_none()
                    && !self.rounds.offers[i].is_empty()
                    && (self.rounds.capture_round != Some(i) || self.offered.is_empty());
                let selected = active || hit.hovered();
                tile(
                    ui,
                    r,
                    if selected { ACTIVE } else { INNER },
                    if selected {
                        TITLE
                    } else if pick.is_some() {
                        Color32::from_rgb(63, 103, 82)
                    } else {
                        EDGE
                    },
                    p(6.),
                );
                let label = if self.rounds.capture_round == Some(i) && !self.offered.is_empty() {
                    "本轮"
                } else if missed {
                    "待补录"
                } else {
                    "—"
                };
                caption(
                    ui,
                    pos2(r.center().x, r.top() + p(9.)),
                    Align2::CENTER_CENTER,
                    format!("第 {} 轮", i + 1),
                    p(10.),
                    if pick.is_some() { GREEN } else { TITLE },
                );
                caption(
                    ui,
                    pos2(r.center().x, r.top() + p(24.)),
                    Align2::CENTER_CENTER,
                    shorten(pick.map(name).unwrap_or(label), 6),
                    p(10.),
                    if let Some(id) = pick {
                        augment_color(id.into())
                    } else if active {
                        TEXT
                    } else if missed {
                        TITLE
                    } else {
                        MUTED
                    },
                );
                if hit
                    .on_hover_text(pick.map(name).unwrap_or("点选这一轮可补录"))
                    .clicked()
                {
                    self.editing_round = if self.editing_round == Some(i) {
                        None
                    } else {
                        Some(i)
                    };
                }
            }
        }
    }

    pub(super) fn draw_live(&mut self, ui: &mut Ui, pinned: bool) {
        let scale = (ui.available_width() / 248.).clamp(0.5, 3.);
        let p = |x: f32| x * scale;
        let text = |s: &str, size: f32, color| RichText::new(s).size(p(size)).color(color);
        let button = |s: &str, active: bool| {
            egui::Button::new(text(s, 11., if active { TITLE } else { TEXT }))
                .fill(if active { ACTIVE } else { INNER })
                .stroke(Stroke::new(1., EDGE))
                .corner_radius(p(5.))
        };
        let before = self.weights;
        let mut changed = false;
        tile(
            ui,
            ui.max_rect().shrink(0.5),
            Color32::from_rgba_premultiplied(11, 14, 18, 235),
            EDGE,
            p(12.),
        );
        Frame::new()
            .inner_margin(Margin::same(p(10.).round() as i8))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(p(4.), p(5.));
                        ui.spacing_mut().button_padding = vec2(p(5.), p(2.));
                        ui.spacing_mut().interact_size.y = p(20.);
                        ui.visuals_mut().override_text_color = Some(TEXT);
                        self.heading(ui, pinned, scale);
                        ui.horizontal(|ui| {
                            ui.label(text("我的海克斯", 11.5, TITLE).strong());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .add(button(
                                            if self.cards() == 4 {
                                                "四选一 · F6"
                                            } else {
                                                "三选一 · F6"
                                            },
                                            self.cards() == 4,
                                        ))
                                        .on_hover_text("点击或按 F6 切换三张和四张牌")
                                        .clicked()
                                    {
                                        self.toggle_layout();
                                    }
                                },
                            );
                        });
                        {
                            ui.label(text("向左看出场率，向右看胜率", 11., MUTED));
                            ui.spacing_mut().slider_width = p(95.);
                            let augment = ui.add(
                                egui::Slider::new(&mut self.weights.augment, 0..=100)
                                    .suffix("%")
                                    .text("海克斯"),
                            );
                            #[cfg(test)]
                            ui.ctx().data_mut(|m| {
                                m.insert_temp(
                                    egui::Id::unique(("haidou-test-weight", "augment")),
                                    augment.rect,
                                )
                            });
                            changed |= augment.changed();
                            let item = ui.add(
                                egui::Slider::new(&mut self.weights.item, 0..=100)
                                    .suffix("%")
                                    .text("装备"),
                            );
                            #[cfg(test)]
                            ui.ctx().data_mut(|m| {
                                m.insert_temp(
                                    egui::Id::unique(("haidou-test-weight", "item")),
                                    item.rect,
                                )
                            });
                            changed |= item.changed();
                        }
                        let round = self.editing_round.or(self.rounds.capture_round);
                        self.round_tiles(ui, scale, round);
                        if let Some(slot) = round {
                            let offered = self.rounds.offers[slot].clone();
                            if !offered.is_empty() {
                                let columns = if offered.len() == 4 { 2 } else { 3 };
                                for (group_index, group) in offered.chunks(columns).enumerate() {
                                    let band = row(ui, p(if columns == 2 { 24. } else { 51. }));
                                    let width = (band.width() - p(4.) * (columns - 1) as f32)
                                        / columns as f32;
                                    for (i, &id) in group.iter().enumerate() {
                                        let r = Rect::from_min_size(
                                            band.min + vec2(i as f32 * (width + p(4.)), 0.),
                                            vec2(width, band.height()),
                                        );
                                        let checked = self.rounds.picks[slot] == Some(id);
                                        let response = ui.interact(
                                            r,
                                            ui.scope_id().with(("candidate", slot, group_index, i)),
                                            Sense::click(),
                                        );
                                        #[cfg(test)]
                                        ui.ctx().data_mut(|m| {
                                            m.insert_temp(
                                                egui::Id::unique(("haidou-test-card", id)),
                                                r.center(),
                                            )
                                        });
                                        tile(
                                            ui,
                                            r,
                                            if checked { ACTIVE } else { INNER },
                                            if checked || response.hovered() {
                                                TITLE
                                            } else {
                                                EDGE
                                            },
                                            p(6.),
                                        );
                                        if id == 0 {
                                            caption(
                                                ui,
                                                r.center(),
                                                Align2::CENTER_CENTER,
                                                "识别中",
                                                p(10.),
                                                MUTED,
                                            );
                                            continue;
                                        }
                                        let (photo, at, anchor) = if columns == 2 {
                                            (
                                                Rect::from_center_size(
                                                    r.left_center() + vec2(p(14.), 0.),
                                                    vec2(p(18.), p(18.)),
                                                ),
                                                r.left_center() + vec2(p(27.), 0.),
                                                Align2::LEFT_CENTER,
                                            )
                                        } else {
                                            (
                                                Rect::from_center_size(
                                                    r.center_top() + vec2(0., p(17.)),
                                                    vec2(p(26.), p(26.)),
                                                ),
                                                r.center_bottom() - vec2(0., p(11.)),
                                                Align2::CENTER_CENTER,
                                            )
                                        };
                                        icon(
                                            &mut self.augment_icons,
                                            ui,
                                            photo,
                                            id.into(),
                                            "augment",
                                            name(id),
                                        );
                                        caption(
                                            ui,
                                            at,
                                            anchor,
                                            shorten(name(id), if columns == 2 { 7 } else { 6 }),
                                            p(10.5),
                                            augment_color(id.into()),
                                        );
                                        if response.on_hover_text(name(id)).clicked() {
                                            changed |= self.pick(slot, Some(id));
                                        }
                                    }
                                }
                            }
                            ui.horizontal(|ui| {
                                egui::ComboBox::from_id_salt(("legacy-manual", slot))
                                    .selected_text(text(
                                        &format!("补录第 {} 轮", slot + 1),
                                        11.,
                                        TITLE,
                                    ))
                                    .width(p(112.))
                                    .height(p(175.))
                                    .show_ui(ui, |ui| {
                                        for &(id, label) in manual_names() {
                                            if !self.rounds.picks.contains(&Some(id))
                                                && ui
                                                    .selectable_label(
                                                        false,
                                                        text(label, 11., augment_color(id.into())),
                                                    )
                                                    .clicked()
                                            {
                                                changed |= self.pick(slot, Some(id));
                                            }
                                        }
                                    });
                                if self.rounds.picks[slot].is_some() {
                                    if ui.add(button("清除本轮", false)).clicked() {
                                        changed |= self.pick(slot, None);
                                    }
                                } else if !offered.is_empty() {
                                    ui.label(text("点上方图标记录", 10., MUTED));
                                }
                            });
                        } else {
                            ui.label(text("点轮次补录，按住 TAB 查看", 11., MUTED));
                        }
                        let weights_changed = self.weights != before;
                        if changed || weights_changed {
                            self.refresh();
                            if changed {
                                ui.ctx().request_repaint();
                            }
                        }
                        if weights_changed {
                            self.save_weights = true;
                        }
                        if self.save_weights && !ui.input(|i| i.pointer.any_down()) {
                            if let Some(s) = &self.spec {
                                write_pref("live-weights.json", (s.weights, self.weights));
                            }
                            self.save_weights = false;
                        }
                        self.suggestions(ui, scale);
                    });
            });
    }
    fn suggestions(&mut self, ui: &mut Ui, scale: f32) {
        let p = |x: f32| x * scale;
        let Some(r) = self.result.as_ref() else {
            ui.label("等待英雄数据");
            return;
        };
        let line = row(ui, p(24.));
        let fallback = r.core.len() != self.selected.len();
        let used = basis(&r.core);
        let main = if fallback {
            "核心胜率"
        } else if r.core.is_empty() {
            "英雄胜率"
        } else {
            "搭配胜率"
        };
        tile(ui, line, ACTIVE, EDGE, p(5.));
        caption(
            ui,
            line.left_center() + vec2(p(6.), 0.),
            Align2::LEFT_CENTER,
            format!("{main}  {:.2}%", r.current.rate() * 100.),
            p(11.5),
            TITLE,
        );
        caption(
            ui,
            line.right_center() - vec2(p(6.), 0.),
            Align2::RIGHT_CENTER,
            format!("{} 场", r.current.n),
            p(10.5),
            TEXT,
        );
        ui.interact(line, ui.scope_id().with("basis"), Sense::hover())
            .on_hover_text(format!("装备参考 · {used}"));
        if fallback || r.candidate_core != r.core {
            ui.label(
                RichText::new(format!(
                    "装备参考 {}  ·  搭配参考 {}",
                    shorten(&used, 7),
                    shorten(&basis(&r.candidate_core), 7)
                ))
                .color(MUTED)
                .size(p(10.)),
            );
        }
        let head = row(ui, p(16.));
        caption(
            ui,
            head.left_center(),
            Align2::LEFT_CENTER,
            "推荐海克斯",
            p(11.5),
            TITLE,
        );
        caption(
            ui,
            head.right_center() - vec2(p(56.), 0.),
            Align2::RIGHT_CENTER,
            "胜率",
            p(10.),
            MUTED,
        );
        caption(
            ui,
            head.right_center(),
            Align2::RIGHT_CENTER,
            "比英雄均值",
            p(10.),
            MUTED,
        );
        for e in r.candidates.iter().take(5) {
            let l = row(ui, p(21.));
            let title = name(e.id as u16);
            let img =
                Rect::from_center_size(l.left_center() + vec2(p(10.), 0.), vec2(p(19.), p(19.)));
            icon(&mut self.augment_icons, ui, img, e.id, "augment", title);
            caption(
                ui,
                l.left_center() + vec2(p(25.), 0.),
                Align2::LEFT_CENTER,
                if !self.selected.is_empty() && e.basis.is_empty() {
                    format!("单·{}", shorten(title, 6))
                } else {
                    shorten(title, 9)
                },
                p(11.),
                augment_color(e.id),
            );
            let enough = e.count.n >= LIVE_MIN_SAMPLES;
            let rate_color = if !enough {
                MUTED
            } else if (e.delta * 10_000.).round() == 0. {
                TEXT
            } else {
                delta(e.delta)
            };
            caption(
                ui,
                l.right_center() - vec2(p(56.), 0.),
                Align2::RIGHT_CENTER,
                if enough {
                    format!("{:.2}%", e.count.rate() * 100.)
                } else {
                    "样本不足".to_owned()
                },
                if enough { p(11.5) } else { p(10.) },
                rate_color,
            );
            caption(
                ui,
                l.right_center(),
                Align2::RIGHT_CENTER,
                if enough {
                    format!("{:+.2}", e.delta * 100.)
                } else {
                    "—".to_owned()
                },
                p(11.5),
                rate_color,
            );
            ui.interact(l, ui.scope_id().with(("next", e.id)), Sense::hover())
                .on_hover_text(format!(
                    "{title} · {} 场\n比{} {:+.2} 个百分点",
                    e.count.n,
                    "英雄",
                    e.delta * 100.
                ));
        }
        if r.candidates.is_empty() {
            ui.label(RichText::new("暂无更多搭配").size(p(11.)).color(MUTED));
        }
        let head = row(ui, p(17.));
        caption(
            ui,
            head.left_center(),
            Align2::LEFT_CENTER,
            "装备推荐",
            p(11.5),
            TITLE,
        );
        caption(
            ui,
            head.right_center(),
            Align2::RIGHT_CENTER,
            "较英雄胜率 · 蓝条为出场率",
            p(10.),
            MUTED,
        );
        let line = row(ui, p(49.));
        let w = (line.width() - p(20.)) / 6.;
        for i in 0..6 {
            let rect = Rect::from_min_size(
                line.min + vec2(i as f32 * (w + p(4.)), 0.),
                vec2(w, line.height()),
            );
            let img =
                Rect::from_center_size(rect.center_top() + vec2(0., p(15.)), vec2(p(30.), p(30.)));
            let Some(e) = r.gear.get(i) else {
                tile(ui, img, INNER, EDGE, p(5.));
                continue;
            };
            let item = catalog()
                .items
                .get(&e.id)
                .map(String::as_str)
                .unwrap_or("未知装备");
            icon(&mut self.icons, ui, img, e.id, "item", item);
            caption(
                ui,
                rect.center_bottom() - vec2(0., p(11.)),
                Align2::CENTER_CENTER,
                format!("{:+.1}", e.delta * 100.),
                p(10.),
                delta(e.delta),
            );
            frequency_bar(
                ui,
                Rect::from_min_size(
                    rect.left_bottom() + vec2(p(1.), -p(3.)),
                    vec2(w - p(2.), p(2.5)),
                ),
                e.frequency,
            );
            ui.interact(rect, ui.scope_id().with(("equipment", i)), Sense::hover())
                .on_hover_text(format!(
                    "{item} · 出场 {:.1}% · 胜率 {:.2}%\n较英雄总体 {:+.2} 个百分点 · {} 场",
                    e.frequency * 100.,
                    e.count.rate() * 100.,
                    e.delta * 100.,
                    e.count.n
                ));
        }
    }
}
mod bp;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recommendation_rows_show_rarity_and_hero_relative_rates() {
        let hero = rp_recommend::bundled().hero(22).unwrap();
        let mut result = hero.recommend(&[], Weights::default());
        result.candidates.truncate(4);
        let mut labels = Vec::new();
        for (i, entry) in result.candidates.iter_mut().enumerate() {
            if i < 3 {
                let (&id, (label, _)) = catalog()
                    .augments
                    .iter()
                    .find(|(_, (_, tier))| *tier == i as u8)
                    .unwrap();
                entry.id = id;
                labels.push(shorten(label, 9));
            }
            let (n, w) = [(100, 73), (100, 37), (100, 50), (5, 5)][i];
            entry.count = rp_recommend::Count { n, w };
            entry.delta = entry.count.rate() - 0.5;
        }
        let mut hud = Hud {
            result: Some(result),
            ..Default::default()
        };
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            hud.suggestions(ui, 1.);
        });
        out.textures_delta.clear();
        let has_color = |label: &str, color: Color32| {
            out.shapes.iter().any(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    t.override_text_color
                        .unwrap_or(t.galley.job.sections[0].format.color)
                        == color
                }
                _ => false,
            })
        };
        for (tier, label) in labels.iter().enumerate() {
            assert!(
                has_color(label, crate::ui::augment_rarity_tint(tier as u8).unwrap()),
                "{label}"
            );
        }
        assert!(has_color("73.00%", delta(0.23)));
        assert!(has_color("37.00%", delta(-0.13)));
        assert!(has_color("50.00%", TEXT));
        assert!(has_color("样本不足", MUTED));
    }
}
