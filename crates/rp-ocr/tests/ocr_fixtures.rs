//! OCR 固定像素夹具测试（不需要 .research 大文件）。
//!
//! 数据：fixtures/ocr/model（0.85MB 字分类器 + 606 字表 + 252 条名字表）、
//! fixtures/ocr/titles（22 张真实标注标题条，250x25 灰度，真名见 fixtures/manifest.json）。
//!
//! 合成帧口径：把标题条贴进 250x43 的暗底卡位（模拟 WGC 裁掉顶部 22 行后的标题条），
//! gateReferenceHeight=65（与旧版 captureGeom.geomForTitleCapture 一致），三卡帧宽 750、
//! 四卡帧宽 1000，每槽 250x43。

use std::path::{Path, PathBuf};

use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout};
use rp_ocr::Recognizer;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

#[derive(serde::Deserialize)]
struct TitleEntry {
    slug: String,
    name: String,
    width: u32,
    height: u32,
}

#[derive(serde::Deserialize)]
struct FixtureManifest {
    ocr_titles: Vec<TitleEntry>,
}

struct Title {
    name: String,
    width: u32,
    height: u32,
    gray: Vec<u8>,
}

fn load_titles() -> Vec<Title> {
    let dir = fixtures_dir();
    let manifest: FixtureManifest =
        serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("manifest"))
            .expect("parse manifest");
    manifest
        .ocr_titles
        .into_iter()
        .map(|entry| {
            let gray = std::fs::read(
                dir.join("ocr")
                    .join("titles")
                    .join(format!("{}.gray", entry.slug)),
            )
            .expect("read title");
            assert_eq!(gray.len(), (entry.width * entry.height) as usize);
            Title {
                name: entry.name,
                width: entry.width,
                height: entry.height,
                gray,
            }
        })
        .collect()
}

fn recognizer(card_count: u8) -> Recognizer {
    let layout = SlotLayout::equal(250 * card_count as u32, card_count, 65).expect("layout");
    Recognizer::load(&fixtures_dir().join("ocr").join("model"), layout).expect("load recognizer")
}

const SLOT_W: u32 = 250;
const SLOT_H: u32 = 43;
const BG: u8 = 30;
const TITLE_Y: u32 = 9;

/// 把若干标题条（None = 空槽）拼成一帧 RGBA。
fn compose_frame(titles: &[Option<&Title>]) -> RgbaFrame {
    let card_count = titles.len() as u32;
    let width = SLOT_W * card_count;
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
    RgbaFrame::with_metadata(
        width,
        SLOT_H,
        rgba_from_gray(&gray),
        Some(65),
        1_700_000_000_000,
    )
    .expect("frame")
}

fn rgba_from_gray(gray: &[u8]) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(gray.len() * 4);
    for value in gray {
        pixels.extend_from_slice(&[*value, *value, *value, 255]);
    }
    pixels
}

fn recognized_names(result: &rp_core::recognize::RecognitionResult) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = vec![None; 4];
    for card in &result.cards {
        out[card.slot as usize] = card.name.clone();
    }
    out.truncate(out.iter().rposition(|v| v.is_some()).map_or(0, |i| i + 1));
    out
}

/// 三卡：每帧三张真实标题条，逐槽比真名。
#[test]
fn recognizes_three_card_frames() {
    let titles = load_titles();
    let recognizer = recognizer(3);
    let mut frames = 0usize;
    let mut slots_total = 0usize;
    let mut slots_ok = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for chunk in titles.chunks(3) {
        if chunk.len() != 3 {
            continue;
        }
        let frame = compose_frame(&[Some(&chunk[0]), Some(&chunk[1]), Some(&chunk[2])]);
        let result = recognizer.recognize(&frame);
        let got = recognized_names(&result);
        assert_eq!(result.cards.len(), 3, "三卡帧应认出三张：{got:?}");
        frames += 1;
        for i in 0..3 {
            slots_total += 1;
            if got[i].as_deref() == Some(chunk[i].name.as_str()) {
                slots_ok += 1;
            } else {
                failures.push(format!("期望 {:?} 实际 {:?}", chunk[i].name, got[i]));
            }
        }
    }
    println!(
        "三卡帧 {frames}，槽位准确率 {slots_ok}/{slots_total}；失败样例：{:?}",
        failures.iter().take(5).collect::<Vec<_>>()
    );
    assert_eq!(slots_ok, slots_total, "三卡帧存在识别错误：{failures:?}");
}

/// 四卡：4 张真实标题条。
#[test]
fn recognizes_four_card_frame() {
    let titles = load_titles();
    let recognizer = recognizer(4);
    let frame = compose_frame(&[
        Some(&titles[0]),
        Some(&titles[3]),
        Some(&titles[7]),
        Some(&titles[11]),
    ]);
    let result = recognizer.recognize(&frame);
    let got = recognized_names(&result);
    for (i, title) in [&titles[0], &titles[3], &titles[7], &titles[11]]
        .iter()
        .enumerate()
    {
        assert_eq!(
            got[i].as_deref(),
            Some(title.name.as_str()),
            "四卡槽 {i} 识别错：{:?}",
            got[i]
        );
    }
    assert_eq!(result.cards.len(), 4);
}

/// 空帧：纯暗底，不应识别出任何卡。
#[test]
fn empty_frame_has_no_cards() {
    let recognizer = recognizer(3);
    let frame = compose_frame(&[None, None, None]);
    let result = recognizer.recognize(&frame);
    assert!(result.is_empty(), "空帧不应有卡：{:?}", result.cards);
    assert_eq!(result.captured_at_unix_ms, 1_700_000_000_000);
}

/// 重随：中间卡位暂时没标题时，左右两张仍应识别。
#[test]
fn reroll_keeps_other_slots() {
    let titles = load_titles();
    let recognizer = recognizer(3);
    let frame = compose_frame(&[Some(&titles[1]), None, Some(&titles[5])]);
    let result = recognizer.recognize(&frame);
    let got = recognized_names(&result);
    assert_eq!(got[0].as_deref(), Some(titles[1].name.as_str()));
    assert_eq!(got[1], None);
    assert_eq!(got[2].as_deref(), Some(titles[5].name.as_str()));
    assert_eq!(result.cards.len(), 2);
}

/// 结果带上 augmentId（来自随包 names.json）与置信度。
#[test]
fn recognition_carries_augment_id_and_confidence() {
    let titles = load_titles();
    let recognizer = recognizer(3);
    let frame = compose_frame(&[Some(&titles[0]), Some(&titles[1]), Some(&titles[2])]);
    let result = recognizer.recognize(&frame);
    for card in &result.cards {
        let name = card.name.as_deref().expect("name");
        assert_eq!(
            card.augment_id,
            recognizer.augment_id(name).map(|id| id.to_string())
        );
        assert!(
            (0.0..=1.0).contains(&card.confidence),
            "置信度越界：{}",
            card.confidence
        );
    }
}
#[derive(serde::Deserialize)]
struct OldTsFrame {
    kind: String,
    expected: Vec<Option<String>>,
    got: Vec<Option<String>>,
}

#[derive(serde::Deserialize)]
struct OldTsReference {
    engine: String,
    frames: Vec<OldTsFrame>,
}

fn recognized_names_n(
    result: &rp_core::recognize::RecognitionResult,
    n: usize,
) -> Vec<Option<String>> {
    let mut out: Vec<Option<String>> = vec![None; n];
    for card in &result.cards {
        if (card.slot as usize) < n {
            out[card.slot as usize] = card.name.clone();
        }
    }
    out
}

/// 与旧版 TS 实现对拍：同一批固定像素帧 -> 同一结果。
///
/// 参考文件 fixtures/ocr/expected-old-ts.json 由旧版 pipeline.ts + model.ts 在 Node 24 下生成
/// （生成脚本见 docs/research/ocr-pipeline.md §8.2）。
#[test]
fn matches_old_ts_reference() {
    let titles = load_titles();
    let reference: OldTsReference = serde_json::from_slice(
        &std::fs::read(fixtures_dir().join("ocr").join("expected-old-ts.json"))
            .expect("read expected-old-ts.json"),
    )
    .expect("parse expected-old-ts.json");
    assert_eq!(reference.engine, "old-ts");
    let three = recognizer(3);
    let four = recognizer(4);
    let mut next = 0usize;
    let mut checked = 0usize;
    for frame in &reference.frames {
        let got: Vec<Option<String>> = match frame.kind.as_str() {
            "three-card" => {
                let chunk = &titles[next..next + 3];
                next += 3;
                let composed = compose_frame(&[Some(&chunk[0]), Some(&chunk[1]), Some(&chunk[2])]);
                recognized_names_n(&three.recognize(&composed), 3)
            }
            "four-card" => {
                let composed = compose_frame(&[
                    Some(&titles[0]),
                    Some(&titles[3]),
                    Some(&titles[7]),
                    Some(&titles[11]),
                ]);
                recognized_names_n(&four.recognize(&composed), 4)
            }
            "reroll" => {
                let composed = compose_frame(&[Some(&titles[1]), None, Some(&titles[5])]);
                recognized_names_n(&three.recognize(&composed), 3)
            }
            "empty" => {
                let composed = compose_frame(&[None, None, None]);
                recognized_names_n(&three.recognize(&composed), 3)
            }
            other => panic!("未知帧类型：{other}"),
        };
        assert_eq!(
            frame.got, frame.expected,
            "旧版参考自身与真名不一致（{}），参考文件不可信",
            frame.kind
        );
        assert_eq!(got, frame.got, "与旧版 TS 结果不一致（{}）", frame.kind);
        checked += 1;
    }
    assert_eq!(checked, reference.frames.len());
    println!("与旧版 TS 对拍 {checked} 帧全部一致");
}
/// 静帧签名：同帧相同、换一张标题条就不同（旧版 stripSignature 的缓存判据）。
#[test]
fn strip_signature_is_stable_and_content_sensitive() {
    let titles = load_titles();
    let recognizer = recognizer(3);
    let frame = compose_frame(&[Some(&titles[0]), Some(&titles[1]), Some(&titles[2])]);
    let a = recognizer.frame_signature(&frame).expect("signature");
    let b = recognizer.frame_signature(&frame).expect("signature");
    assert_eq!(a, b);
    assert!(a.contains(':'), "签名应包含标题带行号：{a}");
    let other = compose_frame(&[Some(&titles[3]), Some(&titles[1]), Some(&titles[2])]);
    let c = recognizer.frame_signature(&other).expect("signature");
    assert_ne!(a, c, "换一张牌后签名应变化");
    // 空帧签名是每槽的 "-"。
    let empty = compose_frame(&[None, None, None]);
    assert_eq!(recognizer.frame_signature(&empty).expect("sig"), "-|-|-");
}
