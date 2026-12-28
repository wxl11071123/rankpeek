//! Title-strip only. A click is tentative until the cards disappear.
//! No global hooks, no input injection, no screenshots written to disk.
use crate::{win32, PhysicalRect};
use rp_capture::{
    session::{CaptureConfig, CaptureSession, RecvTimeoutError},
    window::{self, WindowQuery},
};
use rp_core::capture::ScreenRegion;
use rp_ocr::{
    ocr::{recognize_slots, strip_signature},
    OcrModel, SlotImage, SlotLayout,
};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
// Legacy bandAugments.ts: the band marker is not a playable choice.
pub const BAND_MARKER: u16 = 3176;
const GAME: &str = "League of Legends.exe";
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Area(PhysicalRect, usize),
    Cards(Vec<u16>),
    BlankBetweenDeals,
    Interrupted,
    Pick(u16),
    Lost,
}
pub struct Feed {
    pub rx: Receiver<Event>,
    stop: Arc<AtomicBool>,
    layout: Arc<AtomicUsize>,
    manual_pick: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}
impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            j.thread().unpark();
            let _ = j.join();
        }
    }
}
impl Feed {
    pub fn manual_pick(&self, picked: bool) {
        self.manual_pick.store(picked, Ordering::Relaxed);
    }
    pub fn layout(&self, n: usize) {
        self.layout.store(n, Ordering::Relaxed);
    }
    pub fn start(ctx: egui::Context, capture: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let layout = Arc::new(AtomicUsize::new(0));
        let mode = layout.clone();
        let manual_pick = Arc::new(AtomicBool::new(false));
        let picked = manual_pick.clone();
        let join = thread::Builder::new()
            .name("haidou-title".into())
            .spawn(move || {
                let push = |e| {
                    let _ = tx.send(e);
                    ctx.request_repaint();
                };
                let mut reader = None;
                let mut area = None;
                while !flag.load(Ordering::Relaxed) {
                    let window = window::find_window(&WindowQuery::by_process(GAME))
                        .ok()
                        .filter(|w| {
                            w.visible
                                && !w.minimized
                                && w.client_width >= 800
                                && w.client_height >= 540
                        });
                    let next = window.as_ref().map(|w| {
                        (
                            PhysicalRect {
                                x: w.client_origin.0,
                                y: w.client_origin.1,
                                width: w.client_width as i32,
                                height: w.client_height as i32,
                            },
                            w.hwnd as usize,
                        )
                    });
                    if let Some(update) = geometry_event(area, next) {
                        push(update);
                    }
                    area = next;
                    if let (Some(w), Some((rect, _))) = (window, area) {
                        if capture && w.foreground {
                            let scanner = reader.get_or_insert_with(Scanner::new);
                            scanner.cache.clear();
                            run(&w, rect, scanner, &push, &flag, &mode, &picked);
                            // A stationary image may stop producing capture frames. Clearing recognition
                            // must not make TAB lose the known game client and its right-panel anchor.
                            push(Event::Interrupted);
                        }
                    }
                    thread::park_timeout(Duration::from_millis(140));
                }
            })
            .ok();
        Self {
            rx,
            stop,
            layout,
            manual_pick,
            join,
        }
    }
}
fn geometry_event(
    previous: Option<(PhysicalRect, usize)>,
    current: Option<(PhysicalRect, usize)>,
) -> Option<Event> {
    (previous != current).then(|| match current {
        Some((rect, hwnd)) => Event::Area(rect, hwnd),
        None => Event::Lost,
    })
}
pub fn centers(n: usize) -> &'static [f32] {
    match n {
        3 => &[-363., 6., 365.],
        4 => &[-552., -184., 184., 552.],
        _ => &[],
    }
}
fn hit(area: PhysicalRect, n: usize, (x, y): (i32, i32)) -> Option<usize> {
    let scale = 1080. / area.height as f32;
    let x = ((x - area.x) as f32 - area.width as f32 * 0.5) * scale;
    let y = (y - area.y) as f32 * scale;
    // Card bodies span roughly 193..720 at 1080p. Keep a small inset
    // and exclude the reroll controls immediately below the cards.
    if !(200.0..=714.).contains(&y) {
        return None;
    }
    centers(n).iter().position(|c| (x - c).abs() < 148.)
}
// Port of the legacy renderer/services/augmentOverlayGate.ts policy.
// OverlayView.vue: 500 ms idle, 250 ms during a deal and for 10 s afterwards.
// Keep the capture session alive; only skip unnecessary title recognition.
const ACTIVE_HOLD: Duration = Duration::from_secs(10);
const IDLE_SCAN: Duration = Duration::from_millis(500);
#[derive(Default)]
struct ScanPace {
    last_scan: Option<Instant>,
    last_active: Option<Instant>,
}
impl ScanPace {
    fn due(&mut self, now: Instant, active: bool) -> bool {
        if active {
            self.last_active = Some(now);
        }
        let fast = self
            .last_active
            .is_some_and(|t| now.duration_since(t) < ACTIVE_HOLD);
        if !fast
            && self
                .last_scan
                .is_some_and(|t| now.duration_since(t) < IDLE_SCAN)
        {
            return false;
        }
        self.last_scan = Some(now);
        true
    }
}
const MISS_GRACE: u8 = 2;
const PARTIAL_TOLERANCE: u8 = 6;
#[derive(Clone, Default, Debug)]
struct Observation {
    ids: Vec<u16>, // zero is an unresolved slot, never an augment ID
    present: bool,
}
impl Observation {
    fn full(&self) -> bool {
        matches!(self.ids.len(), 3 | 4)
            && self
                .ids
                .iter()
                .enumerate()
                .all(|(i, id)| *id != 0 && !self.ids[..i].contains(id))
    }
}
#[derive(Default)]
struct Selections {
    shown: Vec<u16>,
    signature: Vec<u16>,
    pending: Option<(u16, Instant)>,
    miss: u8,
    partial: u8,
    manual_pick_at: Option<Instant>,
}
impl Selections {
    fn frame(&mut self, mut obs: Observation, now: Instant, push: impl Fn(Event)) {
        // Two equal IDs are not two valid choices. Keep only a previously
        // confirmed slot, never bind a click to a guessed duplicate.
        if !obs.full() && !self.shown.is_empty() {
            let raw = obs.ids.clone();
            for (i, id) in obs.ids.iter_mut().enumerate() {
                if *id != 0
                    && raw.iter().filter(|&&v| v == *id).count() > 1
                    && self.signature.get(i).copied() != Some(*id)
                {
                    *id = 0;
                }
            }
        }
        if obs.full() {
            let changed = self.signature != obs.ids;
            let all_previous_gone =
                !self.signature.is_empty() && !obs.ids.iter().any(|id| self.signature.contains(id));
            let mut confirmed = false;
            if changed && all_previous_gone {
                // A new deal can arrive before the second miss. Confirm a
                // pending pick only when every previous card has gone away.
                if let Some((id, t)) = self.pending.take() {
                    if now.duration_since(t) < Duration::from_millis(1250) {
                        push(Event::Pick(id));
                        confirmed = true;
                    }
                }
            }
            if self.partial > 0 && changed || confirmed {
                push(Event::BlankBetweenDeals);
            }
            self.miss = 0;
            self.partial = 0;
            if self.signature != obs.ids {
                self.pending = None;
                self.signature = obs.ids.clone();
            }
            if self.shown != obs.ids {
                self.shown = obs.ids;
                push(Event::Cards(self.shown.clone()));
            }
            return;
        }
        // The old gate never opens from a partial frame.
        if self.shown.is_empty() {
            return;
        }
        if obs.ids.iter().any(|&id| id != 0) {
            self.miss = 0;
            self.partial = 0;
            if obs.ids.len() == self.shown.len() && self.shown != obs.ids {
                if obs
                    .ids
                    .iter()
                    .zip(&self.signature)
                    .any(|(&id, &old)| id != 0 && id != old)
                {
                    self.pending = None;
                }
                // As in OverlayView.vue, unknown slots are placeholders, not stale labels.
                self.shown = obs.ids;
                push(Event::Cards(self.shown.clone()));
            }
            return;
        }
        self.partial = self.partial.saturating_add(1);
        let picked = self.pending.is_some()
            || self
                .manual_pick_at
                .is_some_and(|t| now.duration_since(t) < Duration::from_secs(30));
        if !picked && obs.present && self.partial <= PARTIAL_TOLERANCE {
            return;
        }
        self.miss = self.miss.saturating_add(1);
        if self.miss >= MISS_GRACE {
            self.shown.clear();
            self.signature.clear();
            self.manual_pick_at = None;
            if obs.present && !picked {
                push(Event::Interrupted);
            } else {
                push(Event::Cards(vec![]));
            }
            if let Some((id, t)) = self.pending.take() {
                if now.duration_since(t) < Duration::from_millis(1250) {
                    push(Event::Pick(id));
                }
            }
        }
    }
}
fn title_roi(area: PhysicalRect, origin: (i32, i32)) -> (ScreenRegion, f64) {
    let scale = area.height as f64 / 1080.;
    let width = (1354. * scale).round().min(area.width as f64) as i32;
    (
        ScreenRegion::new(
            area.x - origin.0 + (area.width - width) / 2,
            area.y - origin.1 + (422. * scale).round() as i32,
            width as u32,
            (43. * scale).round() as u32,
        ),
        scale,
    )
}
fn run(
    w: &window::WindowInfo,
    area: PhysicalRect,
    reader: &mut Scanner,
    push: &impl Fn(Event),
    stop: &AtomicBool,
    layout: &AtomicUsize,
    manual_pick: &AtomicBool,
) {
    let mut cfg = CaptureConfig::with_fps(4);
    let (roi, scale) = title_roi(area, (w.bounds.x, w.bounds.y));
    cfg.readback_region = Some(roi);
    let Ok(mut session) = CaptureSession::start(w, cfg) else {
        return;
    };
    let mut state = Selections::default();
    let mut pace = ScanPace::default();
    let mut down = win32::is_key_down(1);
    let mut last = Instant::now();
    let mut geometry = last;
    let mut wanted = layout.load(Ordering::Relaxed);
    while !stop.load(Ordering::Relaxed) && !session.is_closed() {
        if win32::foreground_window() != w.hwnd as usize || last.elapsed() > Duration::from_secs(2)
        {
            break;
        }
        if geometry.elapsed() > Duration::from_secs(1) {
            geometry = Instant::now();
            if window::window_info_by_hwnd(w.hwnd).map_or(true, |v| {
                v.client_origin != w.client_origin
                    || v.client_width != w.client_width
                    || v.client_height != w.client_height
            }) {
                break;
            }
        }
        let next = layout.load(Ordering::Relaxed);
        if wanted != next {
            state = Selections::default();
            pace = ScanPace::default();
            down = win32::is_key_down(1);
            wanted = next;
        }
        let active = !state.shown.is_empty();
        // Track the edge across deals, even if the previous mouse-up
        // happened while the cards were hidden.
        let pressed = win32::is_key_down(1);
        if active && pressed && !down && state.miss == 0 {
            state.pending = hit(area, state.shown.len(), win32::cursor_pos())
                .map(|i| state.shown[i])
                .filter(|&id| id != 0)
                .map(|id| (id, Instant::now()));
        }
        down = pressed;
        match session.recv_timeout(Duration::from_millis(if active { 12 } else { 160 })) {
            Ok(f) => {
                last = Instant::now();
                if !pace.due(last, active) {
                    continue;
                }
                let active_layout = if wanted == 0 {
                    state.shown.len()
                } else {
                    wanted
                };
                let obs = reader.read_layout(
                    &f.data,
                    f.width as usize,
                    f.height as usize,
                    scale,
                    active_layout,
                );
                if manual_pick.load(Ordering::Relaxed) {
                    state.manual_pick_at.get_or_insert(last);
                } else {
                    state.manual_pick_at = None;
                }
                state.frame(obs, last, push);
            }
            Err(RecvTimeoutError::Closed) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    let _ = session.stop();
}
struct Scanner {
    model: OcrModel,
    names: Vec<String>,
    ids: std::collections::HashMap<String, u16>,
    cache: std::collections::HashMap<usize, (String, Observation)>,
}
impl Scanner {
    fn new() -> Self {
        macro_rules! array {
            ($n:literal) => {
                include_bytes!(concat!("../../rp-ocr/fixtures/ocr/model/", $n, ".f32"))
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                    .collect()
            };
        }
        let model = OcrModel::new(
            array!("W1"),
            array!("b1"),
            array!("W2"),
            array!("b2"),
            serde_json::from_str(include_str!("../../rp-ocr/fixtures/ocr/model/chars.json"))
                .unwrap(),
        )
        .expect("built-in OCR");
        let mut names = vec![];
        let mut ids = std::collections::HashMap::new();
        for (&id, (name, _)) in &rp_recommend::catalog().augments {
            if id == u32::from(BAND_MARKER) {
                continue;
            }
            if !ids.contains_key(name) {
                names.push(name.clone());
            }
            ids.entry(name.clone())
                .and_modify(|i| *i = 0)
                .or_insert(id as u16);
        }
        Self {
            model,
            names,
            ids,
            cache: Default::default(),
        }
    }
    #[cfg(test)]
    fn read(&mut self, bytes: &[u8], w: usize, h: usize, scale: f64) -> Vec<u16> {
        let obs = self.read_layout(bytes, w, h, scale, 0);
        if obs.full() {
            obs.ids
        } else {
            vec![]
        }
    }
    fn read_layout(
        &mut self,
        bytes: &[u8],
        w: usize,
        h: usize,
        scale: f64,
        wanted: usize,
    ) -> Observation {
        if w * h * 4 != bytes.len() || w == 0 || h == 0 {
            return Observation::default();
        }
        let mut partial = Observation::default();
        for n in [3u8, 4] {
            if wanted != 0 && wanted != n as usize {
                continue;
            }
            let (layout, strip) = SlotLayout::canonical_title_strip(1920, n).unwrap();
            let mut slots = Vec::new();
            for (a, b) in layout.x_ranges {
                let left = (a as f64 - strip.width as f64 / 2.) * scale + w as f64 / 2.;
                if left < -1. || left + (b - a) as f64 * scale > w as f64 + 1. {
                    break;
                }
                let mut gray = Vec::with_capacity(((b - a) * 43) as usize);
                for y in 0..43 {
                    let src = ((y * 2 + 1) * h / 86).min(h - 1) * w;
                    for x in 0..b - a {
                        let sx = (left + (x as f64 + 0.5) * scale) as usize;
                        gray.push(bytes[(src + sx.min(w - 1)) * 4]);
                    }
                }
                slots.push(SlotImage {
                    gray,
                    width: b - a,
                    height: 43,
                    gate_reference_height: 65,
                });
            }
            if slots.len() != n as usize {
                continue;
            }
            let sig = strip_signature(&slots);
            let cache = self.cache.entry(n as usize).or_default();
            if cache.0 != sig {
                let obs = recognize_slots(&self.model, &slots, &self.names)
                    .map(|s| Observation {
                        present: s
                            .slots
                            .iter()
                            .any(|r| r.gate.as_ref().is_some_and(|g| g.pass)),
                        ids: s
                            .slots
                            .into_iter()
                            .map(|r| {
                                r.name
                                    .and_then(|name| self.ids.get(&name).copied())
                                    .unwrap_or(0)
                            })
                            .collect(),
                    })
                    .unwrap_or_default();
                *cache = (sig, obs);
            }
            if cache.1.full() {
                return cache.1.clone();
            }
            if wanted != 0 {
                return cache.1.clone();
            }
            partial.present |= cache.1.present;
        }
        partial
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_new_capture_frame_does_not_mean_the_game_window_was_lost() {
        let area = (
            PhysicalRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            1,
        );
        assert_eq!(
            geometry_event(None, Some(area)),
            Some(Event::Area(area.0, area.1))
        );
        assert_eq!(geometry_event(Some(area), Some(area)), None);
        assert_eq!(geometry_event(Some(area), None), Some(Event::Lost));
    }
    #[test]
    #[ignore = "requires a local game screenshot and expected IDs in slot order"]
    fn replay_game_frame() {
        let path = std::env::var_os("RP_TEST_HAIDOU_FRAME").unwrap();
        let img = image::open(path).unwrap();
        let (r, scale) = title_roi(
            PhysicalRect {
                x: 0,
                y: 0,
                width: img.width() as i32,
                height: img.height() as i32,
            },
            (0, 0),
        );
        let mut bgra = img
            .crop_imm(r.x as u32, r.y as u32, r.width, r.height)
            .to_rgba8()
            .into_raw();
        for pixel in bgra.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut scan = Scanner::new();
        let expected: Vec<u16> = std::env::var("RP_TEST_HAIDOU_IDS")
            .unwrap()
            .split(',')
            .map(|s| s.parse().unwrap())
            .collect();
        for _ in 0..2 {
            let got = scan.read(&bgra, r.width as usize, r.height as usize, scale);
            println!("{}x{} ROI {r:?}: {got:?}", img.width(), img.height());
            assert_eq!(got, expected);
        }
    }
    #[test]
    fn click_then_hide_and_reroll() {
        let mut s = Selections::default();
        let t = Instant::now();
        let old = vec![1, 2, 3];
        for _ in 0..2 {
            s.frame(
                Observation {
                    ids: old.clone(),
                    present: true,
                },
                t,
                |_| {},
            );
        }
        s.pending = Some((2, t));
        for _ in 0..2 {
            s.frame(
                Observation {
                    ids: vec![1, 4, 3],
                    present: true,
                },
                t,
                |_| {},
            );
        }
        assert_eq!(s.shown, [1, 4, 3]);
        assert_eq!(s.pending, None);
        s.pending = Some((4, t));
        let ev = std::cell::RefCell::new(vec![]);
        for _ in 0..3 {
            s.frame(Observation::default(), t, |v| ev.borrow_mut().push(v));
        }
        assert_eq!(ev.into_inner(), [Event::Cards(vec![]), Event::Pick(4)]);
    }
    #[test]
    fn legacy_gate_retains_panel_and_slot_order_through_a_left_reroll() {
        for n in [3, 4] {
            let mut s = Selections::default();
            let now = Instant::now();
            let ids: Vec<u16> = (1..=n).collect();
            let mut partial = ids.clone();
            partial[0] = 0;
            let frame = |ids, present| Observation { ids, present };
            s.frame(frame(partial.clone(), true), now, |_| {
                panic!("partial opened")
            });
            s.frame(frame(ids, true), now, |_| {});
            for _ in 0..10 {
                s.frame(frame(partial.clone(), true), now, |_| {});
            }
            assert_eq!(s.shown, partial);
            for _ in 0..PARTIAL_TOLERANCE {
                s.frame(frame(vec![0; n as usize], true), now, |_| {
                    panic!("early hide")
                });
            }
            assert_eq!(s.shown, partial);
            partial[0] = 9;
            s.frame(frame(partial.clone(), true), now, |_| {});
            assert_eq!(s.shown, partial);
            for _ in 0..MISS_GRACE {
                s.frame(Observation::default(), now, |_| {});
            }
            assert!(s.shown.is_empty());
        }
    }
    #[test]
    fn recognition_uses_legacy_idle_and_active_intervals() {
        let mut pace = ScanPace::default();
        let start = Instant::now();
        let t = |n| start + Duration::from_millis(n);
        assert!(pace.due(t(0), false));
        assert!(!pace.due(t(250), false));
        assert!(pace.due(t(500), false));
        assert!(pace.due(t(750), true));
        assert!(pace.due(t(1000), false));
        assert!(pace.due(t(10500), false));
        assert!(!pace.due(t(10750), false));
        assert!(pace.due(t(11000), false));
    }

    fn ocr_fixture() -> (serde_json::Value, std::path::PathBuf) {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rp-ocr/fixtures");
        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.join("manifest.json")).unwrap()).unwrap();
        (m, fixture)
    }

    fn recorded_frame(
        reader: &mut Scanner,
        m: &serde_json::Value,
        fixture: &std::path::Path,
        sources: &[usize],
    ) -> Observation {
        let n = sources.len();
        let mut frame = vec![30; 1354 * 43 * 4];
        for (slot, &index) in sources.iter().enumerate() {
            let rec = &m["ocr_titles"][index];
            let gray = std::fs::read(
                fixture.join(format!("ocr/titles/{}.gray", rec["slug"].as_str().unwrap())),
            )
            .unwrap();
            let w = rec["width"].as_u64().unwrap() as usize;
            let off = centers(n)[slot];
            for (j, v) in gray.iter().enumerate() {
                let x = (677. + off) as usize - w / 2 + j % w;
                let y = 9 + j / w;
                frame[(y * 1354 + x) * 4] = *v;
            }
        }
        reader.read_layout(&frame, 1354, 43, 1., n)
    }

    #[test]
    fn recorded_ocr_reroll_is_not_a_pick_and_clicked_card_confirms() {
        let (m, fixture) = ocr_fixture();
        let mut reader = Scanner::new();
        let area = PhysicalRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        for n in [3usize, 4] {
            let base: Vec<usize> = (0..n).collect();
            let first = recorded_frame(&mut reader, &m, &fixture, &base);
            assert!(
                first.full(),
                "recorded {n}-card frame must be full: {first:?}"
            );
            let now = Instant::now();
            let mut state = Selections::default();
            let events = std::cell::RefCell::new(Vec::new());
            state.frame(first.clone(), now, |v| events.borrow_mut().push(v));
            assert_eq!(
                events.borrow().as_slice(),
                [Event::Cards(first.ids.clone())]
            );

            // One card is rerolled while the other cards stay. The clicked
            // slot disappears, but a reroll alone must never emit Pick, and
            // the stale pending click must not bind to the replacement card.
            let replacement = (0..m["ocr_titles"].as_array().unwrap().len())
                .find(|&i| {
                    !base.contains(&i)
                        && !first
                            .ids
                            .contains(&reader.ids[m["ocr_titles"][i]["name"].as_str().unwrap()])
                })
                .expect("a distinct recorded title fixture");
            let mut rerolled = base.clone();
            rerolled[0] = replacement;
            let reroll = recorded_frame(&mut reader, &m, &fixture, &rerolled);
            assert!(reroll.full());
            assert_eq!(reroll.ids[1..], first.ids[1..]);
            let clicked_slot = 1usize;
            let (cx, cy) = (960. + centers(n)[clicked_slot], 500i32);
            assert_eq!(hit(area, n, (cx as i32, cy)), Some(clicked_slot));
            state.pending = Some((first.ids[clicked_slot], now));
            events.borrow_mut().clear();
            state.frame(reroll.clone(), now, |v| events.borrow_mut().push(v));
            let emitted = events.borrow().clone();
            assert!(
                emitted.iter().all(|e| !matches!(e, Event::Pick(_))),
                "reroll must not confirm a pick: {emitted:?}"
            );
            assert_eq!(emitted, [Event::Cards(reroll.ids.clone())]);
            assert!(state.pending.is_none());
            assert_eq!(state.shown, reroll.ids);

            // Click a visible replacement card, then let the cards disappear:
            // only that card is confirmed after the disappearance.
            state.pending = Some((reroll.ids[clicked_slot], now));
            events.borrow_mut().clear();
            for _ in 0..MISS_GRACE {
                state.frame(Observation::default(), now, |v| events.borrow_mut().push(v));
            }
            let emitted = events.borrow().clone();
            assert!(
                emitted.contains(&Event::Pick(reroll.ids[clicked_slot])),
                "clicked card must be confirmed after disappearance: {emitted:?}"
            );
            assert!(
                !emitted
                    .iter()
                    .any(|e| matches!(e, Event::Pick(id) if *id != reroll.ids[clicked_slot])),
                "no other card may be picked: {emitted:?}"
            );
        }
    }

    #[test]
    fn manual_pick_closes_after_two_misses_even_if_card_art_lingers() {
        let mut state = Selections::default();
        let now = Instant::now();
        state.frame(
            Observation {
                ids: vec![1, 2, 3],
                present: true,
            },
            now,
            |_| {},
        );
        state.manual_pick_at = Some(now);
        let blank = || Observation {
            ids: vec![0; 3],
            present: true,
        };
        state.frame(blank(), now, |_| panic!("too early"));
        let out = std::cell::RefCell::new(Vec::new());
        state.frame(blank(), now, |v| out.borrow_mut().push(v));
        assert_eq!(out.into_inner(), [Event::Cards(vec![])]);
    }

    #[test]
    fn quick_deal_preserves_pick_before_replacing_candidates() {
        let mut state = Selections::default();
        let now = Instant::now();
        state.frame(
            Observation {
                ids: vec![1, 2, 3],
                present: true,
            },
            now,
            |_| {},
        );
        state.pending = Some((2, now));
        state.frame(Observation::default(), now, |_| {});
        let out = std::cell::RefCell::new(Vec::new());
        state.frame(
            Observation {
                ids: vec![4, 5, 6],
                present: true,
            },
            now,
            |v| out.borrow_mut().push(v),
        );
        assert_eq!(
            out.into_inner(),
            [
                Event::Pick(2),
                Event::BlankBetweenDeals,
                Event::Cards(vec![4, 5, 6])
            ]
        );
    }
    #[test]
    fn direct_quick_deal_without_blank_frame_still_confirms_pending_pick() {
        let mut state = Selections::default();
        let now = Instant::now();
        state.frame(
            Observation {
                ids: vec![1, 2, 3],
                present: true,
            },
            now,
            |_| {},
        );
        state.pending = Some((2, now));
        // The next three-card deal replaces the old cards before a blank/miss
        // frame is captured (fast animation): all previous cards are gone, so
        // the click is confirmed and the new deal starts a new round.
        let out = std::cell::RefCell::new(Vec::new());
        state.frame(
            Observation {
                ids: vec![4, 5, 6],
                present: true,
            },
            now,
            |v| out.borrow_mut().push(v),
        );
        assert_eq!(
            out.into_inner(),
            [
                Event::Pick(2),
                Event::BlankBetweenDeals,
                Event::Cards(vec![4, 5, 6])
            ]
        );
        assert!(state.pending.is_none());
        assert_eq!(state.shown, [4, 5, 6]);
    }

    #[test]
    fn direct_reroll_without_pick_does_not_advance_or_confirm() {
        let mut state = Selections::default();
        let now = Instant::now();
        state.frame(
            Observation {
                ids: vec![1, 2, 3],
                present: true,
            },
            now,
            |_| {},
        );
        let out = std::cell::RefCell::new(Vec::new());
        state.frame(
            Observation {
                ids: vec![4, 5, 6],
                present: true,
            },
            now,
            |v| out.borrow_mut().push(v),
        );
        // No blank frame and no click: just replace the shown cards; do not
        // emit Pick/BlankBetweenDeals (reroll alone must not count as a pick/round).
        assert_eq!(out.into_inner(), [Event::Cards(vec![4, 5, 6])]);
        assert!(state.pending.is_none());
    }

    #[test]
    fn card_hit_regions_cover_text_but_exclude_rerolls_and_gaps() {
        let rect = PhysicalRect {
            x: -2560,
            y: 50,
            width: 2560,
            height: 1440,
        };
        for n in [3, 4] {
            for (i, r) in crate::card_window::geometry(rect, n).iter().enumerate() {
                let x = r.x + r.width / 2;
                assert_eq!(hit(rect, n, (x, r.y + r.height / 2)), Some(i));
                assert_eq!(hit(rect, n, (x, rect.y + 1018)), None);
                assert_eq!(hit(rect, n, (x + 233, r.y)), None);
            }
        }
    }
    #[test]
    fn partial_reroll_rejects_duplicate_and_stale_pick() {
        let mut state = Selections::default();
        let t = Instant::now();
        let frame = |ids| Observation { ids, present: true };
        state.frame(frame(vec![1, 2, 3, 4]), t, |_| {});
        state.pending = Some((1, t));
        state.frame(frame(vec![2, 2, 3, 4]), t, |_| {});
        assert_eq!(state.shown, [0, 2, 3, 4]);
        state.frame(frame(vec![6, 2, 0, 4]), t, |_| {});
        assert!(state.pending.is_none());
        for _ in 0..MISS_GRACE {
            state.frame(Observation::default(), t, |e| {
                assert!(!matches!(e, Event::Pick(_)))
            });
        }
        assert!(state.shown.is_empty());
    }
    #[test]
    fn canonical_ocr() {
        let mut reader = Scanner::new();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../rp-ocr/fixtures");
        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.join("manifest.json")).unwrap()).unwrap();
        for n in [3, 4] {
            let mut frame = vec![30; 1354 * 43 * 4];
            let mut expected = vec![];
            for (i, off) in centers(n).iter().enumerate() {
                let rec = &m["ocr_titles"][i];
                let name = rec["name"].as_str().unwrap();
                expected.push(reader.ids[name]);
                let gray = std::fs::read(
                    fixture.join(format!("ocr/titles/{}.gray", rec["slug"].as_str().unwrap())),
                )
                .unwrap();
                let w = rec["width"].as_u64().unwrap() as usize;
                for (j, v) in gray.iter().enumerate() {
                    let x = (677. + off) as usize - w / 2 + j % w;
                    let y = 9 + j / w;
                    frame[(y * 1354 + x) * 4] = *v;
                }
            }
            assert_eq!(reader.read(&frame, 1354, 43, 1.), expected);
            // Same pixels in the other slots; a dark left reroll must not erase them.
            let x = (677. + centers(n)[0]) as usize;
            for row in frame.chunks_exact_mut(1354 * 4) {
                row[(x - 110) * 4..(x + 110) * 4].fill(30);
            }
            let partial = reader.read_layout(&frame, 1354, 43, 1., n);
            expected[0] = 0;
            assert_eq!(partial.ids, expected);
            assert!(partial.present);
            assert!(!partial.full());
            assert!(reader
                .read(&vec![0; 1354 * 43 * 4], 1354, 43, 1.)
                .is_empty());
        }
    }
}
