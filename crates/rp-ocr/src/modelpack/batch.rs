//! 一次调用给整批候选打分（对应旧版 `hextech/model/batch.ts`）。
//!
//! 结构（性能关键：多 source × 强化子集**合并成一次批量求值**）：
//!
//! ```text
//! combos = sources × augmentSubsets(selected)          // 常规 1×1；最坏 3×4 = 12
//! rows   = combos × candidates                          // 一张扁平 136 列矩阵
//! 1) 每个 combo 算一次共享列（own/avg/std/high），逐候选填 item+cross
//! 2) 一次 evaluateRows(rows) 跑完所有树
//! 3) 按 §6.5 合成：Σ share * sigmoid(margin) / n_subset / Σ share
//! ```
//!
//! 降级契约：数据不足以可信打分时返回 `model_used=false` + 告警码，
//! scores/margins 为空——**绝不用 0 分假装模型已生效**。

use super::features::{
    augment_subsets, build_shared_base, write_feature_row, FeatureContext, FeatureTables,
    ENEMY_SLOTS, FEATURE_COLUMNS,
};
use super::format::PackViews;
use super::tree::{evaluate_rows, sigmoid};
use crate::error::{OcrError, Result};

/// 一个玩法 source：routeId + 相对权重。
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreSource {
    pub route_id: u32,
    pub weight: f64,
}

/// 一次批量打分的请求。
#[derive(Debug, Clone, Default)]
pub struct ScoreBatchRequest {
    pub hero_slot: u32,
    pub stage: u32,
    /// 敌方英雄槽（0–5 个；0 个 = 未知，内部补 0 到 5 槽）。
    pub enemies: Vec<u32>,
    /// 候选装备训练索引（1..530），顺序即输出顺序。
    pub candidates: Vec<u32>,
    /// 已选强化槽（0–4 个）。
    pub selected_augments: Vec<u32>,
    /// 多 source 及权重；省略时用 `route_id` 构造单 source。
    pub sources: Option<Vec<ScoreSource>>,
    /// 单 source 便捷写法（sources 省略时生效）。
    pub route_id: Option<u32>,
}

/// 打分的稳定告警码（字符串与旧版一致，UI/日志按它分支）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoreWarningCode {
    EnemyIncomplete,
    EnemyUnknown,
    EnemyDuplicate,
    NoCandidates,
    FourAugmentsApproximated,
}

impl ScoreWarningCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ScoreWarningCode::EnemyIncomplete => "enemy-incomplete",
            ScoreWarningCode::EnemyUnknown => "enemy-unknown",
            ScoreWarningCode::EnemyDuplicate => "enemy-duplicate",
            ScoreWarningCode::NoCandidates => "no-candidates",
            ScoreWarningCode::FourAugmentsApproximated => "four-augments-approximated",
        }
    }
}

/// 一次批量打分的结果。
#[derive(Debug, Clone)]
pub struct ScoreBatchResponse {
    /// 是否真的跑了模型。false 时 scores/margins 为空（不要当 0 分用）。
    pub model_used: bool,
    /// 每个候选的模型分（sigmoid 值，0..1），顺序与 candidates 一致。
    pub scores: Vec<f32>,
    /// 同一加权的原始 margin（诊断用）。
    pub margins: Vec<f64>,
    pub source_count: usize,
    pub augment_subset_count: usize,
    pub feature_rows: usize,
    pub warnings: Vec<ScoreWarningCode>,
}

/// 默认 route（调用方没给 sources/route_id 时）：1.5.0 起全局 routeId 0 合法。
const DEFAULT_ROUTE_ID: u32 = 0;

/// 批量打分。
pub fn score_batch(
    pack: &PackViews,
    tables: &FeatureTables,
    request: &ScoreBatchRequest,
) -> Result<ScoreBatchResponse> {
    let n_features = pack.n_features();
    if n_features != FEATURE_COLUMNS {
        return Err(OcrError::FeatureShape(format!(
            "模型需要 {n_features} 列特征，本运行时只构造 {FEATURE_COLUMNS} 列"
        )));
    }
    if request.enemies.len() > ENEMY_SLOTS {
        return Err(OcrError::BadRequest(format!(
            "敌方最多 {ENEMY_SLOTS} 个槽，实际 {}",
            request.enemies.len()
        )));
    }
    let context = FeatureContext {
        hero_slot: request.hero_slot,
        stage: request.stage,
        enemies: pad_enemy_slots(&request.enemies),
        selected_augments: request.selected_augments.clone(),
    };
    let sources = resolve_sources(request, tables)?;

    // ---- 上下文门：不满足就 model_used=false，绝不硬排 ----
    let mut warnings: Vec<ScoreWarningCode> = Vec::new();
    let heroes = tables.hero_count();
    if request.candidates.is_empty() {
        warnings.push(ScoreWarningCode::NoCandidates);
    }
    if let Some(problem) = check_enemies(&request.enemies, heroes) {
        warnings.push(problem);
    }
    if !warnings.is_empty() {
        return Ok(not_used(
            sources.len(),
            warning_subset_count(request),
            warnings,
        ));
    }

    let subsets = augment_subsets(&context.selected_augments)?;
    if subsets.len() > 1 {
        warnings.push(ScoreWarningCode::FourAugmentsApproximated);
    }

    // ---- 合并批量：combos × candidates 行 ----
    let candidate_count = request.candidates.len();
    let combos = sources.len() * subsets.len();
    let row_count = combos * candidate_count;
    let mut features = vec![0.0f32; row_count * FEATURE_COLUMNS];
    let mut combo = 0usize;
    for source in &sources {
        for subset in &subsets {
            let base = build_shared_base(tables, &context, source.route_id, subset)?;
            let row_start = combo * candidate_count;
            for (c, &candidate) in request.candidates.iter().enumerate() {
                write_feature_row(
                    tables,
                    &base,
                    candidate,
                    &mut features,
                    (row_start + c) * FEATURE_COLUMNS,
                )?;
            }
            combo += 1;
        }
    }

    let mut margins_by_combo = vec![0.0f64; row_count];
    evaluate_rows(pack, &features, row_count, &mut margins_by_combo)?;

    // ---- 合成 ----
    let weight_sum: f64 = sources.iter().map(|s| s.weight).sum();
    let inv_subsets = 1.0 / subsets.len() as f64;
    let mut scores = vec![0.0f32; candidate_count];
    let mut margins = vec![0.0f64; candidate_count];
    for c in 0..candidate_count {
        let mut acc_score = 0.0f64;
        let mut acc_margin = 0.0f64;
        let mut combo_index = 0usize;
        for source in &sources {
            let share = source.weight * inv_subsets;
            for _ in 0..subsets.len() {
                let margin = margins_by_combo[combo_index * candidate_count + c];
                acc_score += share * sigmoid(margin);
                acc_margin += share * margin;
                combo_index += 1;
            }
        }
        scores[c] = (acc_score / weight_sum) as f32;
        margins[c] = acc_margin / weight_sum;
    }

    Ok(ScoreBatchResponse {
        model_used: true,
        scores,
        margins,
        source_count: sources.len(),
        augment_subset_count: subsets.len(),
        feature_rows: row_count,
        warnings,
    })
}

fn resolve_sources(
    request: &ScoreBatchRequest,
    tables: &FeatureTables,
) -> Result<Vec<ScoreSource>> {
    let raw: Vec<ScoreSource> = match &request.sources {
        Some(sources) if !sources.is_empty() => sources.clone(),
        _ => vec![ScoreSource {
            route_id: request.route_id.unwrap_or(DEFAULT_ROUTE_ID),
            weight: 1.0,
        }],
    };
    if raw.is_empty() {
        return Err(OcrError::BadRequest("sources 不能为空".into()));
    }
    let mut out = Vec::with_capacity(raw.len());
    for source in raw {
        if source.route_id >= tables.n_routes {
            return Err(OcrError::BadRequest(format!(
                "source.routeId 非法：{}（必须是 0..{}，nRoutes={}）",
                source.route_id,
                tables.n_routes - 1,
                tables.n_routes
            )));
        }
        if !source.weight.is_finite() || source.weight <= 0.0 {
            return Err(OcrError::BadRequest(format!(
                "source.weight 非法：{}（必须是正的有限数）",
                source.weight
            )));
        }
        out.push(source);
    }
    Ok(out)
}

/// 返回 None 表示敌方输入可用；否则给稳定告警码。
///
/// 0 个 / 短数组：未知槽补 0，由中性先验填充，允许出分；槽值 0 = 未知槽，不参与重复判定；
/// 越界/负数 → `EnemyUnknown`；非 0 且重复 → `EnemyDuplicate`。
fn check_enemies(enemies: &[u32], heroes: usize) -> Option<ScoreWarningCode> {
    let mut seen: Vec<u32> = Vec::with_capacity(enemies.len());
    for &hero in enemies {
        if hero == 0 {
            continue;
        }
        if hero as usize >= heroes {
            return Some(ScoreWarningCode::EnemyUnknown);
        }
        if seen.contains(&hero) {
            return Some(ScoreWarningCode::EnemyDuplicate);
        }
        seen.push(hero);
    }
    None
}

fn pad_enemy_slots(enemies: &[u32]) -> Vec<u32> {
    let mut slots = vec![0u32; ENEMY_SLOTS];
    for (i, &hero) in enemies.iter().take(ENEMY_SLOTS).enumerate() {
        slots[i] = hero;
    }
    slots
}

fn warning_subset_count(request: &ScoreBatchRequest) -> usize {
    let nonzero = request
        .selected_augments
        .iter()
        .filter(|v| **v != 0)
        .count();
    if nonzero > 3 {
        nonzero
    } else {
        1
    }
}

fn not_used(
    source_count: usize,
    augment_subset_count: usize,
    warnings: Vec<ScoreWarningCode>,
) -> ScoreBatchResponse {
    ScoreBatchResponse {
        model_used: false,
        scores: Vec::new(),
        margins: Vec::new(),
        source_count,
        augment_subset_count,
        feature_rows: 0,
        warnings,
    }
}
