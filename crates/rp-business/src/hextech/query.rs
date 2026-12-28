//! 海斗榜单的只读查询 API（供 UI 海斗页/悬浮窗消费）。
//!
//! 全部基于已下载到本地的数据包（[`crate::hextech::Bundle`]），**不联网**：
//! - [`HextechQuery::augment_board`]：强化榜（全局统计 + 本地定义合并，含自算胜率/选取率名次）；
//! - [`HextechQuery::champion_board`]：英雄榜（英雄统计 + 每英雄 top3 强化）；
//! - [`HextechQuery::champion_detail`]：单英雄详情（自算 tier/rank，口径见下）；
//! - [`HextechQuery::best_augments`]：单英雄最佳强化（自算排序，供悬浮窗/详情页）；
//! - [`HextechQuery::augment_definitions`]：全部强化定义（OCR 匹配候选集）。
//!
//! 口径对齐旧版 `HextechAugmentBoardService` / `HextechController`：
//! - 强化榜跳过缺 `win_rate`/`pick_rate` 的行；名次按数值降序现算（并列按 id 升序保证稳定），
//!   名次变化优先用数据包字段、没有给 0；
//! - 显示名优先 `displayName`，内部标识（纯 ASCII+下划线，如 `GoH_PentakillAug_Generic`）
//!   统一显示"未知强化"，但不跳过该行；
//! - 单英雄详情用「0.6×胜率百分位 + 0.4×选取率百分位」自算 tier/rank（旧版认为数据包
//!   自带 rank 基本是选取率排名，会选出"选得多但胜率垫底"的强化）；
//! - 样本不足的胜率是 `None`，**不当 0**（榜单排序跳过缺值行）。

use serde::{Deserialize, Serialize};

use super::model::{parse_i64, AugmentDefinition, Bundle, ChampionAugment, ChampionMatrix};

/// 强化定义缺失/只有内部名时的显示名。
pub const UNKNOWN_AUGMENT_NAME: &str = "未知强化";
/// 旧版 LCU 图标路径兜底格式。
pub const AUGMENT_ICON_PATH_TEMPLATE: &str = "/lol-game-data/assets/v1/augments/{id}.png";
/// 自算 tier 的权重：胜率 0.6 + 选取率 0.4（旧版 `HextechController` 同口径）。
pub const WEIGHT_WIN_RATE: f64 = 0.6;
/// 自算 tier 的权重：选取率 0.4。
pub const WEIGHT_PICK_RATE: f64 = 0.4;

/// 强化榜一行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AugmentBoardRow {
    /// 强化 id。
    pub augment_id: u64,
    /// 显示名（`displayName` 优先；内部名/缺失 → "未知强化"）。
    pub name: String,
    /// 稀有度（数据包定义里的 0/1/2；缺失为 `None`）。
    pub rarity: Option<u8>,
    /// 描述（tooltip 优先，其次 description）。
    pub description: Option<String>,
    /// 小图标文件名（数据包定义原样）。
    pub icon_small: Option<String>,
    /// 大图标文件名（数据包定义原样）。
    pub icon_large: Option<String>,
    /// 旧版 LCU 图标路径兜底（`/lol-game-data/assets/v1/augments/{id}.png`）。
    pub icon_path: String,
    /// 胜率（0~1）。
    pub win_rate: f64,
    /// 胜率名次（1 起）。
    pub win_rank: usize,
    /// 胜率名次变化（数据包字段，缺失 0）。
    pub win_rank_change: i32,
    /// 选取率（0~1）。
    pub pick_rate: f64,
    /// 选取率名次（1 起）。
    pub pick_rank: usize,
    /// 选取率名次变化（数据包字段，缺失 0）。
    pub pick_rank_change: i32,
    /// 最适配英雄 id（数据包字段，缺失空数组）。
    pub best_champion_ids: Vec<u64>,
}

/// 英雄榜里的精简强化信息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionBoardAugment {
    /// 强化 id。
    pub augment_id: u64,
    /// 显示名。
    pub name: String,
    /// 稀有度。
    pub rarity: Option<u8>,
    /// 图标路径兜底。
    pub icon_path: String,
    /// 数据包原始 rank（字符串）。
    pub rank: Option<String>,
    /// 数据包原始选取率（字符串小数）。
    pub pick_rate: Option<String>,
    /// 数据包原始胜率（字符串小数；样本不足为 `None`）。
    pub win_rate: Option<String>,
}

/// 英雄榜一行。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionBoardRow {
    /// 英雄 id。
    pub champion_id: u64,
    /// 英雄榜名次（数据包 `rank`；缺失 0）。
    pub win_rank: i64,
    /// 名次变化文案（自采数据没有该字段，恒为 `None`，保留字段对齐旧响应）。
    pub rank_change_text: Option<String>,
    /// 胜率（0~1；缺失 0）。
    pub win_rate: f64,
    /// 选取率（0~1；缺失 0）。
    pub pick_rate: f64,
    /// 该英雄 top3 强化（数据包 raw rank 升序，旧版 `topAugments(3)` 同口径）。
    pub top_augments: Vec<ChampionBoardAugment>,
}

/// 单英雄详情里的一个强化。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionDetailAugment {
    /// 强化 id。
    pub augment_id: u64,
    /// 显示名。
    pub name: String,
    /// 稀有度。
    pub rarity: Option<u8>,
    /// 图标路径兜底。
    pub icon_path: String,
    /// 自算 tier（`"1"`..`"4"`）。
    pub tier: Option<String>,
    /// 自算名次（1 起，字符串）。
    pub rank: Option<String>,
    /// 数据包原始 tier（保留用于排查）。
    pub raw_tier: Option<String>,
    /// 数据包原始 rank（保留用于排查）。
    pub raw_rank: Option<String>,
    /// 数据包 `total`。
    pub total: Option<String>,
    /// 数据包原始选取率（字符串小数）。
    pub pick_rate: Option<String>,
    /// 数据包原始胜率（字符串小数；样本不足为 `None`）。
    pub win_rate: Option<String>,
    /// 数据包样本场次。
    pub num_games: Option<String>,
    /// 胜率区服口径。
    pub win_rate_region: Option<String>,
}

/// 单英雄详情。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionDetail {
    /// 英雄 id。
    pub champion_id: u64,
    /// 英雄榜名次（缺失 `None`）。
    pub win_rank: Option<i64>,
    /// 胜率（缺失 `None`，不要当 0）。
    pub win_rate: Option<f64>,
    /// 选取率（缺失 `None`）。
    pub pick_rate: Option<f64>,
    /// 矩阵来源。
    pub matrix_source: Option<String>,
    /// 矩阵区服。
    pub matrix_region: Option<String>,
    /// 该英雄的强化（按自算名次升序）。
    pub augments: Vec<ChampionDetailAugment>,
}

/// 海斗榜单只读查询：包住一份已解析的数据包（或空）。
#[derive(Debug, Clone, Default)]
pub struct HextechQuery {
    bundle: Option<Bundle>,
    warnings: Vec<String>,
}

impl HextechQuery {
    /// 用一份数据包构造。
    pub fn from_bundle(bundle: Bundle) -> Self {
        Self {
            bundle: Some(bundle),
            warnings: Vec::new(),
        }
    }

    /// 用可选数据包 + 读取告警构造（本地未安装时传 `None`）。
    pub fn from_optional(bundle: Option<Bundle>, warnings: Vec<String>) -> Self {
        Self { bundle, warnings }
    }

    /// 当前数据包（未安装为 `None`）。
    pub fn bundle(&self) -> Option<&Bundle> {
        self.bundle.as_ref()
    }

    /// 是否有可用数据。
    pub fn is_available(&self) -> bool {
        self.bundle.is_some()
    }

    /// 读取时的非致命告警。
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// 强化榜（按胜率名次升序；数据包缺失返回空）。
    pub fn augment_board(&self) -> Vec<AugmentBoardRow> {
        self.bundle.as_ref().map(augment_board).unwrap_or_default()
    }

    /// 英雄榜（按名次升序；数据包缺失返回空）。
    pub fn champion_board(&self) -> Vec<ChampionBoardRow> {
        self.bundle.as_ref().map(champion_board).unwrap_or_default()
    }

    /// 单英雄详情（数据包缺失/该英雄无数据返回 `None`）。
    pub fn champion_detail(&self, champion_id: u64) -> Option<ChampionDetail> {
        self.bundle
            .as_ref()
            .and_then(|bundle| champion_detail(bundle, champion_id))
    }

    /// 单英雄最佳强化（自算排序，取前 `limit` 个；无数据返回空）。
    pub fn best_augments(&self, champion_id: u64, limit: usize) -> Vec<ChampionBoardAugment> {
        let Some(bundle) = self.bundle.as_ref() else {
            return Vec::new();
        };
        let Some(detail) = champion_detail(bundle, champion_id) else {
            return Vec::new();
        };
        detail
            .augments
            .iter()
            .take(limit)
            .map(|row| ChampionBoardAugment {
                augment_id: row.augment_id,
                name: row.name.clone(),
                rarity: row.rarity,
                icon_path: row.icon_path.clone(),
                rank: row.rank.clone(),
                pick_rate: row.pick_rate.clone(),
                win_rate: row.win_rate.clone(),
            })
            .collect()
    }

    /// 全部强化定义（按 id 升序；供 OCR 匹配候选集）。
    pub fn augment_definitions(&self) -> Vec<AugmentDefinition> {
        self.bundle
            .as_ref()
            .map(|bundle| bundle.definitions.values().cloned().collect())
            .unwrap_or_default()
    }
}

/// 构建强化榜（自由函数版本，便于 UI 直接对 `Bundle` 调用）。
pub fn augment_board(bundle: &Bundle) -> Vec<AugmentBoardRow> {
    struct Row<'a> {
        stat: &'a super::model::AugmentStat,
        win_rate: f64,
        pick_rate: f64,
    }
    let rows: Vec<Row> = bundle
        .global_stats
        .iter()
        .filter_map(|stat| {
            let win_rate = stat.win_rate_fraction()?;
            let pick_rate = stat.pick_rate_fraction()?;
            Some(Row {
                stat,
                win_rate,
                pick_rate,
            })
        })
        .collect();
    if rows.is_empty() {
        return Vec::new();
    }
    let win_ranks = ranks_by(
        rows.len(),
        |index| rows[index].win_rate,
        |index| rows[index].stat.augment_id,
    );
    let pick_ranks = ranks_by(
        rows.len(),
        |index| rows[index].pick_rate,
        |index| rows[index].stat.augment_id,
    );
    let mut board: Vec<AugmentBoardRow> = rows
        .iter()
        .map(|row| {
            let definition = bundle.definitions.get(&row.stat.augment_id);
            AugmentBoardRow {
                augment_id: row.stat.augment_id,
                name: display_name(definition),
                rarity: definition.map(|definition| definition.rarity),
                description: description(definition),
                icon_small: definition.and_then(|definition| definition.icon_small.clone()),
                icon_large: definition.and_then(|definition| definition.icon_large.clone()),
                icon_path: augment_icon_path(row.stat.augment_id),
                win_rate: row.win_rate,
                win_rank: win_ranks
                    .iter()
                    .position(|id| *id == row.stat.augment_id)
                    .map(|index| index + 1)
                    .unwrap_or(0),
                win_rank_change: parse_i64(row.stat.win_rank_delta.as_deref())
                    .unwrap_or(0)
                    .clamp(i32::MIN as i64, i32::MAX as i64)
                    as i32,
                pick_rate: row.pick_rate,
                pick_rank: pick_ranks
                    .iter()
                    .position(|id| *id == row.stat.augment_id)
                    .map(|index| index + 1)
                    .unwrap_or(0),
                pick_rank_change: parse_i64(row.stat.use_rank_delta.as_deref())
                    .unwrap_or(0)
                    .clamp(i32::MIN as i64, i32::MAX as i64)
                    as i32,
                best_champion_ids: row.stat.best_champion_ids(),
            }
        })
        .collect();
    board.sort_by(|left, right| {
        left.win_rank
            .cmp(&right.win_rank)
            .then_with(|| left.augment_id.cmp(&right.augment_id))
    });
    board
}

/// 构建英雄榜（按名次升序）。
pub fn champion_board(bundle: &Bundle) -> Vec<ChampionBoardRow> {
    let mut rows: Vec<ChampionBoardRow> = bundle
        .champion_stats
        .iter()
        .map(|stat| ChampionBoardRow {
            champion_id: stat.champion_id,
            win_rank: stat.rank_value().unwrap_or(0),
            rank_change_text: None,
            win_rate: stat.win_rate_fraction().unwrap_or(0.0),
            pick_rate: stat.pick_rate_fraction().unwrap_or(0.0),
            top_augments: bundle
                .top_augments(stat.champion_id, 3)
                .into_iter()
                .map(|augment| board_augment(bundle, augment))
                .collect(),
        })
        .collect();
    rows.sort_by(|left, right| {
        (left.win_rank == 0)
            .cmp(&(right.win_rank == 0))
            .then_with(|| left.win_rank.cmp(&right.win_rank))
            .then_with(|| left.champion_id.cmp(&right.champion_id))
    });
    rows
}

/// 构建单英雄详情（无该英雄矩阵返回 `None`）。
pub fn champion_detail(bundle: &Bundle, champion_id: u64) -> Option<ChampionDetail> {
    let stat = bundle
        .champion_stats
        .iter()
        .find(|stat| stat.champion_id == champion_id);
    let matrix = bundle.matrices.get(&champion_id);
    if stat.is_none() && matrix.is_none() {
        return None;
    }
    let ranked = matrix.map(rank_augments).unwrap_or_default();
    let mut augments: Vec<ChampionDetailAugment> = matrix
        .map(|matrix| {
            matrix
                .augments
                .iter()
                .map(|augment| {
                    let (rank, tier) = ranked
                        .get(&augment.augment_id)
                        .cloned()
                        .map(|(rank, tier)| (Some(rank), Some(tier)))
                        .unwrap_or((None, None));
                    ChampionDetailAugment {
                        augment_id: augment.augment_id,
                        name: display_name(bundle.definitions.get(&augment.augment_id)),
                        rarity: bundle
                            .definitions
                            .get(&augment.augment_id)
                            .map(|definition| definition.rarity),
                        icon_path: augment_icon_path(augment.augment_id),
                        tier,
                        rank,
                        raw_tier: augment.tier.clone(),
                        raw_rank: augment.rank.clone(),
                        total: augment.total.clone(),
                        pick_rate: augment.pick_rate.clone(),
                        win_rate: augment.win_rate.clone(),
                        num_games: augment.num_games.clone(),
                        win_rate_region: augment.win_rate_region.clone(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    augments.sort_by(|left, right| {
        parse_i64(left.rank.as_deref())
            .unwrap_or(i64::MAX)
            .cmp(&parse_i64(right.rank.as_deref()).unwrap_or(i64::MAX))
            .then_with(|| left.augment_id.cmp(&right.augment_id))
    });
    Some(ChampionDetail {
        champion_id,
        win_rank: stat.and_then(|stat| stat.rank_value()),
        win_rate: stat.and_then(|stat| stat.win_rate_fraction()),
        pick_rate: stat.and_then(|stat| stat.pick_rate_fraction()),
        matrix_source: matrix.and_then(|matrix| matrix.source.clone()),
        matrix_region: matrix.and_then(|matrix| matrix.region.clone()),
        augments,
    })
}

fn board_augment(bundle: &Bundle, augment: &ChampionAugment) -> ChampionBoardAugment {
    ChampionBoardAugment {
        augment_id: augment.augment_id,
        name: display_name(bundle.definitions.get(&augment.augment_id)),
        rarity: bundle
            .definitions
            .get(&augment.augment_id)
            .map(|definition| definition.rarity),
        icon_path: augment_icon_path(augment.augment_id),
        rank: augment.rank.clone(),
        pick_rate: augment.pick_rate.clone(),
        win_rate: augment.win_rate.clone(),
    }
}

/// 自算 tier/rank：0.6×胜率百分位 + 0.4×选取率百分位，降序；并列按 id 升序。
///
/// 返回 `augmentId -> (rank, tier)`，rank 从 1 起；tier 按位置分位：<15% → "1"，
/// <40% → "2"，<70% → "3"，其余 "4"（旧版 `HextechController.rankAugments` 同口径）。
fn rank_augments(matrix: &ChampionMatrix) -> std::collections::BTreeMap<u64, (String, String)> {
    let n = matrix.augments.len();
    if n == 0 {
        return std::collections::BTreeMap::new();
    }
    let win: Vec<f64> = matrix
        .augments
        .iter()
        .map(|augment| augment.win_rate_fraction().unwrap_or(0.0))
        .collect();
    let pick: Vec<f64> = matrix
        .augments
        .iter()
        .map(|augment| augment.pick_rate_fraction().unwrap_or(0.0))
        .collect();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|left, right| {
        let left_score = WEIGHT_WIN_RATE * percentile(&win, win[*left])
            + WEIGHT_PICK_RATE * percentile(&pick, pick[*left]);
        let right_score = WEIGHT_WIN_RATE * percentile(&win, win[*right])
            + WEIGHT_PICK_RATE * percentile(&pick, pick[*right]);
        right_score
            .partial_cmp(&left_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                matrix.augments[*left]
                    .augment_id
                    .cmp(&matrix.augments[*right].augment_id)
            })
    });
    let mut ranked = std::collections::BTreeMap::new();
    for (position, index) in order.into_iter().enumerate() {
        let q = position as f64 / n as f64;
        let tier = if q < 0.15 {
            "1"
        } else if q < 0.40 {
            "2"
        } else if q < 0.70 {
            "3"
        } else {
            "4"
        };
        ranked.insert(
            matrix.augments[index].augment_id,
            ((position + 1).to_string(), tier.to_string()),
        );
    }
    ranked
}

/// 数组里不大于 `value` 的比例（百分位，0~1）。
fn percentile(values: &[f64], value: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().filter(|item| **item <= value).count() as f64 / values.len() as f64
}

fn ranks_by(len: usize, value: impl Fn(usize) -> f64, id: impl Fn(usize) -> u64) -> Vec<u64> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|left, right| {
        value(*right)
            .partial_cmp(&value(*left))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| id(*left).cmp(&id(*right)))
    });
    order.into_iter().map(id).collect()
}

fn augment_icon_path(augment_id: u64) -> String {
    AUGMENT_ICON_PATH_TEMPLATE.replace("{id}", &augment_id.to_string())
}

/// 显示名：`displayName` 优先；内部标识（纯 ASCII+下划线）或缺失 → "未知强化"。
fn display_name(definition: Option<&AugmentDefinition>) -> String {
    let Some(definition) = definition else {
        return UNKNOWN_AUGMENT_NAME.to_string();
    };
    for candidate in [
        definition.display_name.as_deref(),
        definition.name.as_deref(),
    ] {
        let Some(text) = candidate else {
            continue;
        };
        let text = text.trim();
        if text.is_empty() || is_internal_name(text) {
            continue;
        }
        return text.to_string();
    }
    UNKNOWN_AUGMENT_NAME.to_string()
}

fn is_internal_name(text: &str) -> bool {
    text.contains('_')
        && text
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn description(definition: Option<&AugmentDefinition>) -> Option<String> {
    let definition = definition?;
    for text in [
        definition.tooltip.as_deref(),
        definition.description.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let text = text.trim();
        if !text.is_empty() {
            return Some(text.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hextech::model::{AugmentStat, ChampionStat};
    use std::collections::BTreeMap;

    fn definition(
        id: u64,
        display: Option<&str>,
        name: Option<&str>,
        rarity: u8,
    ) -> AugmentDefinition {
        AugmentDefinition {
            id,
            name: name.map(str::to_string),
            display_name: display.map(str::to_string),
            description: Some(format!("desc-{id}")),
            tooltip: None,
            rarity,
            enabled: true,
            icon_small: Some(format!("{id}_small.png")),
            icon_large: Some(format!("{id}_large.png")),
        }
    }

    fn augment_stat(id: u64, win: &str, pick: &str, best: Option<&str>) -> AugmentStat {
        AugmentStat {
            augment_id: id,
            tier: None,
            pick_rate: Some(pick.to_string()),
            win_rate: Some(win.to_string()),
            num_games: Some("100".to_string()),
            win_rank: None,
            win_rank_delta: Some("2".to_string()),
            use_rank: None,
            use_rank_delta: Some("-1".to_string()),
            source: Some("rankpeek-self".to_string()),
            region: Some("CN".to_string()),
            best_champion_ids: best.map(str::to_string),
        }
    }

    fn champion_augment(id: u64, rank: &str, win: &str, pick: &str) -> ChampionAugment {
        ChampionAugment {
            augment_id: id,
            tier: Some("1".to_string()),
            rank: Some(rank.to_string()),
            total: Some("10".to_string()),
            pick_rate: Some(pick.to_string()),
            win_rate: Some(win.to_string()),
            num_games: Some("50".to_string()),
            win_rate_source: Some("rankpeek-self".to_string()),
            win_rate_region: Some("CN".to_string()),
        }
    }

    fn sample_bundle() -> Bundle {
        let mut definitions = BTreeMap::new();
        definitions.insert(1, definition(1, Some("强化一"), Some("Aug_One"), 2));
        definitions.insert(2, definition(2, None, Some("Aug_Two_Internal"), 1));
        definitions.insert(3, definition(3, Some("强化三"), None, 0));
        let global_stats = vec![
            augment_stat(1, "0.60", "0.05", Some("10,20")),
            augment_stat(2, "0.55", "0.10", None),
            augment_stat(3, "0.50", "0.20", Some("30")),
            // 缺胜率的行应被跳过
            augment_stat(4, "null", "0.01", None),
        ];
        let champion_stats = vec![
            ChampionStat {
                champion_id: 1,
                win_rate: Some("0.5869".into()),
                pick_rate: Some("0.0119".into()),
                num_games: Some("178770".into()),
                rank: Some("1".into()),
                source: Some("rankpeek-self".into()),
                region: Some("CN".into()),
            },
            ChampionStat {
                champion_id: 2,
                win_rate: Some("0.5100".into()),
                pick_rate: Some("0.0200".into()),
                num_games: Some("1000".into()),
                rank: Some("2".into()),
                source: Some("rankpeek-self".into()),
                region: Some("CN".into()),
            },
        ];
        let matrix = ChampionMatrix {
            champion_id: 1,
            patch: Some("16.21".into()),
            data_date: Some("2026-10-27".into()),
            source: Some("rankpeek-self".into()),
            region: Some("CN".into()),
            augments: vec![
                champion_augment(1, "3", "0.50", "0.05"),
                champion_augment(2, "1", "0.60", "0.01"),
                champion_augment(3, "2", "0.45", "0.20"),
            ],
        };
        Bundle {
            version: "16.21.6".into(),
            stats_date: Some("2026-10-27".into()),
            definitions,
            global_stats,
            champion_stats,
            champion_ids: vec![1, 2],
            matrices: BTreeMap::from([(1, matrix)]),
        }
    }

    #[test]
    fn augment_board_joins_definitions_and_computes_ranks() {
        let query = HextechQuery::from_bundle(sample_bundle());
        let board = query.augment_board();
        assert_eq!(board.len(), 3, "缺胜率的行应被跳过");
        assert_eq!(board[0].augment_id, 1);
        assert_eq!(board[0].name, "强化一");
        assert_eq!(board[0].rarity, Some(2));
        assert_eq!(board[0].win_rate, 0.60);
        assert_eq!(board[0].win_rank, 1);
        assert_eq!(board[0].win_rank_change, 2);
        assert_eq!(board[0].pick_rate, 0.05);
        assert_eq!(board[0].pick_rank, 3);
        assert_eq!(board[0].pick_rank_change, -1);
        assert_eq!(board[0].best_champion_ids, vec![10, 20]);
        // 内部名 → 未知强化，但不跳过该行
        assert_eq!(board[1].augment_id, 2);
        assert_eq!(board[1].name, UNKNOWN_AUGMENT_NAME);
        assert_eq!(board[2].augment_id, 3);
        assert_eq!(board[2].name, "强化三");
        assert_eq!(
            board[2].icon_path,
            "/lol-game-data/assets/v1/augments/3.png"
        );
    }

    #[test]
    fn champion_board_has_top_augments() {
        let query = HextechQuery::from_bundle(sample_bundle());
        let board = query.champion_board();
        assert_eq!(board.len(), 2);
        assert_eq!(board[0].champion_id, 1);
        assert_eq!(board[0].win_rank, 1);
        assert_eq!(board[0].win_rate, 0.5869);
        assert_eq!(board[0].top_augments.len(), 3);
        // top_augments 按数据包 raw rank 升序
        assert_eq!(board[0].top_augments[0].augment_id, 2);
        assert_eq!(board[0].top_augments[1].augment_id, 3);
        assert_eq!(board[0].top_augments[2].augment_id, 1);
        // 没有矩阵的英雄 top_augments 为空
        assert!(board[1].top_augments.is_empty());
    }

    #[test]
    fn champion_detail_computes_tier_and_rank() {
        let query = HextechQuery::from_bundle(sample_bundle());
        let detail = query.champion_detail(1).expect("detail");
        assert_eq!(detail.champion_id, 1);
        assert_eq!(detail.win_rank, Some(1));
        assert_eq!(detail.win_rate, Some(0.5869));
        assert_eq!(detail.matrix_source.as_deref(), Some("rankpeek-self"));
        assert_eq!(detail.augments.len(), 3);
        // 自算排序：2（胜率最高）→ 3（选取率高）→ 1
        assert_eq!(detail.augments[0].augment_id, 2);
        assert_eq!(detail.augments[0].rank.as_deref(), Some("1"));
        assert_eq!(detail.augments[0].tier.as_deref(), Some("1"));
        assert_eq!(detail.augments[2].rank.as_deref(), Some("3"));
        // 原始字段保留（该行数据包 raw rank 是 "2"，自算后是 "3"）
        assert_eq!(detail.augments[2].raw_rank.as_deref(), Some("2"));
        // 未知英雄
        assert!(query.champion_detail(999).is_none());
        assert!(query.best_augments(999, 3).is_empty());
    }

    #[test]
    fn best_augments_limit_and_definitions() {
        let query = HextechQuery::from_bundle(sample_bundle());
        let best = query.best_augments(1, 2);
        assert_eq!(best.len(), 2);
        assert_eq!(best[0].augment_id, 2);
        assert_eq!(best[0].name, UNKNOWN_AUGMENT_NAME);
        let definitions = query.augment_definitions();
        assert_eq!(definitions.len(), 3);
        assert_eq!(definitions[0].id, 1);
    }

    #[test]
    fn empty_query_returns_empty_views() {
        let query = HextechQuery::default();
        assert!(!query.is_available());
        assert!(query.augment_board().is_empty());
        assert!(query.champion_board().is_empty());
        assert!(query.champion_detail(1).is_none());
        assert!(query.best_augments(1, 3).is_empty());
        assert!(query.augment_definitions().is_empty());
    }

    #[test]
    fn percentile_and_tier_thresholds() {
        assert_eq!(percentile(&[1.0, 2.0, 3.0], 2.0), 2.0 / 3.0);
        let matrix = ChampionMatrix {
            champion_id: 1,
            patch: None,
            data_date: None,
            source: None,
            region: None,
            augments: (1..=10)
                .map(|id| champion_augment(id, &id.to_string(), "0.5", "0.1"))
                .collect(),
        };
        let ranked = rank_augments(&matrix);
        assert_eq!(ranked.len(), 10);
        assert_eq!(
            ranked
                .get(&1)
                .map(|(rank, tier)| (rank.as_str(), tier.as_str())),
            Some(("1", "1"))
        );
        assert_eq!(ranked.get(&10).map(|(_, tier)| tier.as_str()), Some("4"));
    }
}
