//! rp-demo：端到端离线演示（抓屏 -> 识别 -> 推荐 -> 浮窗）。
//!
//! 由工位4 实现，作为「首条链路跑通后继续推进 OCR/抓屏/浮窗下一块验收」的集成入口：
//! - --png <帧PNG>：读 PNG 帧（标题条或整帧）-> canonical 卡牌几何裁剪 -> rp-ocr 识别 -> combo 推荐；
//! - --window <标题关键字>：rp-capture 真实抓帧（10fps，1..N 帧）-> 同一识别/推荐链路；
//! - --fixtures（默认）：用 rp-ocr 夹具标题条合成三/四卡帧，验证 3/3 识别 + 推荐；
//! - --overlay：把识别/推荐结果推进 rp-overlay 局内三卡面板，并截图到 .research/demo/。
//!
//! 用法：
//!   cargo run -p rp-demo -- --fixtures
//!   cargo run -p rp-demo -- --png .research/ocr/demo-frame.png
//!   cargo run -p rp-demo -- --window notepad-fixture
//!   cargo run -p rp-demo -- --fixtures --overlay
//!   cargo run -p rp-demo -- --png <game-frame.png> --cards 4 --champion 103

mod overlay_demo;
mod pipeline;
mod sources;

use std::path::PathBuf;
use std::process::ExitCode;

use rp_core::capture::ScreenRegion;
use rp_core::recognize::RecognitionResult;
use rp_ocr::combo::ItemRecommendation;
use rp_ocr::ocr::frame::RgbaFrame;
use serde_json::json;

#[derive(Debug, Default)]
struct Args {
    png: Option<PathBuf>,
    window: Option<String>,
    fixtures: bool,
    cards: Option<u8>,
    crop: Option<(u32, u32, u32, u32)>,
    champion: Option<u32>,
    picked: Vec<u32>,
    combo: Option<PathBuf>,
    frames: u32,
    overlay: bool,
    out: Option<PathBuf>,
    json: bool,
}

fn usage() -> &'static str {
    "rp-demo：抓屏 -> 识别 -> 推荐 -> 浮窗 端到端离线演示

用法：
  rp-demo [--fixtures] [--png <帧PNG>] [--window <标题关键字>]
          [--cards 3|4] [--crop x,y,w,h] [--champion ID] [--picked ID,ID]
          [--combo PATH] [--frames N] [--overlay] [--out DIR] [--json]

默认（不给输入源）使用 rp-ocr 夹具标题条合成 3 卡帧。"
}

impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = Args {
            frames: 2,
            ..Args::default()
        };
        let mut iter = std::env::args().skip(1);
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--png" => {
                    args.png = Some(PathBuf::from(iter.next().ok_or("--png 缺少路径")?));
                }
                "--window" => {
                    args.window = Some(iter.next().ok_or("--window 缺少标题关键字")?);
                }
                "--fixtures" => args.fixtures = true,
                "--cards" => {
                    let value = iter.next().ok_or("--cards 缺少数值")?;
                    args.cards = Some(value.parse().map_err(|_| "--cards 不是整数")?);
                }
                "--crop" => {
                    let value = iter.next().ok_or("--crop 缺少 x,y,w,h")?;
                    let parts: Vec<&str> = value.split(',').collect();
                    if parts.len() != 4 {
                        return Err("--crop 格式应为 x,y,w,h".to_string());
                    }
                    let mut nums = [0u32; 4];
                    for (index, part) in parts.iter().enumerate() {
                        nums[index] = part.parse().map_err(|_| "--crop 含非整数")?;
                    }
                    args.crop = Some((nums[0], nums[1], nums[2], nums[3]));
                }
                "--champion" => {
                    let value = iter.next().ok_or("--champion 缺少数值")?;
                    args.champion = Some(value.parse().map_err(|_| "--champion 不是整数")?);
                }
                "--picked" => {
                    let value = iter.next().ok_or("--picked 缺少列表")?;
                    for part in value.split(',') {
                        if part.is_empty() {
                            continue;
                        }
                        args.picked
                            .push(part.parse().map_err(|_| "--picked 含非整数")?);
                    }
                }
                "--combo" => {
                    args.combo = Some(PathBuf::from(iter.next().ok_or("--combo 缺少路径")?));
                }
                "--frames" => {
                    let value = iter.next().ok_or("--frames 缺少数值")?;
                    args.frames = value.parse().map_err(|_| "--frames 不是整数")?;
                }
                "--overlay" => args.overlay = true,
                "--out" => {
                    args.out = Some(PathBuf::from(iter.next().ok_or("--out 缺少路径")?));
                }
                "--json" => args.json = true,
                "--help" | "-h" => {
                    println!("{}", usage());
                    std::process::exit(0);
                }
                other => return Err(format!("未知参数：{other}\n{}", usage())),
            }
        }
        let sources_count = usize::from(args.png.is_some())
            + usize::from(args.window.is_some())
            + usize::from(args.fixtures);
        if sources_count > 1 {
            return Err("--png / --window / --fixtures 只能选一个输入源".to_string());
        }
        Ok(args)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("rp-demo 错误：{err}");
            ExitCode::from(1)
        }
    }
}

struct DemoOutput {
    source: String,
    analyzed: pipeline::Analyzed,
    capture: Option<serde_json::Value>,
    notes: Vec<String>,
}

fn run() -> Result<(), String> {
    let args = Args::parse()?;
    let out_dir = args.out.clone().unwrap_or_else(sources::default_out_dir);
    std::fs::create_dir_all(&out_dir).map_err(|err| format!("创建输出目录失败：{err}"))?;
    let out_dir = std::path::absolute(&out_dir).unwrap_or(out_dir);
    let model_dir = sources::ocr_model_dir();
    if !model_dir.exists() {
        return Err(format!(
            "OCR 模型目录不存在：{}（先跑 rp-ocr 夹具准备脚本？）",
            model_dir.display()
        ));
    }

    let output = if let Some(png) = &args.png {
        let (width, height, pixels) = sources::read_png(png)?;
        let mut frame =
            RgbaFrame::with_metadata(width, height, pixels, Some(65), rp_core::now_unix_ms())
                .map_err(|err| format!("PNG 帧格式错误：{err}"))?;
        let cards = args.cards.unwrap_or_else(|| resolve_cards(width, height));
        if let Some((x, y, crop_width, crop_height)) = args.crop {
            let region = ScreenRegion::new(x as i32, y as i32, crop_width, crop_height);
            frame = pipeline::crop_frame(&frame, region, 65)?;
        }
        let analyzed = pipeline::analyze_frame(&model_dir, frame, cards)?;
        let mut notes = vec![format!(
            "PNG {}x{} -> 标题条 {}x{}（{}）",
            width, height, analyzed.info.width, analyzed.info.height, analyzed.info.layout
        )];
        if args.crop.is_some() {
            notes.push(format!("显式裁剪区域：{:?}", args.crop));
        }
        DemoOutput {
            source: format!("png {}", png.display()),
            analyzed,
            capture: None,
            notes,
        }
    } else if let Some(keyword) = &args.window {
        let cards = args.cards.unwrap_or(3);
        let capture = sources::capture_window(keyword, args.frames.max(1))?;
        let mut first: Option<pipeline::Analyzed> = None;
        let mut chosen: Option<pipeline::Analyzed> = None;
        let mut notes = Vec::new();
        for (index, frame) in capture.frames.iter().enumerate() {
            let rgba = RgbaFrame::with_metadata(
                frame.width,
                frame.height,
                frame.data.clone(),
                Some(65),
                frame.captured_unix_ms,
            )
            .map_err(|err| format!("构造 RGBA 帧失败：{err}"))?;
            match pipeline::analyze_frame(&model_dir, rgba, cards) {
                Ok(analyzed) => {
                    notes.push(format!(
                        "帧#{} {}x{} kind={} strip={:?} layout={} 识别={} copy={}us",
                        index,
                        analyzed.info.width,
                        analyzed.info.height,
                        analyzed.info.kind,
                        analyzed.info.strip_region,
                        analyzed.info.layout,
                        analyzed.recognition.cards.len(),
                        frame.copy_micros
                    ));
                    if first.is_none() {
                        first = Some(analyzed.clone());
                    }
                    if chosen.is_none() && !analyzed.recognition.cards.is_empty() {
                        chosen = Some(analyzed);
                    }
                }
                Err(err) => notes.push(format!("帧#{index} 分析失败：{err}")),
            }
        }
        let analyzed = chosen
            .or(first)
            .ok_or_else(|| "窗口抓帧没有可用帧".to_string())?;
        let capture_json = json!({
            "window": capture.window,
            "stats": capture.stats,
            "frames": capture.frames.len(),
            "frame_sizes": capture.frames.iter().map(|frame| json!({"width": frame.width, "height": frame.height, "copy_micros": frame.copy_micros, "frame_index": frame.frame_index})).collect::<Vec<_>>(),
            "first_frame_latency_ms": capture.first_frame_latency_ms,
            "stop_ms": capture.stop_ms,
        });
        DemoOutput {
            source: format!("window {keyword}"),
            analyzed,
            capture: Some(capture_json),
            notes,
        }
    } else {
        let cards = args.cards.unwrap_or(3);
        if cards != 3 && cards != 4 {
            return Err(format!("--cards 只能是 3 或 4，实际 {cards}"));
        }
        let frame = sources::compose_fixture_frame(cards)?;
        let analyzed = pipeline::analyze_frame(&model_dir, frame, cards)?;
        DemoOutput {
            source: format!("fixtures（rp-ocr 标题条合成 {cards} 卡）"),
            analyzed,
            capture: None,
            notes: vec![format!(
                "夹具：rp-ocr fixtures/ocr/titles 前 {cards} 张真实标注标题条合成 {}x43",
                250 * u32::from(cards)
            )],
        }
    };

    let mut notes = output.notes.clone();
    let combo_path = args.combo.clone().unwrap_or_else(sources::combo_path);
    let combo = pipeline::load_combo(&combo_path)?;
    let recommendation = pipeline::build_recommendations(
        combo.as_ref(),
        &output.analyzed.recognition,
        args.champion,
        &args.picked,
    );
    notes.push(recommendation.note.clone());

    let overlay = if args.overlay {
        Some(overlay_demo::show(
            output.analyzed.recognition.clone(),
            recommendation.list.clone(),
            &out_dir,
        ))
    } else {
        None
    };

    if !args.json {
        print_table(&output, &recommendation, &overlay, &out_dir);
    }
    print_json(
        &output,
        &recommendation,
        &overlay,
        &notes,
        &combo_path,
        &out_dir,
    );
    Ok(())
}

/// PNG 输入未显式指定卡位数时的推断（与 offline_pipeline 一致）。
fn resolve_cards(width: u32, height: u32) -> u8 {
    if width == 978 {
        3
    } else if width == 1354 {
        4
    } else if height <= 120 {
        if width >= 1000 {
            4
        } else {
            3
        }
    } else if width >= 1000 {
        4
    } else {
        3
    }
}

fn print_table(
    output: &DemoOutput,
    recommendation: &pipeline::RecommendationOutcome,
    overlay: &Option<overlay_demo::OverlayEvidence>,
    out_dir: &std::path::Path,
) {
    println!("== rp-demo 端到端离线演示 ==");
    println!("输入：{}", output.source);
    println!(
        "帧：{}x{} kind={} layout={} strip_region={:?}",
        output.analyzed.info.width,
        output.analyzed.info.height,
        output.analyzed.info.kind,
        output.analyzed.info.layout,
        output.analyzed.info.strip_region
    );
    print_recognition(&output.analyzed.recognition, output.analyzed.info.cards);
    print_recommendations(recommendation);
    if let Some(capture) = &output.capture {
        println!(
            "抓屏：frames={} first_frame={:.1}ms stop={:.1}ms",
            capture["frames"].as_u64().unwrap_or(0),
            capture["first_frame_latency_ms"].as_f64().unwrap_or(0.0),
            capture["stop_ms"].as_f64().unwrap_or(0.0)
        );
    }
    for note in &output.notes {
        println!("  · {note}");
    }
    if let Some(evidence) = overlay {
        println!("浮窗：局内三卡面板（rp-overlay）");
        match &evidence.error {
            Some(err) => println!("  浮窗运行错误：{err}"),
            None => println!("  浮窗运行完成"),
        }
        match &evidence.screenshot {
            Some(path) => println!("  截图：{}", path.display()),
            None => println!("  截图：失败（见 {}）", evidence.log.display()),
        }
        println!("  日志：{}", evidence.log.display());
    }
    println!("证据目录：{}", out_dir.display());
}

fn print_recognition(recognition: &RecognitionResult, cards: u8) {
    if recognition.cards.is_empty() {
        println!("识别：未识别到强化面板（OCR 闸门拒答，无 panic）");
        return;
    }
    println!("识别：{}/{} 卡", recognition.cards.len(), cards);
    for card in &recognition.cards {
        println!(
            "  [{}] {:12} augmentId={:>6} confidence={:.3}",
            card.slot,
            card.name.as_deref().unwrap_or("-"),
            card.augment_id.as_deref().unwrap_or("-"),
            card.confidence
        );
    }
}

fn print_recommendations(recommendation: &pipeline::RecommendationOutcome) {
    if let Some(list) = &recommendation.list {
        println!(
            "推荐（英雄 {}）：",
            recommendation
                .champion
                .map(|champion| champion.to_string())
                .unwrap_or_else(|| "-".to_string())
        );
        for item in &list.items {
            println!(
                "  rank {:>2}: {:12} score={:.4} reasons={}",
                item.rank,
                item.name,
                item.score,
                item.reasons.join(",")
            );
        }
        println!("  上下文：{}", list.context);
    }
    if !recommendation.items.is_empty() {
        println!("装备推荐：");
        for item in &recommendation.items {
            println!(
                "  itemId={:>6} winRate={:6.2}% samples={:>6} bonus={:+.3}pp score={:.4}",
                item.item_id,
                item.win_rate * 100.0,
                item.samples,
                item.bonus * 100.0,
                item.score
            );
        }
    }
}

fn print_json(
    output: &DemoOutput,
    recommendation: &pipeline::RecommendationOutcome,
    overlay: &Option<overlay_demo::OverlayEvidence>,
    notes: &[String],
    combo_path: &std::path::Path,
    out_dir: &std::path::Path,
) {
    let items: Vec<serde_json::Value> = recommendation.items.iter().map(item_json).collect();
    let value = json!({
        "source": output.source,
        "frame": {
            "width": output.analyzed.info.width,
            "height": output.analyzed.info.height,
            "kind": output.analyzed.info.kind,
            "cards": output.analyzed.info.cards,
            "layout": output.analyzed.info.layout,
            "strip_region": output.analyzed.info.strip_region,
        },
        "recognition": output.analyzed.recognition,
        "recommendation": {
            "champion": recommendation.champion,
            "context": recommendation.list.as_ref().map(|list| list.context.clone()),
            "items": recommendation.list.as_ref().map(|list| list.items.clone()),
            "note": recommendation.note,
        },
        "item_recommendations": items,
        "capture": output.capture,
        "overlay": overlay.as_ref().map(|evidence| json!({
            "screenshot": evidence.screenshot.as_ref().map(|path| path.display().to_string()),
            "log": evidence.log.display().to_string(),
            "error": evidence.error,
        })),
        "combo_path": combo_path.display().to_string(),
        "out_dir": out_dir.display().to_string(),
        "notes": notes,
    });
    match serde_json::to_string_pretty(&value) {
        Ok(text) => println!("{text}"),
        Err(err) => eprintln!("JSON 序列化失败：{err}"),
    }
}

fn item_json(item: &ItemRecommendation) -> serde_json::Value {
    json!({
        "itemId": item.item_id,
        "winRate": item.win_rate,
        "samples": item.samples,
        "bonus": item.bonus,
        "pickRate": item.pick_rate,
        "score": item.score,
        "confident": item.confident,
    })
}
