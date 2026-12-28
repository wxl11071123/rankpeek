use super::*;
use egui::epaint::{ImageData, Primitive};
use image::{Rgba, RgbaImage};
use std::collections::HashMap;

#[cfg(windows)]
pub(super) fn choose_path() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let mut path = [0u16; 1024];
    for (d, s) in path.iter_mut().zip("RankPeek-海斗名片.png".encode_utf16()) {
        *d = s;
    }
    let filter: Vec<_> = "PNG 图片\0*.png\0\0".encode_utf16().collect();
    let ext: Vec<_> = "png\0".encode_utf16().collect();
    let mut o = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrFilter: filter.as_ptr(),
        lpstrDefExt: ext.as_ptr(),
        Flags: OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
        ..Default::default()
    };
    // SAFETY: owned UTF-16 buffers remain valid until the synchronous dialog returns.
    if unsafe { GetSaveFileNameW(&mut o) } == 0 {
        return None;
    }
    Some(std::ffi::OsString::from_wide(&path[..path.iter().position(|&c| c == 0)?]).into())
}
#[cfg(not(windows))]
pub(super) fn choose_path() -> Option<std::path::PathBuf> {
    None
}

pub(super) fn render(
    a: &Analysis,
    n: usize,
    name: &str,
    photo: Option<egui::ColorImage>,
    art: Option<egui::ColorImage>,
) -> RgbaImage {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let logo = image::load_from_memory(include_bytes!(
        "../../../../assets/old-ui/brand/sidebar-logo.png"
    ))
    .unwrap()
    .into_rgba8();
    let logo = ctx.load_texture(
        "logo",
        egui::ColorImage::from_rgba_unmultiplied(
            [logo.width() as usize, logo.height() as usize],
            logo.as_raw(),
        ),
        Default::default(),
    );
    let avatar = photo.map(|img| ctx.load_texture("summoner", img, Default::default()));
    let art = art.map(|img| ctx.load_texture("sea-hero", img, Default::default()));
    raster(&ctx, vec2(840., 1160.), |ui| {
        let mut p = theme::dark_palette();
        p.card = Color32::from_rgb(22, 32, 49);
        p.accent = Color32::from_rgb(96, 183, 255);
        let fg = p.text;
        let dim = Color32::from_rgb(175, 192, 215);
        p.text_secondary = dim;
        let blue = p.accent;
        let gold = Color32::from_rgb(255, 216, 146);
        let rect = |x, y, w, h| Rect::from_min_size(pos2(x, y), vec2(w, h));
        let paint = ui.painter();
        let write = |x, y, s: &str, size, c, anchor| {
            paint.text(pos2(x, y), anchor, s, theme::bold(size), c);
        };
        let l = Align2::LEFT_CENTER;
        let r = Align2::RIGHT_CENTER;
        let mid = Align2::CENTER_CENTER;
        paint.rect_filled(rect(0., 0., 840., 1160.), 0., Color32::from_rgb(9, 15, 27));
        egui::Image::new(&logo)
            .corner_radius(10)
            .paint_at(ui, rect(36., 24., 48., 48.));
        write(98., 48., "RankPeek", 29., fg, l);
        write(804., 48., "海斗  /  个人表现", 21., dim, r);
        visuals::banner(ui, rect(32., 96., 776., 220.), p.card, blue, art.as_ref());
        egui::Image::new(avatar.as_ref().unwrap_or(&logo))
            .corner_radius(14)
            .paint_at(ui, rect(60., 130., 68., 68.));
        write(146., 146., name, 22., fg, l);
        write(
            146.,
            183.,
            &format!(
                "近 {n} 场   ·   胜率 {:.1}%   ·   KDA {:.2}",
                a.wins as f64 * 100. / n as f64,
                a.kda
            ),
            17.,
            dim,
            l,
        );
        write(778., 158., &top(a.rank), 46., blue, r);
        write(
            778.,
            209.,
            &format!("超越 {:.1}% 的样本玩家", a.rank),
            18.,
            fg,
            r,
        );
        paint.rect_filled(rect(60., 249., 5., 26.), 2., blue);
        write(80., 262., a.comment, 26., fg, l);
        paint.rect_filled(rect(32., 332., 776., 376.), 18., p.card);
        write(60., 370., "能力画像", 23., fg, l);
        write(778., 370., "虚线为样本中位数", 17., dim, r);
        visuals::radar(ui, rect(50., 384., 740., 310.), &p, a, 1.48);
        paint.rect_filled(rect(32., 724., 776., 332.), 18., p.card);
        write(60., 762., "个人能力分析", 23., fg, l);
        for (i, label) in LABELS.iter().enumerate() {
            let y = 811. + i as f32 * 35.;
            let score = a.metrics[i];
            let col = if score.is_some_and(|v| v >= 90.) {
                gold
            } else {
                blue
            };
            write(60., y, label, 19., fg, l);
            if let Some(v) = score {
                bar(
                    ui,
                    rect(182., y - 4., 462., 8.),
                    v,
                    Color32::from_rgb(50, 64, 84),
                    col,
                );
            }
            write(
                778.,
                y,
                &score.map(top).unwrap_or_else(|| "样本不足".into()),
                19.,
                col,
                r,
            );
        }
        write(
            420.,
            1090.,
            "艾欧尼亚 16.24   ·   约 389.7 万场有效海斗对局   ·   个人战绩可跨版本",
            17.,
            dim,
            mid,
        );
        write(
            420.,
            1124.,
            "RankPeek 独立统计，仅供娱乐，不代表官方评分或隐藏分",
            17.,
            dim,
            mid,
        );
    })
}
// Render a dedicated egui surface. Never capture the desktop or game.
pub(super) fn raster(
    ctx: &egui::Context,
    size: egui::Vec2,
    mut draw: impl FnMut(&mut Ui),
) -> RgbaImage {
    let mut tex: HashMap<_, egui::ColorImage> = HashMap::new();
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        },
        |ui| draw(ui),
    );
    for (id, updates) in std::mem::take(&mut out.textures_delta.set) {
        for d in updates {
            let ImageData::Color(src) = d.image;
            if let Some([x, y]) = d.pos {
                let Some(dest) = tex.get_mut(&id) else {
                    continue;
                };
                for j in 0..src.height() {
                    for i in 0..src.width() {
                        dest[(x + i, y + j)] = src[(i, j)];
                    }
                }
            } else {
                tex.insert(id, (*src).clone());
            }
        }
    }
    out.textures_delta.clear();
    let mut result = RgbaImage::from_pixel(size.x as u32, size.y as u32, Rgba([15, 23, 32, 255]));
    for prim in ctx.tessellate(out.shapes, 1.0) {
        let Primitive::Mesh(m) = prim.primitive else {
            continue;
        };
        let t = &tex[&m.texture_id];
        for tri in m.indices.chunks_exact(3) {
            let a = m.vertices[tri[0] as usize];
            let b = m.vertices[tri[1] as usize];
            let c = m.vertices[tri[2] as usize];
            let bounds = Rect::from_points(&[a.pos, b.pos, c.pos])
                .intersect(prim.clip_rect)
                .intersect(Rect::from_min_size(egui::Pos2::ZERO, size));
            let v = b.pos - a.pos;
            let w = c.pos - a.pos;
            let area = v.x * w.y - v.y * w.x;
            if area.abs() < 0.00001 {
                continue;
            }
            for y in bounds.top().floor() as u32..bounds.bottom().ceil() as u32 {
                for x in bounds.left().floor() as u32..bounds.right().ceil() as u32 {
                    let q = pos2(x as f32 + 0.5001, y as f32 + 0.5002) - a.pos;
                    let f = (q.x * w.y - q.y * w.x) / area;
                    let g = (v.x * q.y - v.y * q.x) / area;
                    if f < 0. || g < 0. || f + g > 1. {
                        continue;
                    }
                    let uv = a.uv + (b.uv - a.uv) * f + (c.uv - a.uv) * g;
                    let pixel = t[(
                        ((uv.x * t.width() as f32) as usize).min(t.width() - 1),
                        ((uv.y * t.height() as f32) as usize).min(t.height() - 1),
                    )];
                    let ch = |i: usize| {
                        ((1. - f - g) * a.color[i] as f32
                            + f * b.color[i] as f32
                            + g * c.color[i] as f32)
                            * pixel[i] as f32
                            / 255.
                    };
                    let dst = result.get_pixel_mut(x, y);
                    for i in 0..3 {
                        dst[i] = (ch(i) + (1. - ch(3) / 255.) * dst[i] as f32).round() as u8;
                    }
                }
            }
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_card() {
        let a = Analysis {
            rank: 91.4,
            metrics: [96.4, 83.5, 75.3, 90.2, 99.1, 66.2, 48.8].map(Some),
            comment: "英雄联盟里有城墙",
            wins: 17,
            kda: 4.32,
        };
        let img = render(&a, 30, "匿名玩家", None, None);
        assert_eq!(img.dimensions(), (840, 1160));
        assert!(img.pixels().any(|p| p[0] > 240));
        if let Some(dst) = std::env::var_os("RP_SEA_PREVIEW") {
            img.save(dst).unwrap();
        }
    }
}
