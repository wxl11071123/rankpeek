//! 窗口图标：复用旧版 RankPeek 1.6.1 的 `icon.png`。
//!
//! 素材来源与许可见 `crates/rp-app/assets/ATTRIBUTION.md`：
//! 旧版 RankPeek 以 AGPL-3.0-or-later 发布，本项目沿用同一许可并保留署名。
//! 这里只依赖轻量的 `png` crate 做一次解码，不引入完整图像处理栈。

use eframe::egui;

/// 旧版图标（256x256 RGBA PNG）。
const ICON_PNG: &[u8] = include_bytes!("../assets/rankpeek-icon.png");

/// 构造窗口图标；解码失败时退化为程序绘制的占位图标，不影响启动。
pub fn app_icon() -> egui::IconData {
    match decode_png(ICON_PNG) {
        Ok(icon) => icon,
        Err(err) => {
            eprintln!("RankPeek: window icon decode failed: {err}");
            fallback_icon()
        }
    }
}

fn decode_png(bytes: &[u8]) -> Result<egui::IconData, String> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|err| format!("read_info: {err}"))?;
    let buffer_size = reader
        .output_buffer_size()
        .ok_or_else(|| "output buffer too large".to_owned())?;
    let mut buf = vec![0u8; buffer_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|err| format!("next_frame: {err}"))?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!("unsupported bit depth {:?}", info.bit_depth));
    }
    let src = &buf[..info.buffer_size()];
    let pixel_count = (info.width as usize).saturating_mul(info.height as usize);
    let rgba = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in src.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 0xff]);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &v in src.iter().take(pixel_count) {
                out.extend_from_slice(&[v, v, v, 0xff]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in src.chunks_exact(2) {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Indexed => return Err("indexed PNG is not supported".to_owned()),
    };
    Ok(egui::IconData {
        rgba,
        width: info.width,
        height: info.height,
    })
}

/// 兜底图标：深色底 + 强调色圆点，保证任何环境下都有窗口图标。
fn fallback_icon() -> egui::IconData {
    const SIZE: u32 = 64;
    const CENTER: f32 = 31.5;
    const RADIUS: f32 = 22.0;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let index = ((y * SIZE + x) * 4) as usize;
            let dx = x as f32 - CENTER;
            let dy = y as f32 - CENTER;
            let inside = (dx * dx + dy * dy).sqrt() <= RADIUS;
            let (r, g, b) = if inside {
                (0x29, 0x97, 0xff)
            } else {
                (0x1d, 0x1d, 0x1f)
            };
            rgba[index..index + 4].copy_from_slice(&[r, g, b, 0xff]);
        }
    }
    egui::IconData {
        rgba,
        width: SIZE,
        height: SIZE,
    }
}
