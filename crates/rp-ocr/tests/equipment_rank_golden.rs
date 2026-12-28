//! v2 分片装备推荐（enemy equipment pilot）与旧版 TS 的离线对拍。
//!
//! 需要 .research/ocr/equipment/1/（runtime.json.gz + choose.pack.gz + win.pack.gz）
//! 与 old-ts-equipment-rank.json（旧版 TS 输出）。数据准备：
//!   Copy-Item 'D:/RankPeek/resources/public/hextech-recommendation/equipment/1/*' .research/ocr/equipment/1/
//!   node --experimental-strip-types .research/ocr/old_ts_equipment.mjs
//!
//! 文件不存在时打印 skip 原因并返回。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use rp_ocr::equipment::EquipmentShard;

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

#[derive(Debug, serde::Deserialize)]
struct ReferenceFinal {
    items: Vec<u32>,
    count: u64,
}

#[derive(Debug, serde::Deserialize)]
struct ReferenceResult {
    stage: u32,
    route: u32,
    core: u32,
    items: Vec<u32>,
    count: u64,
    affinity: Vec<f64>,
    victory: Vec<f64>,
    score: Vec<f64>,
    #[serde(default, rename = "final")]
    final_: Option<ReferenceFinal>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceCase {
    slot: u32,
    route: u32,
    selected: Vec<u32>,
    inventories: Vec<Vec<u32>>,
    #[serde(default)]
    finished_count: Option<usize>,
    result: Option<ReferenceResult>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reference {
    engine: String,
    hero_id: u32,
    catalog_sha256: String,
    win_weight: f64,
    feature_width: usize,
    cases: Vec<ReferenceCase>,
}

fn assert_close_slice(got: &[f64], want: &[f64], what: &str) {
    assert_eq!(got.len(), want.len(), "{what} 长度");
    for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
        assert!(
            (g - w).abs() <= 1e-12,
            "{what}[{i}] 差 {:e}（got {g} want {w}）",
            (g - w).abs()
        );
    }
}

#[test]
fn equipment_rank_matches_old_ts() {
    let dir = research_dir();
    let shard_dir = dir.join("equipment").join("1");
    let ref_path = dir.join("old-ts-equipment-rank.json");
    if !shard_dir.exists() || !ref_path.exists() {
        eprintln!(
            "[skip] 缺少 {} 或 {}（见文件头注释的数据准备命令）",
            shard_dir.display(),
            ref_path.display()
        );
        return;
    }
    let shard = EquipmentShard::load_dir(&shard_dir).expect("load equipment shard");
    let reference: Reference =
        serde_json::from_slice(&std::fs::read(&ref_path).expect("read reference"))
            .expect("parse reference");
    assert_eq!(reference.engine, "old-ts");
    assert_eq!(shard.artifact.hero_id, reference.hero_id);
    assert_eq!(shard.artifact.catalog_sha256, reference.catalog_sha256);
    assert!((shard.artifact.win_weight - reference.win_weight).abs() < 1e-15);
    assert_eq!(shard.feature_width, reference.feature_width);

    let finished: HashSet<u32> = shard
        .artifact
        .item_ids
        .iter()
        .filter_map(|ids| ids.first().copied())
        .collect();
    let mut checked = 0usize;
    for (index, case) in reference.cases.iter().enumerate() {
        let finished_ids = case.finished_count.map(|_| &finished);
        let got = shard
            .rank(
                case.slot,
                case.route,
                &case.selected,
                &case.inventories,
                finished_ids,
            )
            .expect("rank");
        match (&case.result, got) {
            (None, None) => {}
            (Some(want), Some(got)) => {
                let what = format!("case#{index} slot={} route={}", case.slot, case.route);
                assert_eq!(got.stage, want.stage, "{what} stage");
                assert_eq!(got.route, want.route, "{what} route");
                assert_eq!(got.core, want.core, "{what} core");
                assert_eq!(got.items, want.items, "{what} items");
                assert_eq!(got.count, want.count, "{what} count");
                assert_close_slice(&got.affinity, &want.affinity, &format!("{what} affinity"));
                assert_close_slice(&got.victory, &want.victory, &format!("{what} victory"));
                assert_close_slice(&got.score, &want.score, &format!("{what} score"));
                match (&want.final_, (&got.final_items, got.final_count)) {
                    (None, (None, None)) => {}
                    (Some(want_final), (Some(items), Some(count))) => {
                        assert_eq!(items, &want_final.items, "{what} final.items");
                        assert_eq!(count, want_final.count, "{what} final.count");
                    }
                    other => panic!("{what} final 语义不一致：{other:?}"),
                }
                checked += 1;
            }
            (None, Some(_)) => panic!("case#{index} 旧版返回 null，Rust 有结果"),
            (Some(_), None) => panic!("case#{index} 旧版有结果，Rust 返回 null"),
        }
    }
    println!("装备分片推荐对拍：{checked} 条全部一致（含 affinity/victory/score 逐值）");
}
