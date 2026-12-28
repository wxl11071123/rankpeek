//! equipment v2 全量分片（173 英雄）校验 + 抽样对拍。
//!
//! 数据：.research/ocr/equipment-all/（从安装版 equipment/ 复制，181MB，gitignore）
//! 加 old-ts-equipment-all.json（旧版 TS 对 541 条抽样用例的输出），生成命令：
//! node --experimental-strip-types .research/ocr/old_ts_equipment_all.mjs
//!
//! 默认测试只做目录/文件级校验（快）；全量解析 + 对拍测试标 ignore，用 release 跑：
//! cargo test -p rp-ocr --release --test equipment_catalog -- --ignored --nocapture

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rp_ocr::equipment::{EquipmentCatalog, EquipmentShard};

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

fn equipment_dir() -> PathBuf {
    research_dir().join("equipment-all")
}

fn require_catalog() -> Option<EquipmentCatalog> {
    let dir = equipment_dir();
    if !dir.join("verification.json").exists() {
        eprintln!(
            "[skip] 缺少 {}（见文件头注释的数据准备命令）",
            dir.join("verification.json").display()
        );
        return None;
    }
    Some(EquipmentCatalog::load(&dir).expect("load catalog"))
}

/// 目录级校验：173 英雄、122 合法物品、分片文件字节数、发布清单自洽。
#[test]
fn catalog_metadata_is_consistent() {
    let Some(catalog) = require_catalog() else {
        return;
    };
    assert_eq!(catalog.hero_ids().len(), 173);
    assert_eq!(catalog.legal_items.len(), 122);
    assert_eq!(catalog.verification.catalog_sha256.len(), 64);
    assert!(
        catalog.verification.failures.is_empty(),
        "verification.failures 非空"
    );
    assert!(catalog.verification.format.contains("equipment"));
    let mut checked = 0usize;
    for hero_id in catalog.hero_ids() {
        let issues = catalog.validate_files(hero_id).expect("validate files");
        assert!(issues.is_empty(), "英雄 {hero_id} 文件校验失败：{issues:?}");
        let hero = catalog.hero(hero_id).expect("hero");
        assert!(!hero.routes.is_empty(), "英雄 {hero_id} 没有 route");
        assert!(!hero.coverage.is_empty(), "英雄 {hero_id} 没有 coverage");
        checked += 1;
    }
    assert_eq!(checked, 173);
    // items.json 里的物品应全部被标记为合法。
    for item in &catalog.legal_items {
        assert!(catalog.is_legal_item(*item));
    }
    println!("equipment 目录级校验：173 英雄 / 122 合法物品 / 文件字节全部一致");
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
    hero_id: u32,
    stage: u32,
    route: u32,
    selected: Vec<u32>,
    inventories: Vec<Vec<u32>>,
    #[serde(default)]
    finished_count: Option<usize>,
    result: Option<ReferenceResult>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceHero {
    id: u32,
    routes: Vec<u32>,
    coverage: Vec<(u32, u32)>,
    bytes: u64,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reference {
    engine: String,
    catalog_sha256: String,
    hero_count: usize,
    legal_items: usize,
    failures: usize,
    heroes: Vec<ReferenceHero>,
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

/// 全量解析 173 分片 + 校验 + 541 条抽样对拍（release 下跑）。
#[test]
#[ignore = "解析 181MB 分片较慢，用 --release --ignored 跑"]
fn all_shards_validate_and_match_old_ts() {
    let Some(catalog) = require_catalog() else {
        return;
    };
    let reference_path = research_dir().join("old-ts-equipment-all.json");
    if !reference_path.exists() {
        eprintln!("[skip] 缺少 {}", reference_path.display());
        return;
    }
    let reference: Reference =
        serde_json::from_slice(&std::fs::read(&reference_path).expect("read reference"))
            .expect("parse reference");
    assert_eq!(reference.engine, "old-ts");
    assert_eq!(reference.hero_count, 173);
    assert_eq!(reference.failures, 0, "旧版参考生成有失败分片");
    assert_eq!(
        reference.catalog_sha256,
        catalog.verification.catalog_sha256
    );
    assert_eq!(reference.legal_items, catalog.legal_items.len());
    assert_eq!(reference.heroes.len(), 173);
    // 旧版参考里的英雄覆盖信息必须与本地 verification.json 一致。
    for hero in &reference.heroes {
        let local = catalog.hero(hero.id).expect("hero");
        assert_eq!(hero.routes, local.routes, "英雄 {} routes", hero.id);
        assert_eq!(hero.coverage, local.coverage, "英雄 {} coverage", hero.id);
        assert_eq!(hero.bytes, local.bytes, "英雄 {} bytes", hero.id);
    }

    // 1) 全量分片解析 + 校验（catalog sha / 词表 / route 覆盖 / 文件字节）。
    let mut validations = 0usize;
    let mut total_cores = 0usize;
    for hero_id in catalog.hero_ids() {
        let validation = catalog.validate_shard(hero_id).expect("validate shard");
        assert!(
            validation.issues.is_empty(),
            "英雄 {hero_id} 分片校验失败：{:?}",
            validation.issues
        );
        assert_eq!(
            validation.feature_width,
            3 + validation.augment_slots + 35,
            "英雄 {hero_id} 特征宽度"
        );
        assert!(validation.augment_slots > 0);
        assert_eq!(validation.legal_items_in_vocab, catalog.legal_items.len());
        assert!(validation.cores > 0 && validation.groups > 0);
        total_cores += validation.cores;
        validations += 1;
    }
    println!(
        "equipment 全量校验：{validations} 分片通过，候选组合计 {total_cores} 个，feature_width=153"
    );

    // 2) 抽样对拍（按英雄顺序流式加载分片，避免同时驻留 173 份 runtime JSON）。
    let mut shard_cache: HashMap<u32, EquipmentShard> = HashMap::new();
    let mut finished_cache: Option<(u32, HashSet<u32>)> = None;
    let mut checked = 0usize;
    let mut legal_output_items = 0usize;
    let mut other_output_items = 0usize;
    for case in &reference.cases {
        if !shard_cache.contains_key(&case.hero_id) {
            let shard =
                EquipmentShard::load_dir(&catalog.shard_dir(case.hero_id)).expect("load shard");
            shard_cache.clear();
            shard_cache.insert(case.hero_id, shard);
            finished_cache = None;
        }
        let shard = shard_cache.get(&case.hero_id).expect("shard");
        if case.finished_count.is_some()
            && finished_cache.as_ref().map(|(id, _)| *id) != Some(case.hero_id)
        {
            let finished: HashSet<u32> = shard
                .artifact
                .item_ids
                .iter()
                .filter_map(|ids| ids.first().copied())
                .collect();
            finished_cache = Some((case.hero_id, finished));
        }
        let finished_ids = case
            .finished_count
            .and_then(|_| finished_cache.as_ref().map(|(_, set)| set));
        // 参考用例记录的是阶段（0/1/2），rank 入参是装备栏位（0/3/5）。
        let slot = match case.stage {
            0 => 0,
            1 => 3,
            _ => 5,
        };
        let got = shard
            .rank(
                slot,
                case.route,
                &case.selected,
                &case.inventories,
                finished_ids,
            )
            .expect("rank");
        match (&case.result, got) {
            (None, None) => {}
            (Some(want), Some(got)) => {
                let what = format!(
                    "hero={} stage={} route={} selected={:?}",
                    case.hero_id, case.stage, case.route, case.selected
                );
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
                for item in &got.items {
                    if catalog.is_legal_item(*item) {
                        legal_output_items += 1;
                    } else {
                        other_output_items += 1;
                    }
                }
                checked += 1;
            }
            (None, Some(_)) => panic!("hero={} 旧版 null 而 Rust 有结果", case.hero_id),
            (Some(_), None) => panic!("hero={} 旧版有结果而 Rust null", case.hero_id),
        }
    }
    assert_eq!(checked, reference.cases.len());
    println!(
        "equipment 全量对拍：{checked} 条全部一致；预测出装里 items.json 合法件 {legal_output_items}、\
         模型词表内非推荐池件 {other_output_items}（散件/早期装，符合预期）"
    );
}
