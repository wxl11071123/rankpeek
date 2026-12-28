//! 旧版 GBDT 的 golden 对拍向量（`tmp/modelpack/golden/`）的解析与执行。
//!
//! 三个文件：
//! - `walk-probes.jsonl`：原始 136 维特征 → 期望 margin（测 `<=` 与 f64 阈值语义）；
//! - `vectors.jsonl` + `expected.jsonl`：游戏 id 形状的端到端输入 → 期望 scores/margins/gate；
//!
//! 这是「同一份快照与上下文下复刻排序结果」的离线对拍入口。文件本身较大（~1.4MB + 7.6MB pack），
//! 放在 `.research/ocr/modelpack/`（gitignore），见 `docs/research/ocr-pipeline.md` §8。

use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::batch::{score_batch, ScoreBatchRequest, ScoreSource};
use super::features::{augment_subsets, FEATURE_COLUMNS};
use super::meta::ModelPack;
use super::tree::{walk_row_f64, Diagnostics};
use crate::error::{OcrError, Result};

/// `vectors.jsonl` 一行。
#[derive(Debug, Clone, Deserialize)]
pub struct GoldenVector {
    pub case_id: String,
    #[serde(default)]
    pub category: String,
    /// championId。
    pub hero_id: u16,
    pub stage: u32,
    /// route id 1..6。
    pub sources: Vec<u32>,
    pub source_weights: Vec<f64>,
    pub source_context_records: Vec<u64>,
    pub model_weight: f64,
    /// 游戏 itemId，按展示顺序。
    pub candidate_item_ids: Vec<u32>,
    /// 0..5 个 championId，顺序故意打乱。
    pub enemies: Vec<u16>,
    /// 0..4 个 augmentId，顺序故意打乱。
    pub selected_augments: Vec<u16>,
    /// 已按槽位规范化的子集（0–3 项 1 个；4 项 4 个）。
    pub augment_slot_subsets: Vec<Vec<u32>>,
    #[serde(default)]
    pub playstyle_index: u32,
    #[serde(default)]
    pub playstyle_name: String,
}

/// `expected.jsonl` 一行。
#[derive(Debug, Clone, Deserialize)]
pub struct GoldenExpected {
    pub case_id: String,
    #[serde(default)]
    pub category: String,
    pub model_used: bool,
    pub gate: String,
    pub candidate_count: usize,
    pub n_subsets: usize,
    #[serde(default)]
    pub source_count: usize,
    #[serde(default)]
    pub source_weight_sum: Option<f64>,
    #[serde(default)]
    pub scores: Option<Vec<Option<f64>>>,
    #[serde(default)]
    pub margins: Option<Vec<Option<f64>>>,
    #[serde(default)]
    pub threshold_mode: Option<String>,
    #[serde(default)]
    pub threshold_feature: Option<u32>,
    #[serde(default)]
    pub diagnostics: Option<GoldenDiagnostics>,
}

/// golden 的诊断计数。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GoldenDiagnostics {
    pub cat_miss_nodes: u64,
    pub numeric_equal_nodes: u64,
    #[serde(default)]
    pub min_numeric_threshold_gap: Option<f64>,
}

/// `walk-probes.jsonl` 一行。
#[derive(Debug, Clone, Deserialize)]
pub struct WalkProbe {
    pub probe_id: String,
    #[serde(default)]
    pub kind: String,
    pub feature: u32,
    pub threshold: f64,
    #[serde(default)]
    pub f32_threshold: f64,
    pub value: f64,
    pub features: Vec<f64>,
    pub margin: f64,
    #[serde(default)]
    pub diagnostics: GoldenDiagnostics,
}

/// 解析 JSONL（每行一个 JSON 对象）。
pub fn parse_jsonl<T: DeserializeOwned>(text: &str) -> Result<Vec<T>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let value: T = serde_json::from_str(line).map_err(|err| {
            OcrError::Json(serde_json::Error::io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("第 {} 行 JSON 解析失败：{err}", i + 1),
            )))
        })?;
        out.push(value);
    }
    Ok(out)
}

/// 一个用例的对拍结果。
#[derive(Debug, Clone)]
pub struct CaseOutcome {
    pub case_id: String,
    pub passed: bool,
    pub detail: String,
}

/// 一组对拍的汇总。
#[derive(Debug, Clone, Default)]
pub struct GoldenReport {
    pub total: usize,
    pub passed: usize,
    pub failed: Vec<CaseOutcome>,
    pub max_score_diff: f64,
    pub max_margin_diff: f64,
}

impl GoldenReport {
    fn record(&mut self, outcome: CaseOutcome) {
        self.total += 1;
        if outcome.passed {
            self.passed += 1;
        } else if self.failed.len() < 40 {
            self.failed.push(outcome);
        }
    }

    /// 是否全部通过。
    pub fn all_passed(&self) -> bool {
        self.total > 0 && self.failed.is_empty() && self.passed == self.total
    }

    /// 一行摘要。
    pub fn summary(&self) -> String {
        format!(
            "通过 {}/{}，max|score diff|={:.3e}，max|margin diff|={:.3e}",
            self.passed, self.total, self.max_score_diff, self.max_margin_diff
        )
    }
}

/// 跑 `walk-probes.jsonl`（树遍历 + `<=`/f64 阈值语义）。
pub fn run_walk_probes(modelpack: &ModelPack, probes: &[WalkProbe]) -> GoldenReport {
    let pack = &modelpack.pack;
    let mut report = GoldenReport::default();
    for probe in probes {
        // 探针语义是 f64：features 直接用 JSON 里的 f64 值，不能先压 f32。
        let mut features: Vec<f64> = probe.features.clone();
        let mut detail = String::new();
        let mut ok = true;
        if features.len() != FEATURE_COLUMNS {
            ok = false;
            detail = format!("features 长度 {} != {FEATURE_COLUMNS}", features.len());
        } else {
            if (probe.feature as usize) < features.len() {
                features[probe.feature as usize] = probe.value;
            } else {
                ok = false;
                detail = format!("feature 下标 {} 越界", probe.feature);
            }
        }
        if ok {
            let mut diag = Diagnostics::default();
            let margin = walk_row_f64(pack, &features, 0, Some(&mut diag));
            let diff = (margin - probe.margin).abs();
            report.max_margin_diff = report.max_margin_diff.max(diff);
            if diff > 1e-6 {
                ok = false;
                detail = format!("margin 差 {diff:.3e}（got {margin} want {}）", probe.margin);
            } else if diag.cat_miss_nodes != probe.diagnostics.cat_miss_nodes {
                ok = false;
                detail = format!(
                    "cat_miss_nodes {} != {}",
                    diag.cat_miss_nodes, probe.diagnostics.cat_miss_nodes
                );
            } else if diag.numeric_equal_nodes != probe.diagnostics.numeric_equal_nodes {
                ok = false;
                detail = format!(
                    "numeric_equal_nodes {} != {}",
                    diag.numeric_equal_nodes, probe.diagnostics.numeric_equal_nodes
                );
            }
        }
        report.record(CaseOutcome {
            case_id: probe.probe_id.clone(),
            passed: ok,
            detail,
        });
    }
    report
}

/// 跑 `vectors.jsonl` + `expected.jsonl`（端到端：映射 → 136 特征 → 树 → 加权）。
pub fn run_vectors(
    modelpack: &ModelPack,
    vectors: &[GoldenVector],
    expected: &[GoldenExpected],
) -> GoldenReport {
    let mut report = GoldenReport::default();
    let tables = match modelpack.feature_tables() {
        Ok(t) => t,
        Err(err) => {
            report.record(CaseOutcome {
                case_id: "<tables>".into(),
                passed: false,
                detail: format!("feature_tables 失败：{err}"),
            });
            return report;
        }
    };
    for (vector, want) in vectors.iter().zip(expected.iter()) {
        if vector.case_id != want.case_id {
            report.record(CaseOutcome {
                case_id: vector.case_id.clone(),
                passed: false,
                detail: format!(
                    "case_id 不对齐：vector={} expected={}",
                    vector.case_id, want.case_id
                ),
            });
            continue;
        }
        // 1) 闸门
        let gate = if vector.enemies.len() != 5 {
            "enemies_incomplete"
        } else if vector.model_weight == 0.0 {
            "model_weight_zero"
        } else if vector.source_context_records.iter().all(|v| *v == 0) {
            "no_history_context"
        } else {
            "ok"
        };
        if gate != "ok" {
            let gate_ok = gate == want.gate && !want.model_used;
            let detail = if gate != want.gate {
                format!("gate {} != {}", gate, want.gate)
            } else if want.model_used {
                "期望 model_used=false".to_string()
            } else {
                String::new()
            };
            report.record(CaseOutcome {
                case_id: vector.case_id.clone(),
                passed: gate_ok,
                detail,
            });
            continue;
        }
        let mut detail = String::new();
        let mut ok = true;
        if want.gate != "ok" {
            ok = false;
            detail = format!("gate {} != {}", gate, want.gate);
        }
        // 2) 映射
        let hero_slot = match modelpack.tables.hero_slot(vector.hero_id) {
            Some(v) => v,
            None => {
                detail = format!("{detail}；hero {} 查不到槽", vector.hero_id);
                report.record(CaseOutcome {
                    case_id: vector.case_id.clone(),
                    passed: false,
                    detail,
                });
                continue;
            }
        };
        let mut enemy_slots = Vec::with_capacity(vector.enemies.len());
        for enemy in &vector.enemies {
            match modelpack.tables.hero_slot(*enemy) {
                Some(v) => enemy_slots.push(v),
                None => {
                    ok = false;
                    detail = format!("{detail}；enemy {enemy} 查不到槽");
                }
            }
        }
        enemy_slots.sort_unstable();
        let mut mapped: Vec<Option<u32>> = Vec::with_capacity(vector.candidate_item_ids.len());
        let mut candidates: Vec<u32> = Vec::new();
        for item_id in &vector.candidate_item_ids {
            match modelpack.item_map.training_index(*item_id) {
                Some(idx) => {
                    mapped.push(Some(idx));
                    candidates.push(idx);
                }
                None => mapped.push(None),
            }
        }
        // 3) 强化槽：用 ID 映射复核 golden 给的 subsets
        let mut aug_slots: Vec<u32> = Vec::new();
        for augment_id in &vector.selected_augments {
            match modelpack.tables.augment_slot(*augment_id) {
                Some(v) => aug_slots.push(v),
                None => {
                    ok = false;
                    detail = format!("{detail}；augment {augment_id} 查不到槽");
                }
            }
        }
        if ok {
            if let Ok(expected_subsets) = augment_subsets(&aug_slots) {
                let want_subsets: Vec<Vec<u32>> = vector.augment_slot_subsets.to_vec();
                if expected_subsets
                    .iter()
                    .map(|s| s.to_vec())
                    .collect::<Vec<_>>()
                    != want_subsets
                {
                    ok = false;
                    detail = format!(
                        "{detail}；强化槽子集不一致：got {:?} want {:?}",
                        expected_subsets, want_subsets
                    );
                }
            } else {
                ok = false;
                detail = format!("{detail}；强化槽非法");
            }
        }
        if !ok {
            report.record(CaseOutcome {
                case_id: vector.case_id.clone(),
                passed: false,
                detail,
            });
            continue;
        }
        let sources: Vec<ScoreSource> = vector
            .sources
            .iter()
            .zip(vector.source_weights.iter())
            .map(|(route, weight)| ScoreSource {
                route_id: *route,
                weight: *weight,
            })
            .collect();
        let request = ScoreBatchRequest {
            hero_slot,
            stage: vector.stage,
            enemies: enemy_slots,
            candidates: candidates.clone(),
            selected_augments: aug_slots,
            sources: Some(sources),
            route_id: None,
        };
        let got = match score_batch(&modelpack.pack, &tables, &request) {
            Ok(v) => v,
            Err(err) => {
                report.record(CaseOutcome {
                    case_id: vector.case_id.clone(),
                    passed: false,
                    detail: format!("score_batch 失败：{err}"),
                });
                continue;
            }
        };
        if !got.model_used {
            ok = false;
            detail = format!("{detail}；model_used=false（warnings={:?}）", got.warnings);
        } else if got.augment_subset_count != want.n_subsets {
            ok = false;
            detail = format!(
                "{detail}；n_subsets {} != {}",
                got.augment_subset_count, want.n_subsets
            );
        }
        if let Some(sum) = want.source_weight_sum {
            let got_sum: f64 = vector.source_weights.iter().sum();
            if (got_sum - sum).abs() > 1e-9 {
                ok = false;
                detail = format!("{detail}；source_weight_sum {got_sum} != {sum}");
            }
        }
        if ok {
            // 4) 还原 null 语义后逐值比较
            let mut got_scores: Vec<Option<f64>> = vec![None; mapped.len()];
            let mut got_margins: Vec<Option<f64>> = vec![None; mapped.len()];
            let mut k = 0usize;
            for (i, slot) in mapped.iter().enumerate() {
                if slot.is_some() {
                    got_scores[i] = Some(got.scores[k] as f64);
                    got_margins[i] = Some(got.margins[k]);
                    k += 1;
                }
            }
            match (&want.scores, &want.margins) {
                (Some(want_scores), Some(want_margins)) => {
                    if want_scores.len() != got_scores.len() {
                        ok = false;
                        detail = format!(
                            "{detail}；scores 长度 {} != {}",
                            got_scores.len(),
                            want_scores.len()
                        );
                    } else {
                        for i in 0..want_scores.len() {
                            match (got_scores[i], want_scores[i]) {
                                (Some(g), Some(w)) => {
                                    let diff = (g - w).abs();
                                    report.max_score_diff = report.max_score_diff.max(diff);
                                    if diff > 1e-6 {
                                        ok = false;
                                        detail = format!("{detail}；score[{i}] 差 {diff:.3e}（got {g} want {w}）");
                                        break;
                                    }
                                }
                                (None, None) => {}
                                _ => {
                                    ok = false;
                                    detail = format!("{detail}；score[{i}] null 语义不一致");
                                    break;
                                }
                            }
                        }
                        for i in 0..want_margins.len().min(got_margins.len()) {
                            match (got_margins[i], want_margins[i]) {
                                (Some(g), Some(w)) => {
                                    let diff = (g - w).abs();
                                    report.max_margin_diff = report.max_margin_diff.max(diff);
                                    if diff > 1e-6 {
                                        ok = false;
                                        detail = format!("{detail}；margin[{i}] 差 {diff:.3e}");
                                        break;
                                    }
                                }
                                (None, None) => {}
                                _ => {
                                    ok = false;
                                    detail = format!("{detail}；margin[{i}] null 语义不一致");
                                    break;
                                }
                            }
                        }
                    }
                }
                _ => {
                    ok = false;
                    detail = format!("{detail}；期望 scores/margins 为 null 但 gate=ok");
                }
            }
        }
        report.record(CaseOutcome {
            case_id: vector.case_id.clone(),
            passed: ok,
            detail,
        });
    }
    report
}
