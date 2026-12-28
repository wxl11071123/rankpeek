//! 工位5 接入示例：`CapturedFrame` → `ScreenRegion` 裁剪 → 保存 PNG / 传给识别接口。
//!
//! 本示例同时是「给识别方的固定输入格式」的可执行契约：
//!
//! 1. 抓屏层保证 `stride == width * 4`、`data.len() == stride * height`、
//!    像素为紧密 RGBA8（R 在最低地址、alpha=255）；
//! 2. `CapturedFrame.region` 是帧内坐标（不是屏幕坐标），裁剪后为实际区域；
//! 3. 识别接口只需要 `(data, width, height, stride)` 四个参数；
//! 4. 需要屏幕坐标（浮窗定位）时用 `CaptureInfo::frame_region_to_screen`。
//!
//! 用法：
//! ```text
//! cargo run -p rp-capture --example grab_to_ocr -- --title notepad-fixture --region 40,80,520,260
//! cargo run -p rp-capture --example grab_to_ocr -- --hwnd 0x10A90 --region 200,200,700,400 --out .research/capture
//! ```

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use rp_capture::frame::CapturedFrame;
use rp_capture::session::{CaptureConfig, CaptureSession};
use rp_capture::window::{self, WindowQuery};
use rp_core::capture::ScreenRegion;

fn main() -> ExitCode {
    let mut title: Option<String> = None;
    let mut process: Option<String> = None;
    let mut hwnd: Option<isize> = None;
    let mut fps: u32 = 10;
    let mut out = PathBuf::from(".research/capture");
    let mut region = ScreenRegion::default();
    let mut scale_percent: u32 = 100;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].clone();
        let mut value = || -> Option<String> {
            index += 1;
            args.get(index).cloned()
        };
        match flag.as_str() {
            "--title" => title = value(),
            "--process" => process = value(),
            "--hwnd" => {
                hwnd = value().and_then(|raw| {
                    let raw = raw.trim().to_string();
                    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                        isize::from_str_radix(hex, 16).ok()
                    } else {
                        raw.parse::<isize>().ok()
                    }
                })
            }
            "--fps" => fps = value().and_then(|raw| raw.parse().ok()).unwrap_or(10),
            "--out" => out = value().map(PathBuf::from).unwrap_or(out),
            "--scale" => {
                scale_percent = value()
                    .and_then(|raw| raw.parse().ok())
                    .unwrap_or(100)
                    .clamp(1, 100)
            }
            "--region" => {
                if let Some(raw) = value() {
                    let parts: Vec<i64> = raw
                        .split(',')
                        .filter_map(|part| part.trim().parse().ok())
                        .collect();
                    if parts.len() == 4 {
                        region = ScreenRegion::new(
                            parts[0] as i32,
                            parts[1] as i32,
                            parts[2] as u32,
                            parts[3] as u32,
                        );
                    }
                }
            }
            other => {
                eprintln!("未知参数：{other}");
                return ExitCode::from(2);
            }
        }
        index += 1;
    }
    if title.is_none() && process.is_none() && hwnd.is_none() {
        eprintln!("需要 --title / --process / --hwnd 之一");
        return ExitCode::from(2);
    }
    let _ = std::fs::create_dir_all(&out);
    let _ = window::ensure_dpi_awareness();

    // 1) 只读找到目标窗口
    let query = WindowQuery {
        hwnd,
        title_contains: title,
        process_name: process,
    };
    let target = match window::find_window(&query) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            return ExitCode::from(1);
        }
    };
    println!(
        "窗口：{} | 类名 {} | DPI {} | DWM 边界 {:?}",
        target.title, target.class_name, target.dpi, target.bounds
    );

    // 2) 启动抓屏（10 FPS，最新帧语义）
    let config = CaptureConfig::with_fps(fps);
    let mut session = match CaptureSession::start(&target, config) {
        Ok(session) => session,
        Err(err) => {
            eprintln!("启动抓屏失败：{err}");
            return ExitCode::from(1);
        }
    };
    let frame = match session.wait_first_frame(Duration::from_secs(5)) {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("等待首帧失败：{err}");
            let _ = session.stop();
            return ExitCode::from(1);
        }
    };

    // 3) 校验固定输入格式（识别方可以直接 assert 这些不变量）
    if let Err(err) = assert_contract(&frame, "整帧") {
        eprintln!("契约校验失败：{err}");
        let _ = session.stop();
        return ExitCode::from(2);
    }
    println!(
        "整帧契约 PASS：{}x{} stride={} data_len={} region={:?}",
        frame.width,
        frame.height,
        frame.stride,
        frame.data.len(),
        frame.region
    );

    // 4) 按 ScreenRegion 裁剪卡牌区（帧内坐标，物理像素；自动夹紧）
    let crop_region = if region.is_empty() {
        frame.region
    } else {
        region
    };
    let cards = match frame.crop(crop_region) {
        Some(cards) => cards,
        None => {
            eprintln!("裁剪区完全在帧外：{crop_region:?}");
            let _ = session.stop();
            return ExitCode::from(2);
        }
    };
    if let Err(err) = assert_contract(&cards, "卡牌区") {
        eprintln!("裁剪帧契约校验失败：{err}");
        let _ = session.stop();
        return ExitCode::from(2);
    }
    println!(
        "卡牌区契约 PASS：{}x{} stride={} region={:?}（请求 {:?}）",
        cards.width, cards.height, cards.stride, cards.region, crop_region
    );

    // 4b) 可选：box 下采样到 canonical 尺寸（本层默认不缩放，是否缩放由识别方决定）。
    let (cards, scaled_note) = if scale_percent < 100 {
        let target_width = (cards.width * scale_percent / 100).max(1);
        let target_height = (cards.height * scale_percent / 100).max(1);
        match cards.downscale_box(target_width, target_height) {
            Some(scaled) => {
                if let Err(err) = assert_pixel_contract(&scaled, "缩放后卡牌区") {
                    eprintln!("缩放帧契约校验失败：{err}");
                    let _ = session.stop();
                    return ExitCode::from(2);
                }
                println!(
                    "缩放 {}% → {}x{}（stride={}，region 仍为原始帧区域 {:?}）",
                    scale_percent, scaled.width, scaled.height, scaled.stride, scaled.region
                );
                let note = format!("{}%", scale_percent);
                (scaled, note)
            }
            None => {
                eprintln!("缩放失败，继续使用原始卡牌区");
                (cards, "100%".to_string())
            }
        }
    } else {
        (cards, "100%".to_string())
    };

    // 5) 识别接口边界：真实实现由工位5 的 rp-ocr 提供，只需要下面四个参数。
    //    let result = rp_ocr::recognize_cards(&cards.data, cards.width, cards.height, cards.stride);
    let mock = recognize_mock(&cards);
    println!(
        "mock 识别结果：mean_luma={:.1} 非黑像素={:.2}% fnv1a=0x{:016X}（代表识别方只依赖 data/width/height/stride）",
        mock.mean_luma,
        mock.non_black_ratio * 100.0,
        mock.hash
    );
    println!(
        "（识别输入尺寸 {}x{}，缩放 {scaled_note}）",
        cards.width, cards.height
    );

    // 6) 保存 PNG 证据（识别方也可直接消费内存中的 CapturedFrame）
    let prefix = format!(
        "ocr-{}-{}",
        sanitize(&target.process_name),
        rp_core::now_unix_ms()
    );
    let full_path = out.join(format!("{prefix}-full.png"));
    let card_path = out.join(format!("{prefix}-cards.png"));
    match (save_png(&full_path, &frame), save_png(&card_path, &cards)) {
        (Ok(()), Ok(())) => println!(
            "已保存：{}（整帧） / {}（卡牌区）",
            full_path.display(),
            card_path.display()
        ),
        (full, cards_result) => {
            eprintln!("保存 PNG 失败：整帧={full:?} 卡牌区={cards_result:?}");
        }
    }

    // 7) 帧内区域 → 屏幕物理像素（浮窗定位用）
    if let Some(info) = session.info() {
        let screen_region = info.frame_region_to_screen(cards.region);
        let (sx, sy) = info.frame_to_screen(cards.region.x, cards.region.y);
        println!(
            "屏幕映射（首帧快照）：帧原点 {:?}，卡牌区屏幕矩形 {:?}（左上角 {},{}）",
            info.frame_origin, screen_region, sx, sy
        );
    }
    // 浮窗推荐：每次显示前用 session 版本刷新窗口位置（窗口移动后仍然正确）。
    if let Some(screen_region) = session.frame_region_to_screen(cards.region) {
        println!(
            "屏幕映射（实时窗口位置）：卡牌区屏幕矩形 {:?}，窗口当前边界 {:?}",
            screen_region,
            session.current_window_bounds()
        );
    }

    // 8) 生命周期：停止并释放 D3D11/FramePool
    let stats = session.stats();
    if let Err(err) = session.stop() {
        eprintln!("停止抓屏失败：{err}");
        return ExitCode::from(1);
    }
    println!("抓屏统计：{stats:?}");
    ExitCode::SUCCESS
}

/// 识别方的固定输入契约校验（整帧/裁剪帧：region 尺寸必须等于像素尺寸）。
fn assert_contract(frame: &CapturedFrame, label: &str) -> Result<(), String> {
    assert_pixel_contract(frame, label)?;
    if frame.region.width != frame.width || frame.region.height != frame.height {
        return Err(format!(
            "{label} region {:?} 与宽高 {}x{} 不一致",
            frame.region, frame.width, frame.height
        ));
    }
    Ok(())
}

/// 像素层契约：RGBA8、stride==width*4、data.len()==stride*height、alpha=255。
///
/// 缩放帧同样满足该契约（region 仍指向原始帧区域，故不校验 region 尺寸）。
fn assert_pixel_contract(frame: &CapturedFrame, label: &str) -> Result<(), String> {
    if frame.width == 0 || frame.height == 0 {
        return Err(format!("{label} 尺寸为 0"));
    }
    if frame.stride != frame.width * 4 {
        return Err(format!(
            "{label} stride={} 应为 width*4={}",
            frame.stride,
            frame.width * 4
        ));
    }
    if frame.data.len() != frame.stride as usize * frame.height as usize {
        return Err(format!(
            "{label} data.len()={} 应为 stride*height={}",
            frame.data.len(),
            frame.stride as usize * frame.height as usize
        ));
    }
    // 抽样检查 alpha：抓屏层已归一化为 255。
    let bad_alpha = frame
        .data
        .chunks_exact(4)
        .step_by(97)
        .any(|px| px[3] != 255);
    if bad_alpha {
        return Err(format!("{label} 存在 alpha != 255 的像素"));
    }
    Ok(())
}

/// mock 识别：只使用识别方可见的四个参数（data/width/height/stride）。
fn recognize_mock(frame: &CapturedFrame) -> MockRecognition {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut sum = 0.0f64;
    let mut non_black = 0u64;
    let pixels = frame.data.chunks_exact(4);
    let mut count = 0u64;
    for px in pixels {
        count += 1;
        if px[0] | px[1] | px[2] != 0 {
            non_black += 1;
        }
        sum += (f64::from(px[0]) + f64::from(px[1]) + f64::from(px[2])) / 3.0;
        for &byte in px {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    MockRecognition {
        mean_luma: if count == 0 { 0.0 } else { sum / count as f64 },
        non_black_ratio: if count == 0 {
            0.0
        } else {
            non_black as f64 / count as f64
        },
        hash,
    }
}

struct MockRecognition {
    mean_luma: f64,
    non_black_ratio: f64,
    hash: u64,
}

fn save_png(path: &std::path::Path, frame: &CapturedFrame) -> Result<(), String> {
    let file = File::create(path).map_err(|err| err.to_string())?;
    let writer = BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
    writer
        .write_image_data(&frame.data)
        .map_err(|err| err.to_string())
}

fn sanitize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "window".to_string()
    } else {
        out
    }
}
