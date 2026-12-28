//! 玩法推荐（RPA3 对局证据 + playstyleRank）与旧版 TS 的离线对拍。
//!
//! 需要 .research/ocr/playstyle/：playstyle-augments.json + playstyle-augments.bin.gz（43MB）
//! + band-affinity.json/bin + old-ts-playstyle.json（旧版 TS 对 138 条排序 + 46 组乐队证据的输出）。
//!
//! 生成参考：node --experimental-strip-types .research/ocr/old_ts_playstyle.mjs
//!
//! 文件不存在时打印 skip 原因并返回。

use std::path::{Path, PathBuf};

use rp_ocr::playstyle::{BandSupplement, PairSnapshot, PlaystyleManifest};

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

fn playstyle_dir() -> PathBuf {
    research_dir().join("playstyle")
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferencePairEvidence {
    selected: u32,
    count: u32,
    context_count: u32,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceRow {
    id: u32,
    affinity: Option<f64>,
    historical_win: Option<f64>,
    score: Option<f64>,
    sample: u32,
    share: Option<f64>,
    confidence: String,
    basis: String,
    index: Option<f64>,
    #[serde(default)]
    pair_evidence: Vec<ReferencePairEvidence>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceCase {
    hero_id: u32,
    style_id: u32,
    selected: Vec<u32>,
    offered: Vec<u32>,
    rarity: u32,
    rows: Vec<ReferenceRow>,
}

#[derive(Debug, serde::Deserialize)]
struct ReferenceEvidenceRow {
    id: u32,
    count: u32,
    wins: u32,
    rarity: u32,
    #[serde(default)]
    round: Option<u32>,
}

#[derive(Debug, serde::Deserialize)]
struct ReferencePairRow {
    selected: u32,
    id: u32,
    count: u32,
    wins: u32,
    rarity: u32,
    #[serde(default)]
    round: Option<u32>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReferenceBandCase {
    hero_id: u32,
    style_id: u32,
    candidates: Vec<ReferenceEvidenceRow>,
    pairs: Vec<ReferencePairRow>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reference {
    engine: String,
    snapshot_sha256: String,
    catalog_sha256: String,
    snapshot_candidates: u64,
    snapshot_pairs: u64,
    hero_count: usize,
    band_loaded: bool,
    cases: Vec<ReferenceCase>,
    band_cases: Vec<ReferenceBandCase>,
}

fn close(got: Option<f64>, want: Option<f64>, what: &str) {
    match (got, want) {
        (Some(g), Some(w)) => assert!(
            (g - w).abs() <= 1e-9,
            "{what} 差 {:e}（got {g} want {w}）",
            (g - w).abs()
        ),
        (None, None) => {}
        other => panic!("{what} null 语义不一致：{other:?}"),
    }
}

/// 快测：清单 + RPA3 快照结构（候选/pair 总数、前几个英雄块可解析）。
#[test]
fn playstyle_snapshot_parses() {
    let dir = playstyle_dir();
    let manifest_path = dir.join("playstyle-augments.json");
    let snapshot_path = dir.join("playstyle-augments.bin.gz");
    if !manifest_path.exists() || !snapshot_path.exists() {
        eprintln!(
            "[skip] 缺少 {} 或 {}（见文件头注释的数据准备命令）",
            manifest_path.display(),
            snapshot_path.display()
        );
        return;
    }
    let manifest = PlaystyleManifest::parse(&std::fs::read(&manifest_path).expect("read manifest"))
        .expect("parse manifest");
    let snapshot =
        PairSnapshot::load_file(&snapshot_path, &manifest.sha256).expect("load snapshot");
    assert_eq!(snapshot.candidates, manifest.candidates as usize);
    assert_eq!(snapshot.pairs, manifest.pairs as usize);
    assert_eq!(manifest.catalog.heroes.len(), 173);
    let rarity_map = manifest.rarity_map();
    let mut styles = 0usize;
    for hero in manifest.catalog.heroes.iter().take(3) {
        for option in &hero.options {
            snapshot
                .snapshot_style(hero.hero_id, option.index, &rarity_map, true)
                .expect("snapshot style");
            styles += 1;
        }
    }
    println!(
        "RPA3 快照：173 英雄 / 候选 {} / pair {}；前 3 个英雄 {} 个玩法可解析",
        snapshot.candidates, snapshot.pairs, styles
    );
}

#[test]
#[ignore = "全 173 英雄 341 玩法解析 + 对拍较慢，用 --release --ignored 跑"]
fn playstyle_ranking_matches_old_ts() {
    let dir = playstyle_dir();
    let manifest_path = dir.join("playstyle-augments.json");
    let snapshot_path = dir.join("playstyle-augments.bin.gz");
    let reference_path = research_dir().join("old-ts-playstyle.json");
    if !manifest_path.exists() || !snapshot_path.exists() || !reference_path.exists() {
        eprintln!(
            "[skip] 缺少 {}/{}/{}（见文件头注释的数据准备命令）",
            manifest_path.display(),
            snapshot_path.display(),
            reference_path.display()
        );
        return;
    }
    let manifest = PlaystyleManifest::parse(&std::fs::read(&manifest_path).expect("read manifest"))
        .expect("parse manifest");
    let snapshot =
        PairSnapshot::load_file(&snapshot_path, &manifest.sha256).expect("load snapshot");
    let reference: Reference =
        serde_json::from_slice(&std::fs::read(&reference_path).expect("read reference"))
            .expect("parse reference");
    assert_eq!(reference.engine, "old-ts");
    assert_eq!(reference.snapshot_sha256, manifest.sha256);
    assert_eq!(reference.catalog_sha256, manifest.catalog_sha256);
    assert_eq!(snapshot.candidates, manifest.candidates as usize);
    assert_eq!(snapshot.pairs, manifest.pairs as usize);
    assert_eq!(reference.snapshot_candidates, snapshot.candidates as u64);
    assert_eq!(reference.snapshot_pairs, snapshot.pairs as u64);
    assert_eq!(manifest.catalog.heroes.len(), reference.hero_count);

    // 全部分片块可解析：173 英雄 x 每个玩法都取一次证据。
    let rarity_map = manifest.rarity_map();
    let mut hero_styles = 0usize;
    let mut non_empty = 0usize;
    for hero in &manifest.catalog.heroes {
        assert!(
            snapshot.has_hero(hero.hero_id),
            "快照缺英雄 {} 的块",
            hero.hero_id
        );
        for option in &hero.options {
            let evidence = snapshot
                .snapshot_style(hero.hero_id, option.index, &rarity_map, true)
                .expect("snapshot style");
            hero_styles += 1;
            if !evidence.candidates.is_empty() || !evidence.pairs.is_empty() {
                non_empty += 1;
            }
        }
    }
    println!(
        "RPA3 快照解析：173 英雄 / {hero_styles} 个玩法，其中 {non_empty} 个有证据；\
         候选 {} / pair {}",
        snapshot.candidates, snapshot.pairs
    );

    // 排序对拍。
    let mut checked = 0usize;
    for case in &reference.cases {
        let evidence = snapshot
            .snapshot_style(case.hero_id, case.style_id, &rarity_map, true)
            .expect("evidence");
        let rows = rp_ocr::playstyle::rank_pilot_with_index(
            &evidence,
            case.hero_id,
            case.style_id,
            &case.selected,
            &case.offered,
            case.rarity,
            None,
            Some(case.selected.len()),
        )
        .expect("rank");
        assert_eq!(rows.len(), case.rows.len(), "hero {} rows", case.hero_id);
        for (got, want) in rows.iter().zip(case.rows.iter()) {
            let what = format!(
                "hero={} style={} selected={:?} id={}",
                case.hero_id, case.style_id, case.selected, want.id
            );
            assert_eq!(got.0.id, want.id, "{what} id");
            close(got.0.affinity, want.affinity, &format!("{what} affinity"));
            close(
                got.0.historical_win,
                want.historical_win,
                &format!("{what} historicalWin"),
            );
            close(got.0.score, want.score, &format!("{what} score"));
            assert_eq!(got.0.sample, want.sample, "{what} sample");
            close(got.0.share, want.share, &format!("{what} share"));
            assert_eq!(got.0.confidence, want.confidence, "{what} confidence");
            assert_eq!(got.0.basis, want.basis, "{what} basis");
            close(got.1, want.index, &format!("{what} index"));
            assert_eq!(
                got.0.pair_evidence.len(),
                want.pair_evidence.len(),
                "{what} pairEvidence len"
            );
            for (g, w) in got.0.pair_evidence.iter().zip(want.pair_evidence.iter()) {
                assert_eq!(g.selected, w.selected, "{what} pair.selected");
                assert_eq!(g.count, w.count, "{what} pair.count");
                assert_eq!(g.context_count, w.context_count, "{what} pair.contextCount");
            }
            checked += 1;
        }
    }
    println!("玩法排序对拍：{checked} 行全部一致（affinity/historicalWin/score/index 等逐值）");

    // 乐队补充证据对拍（band-affinity.bin）。
    let band = BandSupplement::load_dir(
        &dir,
        &manifest.catalog_sha256,
        &manifest.rarity,
        Some(&manifest.sha256),
        &manifest.patch,
    )
    .expect("load band supplement");
    assert_eq!(band.is_some(), reference.band_loaded);
    if let Some(band) = band {
        let mut band_checked = 0usize;
        for case in &reference.band_cases {
            let evidence = band
                .style_evidence(case.hero_id, case.style_id, true)
                .expect("band evidence");
            assert_eq!(
                evidence.candidates.len(),
                case.candidates.len(),
                "hero {} band candidates",
                case.hero_id
            );
            for (got, want) in evidence.candidates.iter().zip(case.candidates.iter()) {
                assert_eq!(got.id, want.id);
                assert_eq!(got.count, want.count);
                assert_eq!(got.wins, want.wins);
                assert_eq!(got.rarity, want.rarity);
                assert_eq!(got.round, want.round);
            }
            assert_eq!(evidence.pairs.len(), case.pairs.len());
            for (got, want) in evidence.pairs.iter().zip(case.pairs.iter()) {
                assert_eq!(got.selected, want.selected);
                assert_eq!(got.id, want.id);
                assert_eq!(got.count, want.count);
                assert_eq!(got.wins, want.wins);
                assert_eq!(got.rarity, want.rarity);
                assert_eq!(got.round, want.round);
            }
            band_checked += 1;
        }
        println!("乐队补充证据对拍：{band_checked} 组一致");
    }
}
