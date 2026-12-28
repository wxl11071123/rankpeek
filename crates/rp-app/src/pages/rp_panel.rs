//! Shared RP tab. Selection belongs to the open match, never to a global player.
use super::match_history::{player_display_name, sea_player};
use crate::{
    asset_cache::AssetCache,
    asset_local::Kind,
    theme::{self, Palette},
};
use egui::{pos2, vec2, Align2, Color32, Rect, Sense, Shape, Stroke, Ui};
use rp_business::legacy_frontend::{format_rp_score, RpPlayerIndex};
use rp_client::bp_strength::{SeaGame, SeaPlayer};
use rp_store::MatchDetail;
use std::collections::HashSet;

struct Card {
    id: i64,
    win: bool,
    hero: Option<i64>,
    score: String,
    active: bool,
    color: Color32,
    name: String,
}
fn color(id: u64, dark: bool) -> Color32 {
    let (r, g, b) = [
        (255, 77, 109),
        (255, 209, 102),
        (76, 201, 240),
        (122, 229, 130),
        (199, 125, 255),
        (58, 134, 255),
        (247, 37, 133),
        (255, 140, 66),
        (255, 61, 203),
        (214, 255, 77),
    ][(id.saturating_sub(1) % 10) as usize];
    let c = Color32::from_rgb(r, g, b);
    if dark {
        c
    } else {
        theme::blend(c, Color32::BLACK, 89)
    }
}

fn heading(ui: &mut Ui, p: &Palette, title: &str, help: &str, badge: Option<&str>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.;
        ui.label(
            egui::RichText::new(title)
                .font(theme::bold(15.))
                .color(p.text),
        );
        let (r, resp) = ui.allocate_exact_size(vec2(17., 17.), Sense::hover());
        ui.painter()
            .circle_stroke(r.center(), 7., Stroke::new(1., p.text_secondary));
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            "i",
            theme::bold(11.),
            p.text_secondary,
        );
        resp.on_hover_text(help);
        if let Some(text) = badge {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::Frame::new()
                    .fill(theme::blend(p.card, p.accent, 32))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(9, 4))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(text)
                                .font(theme::bold(12.))
                                .color(p.accent),
                        );
                    });
            });
        }
    });
    ui.add_space(5.);
}

fn cards(ui: &mut Ui, p: &Palette, cache: &mut AssetCache, list: &[Card]) -> Option<i64> {
    let width = ui.available_width();
    let stack = width < 520.;
    let group = if stack { width } else { (width - 14.) / 2. };
    let w = (group - 32.) / 5.;
    let (area, _) =
        ui.allocate_exact_size(vec2(width, if stack { 204. } else { 98. }), Sense::hover());
    let mut clicked = None;
    for (index, win) in [true, false].into_iter().enumerate() {
        let origin = area.min
            + if index == 0 {
                vec2(0., 0.)
            } else if stack {
                vec2(0., 106.)
            } else {
                vec2(group + 14., 0.)
            };
        ui.painter().text(
            origin,
            Align2::LEFT_TOP,
            if win { "胜方" } else { "负方" },
            theme::bold(12.),
            p.text_secondary,
        );
        for (n, c) in list.iter().filter(|c| c.win == win).take(5).enumerate() {
            let r = Rect::from_min_size(origin + vec2(n as f32 * (w + 8.), 22.), vec2(w, 72.));
            let a = ui
                .interact(r, ui.scope_id().with(("rp-card", c.id)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if a.clicked() {
                clicked = Some(c.id);
            }
            let paint = ui.painter();
            let fill = if c.active {
                theme::blend(p.card, c.color, 24)
            } else if a.hovered() {
                p.hover
            } else {
                p.card
            };
            paint.rect(
                r,
                8.,
                fill,
                Stroke::new(
                    1.,
                    if c.active || a.hovered() {
                        c.color
                    } else {
                        p.border
                    },
                ),
                egui::StrokeKind::Inside,
            );
            let avatar = Rect::from_center_size(r.center_top() + vec2(0., 24.), vec2(32., 32.));
            if let Some(tex) = c
                .hero
                .and_then(|id| cache.get_by_id(ui.ctx(), Kind::Champion, id))
            {
                egui::Image::new(&tex).corner_radius(7).paint_at(ui, avatar);
            } else {
                paint.rect_filled(avatar, 7., p.elevated);
                paint.text(
                    avatar.center(),
                    Align2::CENTER_CENTER,
                    c.hero
                        .map(|id| {
                            crate::champions::display_name(id as u64)
                                .chars()
                                .take(2)
                                .collect::<String>()
                        })
                        .unwrap_or_default(),
                    theme::font(11.),
                    p.text,
                );
            }
            paint.text(
                r.center_top() + vec2(0., 55.),
                Align2::CENTER_CENTER,
                &c.score,
                theme::bold(13.),
                c.color,
            );
            if c.active {
                let ctr = r.right_top() + vec2(-12., 12.);
                paint.circle_filled(ctr, 8., c.color);
                paint.add(Shape::line(
                    vec![
                        ctr + vec2(-4., 0.),
                        ctr + vec2(-1., 3.),
                        ctr + vec2(4., -3.),
                    ],
                    Stroke::new(
                        1.6,
                        if ui.visuals().dark_mode {
                            Color32::BLACK
                        } else {
                            Color32::WHITE
                        },
                    ),
                ));
            }
            a.on_hover_text(&c.name);
        }
    }
    clicked
}

fn domain(scores: impl Iterator<Item = f64>) -> (f64, f64, Vec<f64>) {
    let (lo, hi) = scores.fold((5_f64, 5_f64), |(l, h), v| (l.min(v), h.max(v)));
    let lo = ((lo - 0.5) * 2.).floor().max(0.) / 2.;
    let hi = ((hi + 0.5) * 2.).ceil().min(20.) / 2.;
    let mut ticks = vec![lo, ((lo + hi) * 5.).round() / 10., 5., hi];
    ticks.sort_by(f64::total_cmp);
    ticks.dedup();
    (lo, hi, ticks)
}

pub(super) fn ranked(
    ui: &mut Ui,
    p: &Palette,
    cache: &mut AssetCache,
    detail: &MatchDetail,
    players: &[RpPlayerIndex],
    minutes: u32,
    selected: &mut HashSet<u64>,
) {
    let dark = ui.visuals().dark_mode;
    heading(
        ui,
        p,
        "RP指数",
        "RP 使用经济、等级、CS、击杀参与、死亡、关键资源、视野计算。\n点击头像可同时对比多名玩家。",
        players.iter().find_map(|q| q.trend_label.as_deref()),
    );
    let list: Vec<_> = players
        .iter()
        .map(|q| {
            let id = q.participant_id as i64;
            let row = detail.participants.iter().find(|r| r.participant_id == id);
            Card {
                id,
                win: q
                    .win
                    .or_else(|| row.and_then(|r| r.win))
                    .unwrap_or(detail.winning_team == Some(q.team_id as i64)),
                hero: q.champion_id.or_else(|| row.and_then(|r| r.champion_id)),
                score: format_rp_score(Some(q.final_score)),
                color: color(q.participant_id, dark),
                active: selected.contains(&q.participant_id),
                name: row
                    .map(player_display_name)
                    .unwrap_or_else(|| format!("玩家 {id}")),
            }
        })
        .collect();
    if let Some(id) = cards(ui, p, cache, &list).map(|v| v as u64) {
        if !selected.remove(&id) {
            selected.insert(id);
        }
        ui.ctx().request_repaint();
    }
    let series: Vec<_> = players
        .iter()
        .filter(|q| selected.contains(&q.participant_id))
        .collect();
    if series.is_empty() {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 110.), Sense::hover());
        ui.painter().text(
            r.center(),
            Align2::CENTER_CENTER,
            "选择玩家查看 RP 曲线",
            theme::font(13.),
            p.text_secondary,
        );
        return;
    }
    let width = ui.available_width();
    let (r, resp) =
        ui.allocate_exact_size(vec2(width, (width * 220. / 680.).max(220.)), Sense::hover());
    let chart = Rect::from_min_max(r.min + vec2(38., 15.), r.max - vec2(22., 30.));
    let painter = ui.painter();
    let (lo, hi, ticks) = domain(
        series
            .iter()
            .flat_map(|q| q.points.iter().map(|pt| pt.score)),
    );
    let x =
        |minute: f64| chart.left() + chart.width() * (minute / f64::from(minutes.max(1))) as f32;
    let y = |v: f64| chart.bottom() - chart.height() * ((v - lo) / (hi - lo)) as f32;
    for t in ticks {
        let col = if t == 5. {
            theme::blend(p.border, p.text, 70)
        } else {
            p.border
        };
        painter.hline(chart.x_range(), y(t), Stroke::new(1., col));
        painter.text(
            pos2(chart.left() - 8., y(t)),
            Align2::RIGHT_CENTER,
            format_rp_score(Some(t)),
            theme::font(11.),
            p.text_secondary,
        );
    }
    for i in 0..5 {
        let time = minutes * 15 * i;
        let xx = x(time as f64 / 60.);
        painter.vline(xx, chart.y_range(), Stroke::new(1., p.border_subtle));
        painter.text(
            pos2(xx, chart.bottom() + 16.),
            Align2::CENTER_CENTER,
            format!("{:02}:{:02}", time / 60, time % 60),
            theme::font(11.),
            p.text_secondary,
        );
    }
    let mut hit = None;
    let mut nearest = 9_f32;
    for q in &series {
        let c = color(q.participant_id, dark);
        let points = q
            .points
            .iter()
            .map(|pt| {
                let at = pos2(x(pt.timestamp / 60000.), y(pt.score));
                if let Some(ptr) = resp.hover_pos() {
                    let dist = ptr.distance(at);
                    if dist < nearest {
                        nearest = dist;
                        hit = Some(pt.minute);
                    }
                }
                at
            })
            .collect::<Vec<_>>();
        painter.add(Shape::line(points, Stroke::new(2.2, c)));
    }
    if let Some(minute) = hit {
        let xx = x(f64::from(minute));
        painter.vline(xx, chart.y_range(), Stroke::new(1., p.text_secondary));
        let mut rows = Vec::new();
        for q in series {
            if let Some(pt) = q.points.iter().find(|pt| pt.minute == minute) {
                let c = color(q.participant_id, dark);
                painter.circle(pos2(xx, y(pt.score)), 4., c, Stroke::new(1.5, p.card));
                rows.push((pt.score, c, q.participant_id));
            }
        }
        rows.sort_by(|a, b| b.0.total_cmp(&a.0));
        resp.on_hover_ui_at_pointer(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            ui.strong(format!("{minute:02}:00"));
            for (score, c, id) in rows {
                ui.horizontal(|ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(10., 10.), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 4., c);
                    if let Some(card) = list.iter().find(|v| v.id == id as i64) {
                        ui.label(&card.name);
                    }
                    ui.colored_label(c, format_rp_score(Some(score)));
                });
            }
        });
    }
}

pub(super) fn sea(
    ui: &mut Ui,
    p: &Palette,
    cache: &mut AssetCache,
    detail: &MatchDetail,
    game: Option<&SeaGame>,
    current: Option<i64>,
    selected: &mut Option<i64>,
) {
    let Some(game) = game else {
        ui.label(
            egui::RichText::new("这场对局暂缺有效的海斗评分数据，无法对比。")
                .color(p.text_secondary),
        );
        return;
    };
    let players: Vec<_> = detail
        .participants
        .iter()
        .filter_map(|q| Some((q, sea_player(game, q)?)))
        .collect();
    let Some((first, _)) = players.first() else {
        return;
    };
    let id = selected
        .or(current)
        .filter(|id| players.iter().any(|(q, _)| q.participant_id == *id))
        .unwrap_or(first.participant_id);
    heading(ui,p,"海斗 RP 指数","点击头像切换玩家。对比仅用于解释本场表现，不参与评分。\n伤害转化为伤害占比除以经济占比，参团率为参与击杀占团队击杀比例。",Some("16.24  ·  艾欧尼亚"));
    let list: Vec<_> = players
        .iter()
        .map(|(q, s)| Card {
            id: q.participant_id,
            hero: Some(s.champion_id),
            win: s.win,
            score: format!("{:.1}", s.score()),
            active: q.participant_id == id,
            color: if q.participant_id == id {
                p.accent
            } else {
                p.text
            },
            name: player_display_name(q),
        })
        .collect();
    if let Some(new) = cards(ui, p, cache, &list) {
        *selected = Some(new);
        ui.ctx().request_repaint();
    }
    let Some((q, s)) = players.into_iter().find(|(q, _)| q.participant_id == id) else {
        return;
    };
    ui.add_space(5.);
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.;
        let champion = crate::champions::display_name(s.champion_id as u64);
        ui.label(
            egui::RichText::new(format!("{}   ·   {}", champion, player_display_name(q)))
                .font(theme::bold(14.))
                .color(p.text),
        );
        ui.label(
            egui::RichText::new(format!("RP {:.1}", s.score()))
                .font(theme::bold(14.))
                .color(p.accent),
        );
        ui.label(
            egui::RichText::new(format!(
                "对比同英雄{}均值",
                if s.win { "胜局" } else { "败局" }
            ))
            .font(theme::font(12.))
            .color(p.text_secondary),
        );
    });
    ui.add_space(6.);
    let w = ui.available_width();
    let stacked = w < 675.;
    let (r, _) = ui.allocate_exact_size(vec2(w, if stacked { 590. } else { 304. }), Sense::hover());
    let mut chart = r;
    let mut table = r;
    if stacked {
        chart.max.y = r.top() + 276.;
        table.min.y = chart.bottom() + 10.;
    } else {
        chart.max.x = r.left() + w * 0.43;
        table.min.x = chart.right() + 12.;
    }
    radar(ui, p, chart, s);
    metrics(ui, p, table, s);
    ui.label(
        egui::RichText::new(
            "百分比的差值单位为百分点，死亡越少越好。团队总量为零时显示 —，该项不参与雷达对比。",
        )
        .font(theme::font(11.))
        .color(p.text_secondary),
    );
}

const AXES: [(&str, &[usize], f32); 7] = [
    ("输出表现", &[0], 1.),
    ("伤害转化", &[2], 1.),
    ("团队参与", &[3], 1.),
    ("生存能力", &[4, 10], -1.),
    ("承伤表现", &[5, 6], 1.),
    ("控制贡献", &[7], 1.),
    ("保护贡献", &[8, 9], 1.),
];
fn radial(s: &SeaPlayer, indices: &[usize], sign: f32) -> Option<f32> {
    let mut total = 0.;
    let mut count = 0;
    for &i in indices {
        if let Some(c) = s.comparison[i] {
            total += f32::from(c.z_thousandths);
            count += 1;
        }
    }
    (count > 0).then(|| 0.5 + sign * total / (6000. * count as f32))
}
fn radar(ui: &mut Ui, p: &Palette, r: Rect, s: &SeaPlayer) {
    let paint = ui.painter();
    let center = r.center() - vec2(0., 10.);
    let radius = (r.width() * 0.5 - 55.).min(r.height() * 0.5 - 38.);
    let at = |i: usize, t: f32| {
        center
            + egui::Vec2::angled(
                i as f32 * std::f32::consts::TAU / 7. - std::f32::consts::FRAC_PI_2,
            ) * (t * radius)
    };
    let reference = theme::blend(p.text_secondary, p.gold, 165);
    for ring in 1..=4 {
        let points = (0..7).map(|i| at(i, ring as f32 / 4.)).collect();
        let stroke = if ring == 2 {
            Stroke::new(1.6, reference)
        } else {
            Stroke::new(1., p.border)
        };
        paint.add(Shape::closed_line(points, stroke));
    }
    let values = AXES.map(|(_, indices, sign)| radial(s, indices, sign));
    for (i, (label, _, _)) in AXES.iter().enumerate() {
        let j = (i + 1) % 7;
        paint.line_segment([center, at(i, 1.)], Stroke::new(1., p.border));
        let offset = at(i, 1.) - center;
        let loc = at(i, 1.)
            + vec2(
                if i == 0 { 0. } else { offset.x.signum() * 26. },
                offset.y / radius * 14.,
            );
        paint.text(
            loc,
            Align2::CENTER_CENTER,
            if values[i].is_some() {
                label.to_string()
            } else {
                format!("{label} —")
            },
            theme::bold(12.),
            p.text,
        );
        if let (Some(a), Some(b)) = (values[i], values[j]) {
            let edge = [at(i, a), at(j, b)];
            paint.add(Shape::convex_polygon(
                vec![center, edge[0], edge[1]],
                p.accent.gamma_multiply(0.20),
                Stroke::NONE,
            ));
            paint.line_segment(edge, Stroke::new(2., p.accent));
        }
    }
    for (i, t) in values.iter().enumerate() {
        if let Some(t) = t {
            paint.circle_filled(at(i, *t), 3.3, p.accent);
        }
    }
    for (dx, label, c) in [(-54., "本场", p.accent), (13., "同类均值", reference)] {
        let loc = r.center_bottom() + vec2(dx, -10.);
        paint.circle_filled(loc, 4., c);
        paint.text(
            loc + vec2(9., 0.),
            Align2::LEFT_CENTER,
            label,
            theme::font(12.),
            p.text_secondary,
        );
    }
    ui.interact(r,ui.scope_id().with("rp-radar"),Sense::hover()).on_hover_text("金色中圈为同英雄、同胜负的均值。越向外，此项表现越高。\n按各指标标准差缩放，内外边界为 ±3 个标准差。\n生存综合每分钟死亡与阵亡时间，承伤综合承伤与减伤，保护综合对队友的治疗与护盾。");
}
fn metrics(ui: &Ui, p: &Palette, r: Rect, s: &SeaPlayer) {
    let paint = ui.painter();
    for (i, name) in ["指标", "本场", "同类均值", "差值"].iter().enumerate() {
        let x = [
            r.left() + 8.,
            r.left() + r.width() * 0.53,
            r.left() + r.width() * 0.76,
            r.right() - 10.,
        ][i];
        paint.text(
            pos2(x, r.top() + 12.),
            if i == 0 {
                Align2::LEFT_CENTER
            } else {
                Align2::RIGHT_CENTER
            },
            name,
            theme::bold(12.),
            p.text_secondary,
        );
    }
    paint.hline(r.x_range(), r.top() + 24., Stroke::new(1., p.border));
    for (i, label) in [
        "伤害占比",
        "经济占比",
        "伤害转化",
        "参团率",
        "每分钟死亡",
        "阵亡时间占比",
        "承伤占比",
        "减伤占比",
        "控制占比",
        "队友治疗占比",
        "队友护盾占比",
    ]
    .iter()
    .enumerate()
    {
        let index = [0, 1, 2, 3, 4, 10, 5, 6, 7, 8, 9][i];
        let y = r.top() + 37. + 25. * i as f32;
        if i % 2 == 0 {
            paint.rect_filled(
                Rect::from_center_size(pos2(r.center().x, y), vec2(r.width(), 24.)),
                4.,
                theme::blend(p.card, p.text, 7),
            );
        }
        paint.text(
            pos2(r.left() + 8., y),
            Align2::LEFT_CENTER,
            label,
            theme::font(12.),
            p.text,
        );
        let mut data = ["—".to_owned(), "—".to_owned(), "—".to_owned()];
        let mut ink = p.text_secondary;
        if let Some(c) = s.comparison[index] {
            let scale = if index == 4 { 1e6 } else { 1e4 };
            let unit = if index == 4 { "" } else { "%" };
            let a = f64::from(c.actual_millionths) / scale;
            let b = f64::from(c.mean_millionths) / scale;
            let d = a - b;
            data = [
                format!("{a:.2}{unit}"),
                format!("{b:.2}{unit}"),
                if d.abs() < 0.005 {
                    "0.00".to_owned()
                } else {
                    format!("{d:+.2}")
                },
            ];
            if index != 1 && d.abs() >= 0.005 {
                ink = if (d > 0.) != matches!(index, 4 | 10) {
                    p.success
                } else {
                    p.error
                };
            }
        }
        for (j, x) in [
            r.left() + r.width() * 0.53,
            r.left() + r.width() * 0.76,
            r.right() - 10.,
        ]
        .iter()
        .enumerate()
        {
            paint.text(
                pos2(*x, y),
                Align2::RIGHT_CENTER,
                &data[j],
                theme::bold(12.),
                [p.text, p.text_secondary, ink][j],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_domain_anchors_five_and_tracks_selection() {
        assert_eq!(
            domain([4.2, 7.3].into_iter()),
            (3.5, 8., vec![3.5, 5., 5.8, 8.])
        );
        assert_eq!(domain([0., 10.].into_iter()), (0., 10., vec![0., 5., 10.]));
        assert_eq!(domain([5.].into_iter()), (4.5, 5.5, vec![4.5, 5., 5.5]));
    }
}
