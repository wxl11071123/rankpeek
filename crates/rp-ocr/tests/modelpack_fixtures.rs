//! 提交进 git 的模型包夹具测试（不需要 .research 大文件）。
//!
//! - `fixtures/features/`：旧版 Python 参考实现生成的 W/P + 16 组输入 × 4 候选 = 64×136 期望特征；
//! - `fixtures/modelpack/`：真实交付模型包的 `pack.meta.json` + 4 张伴随表（7.6MB pack 不入 git）。

use std::path::{Path, PathBuf};

use rp_ocr::modelpack::features::{
    build_feature_matrix, FeatureContext, FeatureTables, FEATURE_COLUMNS,
};
use rp_ocr::modelpack::meta::{Catalog, ItemMap, PackMetaFile, Rarity, Tables};

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

fn read_f32(path: &Path) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("read f32 file");
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes(c.try_into().expect("4B")))
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeatureCase {
    name: String,
    hero_slot: u32,
    route_id: u32,
    stage: u32,
    enemies: Vec<u32>,
    augment_slots: Vec<u32>,
    candidates: Vec<u32>,
    #[allow(dead_code)]
    prior_mix: Vec<u32>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeatureCasesFile {
    columns: usize,
    rows: usize,
    expected_file: String,
    cases: Vec<FeatureCase>,
}

/// 特征工程对 numpy 参考实现逐列对拍（旧版 featuresCases.ts 的同口径）：
/// 列 0..25（整数编码 + W 查表）逐位相同，列 26..135（avg/std/high/cross）≤1e-6。
#[test]
fn features_match_python_reference() {
    let dir = fixtures_dir().join("features");
    let cases: FeatureCasesFile = serde_json::from_slice(
        &std::fs::read(dir.join("features-cases.json")).expect("read cases"),
    )
    .expect("parse cases");
    let expected = read_f32(&dir.join(&cases.expected_file));
    assert_eq!(cases.columns, FEATURE_COLUMNS);
    assert_eq!(expected.len(), cases.rows * cases.columns);
    assert_eq!(cases.cases.len() * 4, cases.rows);

    let tables = FeatureTables::new(
        read_f32(&dir.join("W.f32")),
        read_f32(&dir.join("P.f32")),
        8,
        8,
    )
    .expect("feature tables");

    let mut row = 0usize;
    for case in &cases.cases {
        let context = FeatureContext {
            hero_slot: case.hero_slot,
            stage: case.stage,
            enemies: case.enemies.clone(),
            selected_augments: case.augment_slots.clone(),
        };
        let got = build_feature_matrix(
            &tables,
            &context,
            case.route_id,
            &case.augment_slots,
            &case.candidates,
        )
        .expect("build features");
        assert_eq!(got.len(), case.candidates.len() * FEATURE_COLUMNS);
        for candidate in 0..case.candidates.len() {
            for col in 0..FEATURE_COLUMNS {
                let g = got[candidate * FEATURE_COLUMNS + col];
                let w = expected[row * FEATURE_COLUMNS + col];
                if col <= 25 {
                    // 0..6 整数编码 + 7..25 W 查表：逐位相同。
                    assert_eq!(
                        g.to_bits(),
                        w.to_bits(),
                        "case {} candidate {} col {} 应逐位相同：{} != {}",
                        case.name,
                        candidate,
                        col,
                        g,
                        w
                    );
                } else if case.enemies.contains(&0) {
                    // 旧 numpy 参考对未知敌方槽用「乘 0、分母 known」的旧口径；
                    // 现行运行时（含旧版 TS）已改为中性先验，profile/cross 列口径不同，
                    // 与旧版 featuresCases.ts 一致：带 0 槽的用例只对拍 0..25。
                    continue;
                } else {
                    assert!(
                        (g as f64 - w as f64).abs() <= 1e-6,
                        "case {} candidate {} col {} 差 {:e}",
                        case.name,
                        candidate,
                        col,
                        (g as f64 - w as f64).abs()
                    );
                }
            }
            row += 1;
        }
    }
    assert_eq!(row, cases.rows);
}

/// 真实交付模型包的伴随数据解析（字段/字节布局与旧版 `pack.meta.json` 对齐）。
#[test]
fn parses_real_modelpack_metadata() {
    let dir = fixtures_dir().join("modelpack");
    let meta: PackMetaFile =
        serde_json::from_slice(&std::fs::read(dir.join("pack.meta.json")).expect("read meta"))
            .expect("parse meta");
    assert_eq!(meta.schema, "rankpeek-modelpack-meta-v1");
    assert_eq!(meta.model.n_trees, 1600);
    assert_eq!(meta.model.n_features, 136);
    assert_eq!(meta.model.n_cat_features, 7);
    assert_eq!(meta.model.total_nodes, 73600);
    assert_eq!(meta.model.total_leaves, 75200);

    let tables_bytes = std::fs::read(dir.join(&meta.tables.file)).expect("read tables.bin");
    let tables = Tables::parse(&meta.tables, &tables_bytes).expect("parse tables");
    assert_eq!(tables.w.len(), 531 * 19);
    assert_eq!(tables.p.len(), 174 * 5);
    assert_eq!(tables.hero_id_map.len(), 173);
    assert_eq!(tables.augment_id_map.len(), 317);
    assert_eq!(tables.item_names.len(), 530);
    assert_eq!(tables.hero_names.len(), 173);
    assert_eq!(tables.augment_names.len(), 317);
    // 映射自洽：每个 championId 唯一、槽在 1..=173
    let mut seen = std::collections::HashSet::new();
    for (champion_id, slot) in &tables.hero_id_map {
        assert!(*slot >= 1 && *slot <= 173);
        assert!(seen.insert(*champion_id), "championId 重复：{champion_id}");
    }
    let mut seen = std::collections::HashSet::new();
    for (augment_id, slot) in &tables.augment_id_map {
        assert!(*slot >= 1 && *slot <= 317);
        assert!(seen.insert(*augment_id), "augmentId 重复：{augment_id}");
    }
    // 随便挑两个真实 id 验证反查
    assert!(tables.hero_slot(1).is_some());
    assert!(tables.augment_slot(1001).is_some());

    let item_map_bytes = std::fs::read(dir.join(&meta.item_map.file)).expect("read item-map.bin");
    let item_map = ItemMap::parse(&item_map_bytes).expect("parse item-map");
    assert_eq!(item_map.n_entries, 530);
    assert_eq!(item_map.format_version, 1);
    assert_eq!(item_map.catalog_version, 162101);
    assert_eq!(item_map.n_variants_total, 847);
    assert_eq!(item_map.entries.len(), 530);
    // 530 条记录里 3 条是查不到目录的占位（chosen_item_id=0，永不参与打分）。
    assert_eq!(
        item_map
            .entries
            .iter()
            .filter(|e| e.chosen_item_id != 0)
            .count(),
        527
    );
    for entry in &item_map.entries {
        if entry.chosen_item_id == 0 {
            // 3 条查不到目录的占位记录：永不参与模型打分。
            assert!(item_map.training_index(0).is_none());
            continue;
        }
        assert_eq!(
            item_map.chosen_training_index(entry.chosen_item_id),
            Some(entry.training_idx)
        );
        assert_eq!(
            item_map.training_index(entry.chosen_item_id),
            Some(entry.training_idx)
        );
    }

    let catalog_bytes = std::fs::read(dir.join(&meta.catalog.file)).expect("read catalog.bin");
    let catalog = Catalog::parse(&catalog_bytes).expect("parse catalog");
    assert_eq!(catalog.heroes.len(), 173);
    assert_eq!(
        catalog
            .heroes
            .iter()
            .map(|h| h.options.len())
            .sum::<usize>(),
        344
    );

    let rarity_bytes = std::fs::read(dir.join(&meta.rarity.file)).expect("read rarity.bin");
    let rarity =
        Rarity::parse(&rarity_bytes, meta.rarity.entry_bytes as usize).expect("parse rarity");
    assert_eq!(rarity.by_augment.len(), 246);
    assert_eq!(meta.rarity.count, 246);
}

/// 特征表长度/非法值校验。
#[test]
fn feature_tables_reject_bad_shapes() {
    assert!(FeatureTables::new(vec![0.0; 19], vec![0.0; 5], 8, 8).is_ok());
    assert!(FeatureTables::new(vec![0.0; 18], vec![0.0; 5], 8, 8).is_err());
    assert!(FeatureTables::new(vec![0.0; 19], vec![0.0; 4], 8, 8).is_err());
    assert!(FeatureTables::new(vec![f32::NAN; 19], vec![0.0; 5], 8, 8).is_err());
    assert!(FeatureTables::new(vec![0.0; 19], vec![0.0; 5], 0, 8).is_err());
    assert!(FeatureTables::new(vec![0.0; 19], vec![0.0; 5], 8, 9).is_err());
}
