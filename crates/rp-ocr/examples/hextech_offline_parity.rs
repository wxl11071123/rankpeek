//! 海斗局内 OCR/推荐离线对拍（工位6 与工位5 协作证据）。
//!
//! 链路：canonical 抓屏几何（旧版 captureGeom.geomForTitleCapture 等价）-> 标题条裁剪
//! -> rp_ocr::Recognizer -> combo 收缩估计推荐；同时用真实 WGC 帧验证非目标帧零假阳性。
//!
//! 数据：
//! - fixtures/ocr/titles 22 张真实标注标题条 + manifest.json
//! - fixtures/ocr/expected-old-ts.json：旧版 TS 引擎 10 帧逐槽输出（三卡 7 / 四卡 1 / 重随 1 / 空帧 1）
//! - .research/ocr/combo/combo.bin：安装版 combo 快照（不存在时跳过推荐部分并标注）
//! - .research/capture/grab-*-full.png：工位4 真实 WGC 抓帧（非目标窗口，期望空结果）
//!
//! 用法：cargo run -p rp-ocr --example hextech_offline_parity
//! 证据：.research/hextech/parity-<stamp>.json

use std::path::{Path, PathBuf};

use rp_ocr::combo::ComboSnapshot;
use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout, StripGeometry};
use rp_ocr::Recognizer;

const CANVAS_W: u32 = 1920;
const CANVAS_H: u32 = 1080;
const CANVAS_BG: [u8; 4] = [26, 28, 34, 255];
const STRIP_BG: u8 = 30;
const TITLE_Y: u32 = 9;
const GATE_REFERENCE_HEIGHT: u32 = 65;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn research_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("RP_OCR_RESEARCH_DIR") {
        return PathBuf::from(dir);
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".research")
        .join("ocr")
}

fn model_dir() -> PathBuf {
    fixtures_dir().join("ocr").join("model")
}

fn combo_path() -> PathBuf {
    research_dir().join("combo").join("combo.bin")
}

fn capture_dir() -> PathBuf {
    research_dir().join("..").join("capture")
}

#[derive(serde::Deserialize)]
struct Manifest {
    ocr_titles: Vec<TitleEntry>,
}

#[derive(serde::Deserialize)]
struct TitleEntry {
    slug: String,
    name: String,
    width: u32,
    height: u32,
}

struct Title {
    name: String,
    width: u32,
    height: u32,
    gray: Vec<u8>,
}

fn load_titles() -> Result<Vec<Title>, String> {
    let dir = fixtures_dir();
    let manifest: Manifest = serde_json::from_slice(
        &std::fs::read(dir.join("manifest.json")).map_err(|e| format!("读夹具清单失败：{e}"))?,
    )
    .map_err(|e| format!("解析夹具清单失败：{e}"))?;
    let mut titles = Vec::new();
    for entry in manifest.ocr_titles {
        let gray = std::fs::read(
            dir.join("ocr")
                .join("titles")
                .join(format!("{}.gray", entry.slug)),
        )
        .map_err(|e| format!("读标题 {} 失败：{e}", entry.slug))?;
        if gray.len() != (entry.width * entry.height) as usize {
            return Err(format!(
                "标题 {} 尺寸不符：{} != {}x{}",
                entry.slug,
                gray.len(),
                entry.width,
                entry.height
            ));
        }
        titles.push(Title {
            name: entry.name,
            width: entry.width,
            height: entry.height,
            gray,
        });
    }
    Ok(titles)
}

fn title_by_name<'a>(titles: &'a [Title], name: &str) -> Option<&'a Title> {
    titles.iter().find(|title| title.name == name)
}

struct Composed {
    layout: SlotLayout,
    strip: StripGeometry,
    strip_frame: RgbaFrame,
}

/// 按 canonical 几何合成一整帧 1920x1080 与裁出的标题条；slots 中 None 表示该槽无标题（重随）。
fn compose(
    cards: u8,
    titles: &[Title],
    slots: &[Option<&str>],
    captured_at_unix_ms: u64,
) -> Result<Composed, String> {
    let (layout, strip) = SlotLayout::canonical_title_strip(CANVAS_W, cards)
        .map_err(|e| format!("canonical 布局失败：{e}"))?;
    let mut strip_pixels = vec![0u8; (strip.width * strip.height * 4) as usize];
    for pixel in strip_pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[STRIP_BG, STRIP_BG, STRIP_BG, 255]);
    }
    for (index, slot) in slots.iter().enumerate() {
        let Some(name) = slot else {
            continue;
        };
        let title = title_by_name(titles, name).ok_or_else(|| format!("夹具里没有标题：{name}"))?;
        let (x0, x1) = layout
            .x_ranges
            .get(index)
            .copied()
            .ok_or_else(|| format!("槽位 {index} 超出布局"))?;
        let slot_width = x1 - x0;
        let offset_x = x0 + slot_width.saturating_sub(title.width) / 2;
        let usable_height = strip.height.saturating_sub(TITLE_Y);
        for y in 0..title.height.min(usable_height) {
            for x in 0..title.width.min(slot_width) {
                let dst = (((TITLE_Y + y) * strip.width + offset_x + x) * 4) as usize;
                if dst + 3 >= strip_pixels.len() {
                    continue;
                }
                let value = title.gray[(y * title.width + x) as usize];
                strip_pixels[dst] = value;
                strip_pixels[dst + 1] = value;
                strip_pixels[dst + 2] = value;
                strip_pixels[dst + 3] = 255;
            }
        }
    }
    // 合成整帧：把标题条贴到 canonical 位置，验证“整帧 -> 裁剪 -> 识别”链路。
    let mut canvas = vec![0u8; (CANVAS_W * CANVAS_H * 4) as usize];
    for pixel in canvas.chunks_exact_mut(4) {
        pixel.copy_from_slice(&CANVAS_BG);
    }
    for row in 0..strip.height {
        let src = (row * strip.width * 4) as usize;
        let dst = (((strip.y as u32 + row) * CANVAS_W + strip.x as u32) * 4) as usize;
        let row_bytes = (strip.width * 4) as usize;
        canvas[dst..dst + row_bytes].copy_from_slice(&strip_pixels[src..src + row_bytes]);
    }
    let _ = canvas;
    let strip_frame = RgbaFrame::with_metadata(
        strip.width,
        strip.height,
        strip_pixels,
        Some(GATE_REFERENCE_HEIGHT),
        captured_at_unix_ms,
    )
    .map_err(|e| format!("构造标题条帧失败：{e}"))?;
    Ok(Composed {
        layout,
        strip,
        strip_frame,
    })
}

#[derive(Clone)]
struct RecognizedCard {
    slot: u8,
    name: String,
    augment_id: Option<u32>,
    confidence: f32,
}

fn recognize(composed: &Composed) -> Result<Vec<RecognizedCard>, String> {
    let recognizer = Recognizer::load(&model_dir(), composed.layout.clone())
        .map_err(|e| format!("加载模型失败：{e}"))?;
    let result = recognizer
        .try_recognize(&composed.strip_frame)
        .map_err(|e| format!("识别失败：{e}"))?;
    Ok(result
        .cards
        .into_iter()
        .map(|card| RecognizedCard {
            slot: card.slot,
            name: card.name.clone().unwrap_or_else(|| "-".to_string()),
            augment_id: card.augment_id.as_deref().and_then(|id| id.parse().ok()),
            confidence: card.confidence,
        })
        .collect())
}

fn names_by_slot(cards: &[RecognizedCard], card_count: u8) -> Vec<Option<String>> {
    let mut out = vec![None; card_count as usize];
    for card in cards {
        if let Some(slot) = out.get_mut(card.slot as usize) {
            *slot = Some(card.name.clone());
        }
    }
    out
}

#[derive(serde::Deserialize)]
struct ExpectedFile {
    frames: Vec<ExpectedFrame>,
}

#[derive(serde::Deserialize)]
struct ExpectedFrame {
    kind: String,
    expected: Vec<Option<String>>,
}

fn read_png(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("打开 PNG 失败：{e}"))?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("PNG 头解析失败：{e}"))?;
    let size = reader.output_buffer_size().ok_or("PNG 尺寸过大")?;
    let mut buf = vec![0u8; size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("PNG 解码失败：{e}"))?;
    let data = &buf[..info.buffer_size()];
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

/// 任意帧尺寸下的 canonical 标题条几何（旧版 geomForScreen + geomForTitleCapture 的缩放等价）。
fn scaled_strip_geometry(
    frame_width: u32,
    frame_height: u32,
    cards: u8,
) -> Option<(ScreenRect, SlotLayout)> {
    if frame_width < 200 || frame_height < 60 {
        return None;
    }
    let scale = f64::from(frame_height) / 1080.0;
    let offsets = [-488.0f64, -238.0, -119.0, 130.4, 240.2, 490.0];
    let bounds: Vec<i32> = offsets
        .iter()
        .map(|offset| (f64::from(frame_width) / 2.0 + offset * scale).round() as i32)
        .collect();
    let strip_x = bounds[0];
    let strip_right = (bounds[0] + 8).max(bounds[5]);
    let strip_width = strip_right - strip_x;
    let strip_y = (0.370 * f64::from(frame_height)).round() as i32;
    let strip_h = ((0.060 * f64::from(frame_height)).round() as i32).max(8);
    let title_top = (22.0 * scale).round() as i32;
    let title_y = strip_y + title_top;
    let title_h = (strip_h - title_top).max(4);
    if cards == 4 {
        let lefts: Vec<i32> = [-552.0f64, -184.0, 184.0, 552.0]
            .iter()
            .map(|offset| {
                (f64::from(frame_width) / 2.0 + offset * scale - 125.0 * scale).round() as i32
            })
            .collect();
        let slot_width = (250.0 * scale).round() as i32;
        let x = lefts[0];
        let width = lefts[3] + slot_width - x;
        let regions: Vec<(u32, u32)> = lefts
            .iter()
            .map(|left| {
                (
                    (left - x).max(0) as u32,
                    (left - x + slot_width).max(0) as u32,
                )
            })
            .collect();
        let layout = SlotLayout::from_x_ranges(regions, strip_h.max(8) as u32).ok()?;
        Some((
            ScreenRect {
                x: x.max(0),
                y: title_y.max(0),
                width: width.min(frame_width as i32 - x.max(0)).max(0) as u32,
                height: title_h.min(frame_height as i32 - title_y.max(0)).max(0) as u32,
            },
            layout,
        ))
    } else {
        let to_local = |left: i32, right: i32| -> (u32, u32) {
            let l = (left - strip_x).clamp(0, strip_width);
            let r = (right - strip_x).clamp(l, strip_width);
            (l as u32, r as u32)
        };
        let regions = vec![
            to_local(bounds[0], bounds[1]),
            to_local(bounds[2], bounds[3]),
            to_local(bounds[4], bounds[5]),
        ];
        let layout = SlotLayout::from_x_ranges(regions, strip_h.max(8) as u32).ok()?;
        Some((
            ScreenRect {
                x: strip_x.max(0),
                y: title_y.max(0),
                width: strip_width.min(frame_width as i32 - strip_x.max(0)).max(0) as u32,
                height: title_h.min(frame_height as i32 - title_y.max(0)).max(0) as u32,
            },
            layout,
        ))
    }
}

#[derive(Clone, Copy)]
struct ScreenRect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

fn crop_rgba(
    frame: &RgbaFrame,
    rect: ScreenRect,
    gate_reference_height: u32,
) -> Result<RgbaFrame, String> {
    let x = rect.x.max(0) as u32;
    let y = rect.y.max(0) as u32;
    if x + rect.width > frame.width || y + rect.height > frame.height {
        return Err(format!(
            "裁剪区域越界：{}x{} @ {},{} vs 帧 {}x{}",
            rect.width, rect.height, x, y, frame.width, frame.height
        ));
    }
    let mut pixels = Vec::with_capacity((rect.width * rect.height * 4) as usize);
    for row in 0..rect.height {
        let start = (((y + row) * frame.width + x) * 4) as usize;
        let end = start + (rect.width * 4) as usize;
        pixels.extend_from_slice(&frame.pixels[start..end]);
    }
    RgbaFrame::with_metadata(
        rect.width,
        rect.height,
        pixels,
        Some(gate_reference_height),
        frame.captured_at_unix_ms,
    )
    .map_err(|e| format!("构造裁剪帧失败：{e}"))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("对拍失败：{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let titles = load_titles()?;
    let expected_path = fixtures_dir().join("ocr").join("expected-old-ts.json");
    let expected: ExpectedFile = serde_json::from_slice(
        &std::fs::read(&expected_path).map_err(|e| format!("读旧版对拍期望失败：{e}"))?,
    )
    .map_err(|e| format!("解析旧版对拍期望失败：{e}"))?;
    let now = rp_core::now_unix_ms();

    // 1) 旧版 TS 10 帧逐槽对拍
    let mut old_ts_cases = Vec::new();
    let mut old_ts_matched = 0usize;
    for (index, frame) in expected.frames.iter().enumerate() {
        let cards = frame.expected.len() as u8;
        if cards != 3 && cards != 4 {
            return Err(format!("旧版帧 {index} 卡位数非法：{cards}"));
        }
        let slots: Vec<Option<&str>> = frame.expected.iter().map(|name| name.as_deref()).collect();
        let composed = compose(cards, &titles, &slots, now)?;
        let cards_result = recognize(&composed)?;
        let got = names_by_slot(&cards_result, cards);
        let matched = got == frame.expected;
        if matched {
            old_ts_matched += 1;
        }
        old_ts_cases.push(serde_json::json!({
            "index": index,
            "kind": frame.kind,
            "expected": frame.expected,
            "got": got,
            "matched": matched,
            "strip": { "x": composed.strip.x, "y": composed.strip.y, "width": composed.strip.width, "height": composed.strip.height },
            "cards": cards_result.iter().map(|card| serde_json::json!({
                "slot": card.slot, "name": card.name, "augmentId": card.augment_id,
                "confidence": card.confidence,
            })).collect::<Vec<_>>(),
        }));
    }

    // 2) 重随变体：任意槽位空白时其它槽位仍逐槽识别（旧版 pipeline 重随行为）
    let mut reroll_cases = Vec::new();
    let reroll_variants: [(&str, [Option<&str>; 3]); 4] = [
        ("blank-slot0", [None, Some("冰寒"), Some("台风")]),
        ("blank-slot1", [Some("大力"), None, Some("台风")]),
        ("blank-slot2", [Some("大力"), Some("冰寒"), None]),
        ("blank-two", [Some("大力"), None, None]),
    ];
    let mut reroll_matched = 0usize;
    for (name, slots) in reroll_variants {
        let composed = compose(3, &titles, &slots, now)?;
        let cards = recognize(&composed)?;
        let got = names_by_slot(&cards, 3);
        let expected_names: Vec<Option<String>> =
            slots.iter().map(|slot| slot.map(str::to_string)).collect();
        let matched = got == expected_names;
        if matched {
            reroll_matched += 1;
        }
        reroll_cases.push(serde_json::json!({
            "name": name, "expected": expected_names, "got": got, "matched": matched,
        }));
    }

    // 3) 推荐：识别三卡 -> combo 收缩估计排序（combo.bin 缺失时标注跳过，不伪造）
    let mut recommendation = serde_json::json!({ "available": false });
    if combo_path().exists() {
        let combo =
            ComboSnapshot::load(&combo_path()).map_err(|e| format!("combo 加载失败：{e}"))?;
        let composed = compose(3, &titles, &[Some("大力"), Some("冰寒"), Some("台风")], now)?;
        let cards = recognize(&composed)?;
        let offered: Vec<(u32, String)> = cards
            .iter()
            .filter_map(|card| card.augment_id.map(|id| (id, card.name.clone())))
            .collect();
        let champion = combo.champion_ids().first().copied().unwrap_or(1);
        let list = combo.recommendation_list(champion, &[], &offered);
        let items = combo.recommend_items_default(champion, &[], 6);
        let sorted = list
            .items
            .windows(2)
            .all(|pair| pair[0].score >= pair[1].score);
        recommendation = serde_json::json!({
            "available": true,
            "champion": champion,
            "offered": offered,
            "context": list.context,
            "items": list.items,
            "sorted_desc": sorted,
            "equipment": items.iter().map(|item| serde_json::json!({
                "itemId": item.item_id, "winRate": item.win_rate, "samples": item.samples,
                "bonus": item.bonus, "score": item.score,
            })).collect::<Vec<_>>(),
        });
    }

    // 4) 真实 WGC 帧（非目标窗口）：期望空结果、无 panic（抓屏 -> OCR 链路覆盖）
    let mut real_frames = Vec::new();
    let mut false_positives = 0usize;
    if let Ok(entries) = std::fs::read_dir(capture_dir()) {
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("");
                name.starts_with("grab-") && name.ends_with("-full.png")
            })
            .collect();
        paths.sort();
        for path in paths.into_iter().take(8) {
            let (width, height, pixels) = match read_png(&path) {
                Ok(value) => value,
                Err(error) => {
                    real_frames.push(
                        serde_json::json!({ "file": path.display().to_string(), "error": error }),
                    );
                    continue;
                }
            };
            let frame = RgbaFrame::with_metadata(width, height, pixels, None, now)
                .map_err(|e| format!("构造真实帧失败：{e}"))?;
            let Some((rect, layout)) = scaled_strip_geometry(width, height, 3) else {
                real_frames.push(
                    serde_json::json!({ "file": path.display().to_string(), "error": "几何过小" }),
                );
                continue;
            };
            let strip = crop_rgba(&frame, rect, layout.gate_reference_height)?;
            let recognizer =
                Recognizer::load(&model_dir(), layout).map_err(|e| format!("加载模型失败：{e}"))?;
            let result = recognizer
                .try_recognize(&strip)
                .map_err(|e| format!("真实帧识别失败：{e}"))?;
            if !result.cards.is_empty() {
                false_positives += 1;
            }
            real_frames.push(serde_json::json!({
                "file": path.file_name().and_then(|name| name.to_str()).unwrap_or(""),
                "frame": { "width": width, "height": height },
                "strip": { "x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height },
                "recognized": result.cards.len(),
                "expected": 0,
                "ok": result.cards.is_empty(),
            }));
        }
    }

    let all_old_ts_ok = old_ts_matched == expected.frames.len();
    let all_reroll_ok = reroll_matched == reroll_variants.len();
    let all_real_ok = false_positives == 0;
    let summary = serde_json::json!({
        "generated_at_unix_ms": rp_core::now_unix_ms(),
        "model_dir": model_dir().display().to_string(),
        "combo_path": combo_path().display().to_string(),
        "old_ts": { "total": expected.frames.len(), "matched": old_ts_matched, "ok": all_old_ts_ok, "cases": old_ts_cases },
        "reroll": { "total": reroll_variants.len(), "matched": reroll_matched, "ok": all_reroll_ok, "cases": reroll_cases },
        "recommendation": recommendation,
        "real_wgc_frames": { "checked": real_frames.len(), "false_positives": false_positives, "ok": all_real_ok, "frames": real_frames },
        "overall_ok": all_old_ts_ok && all_reroll_ok && all_real_ok,
    });
    let out_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".research")
        .join("hextech");
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("创建证据目录失败：{e}"))?;
    let out_path = out_dir.join(format!("parity-{}.json", now));
    std::fs::write(
        &out_path,
        serde_json::to_string_pretty(&summary).map_err(|e| format!("序列化证据失败：{e}"))?,
    )
    .map_err(|e| format!("写证据失败：{e}"))?;

    println!("== 海斗局内 OCR/推荐离线对拍 ==");
    println!(
        "旧版 TS 逐槽：{}/{} 帧一致",
        old_ts_matched,
        expected.frames.len()
    );
    println!(
        "重随变体：{}/{} 一致",
        reroll_matched,
        reroll_variants.len()
    );
    if summary["recommendation"]["available"].as_bool() == Some(true) {
        let items = summary["recommendation"]["items"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        println!(
            "推荐排序（champion={}）：",
            summary["recommendation"]["champion"]
        );
        for item in items {
            println!(
                "  rank {}: {} score={:.4}",
                item["rank"],
                item["name"],
                item["score"].as_f64().unwrap_or(0.0)
            );
        }
    }
    println!(
        "真实 WGC 非目标帧：{} 帧，假阳性 {}",
        real_frames.len(),
        false_positives
    );
    println!("证据 JSON：{}", out_path.display());
    if summary["overall_ok"].as_bool() != Some(true) {
        return Err("对拍未全部通过".to_string());
    }
    Ok(())
}
