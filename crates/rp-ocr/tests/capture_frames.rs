//! 真实 WGC 帧联调（工位4 的 CapturedFrame 输出 -> 识别层）。
//!
//! 需要 .research/capture/ 下工位4 产出的 PNG 帧（League 客户端 / Notepad 窗口）。
//! 这些是**非强化面板**帧：识别应返回空结果（闸门拒答），不得 panic/崩溃 —— 这本身就是
//! 可验证的"空帧/非目标帧"行为；PNG 解码 -> RGBA8 -> RgbaFrame -> Recognizer 的链路同时被覆盖。
//!
//! 文件不存在时打印 skip 原因并返回。

use std::path::{Path, PathBuf};

use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout};
use rp_ocr::Recognizer;

fn research_capture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".research")
        .join("capture")
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// 读 8bit PNG 转紧密 RGBA8（RGB/灰度补 alpha）。
fn read_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let file = std::fs::File::open(path).map_err(|err| format!("打开 PNG 失败：{err}"))?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder
        .read_info()
        .map_err(|err| format!("PNG 头解析失败：{err}"))?;
    let size = reader.output_buffer_size().ok_or("PNG 尺寸过大")?;
    let mut buf = vec![0u8; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|err| format!("PNG 解码失败：{err}"))?;
    let data = &buf[..info.buffer_size()];
    if info.bit_depth != png::BitDepth::Eight {
        return Err(format!("只支持 8bit PNG，实际 {:?}", info.bit_depth));
    }
    let mut rgba = Vec::with_capacity((info.width * info.height * 4) as usize);
    match info.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(data),
        png::ColorType::Rgb => {
            for chunk in data.chunks_exact(3) {
                rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for value in data {
                rgba.extend_from_slice(&[*value, *value, *value, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for chunk in data.chunks_exact(2) {
                rgba.extend_from_slice(&[chunk[0], chunk[0], chunk[0], 255]);
            }
        }
        other => return Err(format!("不支持的 PNG 颜色类型：{other:?}")),
    }
    Ok((info.width, info.height, rgba))
}

fn crop(frame: &RgbaFrame, x: u32, y: u32, w: u32, h: u32) -> RgbaFrame {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for row in 0..h {
        let start = (((y + row) * frame.width + x) * 4) as usize;
        let end = start + (w * 4) as usize;
        pixels.extend_from_slice(&frame.pixels[start..end]);
    }
    RgbaFrame::with_metadata(w, h, pixels, Some(65), frame.captured_at_unix_ms).expect("crop")
}

/// 按帧宽选布局：978/1354（工位4 标题条裁剪产物）用 canonical 几何，其余等宽切分。
fn recognizer_for(frame: &RgbaFrame, cards: u8) -> Recognizer {
    let layout = match frame.width {
        978 => {
            SlotLayout::canonical_title_strip(1920, 3)
                .expect("canonical")
                .0
        }
        1354 => {
            SlotLayout::canonical_title_strip(1920, 4)
                .expect("canonical")
                .0
        }
        _ => SlotLayout::equal(frame.width, cards, 65).expect("layout"),
    };
    Recognizer::load(&fixtures_dir().join("ocr").join("model"), layout).expect("recognizer")
}

#[test]
#[allow(clippy::type_complexity)]
fn real_wgc_frames_are_consumed_without_false_positives() {
    let dir = research_capture_dir();
    let cases: &[(&str, u8, Option<(u32, u32, u32, u32)>)] = &[
        // League 客户端整窗（1600x900 RGBA）+ 抓屏侧裁出的标题条/卡片区域。
        (
            "grab-leagueclientux_exe-1796057636892-full.png",
            4,
            Some((0, 0, 1600, 48)),
        ),
        (
            "grab-leagueclientux_exe-1796057636892-full.png",
            4,
            Some((200, 260, 700, 320)),
        ),
        ("grab-leagueclientux_exe-1796057636892-full.png", 4, None),
        // 工位4 grab_to_ocr 例子的裁剪产物。
        ("ocr-leagueclientux_exe-1796058213086-cards.png", 3, None),
        // Notepad 窗口（非目标帧）：标题条 / 卡片区域。
        ("grab-notepad_exe-1796055770423-title.png", 4, None),
        (
            "grab-notepad_exe-1796055770423-full.png",
            4,
            Some((0, 0, 1157, 44)),
        ),
        ("grab-notepad_exe-1796055770423-card.png", 3, None),
    ];
    let mut checked = 0usize;
    for (name, cards, crop_region) in cases {
        let path = dir.join(name);
        if !path.exists() {
            eprintln!("[skip] 缺少 {}（见文件头注释）", path.display());
            continue;
        }
        let (width, height, pixels) = read_png(&path).expect("decode png");
        let mut frame =
            RgbaFrame::with_metadata(width, height, pixels, Some(65), 0).expect("frame");
        if let Some((x, y, w, h)) = crop_region {
            frame = crop(&frame, *x, *y, *w, *h);
        }
        let recognizer = recognizer_for(&frame, *cards);
        // 非目标帧：不 panic，且不产生假阳性。
        let result = recognizer.recognize(&frame);
        assert!(
            result.is_empty(),
            "{name} 非目标帧不应识别出卡牌：{:?}",
            result.cards
        );
        // 同一帧两次识别签名相同（缓存判据可用）。
        let a = recognizer.frame_signature(&frame).expect("signature");
        let b = recognizer.frame_signature(&frame).expect("signature");
        assert_eq!(a, b, "{name} 静帧签名不稳定");
        checked += 1;
    }
    if checked == 0 {
        eprintln!("[skip] .research/capture 里没有可用帧");
        return;
    }
    println!("真实 WGC 帧联调：{checked} 帧全部被识别层消费（非目标帧 -> 空结果，无 panic）");
}
