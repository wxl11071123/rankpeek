mod panel;
fn pref(name: &str) -> Option<std::path::PathBuf> {
    use std::{env, path::PathBuf};
    let root = env::var_os("RANKPEEK_UI_DATA_ROOT")
        .map(PathBuf::from)
        .or_else(|| env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RankPeek-Rust")))?;
    Some(root.join("hextech").join(name))
}
fn read_pref<T: serde::de::DeserializeOwned>(name: &str) -> Option<T> {
    if cfg!(test) {
        return None;
    }
    serde_json::from_slice(&std::fs::read(pref(name)?).ok()?).ok()
}
fn write_pref(name: &str, value: impl serde::Serialize) {
    if cfg!(test) {
        return;
    }
    if let (Some(path), Ok(data)) = (pref(name), serde_json::to_vec(&value)) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, data);
    }
}

use crate::{
    card_window::{self, CardLabel},
    input::HaidouInput,
    strip::{Event, Feed},
    win32, OverlayState, PhysicalRect,
};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, TextureHandle, Ui};
use rp_recommend::{catalog, Hero, ResultSet, Weights};
use std::collections::HashMap;
const MUTED: Color32 = Color32::from_rgb(172, 191, 212);
const BLUE: Color32 = Color32::from_rgb(92, 179, 255);
const GOLD: Color32 = Color32::from_rgb(242, 208, 132);
/// Live strip / next-card samples below this are shown as fallback, not as a
/// recommendation percentage (same threshold as `ResultSet::star`).
const LIVE_MIN_SAMPLES: u32 = 30;
/// BP featured-build display policy (legacy assistantCombos: >=55%, >=50 games, max 3).
const BP_COMBO_MIN_RATE: f64 = 0.55;
const BP_COMBO_MIN_SAMPLES: u32 = 50;
fn select_featured(
    mut candidates: Vec<(Vec<u16>, rp_recommend::Count)>,
) -> Vec<(Vec<u16>, rp_recommend::Count)> {
    candidates
        .retain(|(_, count)| count.n >= BP_COMBO_MIN_SAMPLES && count.rate() >= BP_COMBO_MIN_RATE);
    candidates.sort_unstable_by(|a, b| {
        b.1.rate()
            .total_cmp(&a.1.rate())
            .then(b.1.n.cmp(&a.1.n))
            .then(a.0.cmp(&b.0))
    });
    let mut used = [false; 7];
    candidates.retain(|(ids, _)| !std::mem::replace(&mut used[ids.len().min(6)], true));
    candidates.truncate(3);
    candidates
}
fn featured_builds(hero: &Hero) -> Vec<(Vec<u16>, rp_recommend::Count)> {
    let mut candidates = Vec::new();
    // Keep the current one-combo-per-length presentation, but let a lower-rate
    // combo of the same length replace a top combo that lacks enough samples.
    for len in 1..=6 {
        candidates.extend(hero.featured(len, 200));
    }
    select_featured(candidates)
}
fn delta(d: f64) -> Color32 {
    if d >= 0. {
        Color32::from_rgb(133, 225, 172)
    } else {
        Color32::from_rgb(255, 118, 124)
    }
}
fn name(id: u16) -> &'static str {
    catalog()
        .augments
        .get(&(id as u32))
        .map(|a| a.0.as_str())
        .unwrap_or("未知")
}
fn shorten(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    } else {
        s.into()
    }
}
fn right_panel_visible(detected: bool, tab: bool, pinned: bool) -> bool {
    detected || tab || pinned
}

#[derive(Default)]
struct Rounds {
    picks: [Option<u16>; 6],
    offers: [Vec<u16>; 6],
    capture_round: Option<usize>,
    last_known: Vec<u16>,
    open: bool,
    cleared_boundary: bool,
    saw_blank: bool,
}
impl Rounds {
    // Port of renderer/services/augmentRound.ts::startsNewAugmentRound.
    // The game can deal two consecutive rounds at the same champion level.
    fn starts_new(&self, offers: &[u16]) -> bool {
        let Some(slot) = self.capture_round else {
            return true;
        };
        let pick = self.picks[slot];
        if pick.is_some_and(|id| offers.contains(&id)) {
            return false;
        }
        let overlap = offers.iter().any(|id| self.last_known.contains(id));
        if self.open {
            return self.saw_blank && pick.is_some() && !overlap;
        }
        if pick.is_none() && overlap {
            return false;
        }
        self.cleared_boundary || !overlap
    }
    fn close(&mut self, disappeared: bool) {
        if self.open {
            self.cleared_boundary =
                disappeared || self.capture_round.is_some_and(|i| self.picks[i].is_some());
            self.open = false;
            self.saw_blank = false;
        }
    }
    fn update_offers(&mut self, offers: &[u16]) {
        if offers.is_empty() {
            self.close(true);
            return;
        }
        let full = !offers.contains(&0);
        if full && self.starts_new(offers) {
            // Leave unconfirmed deals available for correction. Skip any
            // rounds explicitly entered by the player before OCR started.
            let start = self.capture_round.map_or(0, |i| i + 1);
            let Some(next) = (start..self.picks.len()).find(|&i| self.picks[i].is_none()) else {
                self.capture_round = None;
                return;
            };
            self.capture_round = Some(next);
            self.last_known.clear();
        }
        if full {
            self.open = true;
            self.cleared_boundary = false;
            self.saw_blank = false;
        }
        if let Some(slot) = self.capture_round {
            self.replace_offers(slot, offers);
        }
    }
    fn replace_offers(&mut self, slot: usize, offers: &[u16]) {
        // Keep the last real ID through a fade only for confirming a click;
        // the renderer always receives the current slots including zeroes.
        if !offers.contains(&0) {
            self.last_known = offers.to_vec();
        }
        self.offers[slot] = offers.to_vec();
    }
    fn set(&mut self, slot: usize, item: Option<u16>) -> bool {
        if slot >= self.picks.len()
            || matches!(item, Some(0 | crate::strip::BAND_MARKER))
            || self.picks[slot] == item
            || item.is_some_and(|id| self.picks.contains(&Some(id)))
        {
            return false;
        }
        self.picks[slot] = item;
        true
    }
    fn capture(&mut self, id: u16) -> bool {
        // OCR is advisory: never overwrite an explicit correction in that round.
        self.capture_round.is_some_and(|slot| {
            id != 0
                && self.picks[slot].is_none()
                && self.last_known.contains(&id)
                && self.set(slot, Some(id))
        })
    }
    fn selected(&self) -> Vec<u16> {
        self.picks.iter().flatten().copied().collect()
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum AdminRestart {
    #[default]
    Idle,
    Queued,
    Waiting,
    Failed {
        denied: bool,
    },
}

#[derive(Default)]
pub struct Hud {
    spec: Option<HaidouInput>,
    hero: Option<Hero>,
    result: Option<ResultSet>,
    // Only needed if a manual pick was made while the deal was still visible.
    strip_result: Option<(usize, ResultSet)>,
    weights: Weights,
    selected: Vec<u16>,
    rounds: Rounds,
    editing_round: Option<usize>,
    manual_layout: Option<usize>,
    requested_pin: bool,
    offered: Vec<u16>,
    feed: Option<Feed>,
    area: Option<(PhysicalRect, usize)>,
    icons: HashMap<u32, Option<TextureHandle>>,
    augment_icons: HashMap<u32, Option<TextureHandle>>,
    model_report: bool,

    bp: bool,
    dismissed: bool,
    admin_restart: AdminRestart,
    pub(crate) request_lookup: Option<u8>,
    save_weights: bool,
    drag: Option<(i32, i32)>,
    placement: Option<(i32, i32, i32)>,
    last_client: Option<PhysicalRect>,
    dock: Option<(std::time::Instant, PhysicalRect)>,
    portrait: Option<TextureHandle>,
    featured: Vec<(Vec<u16>, rp_recommend::Count)>,
}
impl Hud {
    pub fn take_admin_request(&mut self) -> bool {
        if self.admin_restart != AdminRestart::Queued {
            return false;
        }
        self.admin_restart = AdminRestart::Waiting;
        true
    }
    pub fn admin_restart_failed(&mut self, denied: bool) {
        if self.admin_restart == AdminRestart::Waiting {
            self.admin_restart = AdminRestart::Failed { denied };
        }
    }
    pub fn active(&self) -> bool {
        self.spec.is_some()
    }
    pub fn cards(&self) -> usize {
        self.manual_layout
            .unwrap_or_else(|| if self.offered.len() == 4 { 4 } else { 3 })
    }
    pub fn is_live(&self) -> bool {
        self.active() && !self.bp
    }
    pub fn toggle_layout(&mut self) {
        let next = if self.cards() == 4 { 3 } else { 4 };
        self.manual_layout = Some(next);
        self.offered.clear();
        self.rounds.saw_blank = false;
        if let Some(feed) = &self.feed {
            feed.manual_pick(false);
            feed.layout(next);
        }
    }
    pub fn take_pin_toggle(&mut self) -> bool {
        std::mem::take(&mut self.requested_pin)
    }
    pub fn right_visible(&self, tab: bool, pinned: bool, auto: bool) -> bool {
        self.visible() && right_panel_visible(auto && !self.offered.is_empty(), tab, pinned)
    }
    pub fn visible(&self) -> bool {
        (self.bp && !self.dismissed)
            || self
                .area
                .is_some_and(|(_, hwnd)| hwnd == win32::foreground_window())
    }
    pub fn configure(&mut self, ctx: &egui::Context, spec: Option<&HaidouInput>, bp: bool) {
        let Some(s) = spec else {
            *self = Self::default();
            return;
        };
        if self.spec.as_ref() == Some(s) && bp == self.bp {
            return;
        }
        if self.bp != bp
            || self
                .spec
                .as_ref()
                .is_none_or(|old| old.champion != s.champion)
        {
            // Changing champions during BP must not re-enable the restart button.
            if bp && self.bp {
                *self = Self {
                    dismissed: self.dismissed,
                    admin_restart: self.admin_restart,
                    ..Self::default()
                };
            } else {
                *self = Self::default();
            }
            self.bp = bp;
            self.placement = read_pref("bp-position.json");
            self.hero = rp_recommend::load(s.champion).ok();
            if let Some(h) = &self.hero {
                self.portrait = icon_for_kind(ctx, h.id.into(), "champion");
                if bp {
                    self.featured = featured_builds(h);
                }
            }
        }
        if !bp
            && self
                .spec
                .as_ref()
                .is_none_or(|old| old.capture != s.capture)
        {
            self.feed = None;
            self.offered.clear();
            self.area = None;
            let feed = Feed::start(ctx.clone(), s.capture);
            if let Some(count) = self.manual_layout {
                feed.layout(count);
            }
            self.feed = Some(feed);
        }
        if self
            .spec
            .as_ref()
            .is_none_or(|old| old.weights != s.weights)
        {
            self.weights = read_pref::<(Weights, Weights)>("live-weights.json")
                .filter(|(base, _)| *base == s.weights)
                .map_or(s.weights, |(_, w)| w);
        }
        if !s.show_admin {
            self.admin_restart = AdminRestart::Idle;
        }
        self.spec = Some(s.clone());
        self.refresh();
    }
    pub fn poll(&mut self, mut report: impl FnMut(&str)) {
        while let Some(event) = self.feed.as_ref().and_then(|feed| feed.rx.try_recv().ok()) {
            match event {
                Event::Area(a, h) => self.area = Some((a, h)),
                Event::Lost | Event::Interrupted => {
                    if matches!(event, Event::Lost) {
                        self.area = None;
                    }
                    self.rounds.close(false);
                    if let Some(feed) = &self.feed {
                        feed.manual_pick(false);
                    }
                    self.offered.clear();
                }
                Event::BlankBetweenDeals => self.rounds.saw_blank = true,
                Event::Cards(v)
                    if v.is_empty() || self.manual_layout.is_none_or(|n| n == v.len()) =>
                {
                    self.apply_offers(v);
                    report(&format!(
                        "round={:?} offers={:?}",
                        self.rounds.capture_round.map(|n| n + 1),
                        self.offered
                    ));
                }
                Event::Cards(_) => {}
                Event::Pick(id) => {
                    let accepted = self.rounds.capture(id);
                    report(&format!("pick={id} accepted={accepted}"));
                    if accepted {
                        self.selected = self.rounds.selected();
                        self.refresh();
                    }
                }
            }
        }
    }
    fn apply_offers(&mut self, offers: Vec<u16>) {
        let previous = self.rounds.capture_round;
        self.rounds.update_offers(&offers);
        if previous != self.rounds.capture_round || offers.is_empty() {
            if let Some(feed) = &self.feed {
                feed.manual_pick(false);
            }
        }
        if previous != self.rounds.capture_round {
            self.editing_round = None;
            self.refresh_strip_basis();
        }
        self.offered = offers;
    }

    // renderer/services/augmentRound.ts::previousRoundPicks. Gear and
    // next-card suggestions still use every confirmed pick, including this one.
    fn refresh_strip_basis(&mut self) {
        self.strip_result = None;
        let Some(slot) = self.rounds.capture_round else {
            return;
        };
        if self.rounds.picks[slot..].iter().all(Option::is_none) {
            return;
        }
        let earlier: Vec<_> = self.rounds.picks[..slot]
            .iter()
            .flatten()
            .copied()
            .collect();
        self.strip_result = self
            .hero
            .as_ref()
            .map(|h| (earlier.len(), h.recommend(&earlier, self.weights)));
    }

    fn pick(&mut self, round: usize, id: Option<u16>) -> bool {
        if !self.rounds.set(round, id) {
            return false;
        }
        if self.rounds.capture_round == Some(round) && !self.offered.is_empty() {
            if let Some(feed) = &self.feed {
                feed.manual_pick(id.is_some());
            }
        }
        self.selected = self.rounds.selected();
        true
    }
    pub(crate) fn take_model_report(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.model_report) {
            return None;
        }
        let rec = self.result.as_ref()?;
        Some(format!(
            "selected={:?} gear_basis={:?} next_card_basis={:?} samples={} gear={:?}",
            self.selected,
            rec.core,
            rec.candidate_core,
            rec.current.n,
            rec.gear.iter().map(|e| e.id).collect::<Vec<_>>()
        ))
    }
    fn refresh(&mut self) {
        self.refresh_strip_basis();
        self.model_report = true;
        self.result = self
            .hero
            .as_ref()
            .map(|h| h.recommend(&self.selected, self.weights));
    }
    pub fn panel_bounds(&mut self, scale: f64) -> Option<PhysicalRect> {
        if self.bp {
            return Some(self.bp_bounds(scale));
        }
        let area = self.area?.0;
        let scale = f64::from(area.height) / 1080.;
        let (width, height, right, y) = {
            let width = (248. * scale).round() as i32;
            let open = self.editing_round.or(self.rounds.capture_round);
            let h = if open.is_some_and(|i| !self.rounds.offers[i].is_empty()) {
                565.
            } else {
                510.
            };
            let height = (h * scale).round() as i32;
            let right = (12. * scale).round() as i32;
            let y = (f64::from(area.height) * 0.68).round() as i32 - height;
            (width, height, right, y.max(0))
        };
        let width = width.clamp(1, (area.width - right).max(1));
        Some(PhysicalRect {
            x: area.x + area.width - right - width,
            y: area.y + y,
            width,
            height,
        })
    }
    pub fn strip_frame(&self) -> Option<card_window::Frame> {
        if !self.is_live() || !self.visible() || self.offered.is_empty() {
            return None;
        }
        self.strip_frame_at(self.area?.0)
    }
    fn strip_frame_at(&self, area: PhysicalRect) -> Option<card_window::Frame> {
        let (basis_size, rec) = self
            .strip_result
            .as_ref()
            .map(|(n, r)| (*n, r))
            .unwrap_or((self.selected.len(), self.result.as_ref()?));
        // During a four-card reroll, three known slots do not form a three-card deal.
        let star = rec.star(&self.offered, basis_size);
        let labels = self
            .offered
            .iter()
            .enumerate()
            .filter(|(_, id)| **id != 0)
            .map(|(slot, &id)| {
                let entry = rec
                    .candidates
                    .iter()
                    .find(|e| e.id == u32::from(id) && e.count.n >= LIVE_MIN_SAMPLES);
                let (top, sub) = entry
                    .map(|e| {
                        let tag = if star == Some(id) { "★ 推荐  " } else { "" };
                        let single = format!(
                            "单卡  {:.2}%  {:+.2}",
                            e.single.rate() * 100.,
                            (e.single.rate() - rec.hero_rate) * 100.
                        );
                        if e.basis.is_empty() {
                            (format!("{tag}{single}"), String::new())
                        } else {
                            (
                                format!(
                                    "{tag}搭配  {:.2}%  {:+.2}",
                                    e.count.rate() * 100.,
                                    e.delta * 100.
                                ),
                                single,
                            )
                        }
                    })
                    .unwrap_or_else(|| ("样本不足".into(), String::new()));
                let c = if star == Some(id) {
                    GOLD
                } else {
                    entry.map(|e| delta(e.delta)).unwrap_or(MUTED)
                };
                CardLabel {
                    slot,
                    top,
                    sub,
                    sub_color: entry
                        .map(|e| {
                            let v = delta(e.single.rate() - rec.hero_rate);
                            u32::from(v.r()) | (u32::from(v.g()) << 8) | (u32::from(v.b()) << 16)
                        })
                        .unwrap_or(0),
                    color: u32::from(c.r()) | (u32::from(c.g()) << 8) | (u32::from(c.b()) << 16),
                }
            })
            .collect();
        card_window::frame(area, self.cards(), labels)
    }
    pub fn draw(&mut self, ui: &mut Ui, state: OverlayState, pinned: bool) {
        if self.bp {
            if state != OverlayState::Hidden {
                let r = ui.max_rect();
                self.draw_panel(ui, r);
            }
            return;
        }
        self.draw_live(ui, pinned);
    }
}
fn manual_names() -> &'static [(u16, &'static str)] {
    static OPTIONS: std::sync::OnceLock<Vec<(u16, &'static str)>> = std::sync::OnceLock::new();
    OPTIONS.get_or_init(|| {
        let mut opts: Vec<_> = catalog()
            .augments
            .iter()
            .filter_map(|(&id, (label, _))| {
                u16::try_from(id)
                    .ok()
                    .filter(|&id| id != 0 && id != crate::strip::BAND_MARKER)
                    .map(|id| (id, label.as_str()))
            })
            .collect();
        opts.sort_unstable_by(|a, b| a.1.cmp(b.1).then(a.0.cmp(&b.0)));
        opts
    })
}
fn icon_for_kind(ctx: &egui::Context, id: u32, category: &str) -> Option<TextureHandle> {
    use std::{env, path::PathBuf};
    let rust = env::var_os("RANKPEEK_ASSET_CACHE_ROOT")
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("RankPeek-Rust/asset-cache"))
        });
    let old = env::var_os("APPDATA").map(|p| PathBuf::from(p).join("RankPeek/game-assets/lcu"));
    let disk = |root: PathBuf| {
        let bytes = std::fs::read(root.join(format!("{category}/{id}.png"))).ok()?;
        image::load_from_memory(&bytes).ok()
    };
    let img = rust
        .and_then(&disk)
        .or_else(|| image::load_from_memory(rp_recommend::icons::get(category, id)?).ok())
        .or_else(|| old.and_then(disk))?
        .thumbnail(56, 56)
        .to_rgba8();
    Some(ctx.load_texture(
        format!("{category}-{id}"),
        egui::ColorImage::from_rgba_unmultiplied(
            [img.width() as usize, img.height() as usize],
            &img,
        ),
        Default::default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hud_icons_are_available_without_the_client() {
        let ctx = egui::Context::default();
        for (kind, id) in [("champion", 22), ("item", 4004), ("augment", 2087)] {
            assert!(icon_for_kind(&ctx, id, kind).is_some(), "{kind}/{id}");
        }
    }

    #[test]
    fn cards_and_tab_use_the_same_build_without_capture() {
        let mut hud = Hud {
            spec: Some(HaidouInput {
                champion: 22,
                ..Default::default()
            }),
            area: Some((
                PhysicalRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                0,
            )),
            hero: Some(rp_recommend::bundled().hero(22).unwrap()),
            selected: vec![2087],
            ..Default::default()
        };
        hud.refresh();
        let picks: Vec<_> = hud
            .result
            .as_ref()
            .unwrap()
            .candidates
            .iter()
            .take(4)
            .map(|v| v.id as u16)
            .collect();
        let ctx = egui::Context::default();
        for n in [3, 4] {
            hud.offered = picks[..n].to_vec();
            let frame = hud.strip_frame_at(hud.area.unwrap().0).unwrap();
            assert_eq!(frame.cards.len(), n);
            assert_eq!(
                frame
                    .cards
                    .iter()
                    .filter(|(_, c)| c.top.contains('★'))
                    .count(),
                1
            );
            assert!(frame
                .cards
                .iter()
                .all(|(_, c)| c.top.contains("搭配") && c.sub.contains("单卡")));
            for state in [OverlayState::InGameThree, OverlayState::TabPeek] {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(248., 510.))),
                        ..Default::default()
                    },
                    |ui| hud.draw(ui, state, false),
                );
                let visible = |label: &str| {
                    out.shapes.iter().any(|s| match &s.shape {
                        egui::Shape::Text(t) => {
                            t.galley.text().contains(label) && s.clip_rect.contains(t.pos)
                        }
                        _ => false,
                    })
                };
                out.textures_delta.clear();
                assert!(visible("比英雄均值"));
                assert!(visible("装备推荐"));
                assert_eq!(hud.result.as_ref().unwrap().gear.len(), 6);
            }
        }
    }
}

#[cfg(test)]
mod live_panel_tests {
    use super::*;

    fn shape_texts(out: &egui::FullOutput) -> Vec<String> {
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn visibility_matches_legacy_without_binding_card_strips_to_tab() {
        for detected in [false, true] {
            for tab in [false, true] {
                for pinned in [false, true] {
                    assert_eq!(
                        right_panel_visible(detected, tab, pinned),
                        detected || tab || pinned
                    );
                }
            }
        }
    }

    #[test]
    fn legacy_round_boundaries() {
        // Cases from renderer/services/augmentRound.test.ts.
        for (open, cleared, blank, pick, next, advance) in [
            (true, false, false, None, [4, 5, 6], false),
            (false, false, false, None, [1, 2, 3], false),
            (false, true, false, None, [4, 5, 6], true),
            (true, false, true, Some(1), [4, 5, 6], true),
            (true, false, true, Some(1), [2, 3, 4], false),
            (false, true, false, None, [1, 2, 4], false),
            (false, true, false, Some(4), [4, 5, 6], false),
        ] {
            let mut r = Rounds::default();
            r.update_offers(&[1, 2, 3]);
            r.picks[0] = pick;
            r.open = open;
            r.cleared_boundary = cleared;
            r.saw_blank = blank;
            assert_eq!(r.starts_new(&next), advance);
            r.update_offers(&next);
            assert_eq!(r.capture_round, Some(usize::from(advance)));
            if advance {
                assert_eq!(r.offers[0], [1, 2, 3]);
            }
        }
    }

    #[test]
    fn fading_slot_confirms_only_a_known_pick_and_next_deal_advances() {
        let mut hud = Hud::default();
        hud.apply_offers(vec![1, 2, 3]);
        hud.apply_offers(vec![0, 2, 3]);
        hud.apply_offers(vec![]);
        assert!(!hud.rounds.capture(9));
        assert!(hud.rounds.capture(1));
        hud.apply_offers(vec![4, 2, 3]);
        assert_eq!(hud.rounds.capture_round, Some(1));
        hud.apply_offers(vec![]);
        hud.toggle_layout();
        assert_eq!(hud.rounds.offers[1], [4, 2, 3]);
    }

    #[test]
    fn missed_round_remains_available_for_later_correction() {
        let mut hud = Hud::default();
        hud.apply_offers(vec![1, 2, 3]);
        hud.apply_offers(vec![]);
        hud.apply_offers(vec![1, 2, 4]);
        assert_eq!(hud.rounds.capture_round, Some(0));
        hud.apply_offers(vec![]);
        hud.apply_offers(vec![5, 6, 7]);
        assert_eq!(hud.rounds.capture_round, Some(1));
        assert_eq!(hud.rounds.offers[0], [1, 2, 4]);
        assert!(hud.pick(1, Some(5)));
        assert!(hud.pick(0, Some(4)));
        assert_eq!(hud.selected, [4, 5]);
    }

    #[test]
    fn reroll_does_not_advance_a_manually_corrected_deal() {
        let mut hud = Hud::default();
        hud.apply_offers(vec![11, 12, 13]);
        assert!(hud.pick(0, Some(12)));
        hud.apply_offers(vec![0, 12, 13]);
        hud.apply_offers(vec![17, 12, 13]);
        assert_eq!(hud.rounds.capture_round, Some(0));
        assert!(hud.rounds.offers[1].is_empty());
        hud.apply_offers(vec![]);
        assert!(!hud.rounds.capture(17));
        hud.apply_offers(vec![21, 22, 23, 24]);
        assert_eq!(hud.rounds.capture_round, Some(1));
        assert!(!hud.rounds.capture(11));
        assert!(hud.rounds.capture(24));
        assert_eq!(hud.rounds.selected(), [12, 24]);
    }

    #[test]
    fn partial_four_card_deal_and_missing_samples_do_not_star_a_guess() {
        let hero = rp_recommend::bundled().hero(22).unwrap();
        let mut hud = Hud {
            hero: Some(hero),
            ..Default::default()
        };
        hud.refresh();
        let mut ids: Vec<_> = hud
            .result
            .as_ref()
            .unwrap()
            .candidates
            .iter()
            .take(3)
            .map(|v| v.id as u16)
            .collect();
        ids.push(0);
        let area = PhysicalRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        for last in [0, u16::MAX] {
            ids[3] = last;
            hud.apply_offers(ids.clone());
            let frame = hud.strip_frame_at(area).unwrap();
            assert!(frame
                .cards
                .iter()
                .all(|(_, label)| !label.top.contains('★')));
            if last == 0 {
                assert_eq!(frame.cards.len(), 3);
            } else {
                let label = &frame.cards[3].1;
                assert_eq!(label.top, "样本不足");
                assert!(label.sub.is_empty());
            }
        }
    }

    #[test]
    fn clicking_a_rendered_card_updates_the_equipment_and_evidence() {
        let hero = rp_recommend::active().hero(22).unwrap();
        let baseline = hero.recommend(&[], Weights::default());
        let ids = hero.featured(1, 30);
        let id = ids
            .iter()
            .map(|(ids, _)| ids[0])
            .find(|&id| {
                let selected = hero.recommend(&[id], Weights::default());
                selected.current.n != baseline.current.n
                    && selected
                        .gear
                        .iter()
                        .map(|e| e.id)
                        .ne(baseline.gear.iter().map(|e| e.id))
            })
            .expect("expected a one-card build with different equipment");
        let mut hud = Hud {
            hero: Some(hero),
            editing_round: Some(0),
            ..Default::default()
        };
        let mut offers = vec![id];
        offers.extend(
            ids.iter()
                .map(|(ids, _)| ids[0])
                .filter(|&x| x != id)
                .take(2),
        );
        hud.rounds.update_offers(&offers);
        hud.offered = offers;
        hud.refresh();
        let ctx = egui::Context::default();
        let draw = |hud: &mut Hud, events| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(250., 520.))),
                    events,
                    ..Default::default()
                },
                |ui| hud.draw(ui, OverlayState::InGameThree, false),
            );
            out.textures_delta.clear();
        };
        draw(&mut hud, vec![]);
        let pos = ctx
            .data(|m| m.get_temp::<egui::Pos2>(egui::Id::unique(("haidou-test-card", id))))
            .unwrap();
        draw(&mut hud, vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            draw(
                &mut hud,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
        assert_eq!(hud.rounds.picks[0], Some(id));
        // Manual selection changes gear immediately but the cards still
        // compare against the pre-selection cohort.
        let (n, strip) = hud.strip_result.as_ref().unwrap();
        assert_eq!(*n, 0);
        assert_eq!(strip.current.n, baseline.current.n);
        let rec = hud.result.as_ref().unwrap();
        assert_eq!(rec.core, [id]);
        assert_ne!(rec.current.n, baseline.current.n);
        assert!(rec
            .gear
            .iter()
            .map(|e| e.id)
            .ne(baseline.gear.iter().map(|e| e.id)));
        println!(
            "click id={id}, samples {} -> {}, gear {:?} -> {:?}",
            baseline.current.n,
            rec.current.n,
            baseline.gear.iter().map(|e| e.id).collect::<Vec<_>>(),
            rec.gear.iter().map(|e| e.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn corrections_remain_per_round_and_update_model_selection() {
        let mut hud = Hud {
            hero: Some(rp_recommend::bundled().hero(22).unwrap()),
            ..Default::default()
        };
        hud.rounds.update_offers(&[2087, 1388, 1004]);
        hud.rounds.update_offers(&[]);
        assert_eq!(hud.rounds.capture_round, Some(0));
        assert!(hud.rounds.capture(2087));
        assert!(!hud.rounds.capture(1388));
        hud.rounds.update_offers(&[1056, 1058, 1311]);
        assert_eq!(hud.rounds.capture_round, Some(1));
        assert!(hud.pick(1, Some(1058)));
        assert!(hud.pick(0, Some(1388)));
        assert!(!hud.pick(1, Some(1388)));
        assert_eq!(hud.selected, vec![1388, 1058]);
        hud.refresh();
        assert!(hud.result.is_some());
        assert!(hud.pick(0, None));
        assert_eq!(hud.selected, vec![1058]);
        hud.refresh();
        let hero = hud.hero.as_ref().unwrap();
        let eligible = hero.featured(1, 8);
        assert!(!eligible.is_empty());
        let baseline = hero.recommend(&[], hud.weights);
        let id = eligible
            .iter()
            .map(|(ids, _)| ids[0])
            .find(|&id| {
                let selected = hero.recommend(&[id], hud.weights);
                selected.current.n != baseline.current.n
                    && selected
                        .gear
                        .iter()
                        .map(|e| e.id)
                        .ne(baseline.gear.iter().map(|e| e.id))
            })
            .expect("at least one fixture should change the equipment");
        assert!(hud.pick(0, None) || hud.rounds.picks[0].is_none());
        assert!(hud.pick(1, None));
        assert!(hud.pick(0, Some(id)));
        hud.refresh();
        let selected = hud.result.as_ref().unwrap();
        assert_eq!(selected.core, vec![id]);
        assert_ne!(selected.current.n, baseline.current.n);
        assert!(selected
            .gear
            .iter()
            .map(|e| e.id)
            .ne(baseline.gear.iter().map(|e| e.id)));
        assert!(hud.take_model_report().unwrap().contains("gear_basis"));
        hud.toggle_layout();
        assert_eq!(hud.cards(), 4);
        hud.toggle_layout();
        assert_eq!(hud.cards(), 3);
    }

    #[test]
    fn weight_sliders_refresh_right_panel_and_strip_basis() {
        let hero = rp_recommend::bundled().hero(22).unwrap();
        let mut hud = Hud {
            spec: Some(HaidouInput {
                champion: 22,
                ..Default::default()
            }),
            hero: Some(hero),
            area: Some((
                PhysicalRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                0,
            )),
            ..Default::default()
        };
        hud.refresh();
        let ctx = egui::Context::default();
        let draw = |hud: &mut Hud, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(250., 520.))),
                    events,
                    ..Default::default()
                },
                |ui| hud.draw(ui, OverlayState::InGameThree, false),
            );
            out.textures_delta.clear();
        };
        let click = |hud: &mut Hud, pos: egui::Pos2| {
            draw(hud, vec![egui::Event::PointerMoved(pos)]);
            draw(
                hud,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            draw(
                hud,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        };
        draw(&mut hud, vec![]);
        let (augment, item) = ctx.data(|m| {
            (
                m.get_temp::<Rect>(egui::Id::unique(("haidou-test-weight", "augment"))),
                m.get_temp::<Rect>(egui::Id::unique(("haidou-test-weight", "item"))),
            )
        });
        let augment = augment.expect("augment slider rect");
        let item = item.expect("item slider rect");
        let before = hud
            .result
            .as_ref()
            .unwrap()
            .candidates
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>();
        click(
            &mut hud,
            egui::pos2(augment.left() + 2., augment.center().y),
        );
        assert_ne!(hud.weights.augment, 80, "augment slider did not move");
        let expected = hud
            .hero
            .as_ref()
            .unwrap()
            .recommend(&hud.selected, hud.weights);
        assert_eq!(
            hud.result
                .as_ref()
                .unwrap()
                .candidates
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            expected.candidates.iter().map(|e| e.id).collect::<Vec<_>>(),
            "right panel candidates must follow the augment slider"
        );
        assert_ne!(
            before,
            expected.candidates.iter().map(|e| e.id).collect::<Vec<_>>(),
            "fixture should change candidate order"
        );
        let before_gear = hud
            .result
            .as_ref()
            .unwrap()
            .gear
            .iter()
            .map(|e| e.id)
            .collect::<Vec<_>>();
        click(&mut hud, egui::pos2(item.left() + 2., item.center().y));
        assert_ne!(hud.weights.item, 20, "item slider did not move");
        let expected = hud
            .hero
            .as_ref()
            .unwrap()
            .recommend(&hud.selected, hud.weights);
        assert_eq!(
            hud.result
                .as_ref()
                .unwrap()
                .gear
                .iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            expected.gear.iter().map(|e| e.id).collect::<Vec<_>>(),
            "right panel gear must follow the item slider"
        );
        assert_ne!(
            before_gear,
            expected.gear.iter().map(|e| e.id).collect::<Vec<_>>(),
            "fixture should change gear order"
        );
    }

    #[test]
    fn featured_filters_low_sample_and_weak_combos() {
        let c = |n, w| rp_recommend::Count { n, w };
        let picked = select_featured(vec![
            (vec![1], c(20, 18)),
            (vec![2], c(60, 36)),
            (vec![3], c(100, 50)),
            (vec![4, 5], c(80, 48)),
            (vec![6, 7], c(60, 40)),
            (vec![8, 9, 10], c(50, 30)),
        ]);
        let ids: Vec<_> = picked.iter().map(|(ids, _)| ids.clone()).collect();
        // 20-game 90% and 50% combos are dropped; one combo per length; top 3.
        assert_eq!(ids, vec![vec![6, 7], vec![2], vec![8, 9, 10]]);
        assert!(picked
            .iter()
            .all(|(_, c)| c.n >= BP_COMBO_MIN_SAMPLES && c.rate() >= BP_COMBO_MIN_RATE));
        // All candidates below the sample/win-rate gate: BP shows 暂无足够样本.
        assert!(select_featured(vec![(vec![1], c(10, 9)), (vec![2, 3], c(49, 40))]).is_empty());
    }

    #[test]
    fn configured_bp_featured_filters_low_samples() {
        let ctx = egui::Context::default();
        let hero = rp_recommend::bundled().hero(20).unwrap();
        let raw = hero.featured(0, 3);
        assert!(
            raw.iter().any(|(_, c)| c.n < BP_COMBO_MIN_SAMPLES),
            "fixture hero should have a low-sample top combo: {raw:?}"
        );
        let mut hud = Hud::default();
        hud.configure(
            &ctx,
            Some(&HaidouInput {
                champion: 20,
                ..Default::default()
            }),
            true,
        );
        assert!(hud
            .featured
            .iter()
            .all(|(_, c)| c.n >= BP_COMBO_MIN_SAMPLES && c.rate() >= BP_COMBO_MIN_RATE));
        assert_ne!(
            hud.featured, raw,
            "configure must use the sample-filtered builds"
        );
    }

    #[test]
    fn low_sample_candidate_shows_fallback_without_star() {
        let hero = rp_recommend::bundled().hero(22).unwrap();
        let mut hud = Hud {
            hero: Some(hero),
            ..Default::default()
        };
        hud.refresh();
        let ids: Vec<u16> = hud
            .result
            .as_ref()
            .unwrap()
            .candidates
            .iter()
            .take(3)
            .map(|e| e.id as u16)
            .collect();
        let low = ids[0];
        if let Some(e) = hud
            .result
            .as_mut()
            .unwrap()
            .candidates
            .iter_mut()
            .find(|e| e.id == u32::from(low))
        {
            e.count.n = 5;
            e.count.w = 4;
        }
        hud.apply_offers(ids);
        let frame = hud
            .strip_frame_at(PhysicalRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            })
            .unwrap();
        let label = &frame.cards[0].1;
        assert_eq!(label.top, "样本不足");
        assert!(!label.top.contains('★'));
        assert!(label.sub.is_empty());
    }

    #[test]
    fn right_panel_degrades_low_sample_candidates() {
        let hero = rp_recommend::bundled().hero(22).unwrap();
        let mut hud = Hud {
            hero: Some(hero),
            area: Some((
                PhysicalRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                0,
            )),
            ..Default::default()
        };
        hud.refresh();
        let low = hud.result.as_ref().unwrap().candidates[0].id;
        if let Some(e) = hud
            .result
            .as_mut()
            .unwrap()
            .candidates
            .iter_mut()
            .find(|e| e.id == low)
        {
            e.count.n = 5;
            e.count.w = 5;
        }
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(250., 520.))),
                ..Default::default()
            },
            |ui| hud.draw(ui, OverlayState::InGameThree, false),
        );
        out.textures_delta.clear();
        let texts = shape_texts(&out);
        assert!(
            texts.iter().any(|t| t.contains("样本不足")),
            "low-sample candidate must show 样本不足: {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == "100.00%"),
            "5-game 100% candidate must not render a percentage: {texts:?}"
        );
    }

    #[test]
    fn live_panel_stays_right_of_minimap_band_across_resolutions() {
        for (x, y, w, h) in [
            (0, 0, 1024, 576),
            (0, 0, 1280, 720),
            (0, 0, 1920, 1080),
            (0, 0, 2400, 1350),
            (0, 0, 2560, 1440),
            (0, 0, 3440, 1440),
            (-2560, 0, 2560, 1440),
        ] {
            for open in [false, true] {
                let mut hud = Hud {
                    area: Some((
                        PhysicalRect {
                            x,
                            y,
                            width: w,
                            height: h,
                        },
                        0,
                    )),
                    ..Default::default()
                };
                if open {
                    hud.rounds.update_offers(&[1, 2, 3]);
                }
                let p = hud.panel_bounds(1.0).unwrap();
                let scale = f64::from(h) / 1080.;
                let right = (12. * scale).round() as i32;
                assert_eq!(p.x + p.width, x + w - right, "right margin at {w}x{h}");
                assert!(
                    p.y >= y,
                    "panel must stay inside the game client at {w}x{h}"
                );
                let bottom = p.y + p.height;
                let minimap_band = y + (f64::from(h) * 0.72).floor() as i32;
                assert!(
                    bottom <= minimap_band,
                    "panel bottom {bottom} must stay above the minimap band {minimap_band} at {w}x{h} open={open}"
                );
                let expected_h = if open { 565. } else { 510. };
                assert_eq!(p.height, (expected_h * scale).round() as i32);
                assert_eq!(p.width, (248. * scale).round() as i32);
            }
        }
    }
}
