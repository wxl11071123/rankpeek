use crate::legacy_matches::{MatchesLoad, MatchesUiState};
use eframe::egui::{self, pos2, vec2, Color32, Rect, Ui};
use std::{sync::mpsc, time::Instant};

/// Both the profile card and the home banner use the client's own asset paths.
/// A seed is only supplied for the home banner. The profile keeps its base art.
pub(super) fn splash(hero: u16, seed: Option<usize>) -> Option<image::DynamicImage> {
    let client = rp_client::sidecar::LcuSidecar::connect()?;
    let json = client
        .asset_json(&format!("/lol-game-data/assets/v1/champions/{hero}.json"))
        .ok()?;
    let data: serde_json::Value = serde_json::from_str(&json).ok()?;
    let paths: Vec<_> = data["skins"]
        .as_array()?
        .iter()
        .filter_map(|s| s["splashPath"].as_str())
        .filter(|p| p.starts_with("/lol-game-data/assets/") && !p.contains(".."))
        .collect();
    let base = *paths.first()?;
    let alt = if paths.len() > 1 {
        seed.map(|s| paths[1 + s % (paths.len() - 1)])
    } else {
        None
    };
    for path in alt.into_iter().chain([base]) {
        if let Some(img) = client
            .asset_bytes(path)
            .ok()
            .and_then(|b| image::load_from_memory(&b).ok())
        {
            return Some(img);
        }
    }
    None
}

#[derive(Default)]
pub(super) struct Banner {
    owner: String,
    last_game: String,
    hero: Option<u16>,
    rx: Option<mpsc::Receiver<Option<egui::ColorImage>>>,
    texture: Option<egui::TextureHandle>,
    retry: Option<Instant>,
    pub(super) bridge: bool,
}

fn prepare(hero: u16, seed: usize) -> Option<egui::ColorImage> {
    let mut rgb = splash(hero, Some(seed))?.thumbnail(1024, 640).into_rgba8();
    let (w, h) = rgb.dimensions();
    for (x, _, px) in rgb.enumerate_pixels_mut() {
        let t = x as f32 / w as f32;
        let fade = (t * 3.5).min((1. - t) * 5.).min(1.);
        px[3] = (fade * 232.) as u8;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        rgb.as_raw(),
    ))
}

impl Banner {
    pub(super) fn sync(
        &mut self,
        ctx: &egui::Context,
        owner: Option<&str>,
        matches: &MatchesUiState,
    ) {
        let owner = owner.unwrap_or_default();
        if owner != self.owner {
            *self = Self {
                owner: owner.to_owned(),
                ..Self::default()
            };
        }
        if owner.is_empty() {
            return;
        }
        let MatchesLoad::Ready(data) = &matches.load else {
            return;
        };
        if data.account.as_ref().map(|a| a.puuid.as_str()) != Some(owner) {
            return;
        }
        let Some(latest) = data.matches.first() else {
            *self = Self::default();
            return;
        };
        self.bridge = data.matches.iter().take(20).any(|row| {
            matches!(row.queue_id, Some(450 | 2400 | 3270))
                || matches!(row.game_mode.as_deref(), Some("KIWI" | "ARAM"))
        });
        let retry = self
            .retry
            .is_some_and(|deadline| Instant::now() >= deadline);
        if latest.match_id != self.last_game || self.hero.is_none() || retry {
            let mut pool = Vec::new();
            for id in data
                .matches
                .iter()
                .take(20)
                .filter_map(|row| u16::try_from(row.champion_id?).ok())
            {
                if id != 0 && !pool.contains(&id) {
                    pool.push(id)
                }
            }
            if pool.is_empty() {
                return;
            }
            if pool.len() > 1 {
                pool.retain(|id| Some(*id) != self.hero);
            }
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as usize;
            let hero = pool[seed % pool.len()];
            self.hero = Some(hero);
            self.last_game.clone_from(&latest.match_id);
            self.retry = None;
            let wake = ctx.clone();
            let (tx, rx) = mpsc::channel();
            self.rx = Some(rx);
            let _ = std::thread::Builder::new()
                .name("home-art".into())
                .spawn(move || {
                    let _ = tx.send(prepare(hero, seed / pool.len()));
                    wake.request_repaint();
                });
        }
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Some(pixels)) => {
                    self.texture = Some(ctx.load_texture("home-skin", pixels, Default::default()))
                }
                Err(mpsc::TryRecvError::Empty) => return,
                _ => self.retry = Some(Instant::now() + std::time::Duration::from_secs(60)),
            }
            self.rx = None
        }
    }

    pub(super) fn paint(&self, ui: &Ui, area: Rect, left: f32) {
        let width = (area.right() - left - 100.).min(area.height() * 3.55);
        if width < area.height() * 1.25 {
            return;
        }
        let r = Rect::from_min_size(
            pos2(area.right() - 100. - width, area.top()),
            vec2(width, area.height()),
        );
        let painter = ui.painter();
        if let Some(tex) = &self.texture {
            let visible = (r.height() / r.width() * tex.aspect_ratio()).min(1.);
            let top = (1. - visible) * 0.31;
            painter.image(
                tex.id(),
                r,
                Rect::from_min_max(pos2(0., top), pos2(1., top + visible)),
                Color32::WHITE,
            );
        } else {
            // Keep the account information readable while the client is starting.
            let pt = |x: f32, y: f32| pos2(r.left() + r.width() * x, r.top() + r.height() * y);
            painter.circle_filled(
                pt(0.69, 0.37),
                r.height() * 0.16,
                Color32::from_rgba_unmultiplied(234, 191, 112, 168),
            );
            for (x, top, span) in [(0.32, 0.37, 0.29), (0.72, 0.52, 0.25), (0.51, 0.24, 0.27)] {
                painter.add(egui::Shape::convex_polygon(
                    vec![pt(x - span, 0.85), pt(x, top), pt(x + span, 0.85)],
                    Color32::from_rgb(46, 76, 118),
                    egui::Stroke::NONE,
                ));
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        pt(x - span * 0.38, top + (0.85 - top) * 0.38),
                        pt(x, top),
                        pt(x + span * 0.23, top + (0.85 - top) * 0.23),
                    ],
                    Color32::from_rgb(162, 197, 227),
                    egui::Stroke::NONE,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires connected League client"]
    fn client_skin() {
        let image = super::prepare(22, 1).expect("LCU skin artwork");
        assert!(image.width() > image.height());
        assert!(image.width() <= 1024);
    }
}
