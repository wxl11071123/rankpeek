use super::*;

#[derive(Default)]
pub(super) struct Artwork {
    hero: Option<u16>,
    rx: Option<mpsc::Receiver<Option<egui::ColorImage>>>,
    pub(super) pixels: Option<egui::ColorImage>,
    pub(super) texture: Option<egui::TextureHandle>,
}
fn load_art(id: u16) -> Option<egui::ColorImage> {
    let mut img = crate::pages::artwork::splash(id, None)?
        .thumbnail(720, 420)
        .into_rgba8();
    let (w, h) = img.dimensions();
    for (x, _, pixel) in img.enumerate_pixels_mut() {
        let u = x as f32 / w as f32;
        pixel[3] = (165. * (u * 3.).min((1. - u) * 3.).min(1.)) as u8;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        img.as_raw(),
    ))
}
impl Artwork {
    pub(super) fn sync(&mut self, ctx: &egui::Context, hero: Option<u16>) {
        if self.hero != hero {
            *self = Self {
                hero,
                ..Default::default()
            };
            if let Some(id) = hero {
                let (tx, rx) = mpsc::channel();
                self.rx = Some(rx);
                let wake = ctx.clone();
                let _ = std::thread::Builder::new()
                    .name("sea-art".into())
                    .spawn(move || {
                        let _ = tx.send(load_art(id));
                        wake.request_repaint();
                    });
            }
        }
        if let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Some(img)) => {
                    self.texture =
                        Some(ctx.load_texture("sea-hero", img.clone(), Default::default()));
                    self.pixels = Some(img);
                }
                Err(mpsc::TryRecvError::Empty) => return,
                _ => {}
            }
            self.rx = None;
        }
    }
}
pub(super) fn banner(
    ui: &Ui,
    r: Rect,
    base: Color32,
    accent: Color32,
    art: Option<&egui::TextureHandle>,
) {
    let options = ui.ctx().tessellation_options(|o| *o);
    let mut t =
        egui::epaint::Tessellator::new(ui.ctx().pixels_per_point(), options, [1, 1], vec![]);
    let mut mesh = egui::epaint::Mesh::default();
    t.tessellate_rect(
        &egui::epaint::RectShape::filled(r, 16., Color32::WHITE),
        &mut mesh,
    );
    for v in &mut mesh.vertices {
        let f = ((r.right() - v.pos.x) / r.width()).clamp(0., 1.);
        v.color = theme::blend(base, accent, (14. + 38. * f) as u8)
            .gamma_multiply(v.color.a() as f32 / 255.);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    if let Some(tex) = art {
        let size = vec2((r.width() * 0.49).min(r.height() * 3.2), r.height());
        let rect = Rect::from_center_size(r.center() + vec2(r.width() * 0.065, 0.), size);
        let h = (size.y / size.x * tex.aspect_ratio()).min(1.);
        let y = (1. - h) * 0.30;
        ui.painter().image(
            tex.id(),
            rect,
            Rect::from_min_max(pos2(0., y), pos2(1., y + h)),
            Color32::WHITE,
        );
    }
}

pub(super) fn radar(ui: &Ui, r: Rect, p: &Palette, a: &Analysis, scale: f32) {
    let paint = ui.painter();
    let center = r.center() + vec2(0., 5. * scale);
    let radius = ((r.width() - 128. * scale) / 2.)
        .min((r.height() - 60. * scale) / 2.)
        .max(1.);
    let axis = |i: usize| {
        egui::Vec2::angled(std::f32::consts::TAU * i as f32 / 7. - std::f32::consts::FRAC_PI_2)
    };
    let point = |i: usize, f: f32| center + axis(i) * radius * f;
    let guide = theme::blend(p.card, p.text, 38);
    for k in [1, 3, 4] {
        let ring = (0..7).map(|i| point(i, k as f32 / 4.)).collect();
        paint.add(egui::Shape::closed_line(ring, (1., guide)));
    }
    let mut mesh = egui::epaint::Mesh::default();
    mesh.colored_vertex(center, p.accent.gamma_multiply(0.14));
    let mut nodes = Vec::new();
    for (i, label) in LABELS.iter().enumerate() {
        let end = point(i, 1.);
        paint.line_segment([center, end], (1., guide));
        let dir = axis(i);
        let anchor = if dir.x > 0.25 {
            Align2::LEFT_CENTER
        } else if dir.x < -0.25 {
            Align2::RIGHT_CENTER
        } else {
            Align2::CENTER_CENTER
        };
        paint.text(
            end + dir * 15. * scale,
            anchor,
            *label,
            theme::bold(12. * scale),
            p.text_secondary,
        );
        let pos = point(i, a.metrics[i].unwrap_or_default() as f32 / 100.);
        nodes.push(pos);
        mesh.colored_vertex(pos, p.accent.gamma_multiply(0.36));
    }
    for i in 0..7 {
        mesh.add_triangle(0, i + 1, (i + 1) % 7 + 1);
    }
    let complete = a.metrics.iter().all(Option::is_some);
    if complete {
        paint.add(egui::Shape::mesh(mesh));
    }
    let median: Vec<_> = (0..=7).map(|i| point(i % 7, 0.5)).collect();
    paint.extend(egui::Shape::dashed_line(
        &median,
        (1.2 * scale, p.text_tertiary),
        4. * scale,
        4. * scale,
    ));
    if complete {
        paint.add(egui::Shape::closed_line(
            nodes.clone(),
            (2. * scale, p.accent),
        ));
    }
    for (i, node) in nodes.into_iter().enumerate() {
        if a.metrics[i].is_some() {
            paint.circle_filled(node, 4. * scale, p.card);
            paint.circle_filled(node, 2.8 * scale, p.accent);
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires connected League client"]
    fn live_profile_card() {
        let client = rp_client::sidecar::LcuSidecar::connect().unwrap();
        let who = client.current_summoner().unwrap();
        let r = super::bp_strength::lookup(&client, &who.puuid).expect("SGP history");
        let a = r.analysis.as_ref().expect("at least five valid matches");
        let art = super::load_art(r.favorite_hero.unwrap()).expect("champion splash");
        let img = super::card::render(a, r.games, "匿名玩家", None, Some(art));
        eprintln!("valid={} wins={} percentile={:.2}", r.games, a.wins, a.rank);
        if let Some(dst) = std::env::var_os("RP_SEA_PREVIEW") {
            img.save(std::path::PathBuf::from(dst).with_file_name("sea-live-anon.png"))
                .unwrap();
        }
    }
    #[test]
    #[ignore = "requires connected League client"]
    fn local_art() {
        assert!(super::load_art(22).is_some());
    }
}
