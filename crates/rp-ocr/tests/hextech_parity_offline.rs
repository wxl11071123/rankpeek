//! 海斗局内 OCR/推荐离线回归：旧版 TS 10 帧、重随部分空白、四卡布局、空帧、推荐排序。
//!
//! 数据依赖 crates/rp-ocr/fixtures（随仓库提交）与 .research/ocr/combo/combo.bin（可选，缺失时跳过推荐部分）。

use std::path::{Path, PathBuf};

use rp_ocr::combo::ComboSnapshot;
use rp_ocr::ocr::frame::{RgbaFrame, SlotLayout};
use rp_ocr::Recognizer;

const TITLE_Y: u32 = 9;
const GATE_REFERENCE_HEIGHT: u32 = 65;
const STRIP_BG: u8 = 30;
const CANVAS_WIDTH: u32 = 1920;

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

fn load_titles() -> Vec<Title> {
    let dir = fixtures_dir();
    let manifest: Manifest = serde_json::from_slice(
        &std::fs::read(dir.join("manifest.json")).expect("fixtures/manifest.json"),
    )
    .expect("manifest json");
    manifest
        .ocr_titles
        .into_iter()
        .map(|entry| {
            let gray = std::fs::read(
                dir.join("ocr")
                    .join("titles")
                    .join(format!("{}.gray", entry.slug)),
            )
            .unwrap_or_else(|error| panic!("title {}: {error}", entry.slug));
            assert_eq!(gray.len() as u32, entry.width * entry.height);
            Title {
                name: entry.name,
                width: entry.width,
                height: entry.height,
                gray,
            }
        })
        .collect()
}

fn title_by_name<'a>(titles: &'a [Title], name: &str) -> &'a Title {
    titles
        .iter()
        .find(|title| title.name == name)
        .unwrap_or_else(|| panic!("fixture title missing: {name}"))
}

/// 用 canonical 几何合成标题条；slots 里 None 表示该槽空白（重随/空帧）。
fn compose(cards: u8, titles: &[Title], slots: &[Option<&str>]) -> (SlotLayout, RgbaFrame) {
    let (layout, strip) =
        SlotLayout::canonical_title_strip(CANVAS_WIDTH, cards).expect("canonical layout");
    let mut pixels = vec![0u8; (strip.width * strip.height * 4) as usize];
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&[STRIP_BG, STRIP_BG, STRIP_BG, 255]);
    }
    for (index, slot) in slots.iter().enumerate() {
        let Some(name) = slot else {
            continue;
        };
        let title = title_by_name(titles, name);
        let (x0, x1) = layout.x_ranges[index];
        let slot_width = x1 - x0;
        let offset_x = x0 + slot_width.saturating_sub(title.width) / 2;
        for y in 0..title.height.min(strip.height - TITLE_Y) {
            for x in 0..title.width.min(slot_width) {
                let dst = (((TITLE_Y + y) * strip.width + offset_x + x) * 4) as usize;
                let value = title.gray[(y * title.width + x) as usize];
                pixels[dst] = value;
                pixels[dst + 1] = value;
                pixels[dst + 2] = value;
                pixels[dst + 3] = 255;
            }
        }
    }
    let frame = RgbaFrame::with_metadata(
        strip.width,
        strip.height,
        pixels,
        Some(GATE_REFERENCE_HEIGHT),
        rp_core::now_unix_ms(),
    )
    .expect("strip frame");
    (layout, frame)
}

fn recognize(layout: SlotLayout, frame: &RgbaFrame) -> Vec<Option<String>> {
    let recognizer = Recognizer::load(&fixtures_dir().join("ocr").join("model"), layout.clone())
        .expect("model load");
    let result = recognizer.try_recognize(frame).expect("recognize");
    let mut out = vec![None; layout.card_count as usize];
    for card in result.cards {
        if let Some(slot) = out.get_mut(card.slot as usize) {
            *slot = card.name.clone();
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

fn old_ts_frames() -> Option<ExpectedFile> {
    let path = fixtures_dir().join("ocr").join("expected-old-ts.json");
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[test]
fn old_ts_frames_all_match() {
    let Some(expected) = old_ts_frames() else {
        eprintln!("skip: fixtures/ocr/expected-old-ts.json 不存在");
        return;
    };
    assert_eq!(expected.frames.len(), 10, "旧版 TS 引擎对拍固定 10 帧");
    let titles = load_titles();
    for (index, case) in expected.frames.iter().enumerate() {
        let cards = u8::try_from(case.expected.len()).expect("card count");
        let slots: Vec<Option<&str>> = case.expected.iter().map(|name| name.as_deref()).collect();
        let (layout, frame) = compose(cards, &titles, &slots);
        let got = recognize(layout, &frame);
        assert_eq!(
            got, case.expected,
            "旧版帧 {index}（{}）逐槽不一致",
            case.kind
        );
    }
}

#[test]
fn reroll_blank_slots_keep_other_cards() {
    let titles = load_titles();
    let variants: [(&str, [Option<&str>; 3]); 4] = [
        ("blank-slot0", [None, Some("冰寒"), Some("台风")]),
        ("blank-slot1", [Some("大力"), None, Some("台风")]),
        ("blank-slot2", [Some("大力"), Some("冰寒"), None]),
        ("blank-two", [Some("大力"), None, None]),
    ];
    for (name, slots) in variants {
        let (layout, frame) = compose(3, &titles, &slots);
        let got = recognize(layout, &frame);
        let expected: Vec<Option<String>> =
            slots.iter().map(|slot| slot.map(str::to_string)).collect();
        assert_eq!(got, expected, "重随变体 {name}");
    }
}

#[test]
fn four_card_layout_recognizes_all_four() {
    let titles = load_titles();
    let slots = [Some("大力"), Some("珠光护手"), Some("冰寒"), Some("台风")];
    let (layout, frame) = compose(4, &titles, &slots);
    assert_eq!(layout.card_count, 4);
    assert_eq!(layout.x_ranges.len(), 4);
    let got = recognize(layout, &frame);
    let expected: Vec<Option<String>> = slots.iter().map(|slot| slot.map(str::to_string)).collect();
    assert_eq!(got, expected);
}

#[test]
fn empty_strip_yields_no_cards() {
    let titles = load_titles();
    let slots: [Option<&str>; 3] = [None, None, None];
    let (layout, frame) = compose(3, &titles, &slots);
    let got = recognize(layout, &frame);
    assert_eq!(got, vec![None, None, None]);
}

#[test]
fn recommendation_ranking_is_descending() {
    let combo_path = research_dir().join("combo").join("combo.bin");
    if !combo_path.exists() {
        eprintln!("skip: {} 不存在", combo_path.display());
        return;
    }
    let combo = ComboSnapshot::load(&combo_path).expect("combo load");
    let champion = combo.champion_ids().first().copied().unwrap_or(1);
    let offered = [
        (1007u32, "大力".to_string()),
        (1044, "冰寒".to_string()),
        (1087, "台风".to_string()),
    ];
    let list = combo.recommendation_list(champion, &[], &offered);
    assert!(!list.items.is_empty(), "三张候选应有推荐排序");
    assert!(
        list.items
            .windows(2)
            .all(|pair| pair[0].score >= pair[1].score),
        "推荐分数必须降序"
    );
    let names: Vec<&str> = list.items.iter().map(|item| item.name.as_str()).collect();
    for (_, name) in &offered {
        assert!(names.contains(&name.as_str()), "候选 {name} 未出现在推荐里");
    }
}
