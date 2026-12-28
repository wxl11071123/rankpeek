//! 旧版 GBDT 的 golden 对拍（需要 .research/ocr/modelpack/ 下的 7.6MB pack + 1.4MB golden 文件）。
//!
//! 数据准备（旧工程只读，拷贝到本仓库 .research，gitignore）：
//!   New-Item -ItemType Directory -Force .research/ocr/modelpack | Out-Null
//!   Copy-Item 'D:/rankpeek rebuild/tmp/modelpack/pack/*' .research/ocr/modelpack/
//!   Copy-Item 'D:/rankpeek rebuild/tmp/modelpack/golden/*' .research/ocr/modelpack/golden/
//!
//! 也可以用环境变量 RP_OCR_RESEARCH_DIR 指向别的目录。文件不存在时测试打印跳过原因并返回。

use std::path::{Path, PathBuf};

use rp_ocr::modelpack::features::FeatureTables;
use rp_ocr::modelpack::golden::{
    parse_jsonl, run_vectors, run_walk_probes, GoldenExpected, GoldenVector, WalkProbe,
};
use rp_ocr::modelpack::meta::ModelPack;
use rp_ocr::modelpack::{score_batch, ScoreBatchRequest, ScoreSource};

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

fn modelpack_dir() -> PathBuf {
    research_dir().join("modelpack")
}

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

fn require_modelpack() -> Option<ModelPack> {
    let dir = modelpack_dir();
    if !dir.join("model-item.pack").exists() {
        eprintln!(
            "[skip] 缺少 {}（见文件头注释的数据准备命令）",
            dir.join("model-item.pack").display()
        );
        return None;
    }
    Some(ModelPack::load_dir(&dir).expect("load modelpack"))
}

/// 312 条树遍历探针：<= 与 f64 阈值语义 + 类别位集未命中走右。
#[test]
fn golden_walk_probes_match_old_runtime() {
    let Some(modelpack) = require_modelpack() else {
        return;
    };
    let path = modelpack_dir().join("golden").join("walk-probes.jsonl");
    let text = std::fs::read_to_string(&path).expect("read walk-probes");
    let probes: Vec<WalkProbe> = parse_jsonl(&text).expect("parse walk-probes");
    assert_eq!(probes.len(), 312);
    let report = run_walk_probes(&modelpack, &probes);
    assert!(
        report.all_passed(),
        "walk-probes 对拍失败：{}\n{}",
        report.summary(),
        report
            .failed
            .iter()
            .map(|c| format!("{}: {}", c.case_id, c.detail))
            .collect::<Vec<_>>()
            .join("\n")
    );
    println!("walk-probes: {}", report.summary());
}

/// 1000 条端到端 golden：游戏 id → 映射 → 136 特征 → 1600 树 → 加权，scores/margins 容差 1e-6。
#[test]
fn golden_vectors_match_old_runtime() {
    let Some(modelpack) = require_modelpack() else {
        return;
    };
    let golden = modelpack_dir().join("golden");
    let vectors: Vec<GoldenVector> =
        parse_jsonl(&std::fs::read_to_string(golden.join("vectors.jsonl")).expect("read vectors"))
            .expect("parse vectors");
    let expected: Vec<GoldenExpected> = parse_jsonl(
        &std::fs::read_to_string(golden.join("expected.jsonl")).expect("read expected"),
    )
    .expect("parse expected");
    assert_eq!(vectors.len(), 1000);
    assert_eq!(expected.len(), 1000);
    let report = run_vectors(&modelpack, &vectors, &expected);
    assert!(
        report.all_passed(),
        "vectors 对拍失败：{}\n{}",
        report.summary(),
        report
            .failed
            .iter()
            .map(|c| format!("{}: {}", c.case_id, c.detail))
            .collect::<Vec<_>>()
            .join("\n")
    );
    println!("vectors: {}", report.summary());
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchCase {
    name: String,
    hero_slot: u32,
    stage: u32,
    enemies: Vec<u32>,
    candidates: Vec<u32>,
    selected_augments: Vec<u32>,
    sources: Vec<BatchSource>,
    #[allow(dead_code)]
    expect_model_used: bool,
    #[serde(default)]
    expected_warnings: Vec<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct BatchSource {
    route_id: u32,
    weight: f64,
}

#[derive(serde::Deserialize)]
struct BatchExpected {
    scores: Vec<f64>,
    margins: Vec<f64>,
}

/// 4 个整次调用用例（含 3 source × 4 强化子集）与 Python 参考对拍。
/// 第 4 例是旧门禁口径（4 敌 + 1 个 0 槽），task-17 放宽后只锁「能出分且合法」。
#[test]
fn batch_cases_match_python_reference() {
    let Some(modelpack) = require_modelpack() else {
        return;
    };
    let dir = fixtures_dir().join("features");
    let tables = FeatureTables::new(
        read_f32(&dir.join("W.f32")),
        read_f32(&dir.join("P.f32")),
        8,
        8,
    )
    .expect("tables");
    let cases: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("batch-cases.json")).expect("read cases"))
            .expect("parse cases");
    let cases: Vec<BatchCase> = serde_json::from_value(cases["cases"].clone()).expect("cases");
    let expected: Vec<Option<BatchExpected>> = serde_json::from_slice(
        &std::fs::read(dir.join("batch-expected.json")).expect("read expected"),
    )
    .expect("parse expected");
    assert_eq!(cases.len(), expected.len());
    for (case, want) in cases.iter().zip(expected.iter()) {
        let request = ScoreBatchRequest {
            hero_slot: case.hero_slot,
            stage: case.stage,
            enemies: case.enemies.clone(),
            candidates: case.candidates.clone(),
            selected_augments: case.selected_augments.clone(),
            sources: Some(
                case.sources
                    .iter()
                    .map(|s| ScoreSource {
                        route_id: s.route_id,
                        weight: s.weight,
                    })
                    .collect(),
            ),
            route_id: None,
        };
        let got = score_batch(&modelpack.pack, &tables, &request).expect("score batch");
        if want.is_none() {
            assert!(got.model_used, "{}：task-17 后应出分", case.name);
            assert_eq!(got.scores.len(), case.candidates.len());
            assert_eq!(got.margins.len(), case.candidates.len());
            // 旧门禁口径的用例只锁「能出分 + 分数合法」（task-17 后 0 槽 = 未知，不再告警）。
            let _ = &case.expected_warnings;
            for score in &got.scores {
                assert!(
                    *score >= 0.0 && *score <= 1.0,
                    "{} score 越界 {score}",
                    case.name
                );
            }
            continue;
        }
        let want = want.as_ref().expect("checked");
        assert!(got.model_used, "{} model_used", case.name);
        assert_eq!(
            got.scores.len(),
            want.scores.len(),
            "{} scores len",
            case.name
        );
        assert_eq!(
            got.margins.len(),
            want.margins.len(),
            "{} margins len",
            case.name
        );
        let mut max_score = 0.0f64;
        let mut max_margin = 0.0f64;
        for (g, w) in got.scores.iter().zip(want.scores.iter()) {
            max_score = max_score.max((*g as f64 - *w).abs());
        }
        for (g, w) in got.margins.iter().zip(want.margins.iter()) {
            max_margin = max_margin.max((g - w).abs());
        }
        assert!(max_score <= 1e-6, "{} score diff {max_score:e}", case.name);
        assert!(
            max_margin <= 1e-6,
            "{} margin diff {max_margin:e}",
            case.name
        );
        println!(
            "batch {}: max|score|={max_score:.3e} max|margin|={max_margin:.3e}",
            case.name
        );
    }
}
