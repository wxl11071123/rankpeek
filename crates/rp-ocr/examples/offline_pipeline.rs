//! 端到端离线链路 demo：固定帧 -> 识别 -> combo 统计推荐排序 -> JSON/表格。
//!
//! 证明「抓屏输入格式 -> Recognizer::recognize -> 卡牌名 -> 推荐排序」全链路在 Rust 侧可复现，
//! 不依赖游戏/旧版进程。
//!
//! 用法（在仓库根目录）：
//!
//!   cargo run -p rp-ocr --example offline_pipeline
//!       默认：用 fixtures/ocr/titles 里三张真实标注标题条合成 250x43 三卡帧。
//!
//!   cargo run -p rp-ocr --example offline_pipeline -- --json
//!       同上，输出机器可读 JSON。
//!
//!   cargo run -p rp-ocr --example offline_pipeline -- --png frame.png
//!       读真实 PNG 帧（RGBA/RGB/灰度 8bit；工位4 的 grab_to_ocr 截图可直接喂）。
//!
//!   cargo run -p rp-ocr --example offline_pipeline -- --frame frame.rgba --width 750 --height 43
//!       读原始 RGBA8 帧（紧密 stride，即 rp-capture::CapturedFrame.data 的布局）。
//!
//!   cargo run -p rp-ocr --example offline_pipeline -- --dump-frame demo.rgba
//!       把默认合成帧写成 RGBA 文件，供抓屏侧/回归脚本复用同一份输入。
//!
//!   cargo run -p rp-ocr --example offline_pipeline -- --champion 103 --picked 1001,1002
//!       指定 combo 推荐用的英雄 championId 与已选强化 augmentId。
//!
//! combo.bin 默认从 .research/ocr/combo/combo.bin 读（安装版快照，gitignore）；
//! 文件不存在时仍会输出识别结果，并提示推荐部分已跳过。

use std::path::{Path, PathBuf};

use rp_ocr::combo::ComboSnapshot;
use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout};
use rp_ocr::Recognizer;

const SLOT_W: u32 = 250;
const SLOT_H: u32 = 43;
const BG: u8 = 30;
const TITLE_Y: u32 = 9;
const GATE_REFERENCE_HEIGHT: u32 = 65;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn default_combo_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join(".research")
        .join("ocr")
        .join("combo")
        .join("combo.bin")
}

#[derive(Default)]
struct Args {
    png: Option<PathBuf>,
    frame: Option<PathBuf>,
    width: Option<u32>,
    height: Option<u32>,
    cards: Option<u8>,
    champion: Option<u32>,
    picked: Vec<u32>,
    combo: Option<PathBuf>,
    geometry: Option<String>,
    /// x,y,w,h：从整帧裁出标题条（模拟抓屏侧按 ScreenRegion 裁剪）。
    crop: Option<(u32, u32, u32, u32)>,
    gate_height: Option<u32>,
    json: bool,
    dump_frame: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--png" => args.png = Some(PathBuf::from(iter.next().ok_or("--png 缺少路径")?)),
            "--frame" => args.frame = Some(PathBuf::from(iter.next().ok_or("--frame 缺少路径")?)),
            "--width" => {
                args.width = Some(
                    iter.next()
                        .ok_or("--width 缺少数值")?
                        .parse()
                        .map_err(|_| "--width 不是整数")?,
                )
            }
            "--height" => {
                args.height = Some(
                    iter.next()
                        .ok_or("--height 缺少数值")?
                        .parse()
                        .map_err(|_| "--height 不是整数")?,
                )
            }
            "--cards" => {
                args.cards = Some(
                    iter.next()
                        .ok_or("--cards 缺少数值")?
                        .parse()
                        .map_err(|_| "--cards 只能是 3 或 4")?,
                )
            }
            "--champion" => {
                args.champion = Some(
                    iter.next()
                        .ok_or("--champion 缺少数值")?
                        .parse()
                        .map_err(|_| "--champion 不是整数")?,
                )
            }
            "--picked" => {
                let value = iter.next().ok_or("--picked 缺少列表")?;
                if !value.is_empty() {
                    for part in value.split(',') {
                        args.picked
                            .push(part.parse().map_err(|_| "--picked 含非整数")?);
                    }
                }
            }
            "--combo" => args.combo = Some(PathBuf::from(iter.next().ok_or("--combo 缺少路径")?)),
            "--geometry" => {
                let value = iter.next().ok_or("--geometry 缺少值")?;
                if value != "canonical" && value != "equal" {
                    return Err("--geometry 只能是 canonical 或 equal".to_string());
                }
                args.geometry = Some(value);
            }
            "--crop" => {
                let value = iter.next().ok_or("--crop 缺少 x,y,w,h")?;
                let parts: Vec<&str> = value.split(',').collect();
                if parts.len() != 4 {
                    return Err("--crop 格式应为 x,y,w,h".to_string());
                }
                let mut nums = [0u32; 4];
                for (i, part) in parts.iter().enumerate() {
                    nums[i] = part.parse().map_err(|_| "--crop 含非整数")?;
                }
                args.crop = Some((nums[0], nums[1], nums[2], nums[3]));
            }
            "--gate-height" => {
                args.gate_height = Some(
                    iter.next()
                        .ok_or("--gate-height 缺少数值")?
                        .parse()
                        .map_err(|_| "--gate-height 不是整数")?,
                )
            }
            "--json" => args.json = true,
            "--dump-frame" => {
                args.dump_frame = Some(PathBuf::from(iter.next().ok_or("--dump-frame 缺少路径")?))
            }
            "--help" | "-h" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(args)
}

fn usage() -> &'static str {
    "offline_pipeline [--png FILE | --frame FILE --width W --height H] [--cards 3|4]\n\
     \t[--champion ID] [--picked ID,ID] [--combo PATH] [--json] [--dump-frame FILE]"
}

fn main() {
    if let Err(err) = run() {
        eprintln!("错误：{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let (frame, cards) = build_frame(&args)?;
    let frame = match args.crop {
        Some((x, y, w, h)) => crop_frame(&frame, x, y, w, h, args.gate_height)?,
        None => frame,
    };
    if let Some(path) = &args.dump_frame {
        std::fs::write(path, &frame.pixels).map_err(|err| format!("写帧失败：{err}"))?;
        eprintln!(
            "已写出 RGBA 帧：{}（{}x{}）",
            path.display(),
            frame.width,
            frame.height
        );
    }
    let layout = build_layout(&frame, cards, args.geometry.as_deref())?;
    let model_dir = fixtures_dir().join("ocr").join("model");
    let recognizer =
        Recognizer::load(&model_dir, layout).map_err(|err| format!("加载识别模型失败：{err}"))?;
    let result = recognizer
        .try_recognize(&frame)
        .map_err(|err| format!("识别失败：{err}"))?;

    let mut card_rows = Vec::new();
    for slot in 0..cards {
        let card = result.cards.iter().find(|card| card.slot == slot);
        card_rows.push(serde_json::json!({
            "slot": slot,
            "name": card.and_then(|c| c.name.clone()),
            "augmentId": card.and_then(|c| c.augment_id.clone()),
            "confidence": card.map(|c| c.confidence),
        }));
    }

    // 推荐：识别出的 augmentId 作为候选，按 combo 快照的收缩估计排序。
    let combo_path = args.combo.clone().unwrap_or_else(default_combo_path);
    let combo = if combo_path.exists() {
        match ComboSnapshot::load(&combo_path) {
            Ok(snapshot) => Some(snapshot),
            Err(err) => {
                eprintln!("combo 快照加载失败（跳过推荐）：{err}");
                None
            }
        }
    } else {
        eprintln!(
            "combo 快照不存在（跳过推荐）：{}（见 docs/research/ocr-pipeline.md §8）",
            combo_path.display()
        );
        None
    };

    let mut recommendation = serde_json::Value::Null;
    if let Some(combo) = &combo {
        let champion = args
            .champion
            .or_else(|| combo.champion_ids().first().copied())
            .ok_or("快照里没有英雄")?;
        let candidates: Vec<u32> = result
            .cards
            .iter()
            .filter_map(|card| card.augment_id.as_deref().and_then(|id| id.parse().ok()))
            .collect();
        let estimates = combo.estimate_augments(champion, Some(&args.picked), &candidates);
        let mut ranked: Vec<serde_json::Value> = candidates
            .iter()
            .zip(estimates.iter())
            .map(|(augment_id, estimate)| {
                serde_json::json!({
                    "augmentId": augment_id,
                    "winRate": estimate.win_rate,
                    "samples": estimate.samples,
                    "level": estimate.level.as_str(),
                    "confident": estimate.confident,
                    "synthetic": estimate.synthetic,
                })
            })
            .collect();
        ranked.sort_by(|a, b| {
            let wa = a["winRate"].as_f64().unwrap_or(f64::NEG_INFINITY);
            let wb = b["winRate"].as_f64().unwrap_or(f64::NEG_INFINITY);
            wb.partial_cmp(&wa).unwrap_or(std::cmp::Ordering::Equal)
        });
        let items = combo.recommend_items_default(champion, &args.picked, 6);
        recommendation = serde_json::json!({
            "championId": champion,
            "pickedAugments": args.picked,
            "ranked": ranked,
            "items": items.iter().map(|item| serde_json::json!({
                "itemId": item.item_id,
                "winRate": item.win_rate,
                "samples": item.samples,
                "bonus": item.bonus,
                "pickRate": item.pick_rate,
                "score": item.score,
            })).collect::<Vec<_>>(),
        });
    }

    let output = serde_json::json!({
        "frame": {"width": frame.width, "height": frame.height, "cards": cards},
        "recognized": card_rows,
        "recommendation": recommendation,
    });
    if args.json {
        println!("{}", serde_json::to_string_pretty(&output).expect("json"));
        return Ok(());
    }
    println!(
        "帧 {}x{} / {} 卡位，识别到 {} 张",
        frame.width,
        frame.height,
        cards,
        result.cards.len()
    );
    for row in &card_rows {
        let name = row["name"].as_str().unwrap_or("-");
        let augment_id = row["augmentId"].as_str().unwrap_or("-");
        let confidence = row["confidence"].as_f64().unwrap_or(0.0);
        println!(
            "  卡位 {}: {:12} augmentId={:6} 置信度={:.3}",
            row["slot"], name, augment_id, confidence
        );
    }
    if recommendation.is_null() {
        return Ok(());
    }
    println!(
        "推荐（英雄 {}，已选 {:?}）：",
        recommendation["championId"], recommendation["pickedAugments"]
    );
    for (index, row) in recommendation["ranked"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .enumerate()
    {
        let win_rate = row["winRate"]
            .as_f64()
            .map(|v| format!("{:.2}%", v * 100.0))
            .unwrap_or_else(|| "无数据".to_string());
        println!(
            "  {}. augmentId={:6} 胜率={:>7} 样本={:>6} 层={:8} confident={}",
            index + 1,
            row["augmentId"],
            win_rate,
            row["samples"],
            row["level"].as_str().unwrap_or("-"),
            row["confident"]
        );
    }
    if let Some(items) = recommendation["items"].as_array() {
        if !items.is_empty() {
            println!("装备推荐：");
            for item in items {
                println!(
                    "  itemId={:6} 胜率={:.2}% 样本={:>6} 加成={:+.3}pp",
                    item["itemId"],
                    item["winRate"].as_f64().unwrap_or(0.0) * 100.0,
                    item["samples"],
                    item["bonus"].as_f64().unwrap_or(0.0) * 100.0
                );
            }
        }
    }
    Ok(())
}

/// 从整帧裁出一个矩形（RGBA8，行优先），模拟抓屏侧按 ScreenRegion 裁剪。
fn crop_frame(
    frame: &RgbaFrame,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    gate_height: Option<u32>,
) -> Result<RgbaFrame, String> {
    if width == 0 || height == 0 || x + width > frame.width || y + height > frame.height {
        return Err(format!(
            "裁剪区域 {}x{} @({},{}) 超出帧 {}x{}",
            width, height, x, y, frame.width, frame.height
        ));
    }
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        let start = (((y + row) * frame.width + x) * 4) as usize;
        let end = start + (width * 4) as usize;
        pixels.extend_from_slice(&frame.pixels[start..end]);
    }
    RgbaFrame::with_metadata(
        width,
        height,
        pixels,
        Some(gate_height.unwrap_or(GATE_REFERENCE_HEIGHT)),
        frame.captured_at_unix_ms,
    )
    .map_err(|err| format!("裁剪帧失败：{err}"))
}

/// 选择卡位布局：
/// - equal：等宽切分（内置合成帧 / 固定夹具）；
/// - canonical：旧版 captureGeom 的真实几何（1080p 三卡标题条 978x43、四卡 1354x43，
///   卡位 x 区间 250/369/728 与 0/368/736/1104）；
/// - 未指定时按帧宽自动识别：978/1354 宽 -> canonical，其余 -> equal。
fn build_layout(
    frame: &RgbaFrame,
    cards: u8,
    geometry: Option<&str>,
) -> Result<SlotLayout, String> {
    let canonical = SlotLayout::canonical_title_strip(1920, cards)
        .map_err(|err| format!("canonical 布局失败：{err}"))?;
    let use_canonical = match geometry {
        Some("canonical") => true,
        Some("equal") => false,
        _ => frame.width == canonical.1.width,
    };
    if use_canonical {
        return Ok(canonical.0);
    }
    SlotLayout::equal(frame.width, cards, GATE_REFERENCE_HEIGHT)
        .map_err(|err| format!("布局失败：{err}"))
}

fn build_frame(args: &Args) -> Result<(RgbaFrame, u8), String> {
    if let Some(path) = &args.frame {
        let width = args.width.ok_or("--frame 需要 --width")?;
        let height = args.height.ok_or("--frame 需要 --height")?;
        let pixels = std::fs::read(path).map_err(|err| format!("读帧失败：{err}"))?;
        let frame = RgbaFrame::with_metadata(width, height, pixels, Some(GATE_REFERENCE_HEIGHT), 0)
            .map_err(|err| format!("帧格式错误：{err}"))?;
        let cards = args.cards.unwrap_or(if width >= 1000 { 4 } else { 3 });
        return Ok((frame, cards));
    }
    if let Some(path) = &args.png {
        let (width, height, pixels) = read_png(path)?;
        let frame = RgbaFrame::with_metadata(width, height, pixels, Some(GATE_REFERENCE_HEIGHT), 0)
            .map_err(|err| format!("PNG 帧格式错误：{err}"))?;
        let cards = args.cards.unwrap_or(if width >= 1000 { 4 } else { 3 });
        return Ok((frame, cards));
    }
    // 默认：用 fixtures 里三张真实标注标题条合成一帧。
    let titles = load_demo_titles()?;
    let cards = args.cards.unwrap_or(3);
    if cards != 3 && cards != 4 {
        return Err("--cards 只能是 3 或 4".to_string());
    }
    let frame = compose_titles(&titles[..cards as usize], cards)?;
    Ok((frame, cards))
}

struct TitleStrip {
    width: u32,
    height: u32,
    gray: Vec<u8>,
}

#[derive(serde::Deserialize)]
struct TitleEntry {
    slug: String,
    width: u32,
    height: u32,
}

#[derive(serde::Deserialize)]
struct FixtureManifest {
    ocr_titles: Vec<TitleEntry>,
}

fn load_demo_titles() -> Result<Vec<TitleStrip>, String> {
    let dir = fixtures_dir();
    let manifest: FixtureManifest = serde_json::from_slice(
        &std::fs::read(dir.join("manifest.json"))
            .map_err(|err| format!("读夹具清单失败：{err}"))?,
    )
    .map_err(|err| format!("解析夹具清单失败：{err}"))?;
    let mut titles = Vec::new();
    for entry in manifest.ocr_titles.iter().take(4) {
        let gray = std::fs::read(
            dir.join("ocr")
                .join("titles")
                .join(format!("{}.gray", entry.slug)),
        )
        .map_err(|err| format!("读标题条失败：{err}"))?;
        titles.push(TitleStrip {
            width: entry.width,
            height: entry.height,
            gray,
        });
    }
    if titles.is_empty() {
        return Err("夹具里没有标题条".to_string());
    }
    Ok(titles)
}

fn compose_titles(titles: &[TitleStrip], cards: u8) -> Result<RgbaFrame, String> {
    let width = SLOT_W * cards as u32;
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
    let mut pixels = Vec::with_capacity(gray.len() * 4);
    for value in &gray {
        pixels.extend_from_slice(&[*value, *value, *value, 255]);
    }
    RgbaFrame::with_metadata(width, SLOT_H, pixels, Some(GATE_REFERENCE_HEIGHT), 0)
        .map_err(|err| format!("合成帧失败：{err}"))
}

/// 读 8bit PNG 并转成紧密 RGBA8（RGB/灰度自动补 alpha）。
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
