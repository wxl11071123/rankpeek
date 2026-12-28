use super::super::Action;
use crate::theme::{self, Palette};
use egui::{self, pos2, vec2, Align2, Color32, Rect, RichText, Sense, Ui};
use rp_client::bp_strength::{
    self,
    level::{Analysis, LABELS},
    Rating,
};
use rp_core::client::ClientSnapshot;
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};
mod card;
mod visuals;
#[derive(Default)]
struct Slot {
    key: String,
    start: Option<Instant>,
    pending: Option<mpsc::Receiver<Option<Rating>>>,
    data: Option<Rating>,
}
#[derive(Default)]
pub(crate) struct Sea {
    account: Option<(u16, String)>,
    mine: Slot,
    other: Slot,
    pub active: bool,
    art: visuals::Artwork,
    hide: bool,
    preview: Option<egui::TextureHandle>,
    image: Option<image::RgbaImage>,
    rx: Option<mpsc::Receiver<image::RgbaImage>>,
}
#[derive(Default)]
pub(crate) struct Badge {
    pub(crate) recent: std::sync::Arc<[std::sync::Arc<bp_strength::SeaGame>]>,
    pub(crate) text: String,
    mine: bool,
}
fn top(p: f64) -> String {
    let x = 100. - p;
    if x < 1. {
        format!("前 {x:.2}%")
    } else if !(10.0..=99.0).contains(&x) {
        format!("前 {x:.1}%")
    } else {
        format!("前 {:.0}%", x.round())
    }
}
fn public(p: f64) -> String {
    if p < 35. {
        "比较遗憾".into()
    } else if p <= 45. {
        "中规中矩".into()
    } else {
        top(p)
    }
}
impl Badge {
    pub(crate) fn game(
        &self,
        match_id: &str,
        who: &str,
    ) -> Option<std::sync::Arc<bp_strength::SeaGame>> {
        let id = match_id.parse::<i64>().ok()?;
        self.recent
            .iter()
            .find(|g| g.id == id && g.player(who).is_some())
            .cloned()
    }
    pub(crate) fn paint(&self, ui: &mut Ui, p: &Palette, area: Rect, actions: &mut Vec<Action>) {
        let rect = Rect::from_min_size(
            pos2(area.right() - 155., area.bottom() - 26.),
            vec2(155., 24.),
        );
        let color = if self.mine {
            p.accent
        } else {
            p.text_secondary
        };
        ui.painter()
            .rect_filled(rect, 6., theme::blend(p.card, color, 22));
        ui.painter().text(
            rect.left_center() + vec2(8., 0.),
            Align2::LEFT_CENTER,
            "海斗水平",
            theme::font(12.),
            p.text_secondary,
        );
        ui.painter().text(
            rect.right_center() - vec2(8., 0.),
            Align2::RIGHT_CENTER,
            format!("{}{}", self.text, if self.mine { " ›" } else { "" }),
            theme::bold(13.),
            color,
        );
        if self.mine
            && ui
                .interact(rect, ui.scope_id().with("my-sea"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("查看我的海斗数据分析")
                .clicked()
        {
            actions.push(Action::SeaAnalysis);
        }
    }
}
impl Sea {
    pub(super) fn initial() -> Self {
        Self {
            active: std::env::var("RANKPEEK_PAGE").as_deref() == Ok("sea-analysis"),
            ..Default::default()
        }
    }
    pub(crate) fn reset_account(&mut self, s: &ClientSnapshot) {
        let key = s
            .summoner
            .as_ref()
            .filter(|m| !m.puuid.is_empty() && s.state.is_connected())
            .map(|m| (s.port.unwrap_or_default(), m.puuid.clone()));
        if self.account != key {
            *self = Self {
                account: key,
                active: self.active,
                ..Default::default()
            };
        }
    }
    pub(crate) fn badge(
        &mut self,
        ctx: &egui::Context,
        s: &ClientSnapshot,
        target: Option<&str>,
    ) -> Badge {
        self.reset_account(s);
        let Some((port, who)) = &self.account else {
            return Badge {
                text: "未连接".into(),
                mine: false,
                ..Default::default()
            };
        };
        let id = target.unwrap_or(who);
        if id.is_empty() || *port == 0 {
            return Badge {
                text: "暂无数据".into(),
                mine: false,
                ..Default::default()
            };
        }
        let mine = id == who;
        let slot = if mine {
            &mut self.mine
        } else {
            &mut self.other
        };
        if slot.key != id
            || slot.start.is_none_or(|at| {
                at.elapsed() >= Duration::from_secs(if slot.data.is_some() { 300 } else { 60 })
            })
        {
            let (tx, rx) = mpsc::channel();
            *slot = Slot {
                key: id.into(),
                start: Some(Instant::now()),
                pending: Some(rx),
                data: None,
            };
            let wake = ctx.clone();
            let who = id.to_owned();
            let port = *port;
            let _ = std::thread::Builder::new()
                .name("sea-profile".into())
                .spawn(move || {
                    let rating = rp_client::sidecar::LcuSidecar::connect()
                        .filter(|c| c.port() == port)
                        .and_then(|c| bp_strength::lookup_profile(&c, &who));
                    let _ = tx.send(rating);
                    wake.request_repaint();
                });
        }
        if let Some(rx) = &slot.pending {
            match rx.try_recv() {
                Ok(d) => {
                    slot.data = d;
                    slot.pending = None
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(400));
                    return Badge {
                        text: "分析中…".into(),
                        recent: Default::default(),
                        mine,
                    };
                }
                Err(_) => slot.pending = None,
            }
        }
        let text = match &slot.data {
            Some(r) => r
                .analysis
                .as_ref()
                .map(|a| public(a.rank))
                .unwrap_or_else(|| "样本不足".into()),
            None => "暂无数据".into(),
        };
        Badge {
            text,
            mine,
            recent: slot
                .data
                .as_ref()
                .map(|d| d.recent.clone())
                .unwrap_or_default(),
        }
    }
}

const EXPLANATIONS: [&str; 7] = [
    "伤害占比与经济占比之比",
    "对英雄伤害占全队比例",
    "参与击杀占全队比例",
    "每分钟阵亡与死亡时间占比",
    "承受与减免伤害的团队占比",
    "控制时长占全队比例",
    "对队友治疗与护盾的团队占比",
];
fn text(ui: &Ui, x: f32, y: f32, s: impl ToString, size: f32, c: Color32) {
    ui.painter()
        .text(pos2(x, y), Align2::LEFT_CENTER, s, theme::bold(size), c);
}
fn bar(ui: &Ui, r: Rect, f: f64, bg: Color32, c: Color32) {
    ui.painter().rect_filled(r, 4., bg);
    let mut fill = r;
    fill.set_width((r.width() * (f / 100.) as f32).max(2.));
    ui.painter().rect_filled(fill, 4., c);
}
fn overview(
    ui: &mut Ui,
    p: &Palette,
    a: &Analysis,
    n: usize,
    name: &str,
    avatar: Option<&egui::TextureHandle>,
    art: Option<&egui::TextureHandle>,
) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 148.), Sense::hover());
    visuals::banner(ui, r, p.card, p.accent, art.filter(|_| r.width() > 780.));
    let x = r.left() + 24.;
    let y = r.top();
    let face = Rect::from_min_size(pos2(x, y + 22.), vec2(56., 56.));
    ui.painter().rect_filled(face, 14., p.elevated);
    if let Some(t) = avatar {
        egui::Image::new(t).corner_radius(14).paint_at(ui, face);
    } else {
        text(ui, x + 10., y + 50., "RP", 21., p.accent);
    }
    text(ui, x + 72., y + 36., name, 19., p.text);
    text(
        ui,
        x + 72.,
        y + 65.,
        format!(
            "近 {n} 场    ·    胜率 {:.1}%    ·    KDA {:.2}",
            a.wins as f64 * 100. / n as f64,
            a.kda
        ),
        13.,
        p.text_secondary,
    );
    ui.painter().rect_filled(
        Rect::from_min_size(pos2(x, y + 101.), vec2(4., 20.)),
        2.,
        p.accent,
    );
    text(ui, x + 14., y + 111., a.comment, 19., p.text);
    let right = r.right() - 26.;
    ui.painter().text(
        pos2(right, y + 58.),
        Align2::RIGHT_CENTER,
        top(a.rank),
        theme::black(38.),
        p.accent,
    );
    ui.painter().text(
        pos2(right, y + 103.),
        Align2::RIGHT_CENTER,
        format!("超越 {:.1}% 的样本玩家", a.rank),
        theme::bold(14.),
        p.text_secondary,
    );
}
fn metrics(ui: &mut Ui, p: &Palette, a: &Analysis) {
    let w = ui.available_width();
    let stack = w < 740.;
    let (r, _) = ui.allocate_exact_size(vec2(w, if stack { 692. } else { 340. }), Sense::hover());
    let mut left = r;
    let mut right = r;
    if stack {
        left.set_height(340.);
        right.min.y = left.bottom() + 12.;
    } else {
        left.set_width((w * 0.42).max(325.));
        right.min.x = left.right() + 12.;
    }
    for (area, title, note) in [
        (left, "能力画像", "虚线为样本中位数"),
        (right, "个人能力分析", "与相近场次的玩家比较"),
    ] {
        ui.painter().rect_filled(area, 16., p.card);
        text(ui, area.left() + 22., area.top() + 29., title, 18., p.text);
        ui.painter().text(
            pos2(area.right() - 22., area.top() + 29.),
            Align2::RIGHT_CENTER,
            note,
            theme::font(12.),
            p.text_secondary,
        );
    }
    let mut chart = left.shrink2(vec2(8., 12.));
    chart.min.y = left.top() + 52.;
    visuals::radar(ui, chart, p, a, 1.);
    let x = right.left() + 22.;
    for (i, label) in LABELS.iter().enumerate() {
        let y = right.top() + 73. + i as f32 * 38.;
        let v = a.metrics[i];
        let col = if v.is_some_and(|v| v >= 90.) {
            p.success
        } else {
            p.accent
        };
        text(ui, x, y, *label, 14., p.text);
        let track = Rect::from_min_max(pos2(x + 83., y - 3.5), pos2(right.right() - 109., y + 3.5));
        if let Some(score) = v {
            bar(ui, track, score, theme::blend(p.card, p.text, 26), col);
        }
        ui.painter().text(
            pos2(right.right() - 22., y),
            Align2::RIGHT_CENTER,
            v.map(top).unwrap_or_else(|| "样本不足".into()),
            theme::bold(14.),
            if col == p.success { col } else { p.text },
        );
        let row = Rect::from_center_size(pos2(right.center().x, y), vec2(right.width() - 24., 36.));
        ui.interact(row, ui.scope_id().with(("sea-metric", i)), Sense::hover())
            .on_hover_text(EXPLANATIONS[i]);
    }
}
impl Sea {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        s: &ClientSnapshot,
        avatar: Option<&egui::TextureHandle>,
        portrait: Option<&(u32, egui::ColorImage)>,
        actions: &mut Vec<Action>,
    ) {
        let status = self.badge(ui.ctx(), s, None);
        let hero = self.mine.data.as_ref().and_then(|r| r.favorite_hero);
        self.art.sync(ui.ctx(), hero);
        if crate::privacy::enabled() && !self.hide {
            self.hide = true;
            self.preview = None;
            self.image = None;
            self.rx = None;
        }
        let mut refresh = false;
        let r = self.mine.data.as_ref();
        let analysis = r.and_then(|r| r.analysis.as_ref());
        let n = r.map_or(0, |r| r.games);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("我的海斗水平")
                    .font(theme::black(20.))
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        analysis.is_some() && self.rx.is_none(),
                        theme::primary_button(
                            if self.rx.is_some() {
                                "正在生成…"
                            } else {
                                "导出名片"
                            },
                            p,
                            true,
                        ),
                    )
                    .clicked()
                {
                    if let (Some(user), Some(a)) = (&s.summoner, analysis) {
                        let hide = self.hide || crate::privacy::enabled();
                        let name = if hide {
                            "匿名玩家".into()
                        } else {
                            display(user)
                        };
                        let photo = portrait
                            .filter(|(id, _)| !hide && user.profile_icon_id == *id)
                            .map(|(_, image)| image.clone());
                        let wake = ui.ctx().clone();
                        let (tx, rx) = mpsc::channel();
                        self.rx = Some(rx);
                        let info = a.clone();
                        let art = self.art.pixels.clone();
                        let _ =
                            std::thread::Builder::new()
                                .name("sea-card".into())
                                .spawn(move || {
                                    let img = card::render(&info, n, &name, photo, art);
                                    let _ = tx.send(img);
                                    wake.request_repaint();
                                });
                    }
                }
                if ui
                    .add_enabled(
                        self.mine.pending.is_none() && status.mine,
                        theme::ghost_button("刷新", p, false),
                    )
                    .clicked()
                {
                    refresh = true;
                }
                if !crate::privacy::enabled() {
                    ui.checkbox(&mut self.hide, "名片匿名");
                }
            });
        });
        if let (Some(a), Some(user)) = (analysis, &s.summoner) {
            overview(
                ui,
                p,
                a,
                n,
                &display(user),
                avatar,
                self.art.texture.as_ref(),
            );
            metrics(ui, p, a);
        } else {
            egui::Frame::new()
                .fill(p.card)
                .corner_radius(14)
                .inner_margin(32)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let msg = match status.text.as_str() {
                        "分析中…" => "正在读取近期海斗战绩…".into(),
                        "未连接" => "连接游戏客户端后即可查看自己的海斗水平。".into(),
                        "样本不足" => {
                            format!("仅找到 {n} 场有效海斗对局，至少需要 5 场才能分析。")
                        }
                        _ => "暂时无法获取战绩，请稍后刷新。".into(),
                    };
                    ui.label(
                        RichText::new(msg)
                            .color(p.text_secondary)
                            .font(theme::font(15.)),
                    );
                });
        }
        egui::CollapsingHeader::new(RichText::new("数据说明  ·  艾欧尼亚 16.24  ·  约 389.7 万场有效海斗对局").font(theme::bold(13.)).color(p.text_secondary)).show(ui,|ui|{
        for line in [
        "从最近 50 场海斗中选取最新的 30 场有效对局。允许跨版本，统一按 16.24 标准等权计算。短局、挂机、重开及异常记录不计入，少于 5 场暂不评价。",
        "排名与有效场次相近的样本玩家比较。各项能力参考同英雄、同胜负的表现，综合水平还考虑对局时长和出装。胜率与 KDA 仅统计本次有效对局。",
        "RankPeek 独立统计，仅供娱乐和个人复盘，不代表官方评分、隐藏分或匹配机制。"
        ] {ui.label(RichText::new(line).color(p.text_secondary).font(theme::font(13.)));}
        });
        ui.add_space(16.);
        if refresh {
            self.mine = Slot::default();
            ui.ctx().request_repaint();
        }
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(img) => {
                    self.preview = Some(ui.ctx().load_texture(
                        "sea-card",
                        egui::ColorImage::from_rgba_unmultiplied(
                            [img.width() as usize, img.height() as usize],
                            img.as_raw(),
                        ),
                        egui::TextureOptions::LINEAR,
                    ));
                    self.image = Some(img);
                    self.rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.rx = None;
                    actions.push(Action::ShowToast("名片生成失败".into()));
                }
                Err(_) => ui.ctx().request_repaint_after(Duration::from_millis(200)),
            }
        }
        if let (Some(tex), Some(img)) = (&self.preview, &self.image) {
            let mut close = false;
            let modal =
                egui::Modal::new(egui::Id::unique("sea-card-preview")).show(ui.ctx(), |ui| {
                    let height = (ui.ctx().content_rect().height() - 108.).clamp(200., 690.);
                    ui.image((tex.id(), tex.size_vec2() * (height / tex.size_vec2().y)));
                    ui.horizontal(|ui| {
                        if ui.add(theme::ghost_button("关闭", p, false)).clicked() {
                            close = true;
                        }
                        if ui.add(theme::primary_button("保存 PNG", p, true)).clicked() {
                            if let Some(path) = card::choose_path() {
                                match img.save_with_format(&path, image::ImageFormat::Png) {
                                    Ok(()) => {
                                        actions.push(Action::ShowToast("名片已保存".into()));
                                        close = true;
                                    }
                                    Err(_) => actions
                                        .push(Action::ShowToast("保存失败，请选择可写目录".into())),
                                }
                            }
                        }
                    });
                });
            close |= modal.should_close();
            if close {
                self.preview = None;
                self.image = None;
            }
        }
    }
}
fn display(user: &rp_core::client::SummonerInfo) -> String {
    let name = if user.game_name.is_empty() {
        &user.display_name
    } else {
        &user.game_name
    };
    crate::privacy::title_name(name, &user.tag_line, Some(&user.puuid))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_account_owner_gets_detail_and_logout_clears_cache() {
        let ctx = egui::Context::default();
        let mut sea = Sea::default();
        let mut s = ClientSnapshot {
            state: rp_core::client::ConnectionState::Connected,
            port: Some(42),
            summoner: Some(rp_core::client::SummonerInfo {
                puuid: "a".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        sea.reset_account(&s);
        for (slot, id) in [(&mut sea.mine, "a"), (&mut sea.other, "b")] {
            slot.key = id.into();
            slot.start = Some(Instant::now());
            slot.data = Some(Rating {
                games: 20,
                analysis: Some(Analysis {
                    rank: 31.,
                    metrics: [Some(90.); 7],
                    comment: "英雄联盟里有城墙",
                    wins: 13,
                    kda: 4.22,
                }),
                ..Default::default()
            });
        }
        let other = sea.badge(&ctx, &s, Some("b"));
        assert!(!other.mine);
        assert_eq!(other.text, "比较遗憾");
        assert!(sea.badge(&ctx, &s, Some("a")).mine);
        assert!(sea.badge(&ctx, &s, None).mine);
        s.summoner = None;
        sea.reset_account(&s);
        assert!(sea.mine.data.is_none() && sea.other.data.is_none());
    }
    #[test]
    fn profiles_in_both_themes() {
        let s = ClientSnapshot {
            state: rp_core::client::ConnectionState::Connected,
            port: Some(42),
            summoner: Some(rp_core::client::SummonerInfo {
                puuid: "local".into(),
                game_name: "云端看海".into(),
                tag_line: "0001".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        for choice in [theme::ThemeChoice::Dark, theme::ThemeChoice::Light] {
            let ctx = egui::Context::default();
            theme::install(&ctx, choice);
            let p = theme::palette_for(choice);
            let mut sea = Sea::default();
            sea.reset_account(&s);
            sea.mine = Slot {
                key: "local".into(),
                start: Some(Instant::now()),
                data: Some(Rating {
                    games: 30,
                    analysis: Some(Analysis {
                        rank: 91.4,
                        metrics: [96.4, 83.5, 75.3, 90.2, 99.1, 66.2, 48.8].map(Some),
                        comment: "英雄联盟里有城墙",
                        wins: 17,
                        kda: 4.32,
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let img = card::raster(&ctx, vec2(1040., 690.), |ui| {
                ui.painter().rect_filled(ui.max_rect(), 0., p.bg);
                ui.spacing_mut().item_spacing.y = 12.;
                egui::Frame::new().inner_margin(18).show(ui, |ui| {
                    sea.show(ui, &p, &s, None, None, &mut vec![]);
                    let (rect, _) = ui.allocate_exact_size(vec2(460., 40.), Sense::hover());
                    sea.badge(ui.ctx(), &s, None)
                        .paint(ui, &p, rect, &mut vec![]);
                });
            });
            if let Some(path) = std::env::var_os("RP_SEA_PREVIEW") {
                img.save(
                    std::path::PathBuf::from(path)
                        .with_file_name(format!("profile-{choice:?}.png")),
                )
                .unwrap();
            }
        }
    }
    #[test]
    fn band_edges() {
        assert_eq!(public(34.99), "比较遗憾");
        assert_eq!(public(35.), "中规中矩");
        assert_eq!(public(45.), "中规中矩");
        assert_eq!(public(48.), "前 52%");
    }
}
