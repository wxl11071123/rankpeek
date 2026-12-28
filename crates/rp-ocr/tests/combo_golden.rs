//! 统计推荐（combo.bin 收缩估计）与旧版 TS 的离线对拍。
//!
//! 需要 .research/ocr 下的 combo.bin（安装版 2.4MB gzip）+ old-ts-combo.json（旧版 TS 输出）。
//! 数据准备：
//!   Copy-Item 'D:/RankPeek/resources/public/hextech-recommendation/combo.bin' .research/ocr/combo/
//!   node --experimental-strip-types .research/ocr/old_ts_combo.mjs
//!
//! 文件不存在时打印 skip 原因并返回。

use std::path::{Path, PathBuf};

use rp_ocr::combo::ComboSnapshot;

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
#[serde(rename_all = "camelCase")]
struct EstimateJson {
    win_rate: Option<f64>,
    samples: u32,
    level: String,
    confident: bool,
    synthetic: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct EstimateCase {
    champion_id: u32,
    picked: Vec<u32>,
    candidates: Vec<u32>,
    estimates: Vec<EstimateJson>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemRowJson {
    item_id: u32,
    win_rate: f64,
    samples: u32,
    bonus: f64,
    pick_rate: f64,
    score: f64,
    confident: bool,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ItemCase {
    champion_id: u32,
    picked: Vec<u32>,
    items: Vec<ItemRowJson>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChampionWinRate {
    champion_id: u32,
    win_rate: Option<f64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ComboStatusJson {
    games: u64,
    champs: usize,
    augs: usize,
    items: usize,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OldTsCombo {
    engine: String,
    combo_bin_sha256: String,
    status: ComboStatusJson,
    champion_win_rates: Vec<ChampionWinRate>,
    cases: Vec<EstimateCase>,
    item_cases: Vec<ItemCase>,
}

fn assert_close(got: f64, want: f64, what: &str) {
    let diff = (got - want).abs();
    assert!(diff <= 1e-9, "{what} 差 {diff:e}（got {got} want {want}）");
}

#[test]
fn combo_estimates_match_old_ts() {
    let dir = research_dir();
    let combo_path = dir.join("combo").join("combo.bin");
    let ref_path = dir.join("old-ts-combo.json");
    if !combo_path.exists() || !ref_path.exists() {
        eprintln!(
            "[skip] 缺少 {} 或 {}（见文件头注释的数据准备命令）",
            combo_path.display(),
            ref_path.display()
        );
        return;
    }
    let snapshot = ComboSnapshot::load(&combo_path).expect("load combo.bin");
    let reference: OldTsCombo =
        serde_json::from_slice(&std::fs::read(&ref_path).expect("read reference"))
            .expect("parse reference");
    assert_eq!(reference.engine, "old-ts");

    // 快照字节指纹必须一致（保证对拍的是同一份快照）。
    let file_sha = rp_ocr::sha256::hex_digest(&std::fs::read(&combo_path).expect("read combo"));
    assert_eq!(
        file_sha, reference.combo_bin_sha256,
        "combo.bin sha256 不一致"
    );
    assert_eq!(snapshot.games, reference.status.games);
    assert_eq!(snapshot.champs.len(), reference.status.champs);
    assert_eq!(snapshot.augs.len(), reference.status.augs);
    assert_eq!(snapshot.items.len(), reference.status.items);

    for row in &reference.champion_win_rates {
        match (snapshot.champion_win_rate(row.champion_id), row.win_rate) {
            (Some(got), Some(want)) => assert_close(got, want, "championWinRate"),
            (None, None) => {}
            other => panic!("championWinRate 语义不一致：{other:?}"),
        }
    }

    let mut checked = 0usize;
    for case in &reference.cases {
        let got =
            snapshot.estimate_augments(case.champion_id, Some(&case.picked), &case.candidates);
        assert_eq!(got.len(), case.estimates.len());
        for (index, (got, want)) in got.iter().zip(case.estimates.iter()).enumerate() {
            let what = format!(
                "case champ={} picked={:?} candidate#{index}",
                case.champion_id, case.picked
            );
            match (got.win_rate, want.win_rate) {
                (Some(got), Some(want)) => assert_close(got, want, &what),
                (None, None) => {}
                other => panic!("{what} winRate 语义不一致：{other:?}"),
            }
            assert_eq!(got.samples, want.samples, "{what} samples");
            assert_eq!(got.level.as_str(), want.level, "{what} level");
            assert_eq!(got.confident, want.confident, "{what} confident");
            assert_eq!(got.synthetic, want.synthetic, "{what} synthetic");
            checked += 1;
        }
    }
    println!("combo 估计对拍：{checked} 条全部一致");

    let mut item_checked = 0usize;
    for case in &reference.item_cases {
        let got = snapshot.recommend_items_default(case.champion_id, &case.picked, 6);
        assert_eq!(
            got.len(),
            case.items.len(),
            "champ={} 推荐件数不一致：{} != {}",
            case.champion_id,
            got.len(),
            case.items.len()
        );
        for (index, (got, want)) in got.iter().zip(case.items.iter()).enumerate() {
            let what = format!(
                "item champ={} picked={:?} #{index}",
                case.champion_id, case.picked
            );
            assert_eq!(got.item_id, want.item_id, "{what} itemId");
            assert_close(got.win_rate, want.win_rate, &format!("{what} winRate"));
            assert_eq!(got.samples, want.samples, "{what} samples");
            assert_close(got.bonus, want.bonus, &format!("{what} bonus"));
            assert_close(got.pick_rate, want.pick_rate, &format!("{what} pickRate"));
            assert_close(got.score, want.score, &format!("{what} score"));
            assert_eq!(got.confident, want.confident, "{what} confident");
            item_checked += 1;
        }
    }
    println!("装备推荐对拍：{item_checked} 行全部一致");
}
