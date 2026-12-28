//! 全量真实标注标题条对拍（需要 .research/ocr 下的 865 张 raw 灰度 + 旧版 TS 参考结果）。
//!
//! 数据准备：
//!   python -X utf8 .research/ocr/dump_all_titles.py        # 865 张 PNG -> raw .gray
//!   node --experimental-strip-types .research/ocr/old_ts_ref.mjs full .research/ocr/old-ts-full.json
//!
//! 测试口径：把 865 张真实标题条按 3 张一帧贴进 250x43 暗底卡位，逐槽比
//!   ① 旧版 TS 输出（一致性）② 目录名真名（准确率）。
//! 文件不存在时打印 skip 原因并返回。

use std::path::{Path, PathBuf};

use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout};
use rp_ocr::Recognizer;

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

#[derive(serde::Deserialize)]
struct TitleRow {
    name: String,
    slug: String,
    width: u32,
    height: u32,
}

#[derive(serde::Deserialize)]
struct TitleIndex {
    titles: Vec<TitleRow>,
}

#[derive(serde::Deserialize)]
struct OldTsFrame {
    kind: String,
    #[allow(dead_code)]
    expected: Vec<Option<String>>,
    got: Vec<Option<String>>,
}

#[derive(serde::Deserialize)]
struct OldTsReference {
    frames: Vec<OldTsFrame>,
}

struct Title {
    name: String,
    width: u32,
    height: u32,
    gray: Vec<u8>,
}

const SLOT_W: u32 = 250;
const SLOT_H: u32 = 43;
const BG: u8 = 30;
const TITLE_Y: u32 = 9;

fn compose_frame(titles: &[Option<&Title>]) -> RgbaFrame {
    let width = SLOT_W * titles.len() as u32;
    let mut gray = vec![BG; (width * SLOT_H) as usize];
    for (index, title) in titles.iter().enumerate() {
        let Some(title) = title else {
            continue;
        };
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
    RgbaFrame::with_metadata(width, SLOT_H, pixels, Some(65), 0).expect("frame")
}

fn load_full() -> Option<(Vec<Title>, OldTsReference)> {
    let dir = research_dir();
    let index_path = dir.join("labeled-titles-gray.json");
    let reference_path = dir.join("old-ts-full.json");
    if !index_path.exists() || !reference_path.exists() {
        eprintln!(
            "[skip] 缺少 {} 或 {}（见文件头注释的数据准备命令）",
            index_path.display(),
            reference_path.display()
        );
        return None;
    }
    let index: TitleIndex =
        serde_json::from_slice(&std::fs::read(&index_path).expect("read index"))
            .expect("parse index");
    let reference: OldTsReference =
        serde_json::from_slice(&std::fs::read(&reference_path).expect("read reference"))
            .expect("parse reference");
    let titles = index
        .titles
        .into_iter()
        .map(|row| {
            let gray = std::fs::read(dir.join("titles-gray").join(format!("{}.gray", row.slug)))
                .expect("read gray");
            assert_eq!(gray.len(), (row.width * row.height) as usize);
            Title {
                name: row.name,
                width: row.width,
                height: row.height,
                gray,
            }
        })
        .collect();
    Some((titles, reference))
}

/// 865 张真实标注标题条：与旧版 TS 输出一致性 + 真名准确率。
///
/// 默认忽略：debug 构建下 288 帧 x 3 槽的全量推理要几分钟，且依赖 .research 数据。
/// 跑法：cargo test -p rp-ocr --release --test ocr_labeled_full -- --ignored --nocapture
#[test]
#[ignore = "需要 .research 全量数据，且 release 才快；用 --ignored 跑"]
fn labeled_titles_match_old_ts_and_ground_truth() {
    let Some((titles, reference)) = load_full() else {
        return;
    };
    let layout = SlotLayout::equal(SLOT_W * 3, 3, 65).expect("layout");
    let model_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("ocr")
        .join("model");
    let recognizer = Recognizer::load(&model_dir, layout).expect("recognizer");
    assert_eq!(reference.frames.len(), titles.len() / 3);
    let mut slot_total = 0usize;
    let mut agree = 0usize;
    let mut rust_correct = 0usize;
    let mut old_correct = 0usize;
    let mut disagreements: Vec<String> = Vec::new();
    let mut rust_errors: Vec<String> = Vec::new();
    for (frame_index, frame) in reference.frames.iter().enumerate() {
        assert_eq!(frame.kind, "three-card");
        let chunk = &titles[frame_index * 3..frame_index * 3 + 3];
        let composed = compose_frame(&[Some(&chunk[0]), Some(&chunk[1]), Some(&chunk[2])]);
        let result = recognizer.recognize(&composed);
        let mut got: Vec<Option<String>> = vec![None; 3];
        for card in &result.cards {
            got[card.slot as usize] = card.name.clone();
        }
        for i in 0..3 {
            slot_total += 1;
            let truth = Some(chunk[i].name.clone());
            if got[i] == frame.got[i] {
                agree += 1;
            } else if disagreements.len() < 20 {
                disagreements.push(format!(
                    "frame {frame_index} slot {i}（真名 {:?}）：rust={:?} oldTS={:?}",
                    chunk[i].name, got[i], frame.got[i]
                ));
            }
            if got[i] == truth {
                rust_correct += 1;
            } else if rust_errors.len() < 20 {
                rust_errors.push(format!(
                    "frame {frame_index} slot {i}：真名 {:?} rust={:?} oldTS={:?}",
                    chunk[i].name, got[i], frame.got[i]
                ));
            }
            if frame.got[i] == truth {
                old_correct += 1;
            }
        }
    }
    let agreement = agree as f64 / slot_total as f64;
    let rust_acc = rust_correct as f64 / slot_total as f64;
    let old_acc = old_correct as f64 / slot_total as f64;
    println!(
        "全量标注：{slot_total} 槽；与旧版 TS 一致 {agree}（{agreement:.4}）；\
         Rust 准确率 {rust_correct}（{rust_acc:.4}）；旧版 TS 准确率 {old_correct}（{old_acc:.4}）"
    );
    if !disagreements.is_empty() {
        println!("不一致样例：{}", disagreements.join(" | "));
    }
    if !rust_errors.is_empty() {
        println!("Rust 识别错误样例：{}", rust_errors.join(" | "));
    }
    // 对拍目标：与旧版 TS 逐槽一致（实测 864/864 = 100%）。
    assert!(
        agreement >= 0.999,
        "与旧版 TS 一致率 {agreement:.4} 低于 0.999"
    );
    // 准确率与旧版持平即可（这批真实标注集旧版自身约 95.25%，失败样本多为 hover/重复截图）。
    assert!(rust_acc >= 0.95, "Rust 准确率 {rust_acc:.4} 低于 0.95");
}
