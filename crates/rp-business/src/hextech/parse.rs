//! 旧版数据包格式的容错解析。
//!
//! 旧格式是"数组 + 内嵌 JSON 字符串"（`AramggParser.java`）：
//! - 全局强化统计：`[augmentId, statsJson, version, date, source]`
//! - 单英雄矩阵：`[championId, statsJson, version, date]`
//! - 强化定义：`{"1002": {id, name, displayName, ...}}`
//! - 英雄榜：`{meta, data, stats: [[championId, statsJson, version, date, source], ...]}`
//!
//! 旧版"解析失败一律降级为无数据，不抛异常"：这里逐行跳过坏行，只有整体不可解析
//! （JSON 语法错、根类型错、包内完全无数据）才返回 [`ParseError`]，由调用方决定降级。

use std::collections::BTreeMap;

use serde_json::Value;

use super::model::{
    AugmentDefinition, AugmentStat, Bundle, ChampionAugment, ChampionMatrix, ChampionStat,
};
use super::ParseError;

/// 解析后的 `champions.json`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChampionsFile {
    /// 英雄 id 列表（`data` 块；旧包可能是整数数组，也可能是 `{id}` 对象数组）。
    pub champion_ids: Vec<u64>,
    /// 英雄榜统计行。
    pub stats: Vec<ChampionStat>,
}

/// 解析 `definitions.json` 的 JSON 值。
///
/// 非对象 → 空 map（旧版同口径）；单个条目缺 id 时回退用 key 解析。
pub fn parse_definitions_value(root: &Value) -> BTreeMap<u64, AugmentDefinition> {
    let mut definitions = BTreeMap::new();
    let Some(object) = root.as_object() else {
        return definitions;
    };
    for (key, value) in object {
        let Some(node) = value.as_object() else {
            continue;
        };
        let id = node
            .get("id")
            .and_then(value_as_u64)
            .or_else(|| key.trim().parse::<u64>().ok())
            .unwrap_or(0);
        if id == 0 {
            continue;
        }
        definitions.insert(
            id,
            AugmentDefinition {
                id,
                name: object_text(node, "name"),
                display_name: object_text(node, "displayName"),
                description: object_text(node, "description"),
                tooltip: object_text(node, "tooltip"),
                rarity: node
                    .get("rarity")
                    .and_then(value_as_u64)
                    .unwrap_or(0)
                    .min(u8::MAX as u64) as u8,
                enabled: node.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                icon_small: object_text(node, "iconSmall"),
                icon_large: object_text(node, "iconLarge"),
            },
        );
    }
    definitions
}

/// 解析 `global-stats.json` 的 JSON 值，返回（统计行, 数据日期）。
///
/// 数据日期取第一条含第 4 个字段的行（旧版取第一行）。
pub fn parse_global_stats_value(root: &Value) -> (Vec<AugmentStat>, Option<String>) {
    let mut stats = Vec::new();
    let mut date = None;
    let Some(rows) = root.as_array() else {
        return (stats, date);
    };
    for row in rows {
        let Some(row) = row.as_array() else {
            continue;
        };
        if row.len() < 2 {
            continue;
        }
        let Some(augment_id) = value_as_u64(&row[0]) else {
            continue;
        };
        let Some(stats_value) = embedded_json(&row[1]) else {
            continue;
        };
        if date.is_none() && row.len() >= 4 {
            date = row_text(&row[3]);
        }
        stats.push(AugmentStat {
            augment_id,
            tier: object_text_of(&stats_value, "tier"),
            pick_rate: object_text_of(&stats_value, "pick_rate"),
            win_rate: object_text_of(&stats_value, "win_rate"),
            num_games: object_text_of(&stats_value, "num_games"),
            win_rank: object_text_of(&stats_value, "win_rank"),
            win_rank_delta: object_text_of(&stats_value, "win_rank_delta"),
            use_rank: object_text_of(&stats_value, "use_rank"),
            use_rank_delta: object_text_of(&stats_value, "use_rank_delta"),
            source: object_text_of(&stats_value, "source"),
            region: object_text_of(&stats_value, "region"),
            best_champion_ids: object_text_of(&stats_value, "best_champion_ids"),
        });
    }
    (stats, date)
}

/// 解析 `champions.json` 的 JSON 值（英雄 id 列表 + 英雄榜统计）。
pub fn parse_champions_value(root: &Value) -> ChampionsFile {
    let mut file = ChampionsFile::default();
    let Some(object) = root.as_object() else {
        return file;
    };
    if let Some(data) = object.get("data").and_then(Value::as_array) {
        for node in data {
            let id = value_as_u64(node).or_else(|| {
                node.as_object()
                    .and_then(|node| node.get("id"))
                    .and_then(value_as_u64)
            });
            if let Some(id) = id {
                file.champion_ids.push(id);
            }
        }
    }
    if let Some(rows) = object.get("stats").and_then(Value::as_array) {
        for row in rows {
            let Some(row) = row.as_array() else {
                continue;
            };
            if row.len() < 2 {
                continue;
            }
            let Some(champion_id) = value_as_u64(&row[0]) else {
                continue;
            };
            if champion_id == 0 {
                continue;
            }
            let Some(stats_value) = embedded_json(&row[1]) else {
                continue;
            };
            file.stats.push(ChampionStat {
                champion_id,
                win_rate: object_text_of(&stats_value, "win_rate"),
                pick_rate: object_text_of(&stats_value, "pick_rate"),
                num_games: object_text_of(&stats_value, "num_games"),
                rank: object_text_of(&stats_value, "rank"),
                source: object_text_of(&stats_value, "source"),
                region: object_text_of(&stats_value, "region"),
            });
        }
    }
    file
}

/// 解析单英雄矩阵的 JSON 值。
///
/// 文件根通常是 `[[championId, statsJson, patch, date]]`（一行数组），也兼容直接给一行。
/// 解析失败返回空矩阵（保留 `fallback_id`），与旧版"降级为空"一致。
pub fn parse_matrix_root(value: &Value, fallback_id: u64) -> ChampionMatrix {
    let row = matrix_row(value);
    let Some(row) = row else {
        return empty_matrix(fallback_id);
    };
    let champion_id = row
        .first()
        .and_then(value_as_u64)
        .filter(|id| *id > 0)
        .unwrap_or(fallback_id);
    let mut matrix = empty_matrix(champion_id);
    matrix.patch = row.get(2).and_then(row_text);
    matrix.data_date = row.get(3).and_then(row_text);
    let Some(stats_value) = row.get(1).and_then(embedded_json) else {
        return matrix;
    };
    matrix.source = object_text_of(&stats_value, "source");
    matrix.region = object_text_of(&stats_value, "region");
    if let Some(augments) = stats_value.get("augments").and_then(Value::as_object) {
        for (key, node) in augments {
            let Ok(augment_id) = key.trim().parse::<u64>() else {
                continue;
            };
            if augment_id == 0 {
                continue;
            }
            matrix.augments.push(ChampionAugment {
                augment_id,
                tier: object_text_of(node, "tier"),
                rank: object_text_of(node, "rank"),
                total: object_text_of(node, "total"),
                pick_rate: object_text_of(node, "pick_rate"),
                win_rate: object_text_of(node, "win_rate"),
                num_games: object_text_of(node, "num_games"),
                win_rate_source: object_text_of(node, "win_rate_source"),
                win_rate_region: object_text_of(node, "win_rate_region"),
            });
        }
    }
    matrix
}

/// 解析整包 JSON（`GET {base}/{file}` 解压后的内容）。
pub fn parse_bundle_value(root: &Value, version: &str) -> Result<Bundle, ParseError> {
    let Some(object) = root.as_object() else {
        return Err(ParseError::InvalidRoot { what: "bundle" });
    };
    let definitions = parse_definitions_value(object.get("definitions").unwrap_or(&Value::Null));
    let (global_stats, stats_date) =
        parse_global_stats_value(object.get("globalStats").unwrap_or(&Value::Null));
    let champions = parse_champions_value(object.get("champions").unwrap_or(&Value::Null));
    let mut matrices = BTreeMap::new();
    if let Some(raw_matrices) = object.get("matrices").and_then(Value::as_object) {
        for (key, value) in raw_matrices {
            let fallback_id = key.trim().parse::<u64>().unwrap_or(0);
            let matrix = parse_matrix_root(value, fallback_id);
            if matrix.champion_id > 0 {
                matrices.insert(matrix.champion_id, matrix);
            }
        }
    }
    let mut champion_ids = champions.champion_ids;
    if champion_ids.is_empty() {
        champion_ids = matrices.keys().copied().collect();
    }
    let bundle = Bundle {
        version: version.to_string(),
        stats_date,
        definitions,
        global_stats,
        champion_stats: champions.stats,
        champion_ids,
        matrices,
    };
    if bundle.is_empty() {
        return Err(ParseError::EmptyBundle);
    }
    Ok(bundle)
}

/// 解析 `definitions.json` 文本。
pub fn parse_definitions_file(raw: &str) -> Result<BTreeMap<u64, AugmentDefinition>, ParseError> {
    let value: Value = serde_json::from_str(raw)?;
    Ok(parse_definitions_value(&value))
}

/// 解析 `global-stats.json` 文本。
pub fn parse_global_stats_file(
    raw: &str,
) -> Result<(Vec<AugmentStat>, Option<String>), ParseError> {
    let value: Value = serde_json::from_str(raw)?;
    Ok(parse_global_stats_value(&value))
}

/// 解析 `champions.json` 文本。
pub fn parse_champions_file(raw: &str) -> Result<ChampionsFile, ParseError> {
    let value: Value = serde_json::from_str(raw)?;
    Ok(parse_champions_value(&value))
}

/// 解析 `matrix/{championId}.json` 文本。
pub fn parse_champion_matrix(raw: &str, fallback_id: u64) -> Result<ChampionMatrix, ParseError> {
    let value: Value = serde_json::from_str(raw)?;
    Ok(parse_matrix_root(&value, fallback_id))
}

fn empty_matrix(champion_id: u64) -> ChampionMatrix {
    ChampionMatrix {
        champion_id,
        patch: None,
        data_date: None,
        source: None,
        region: None,
        augments: Vec::new(),
    }
}

/// 取矩阵行：根为 `[[row]]` 取第一个元素；根直接是 `[id, json, patch, date]` 时原样用。
fn matrix_row(value: &Value) -> Option<&Vec<Value>> {
    let array = value.as_array()?;
    if array.is_empty() {
        return None;
    }
    if array[0].is_array() {
        array[0].as_array()
    } else {
        Some(array)
    }
}

/// 内嵌 JSON 字符串 → JSON 值（旧版 `row.get(1).asText()` + `readTree`）。
fn embedded_json(value: &Value) -> Option<Value> {
    let raw = value.as_str()?;
    serde_json::from_str(raw).ok()
}

/// 数组行里的文本字段（字符串原样、数字转字符串、null/缺失 → None）。
fn row_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(boolean) => Some(boolean.to_string()),
        _ => None,
    }
}

/// JSON 值转 u64（数字或数字字符串）。
fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// 对象字段转文本（字符串/数字/布尔；null 与缺失 → None）。
fn object_text(object: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    object.get(key).and_then(row_text)
}

/// 任意 JSON 值里的对象字段转文本。
fn object_text_of(value: &Value, key: &str) -> Option<String> {
    value
        .as_object()
        .and_then(|object| object_text(object, key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn fixture(relative: &str) -> String {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join(relative);
        fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("read fixture {}: {error}", path.display()))
    }

    #[test]
    fn parses_real_definitions_fixture() {
        let definitions =
            parse_definitions_file(&fixture("legacy/definitions.json")).expect("parse definitions");
        assert!(definitions.len() >= 5, "definitions={}", definitions.len());
        let juggernaut = definitions.get(&1001).expect("id 1001");
        assert_eq!(juggernaut.name.as_deref(), Some("ARAM_ImTheJuggernaut"));
        assert!(juggernaut.display_name.is_some());
        assert!(juggernaut.enabled);
        assert!(definitions.values().any(|item| item.rarity == 2));
    }

    #[test]
    fn parses_real_global_stats_fixture() {
        let (stats, date) =
            parse_global_stats_file(&fixture("legacy/global-stats.json")).expect("parse stats");
        assert!(stats.len() >= 5, "stats={}", stats.len());
        let first = stats
            .iter()
            .find(|stat| stat.augment_id == 3176)
            .expect("3176");
        assert_eq!(first.win_rate_fraction(), Some(0.5014));
        assert_eq!(first.pick_rate_fraction(), Some(0.0338));
        assert_eq!(first.num_games_value(), Some(1_871_533));
        assert_eq!(first.source.as_deref(), Some("rankpeek-self"));
        assert_eq!(first.region.as_deref(), Some("CN"));
        assert_eq!(first.best_champion_ids(), vec![240, 427, 432, 4, 76, 895]);
        assert_eq!(date.as_deref(), Some("2026-10-27"));
    }

    #[test]
    fn parses_real_champions_fixture() {
        let champions =
            parse_champions_file(&fixture("legacy/champions.json")).expect("parse champions");
        assert_eq!(champions.champion_ids.len(), 8);
        assert_eq!(champions.stats.len(), 8);
        let first = &champions.stats[0];
        assert!(first.champion_id > 0);
        assert!(first.win_rate_fraction().is_some());
        assert!(first.rank_value().is_some());
    }

    #[test]
    fn parses_real_matrix_fixture() {
        let matrix =
            parse_champion_matrix(&fixture("legacy/matrix/1.json"), 1).expect("parse matrix");
        assert_eq!(matrix.champion_id, 1);
        assert_eq!(matrix.patch.as_deref(), Some("16.21"));
        assert_eq!(matrix.data_date.as_deref(), Some("2026-10-27"));
        assert_eq!(matrix.source.as_deref(), Some("rankpeek-self"));
        assert_eq!(matrix.region.as_deref(), Some("CN"));
        assert!(
            matrix.augments.len() >= 50,
            "augments={}",
            matrix.augments.len()
        );
        // 旧数据里存在样本不足、win_rate 为 null 的行：必须保持 None，不能当 0
        assert!(matrix.augments.iter().any(|row| row.win_rate.is_none()));
        assert!(matrix.augments.iter().any(|row| row.win_rate.is_some()));
        // rank 解析与 top_augments 排序
        let top = matrix.top_augments(3);
        assert_eq!(top.len(), 3);
        assert!(top
            .windows(2)
            .all(|pair| pair[0].rank_or_max() <= pair[1].rank_or_max()));
    }

    #[test]
    fn malformed_rows_are_skipped_not_fatal() {
        let (stats, date) = parse_global_stats_value(&serde_json::json!([
            ["bad-id", "{}", "16.21", "2026-10-27"],
            [42],
            ["43", "not json", "16.21"],
            [
                "44",
                "{\"win_rate\":\"0.5\"}",
                "16.21",
                "2026-10-27",
                "rankpeek-self"
            ],
            "not-an-array"
        ]));
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].augment_id, 44);
        assert_eq!(stats[0].win_rate_fraction(), Some(0.5));
        assert_eq!(date.as_deref(), Some("2026-10-27"));
    }

    #[test]
    fn invalid_json_is_an_error() {
        assert!(parse_definitions_file("not json").is_err());
        assert!(parse_global_stats_file("{").is_err());
        assert!(parse_champion_matrix("[", 1).is_err());
    }

    #[test]
    fn empty_bundle_is_rejected() {
        let error = parse_bundle_value(&serde_json::json!({}), "16.21.6").expect_err("empty");
        assert!(matches!(error, ParseError::EmptyBundle));
        let error = parse_bundle_value(&serde_json::json!([1, 2]), "16.21.6").expect_err("root");
        assert!(matches!(error, ParseError::InvalidRoot { .. }));
    }

    #[test]
    fn bundle_value_roundtrip() {
        let value = serde_json::json!({
            "definitions": {
                "1001": {"id": 1001, "name": "ARAM_ImTheJuggernaut", "displayName": "坦克克星",
                         "rarity": 2, "enabled": true, "iconSmall": "a.png", "iconLarge": "b.png"}
            },
            "globalStats": [
                ["3176", "{\"source\":\"rankpeek-self\",\"region\":\"CN\",\"win_rate\":\"0.5014\",
                  \"pick_rate\":\"0.0338\",\"num_games\":\"1871533\"}",
                 "16.21", "2026-10-27", "rankpeek-self"]
            ],
            "champions": {
                "data": [1, 157],
                "stats": [["157", "{\"win_rate\":\"0.5869\",\"pick_rate\":\"0.0119\",
                            \"num_games\":\"178770\",\"rank\":\"1\"}", "16.21", "2026-10-27"]]
            },
            "matrices": {
                "1": [[1, "{\"augments\":{\"3173\":{\"rank\":\"1\",\"total\":\"121\",
                      \"tier\":\"1\",\"win_rate_source\":\"rankpeek-self\"}},
                      \"source\":\"rankpeek-self\",\"region\":\"CN\"}", "16.21", "2026-10-27"]]
            }
        });
        let bundle = parse_bundle_value(&value, "16.21.6").expect("parse bundle");
        assert_eq!(bundle.version, "16.21.6");
        assert_eq!(bundle.counts().definitions, 1);
        assert_eq!(bundle.counts().global_stats, 1);
        assert_eq!(bundle.counts().matrices, 1);
        assert_eq!(bundle.champion_ids, vec![1, 157]);
        assert_eq!(bundle.stats_date.as_deref(), Some("2026-10-27"));
        assert_eq!(bundle.top_augments(1, 5).len(), 1);
    }
}
