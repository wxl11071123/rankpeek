//! rp-demo 输入源：离线 PNG、rp-ocr 夹具标题条、真实窗口抓帧（rp-capture）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rp_capture::frame::CapturedFrame;
use rp_capture::session::{CaptureConfig, CaptureSession, CaptureStats};
use rp_capture::window::{find_window, WindowInfo, WindowQuery};
use rp_ocr::ocr::frame::RgbaFrame;

/// 仓库根目录（rp-demo 在 crates/rp-demo）。
pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// rp-ocr 夹具目录。
pub fn ocr_fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("rp-ocr")
        .join("fixtures")
}

/// OCR 模型目录（W1/b1/W2/b2/chars.json/names.json）。
pub fn ocr_model_dir() -> PathBuf {
    ocr_fixtures_dir().join("ocr").join("model")
}

/// combo 快照（安装版快照，gitignore）。
pub fn combo_path() -> PathBuf {
    repo_root()
        .join(".research")
        .join("ocr")
        .join("combo")
        .join("combo.bin")
}

/// 默认证据目录。
pub fn default_out_dir() -> PathBuf {
    repo_root().join(".research").join("demo")
}

/// 读 8bit PNG 并转成紧密 RGBA8（RGB/灰度自动补 alpha）。
pub fn read_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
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

/// 保存 RGBA8 为 PNG（截图/证据）。
pub fn save_png(path: &Path, width: u32, height: u32, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| format!("创建目录失败：{err}"))?;
    }
    let file = std::fs::File::create(path).map_err(|err| format!("创建 PNG 失败：{err}"))?;
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|err| format!("PNG 头写入失败：{err}"))?;
    writer
        .write_image_data(data)
        .map_err(|err| format!("PNG 写入失败：{err}"))
}

/// rp-ocr 夹具：把前 N 张真实标注标题条合成一张 750x43（3 卡）或 1000x43（4 卡）帧。
///
/// 与 `cargo run -p rp-ocr --example offline_pipeline` 的默认输入完全一致。
pub fn compose_fixture_frame(cards: u8) -> Result<RgbaFrame, String> {
    if cards != 3 && cards != 4 {
        return Err(format!("卡位数必须是 3 或 4，实际 {cards}"));
    }
    let dir = ocr_fixtures_dir();
    let manifest: FixtureManifest = serde_json::from_slice(
        &std::fs::read(dir.join("manifest.json"))
            .map_err(|err| format!("读夹具清单失败：{err}"))?,
    )
    .map_err(|err| format!("解析夹具清单失败：{err}"))?;
    let mut titles = Vec::new();
    for entry in manifest.ocr_titles.iter().take(cards as usize) {
        let gray = std::fs::read(
            dir.join("ocr")
                .join("titles")
                .join(format!("{}.gray", entry.slug)),
        )
        .map_err(|err| format!("读标题条 {} 失败：{err}", entry.slug))?;
        titles.push(TitleStrip {
            width: entry.width,
            height: entry.height,
            gray,
        });
    }
    if titles.len() < cards as usize {
        return Err(format!(
            "夹具标题条不足：需要 {cards}，实际 {}",
            titles.len()
        ));
    }
    const SLOT_W: u32 = 250;
    const SLOT_H: u32 = 43;
    const BG: u8 = 30;
    const TITLE_Y: u32 = 9;
    let width = SLOT_W * u32::from(cards);
    let mut gray = vec![BG; (width * SLOT_H) as usize];
    for (index, title) in titles.iter().enumerate() {
        let slot_x = index as u32 * SLOT_W;
        let x0 = slot_x + (SLOT_W - title.width) / 2;
        for y in 0..title.height {
            for x in 0..title.width {
                let dst = ((TITLE_Y + y) * width + x0 + x) as usize;
                gray[dst] = title.gray[(y * title.width + x) as usize];
            }
        }
    }
    RgbaFrame::with_metadata(
        width,
        SLOT_H,
        rgba_from_gray(&gray),
        Some(65),
        rp_core::now_unix_ms(),
    )
    .map_err(|err| format!("合成帧失败：{err}"))
}

fn rgba_from_gray(gray: &[u8]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(gray.len() * 4);
    for value in gray {
        pixels.extend_from_slice(&[*value, *value, *value, 255]);
    }
    pixels
}

#[derive(serde::Deserialize)]
struct FixtureManifest {
    ocr_titles: Vec<TitleEntry>,
}

#[derive(serde::Deserialize)]
struct TitleEntry {
    slug: String,
    width: u32,
    height: u32,
}

struct TitleStrip {
    width: u32,
    height: u32,
    gray: Vec<u8>,
}

/// 真实窗口抓帧结果。
pub struct WindowCapture {
    pub window: WindowInfo,
    pub frames: Vec<CapturedFrame>,
    pub stats: CaptureStats,
    pub first_frame_latency_ms: f64,
    pub stop_ms: f64,
}

/// 用 rp-capture 对真实窗口抓 1..N 帧（10 FPS，整帧；裁剪在识别侧做）。
pub fn capture_window(title_keyword: &str, max_frames: u32) -> Result<WindowCapture, String> {
    let _ = rp_capture::window::ensure_dpi_awareness();
    let window = find_window(&WindowQuery::by_title(title_keyword))
        .map_err(|err| format!("找窗口失败（{title_keyword}）：{err}"))?;
    let started = Instant::now();
    let mut session = CaptureSession::start(&window, CaptureConfig::with_fps(10))
        .map_err(|err| format!("启动抓屏失败：{err}"))?;
    let first = session
        .wait_first_frame(Duration::from_secs(5))
        .map_err(|err| format!("等待首帧失败：{err}"))?;
    let first_frame_latency_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut frames = vec![first];
    while (frames.len() as u32) < max_frames.max(1) {
        match session.recv_timeout(Duration::from_millis(1200)) {
            Ok(frame) => frames.push(frame),
            Err(rp_capture::RecvTimeoutError::Timeout) => break,
            Err(rp_capture::RecvTimeoutError::Closed) => break,
        }
    }
    let stats = session.stats();
    let stop_started = Instant::now();
    session
        .stop()
        .map_err(|err| format!("停止抓屏失败：{err}"))?;
    let stop_ms = stop_started.elapsed().as_secs_f64() * 1000.0;
    Ok(WindowCapture {
        window,
        frames,
        stats,
        first_frame_latency_ms,
        stop_ms,
    })
}
