//! 旧版数据包的数据结构（serde）+ 少量纯函数。
//!
//! 字段名保持旧版 JSON 的 camelCase（前端与旧落盘格式都依赖它）。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::ParseError;

/// 旧版默认下载冷却：36 小时（`AramggBundleService.DEFAULT_MIN_INTERVAL_MS`）。
pub const DEFAULT_MIN_INTERVAL_MS: i64 = 36 * 60 * 60 * 1000;

/// 把旧版"字符串小数"转成 0~1 的小数：
/// - `null`/空串/非法/负数 → `None`（**不能当 0**）；
/// - `> 1` 视为百分数，除以 100（旧版 `parseFraction`/`parseRateOrNull` 同口径）。
pub fn parse_fraction(raw: Option<&str>) -> Option<f64> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let value: f64 = text.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some(if value > 1.0 { value / 100.0 } else { value })
}

/// 解析字符串整数（旧版行里数字可能是字符串）。
pub fn parse_u64(raw: Option<&str>) -> Option<u64> {
    raw?.trim().parse().ok()
}

/// 解析字符串有符号整数。
pub fn parse_i64(raw: Option<&str>) -> Option<i64> {
    raw?.trim().parse().ok()
}

/// 强化定义（`definitions.json` 的一项）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AugmentDefinition {
    /// 强化 id（与 LCU/游戏内一致）。
    pub id: u64,
    /// 内部名（如 `ARAM_ImTheJuggernaut`）。
    #[serde(default)]
    pub name: Option<String>,
    /// 中文显示名。
    #[serde(default)]
    pub display_name: Option<String>,
    /// 描述。
    #[serde(default)]
    pub description: Option<String>,
    /// tooltip。
    #[serde(default)]
    pub tooltip: Option<String>,
    /// 稀有度（0/1/2，旧版未做枚举校验）。
    #[serde(default)]
    pub rarity: u8,
    /// 是否启用。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 小图标文件名。
    #[serde(default)]
    pub icon_small: Option<String>,
    /// 大图标文件名。
    #[serde(default)]
    pub icon_large: Option<String>,
}

fn default_true() -> bool {
    true
}

/// 全局强化榜的一行（`global-stats.json` 的内嵌 JSON）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AugmentStat {
    /// 强化 id。
    pub augment_id: u64,
    /// 梯队（字符串，可能是 `"1"`..`"4"`）。
    #[serde(default)]
    pub tier: Option<String>,
    /// 选取率（字符串小数）。
    #[serde(default)]
    pub pick_rate: Option<String>,
    /// 胜率（字符串小数；样本不足为 `None`）。
    #[serde(default)]
    pub win_rate: Option<String>,
    /// 样本场次（字符串整数）。
    #[serde(default)]
    pub num_games: Option<String>,
    /// 胜率排名。
    #[serde(default)]
    pub win_rank: Option<String>,
    /// 胜率排名变化。
    #[serde(default)]
    pub win_rank_delta: Option<String>,
    /// 选取率排名。
    #[serde(default)]
    pub use_rank: Option<String>,
    /// 选取率排名变化。
    #[serde(default)]
    pub use_rank_delta: Option<String>,
    /// 口径来源（自采包为 `rankpeek-self`）。
    #[serde(default)]
    pub source: Option<String>,
    /// 区服口径（如 `CN`）。
    #[serde(default)]
    pub region: Option<String>,
    /// 最适配英雄：逗号分隔的 championId（旧包可能没有）。
    #[serde(default)]
    pub best_champion_ids: Option<String>,
}

impl AugmentStat {
    /// 胜率（0~1）。
    pub fn win_rate_fraction(&self) -> Option<f64> {
        parse_fraction(self.win_rate.as_deref())
    }

    /// 选取率（0~1）。
    pub fn pick_rate_fraction(&self) -> Option<f64> {
        parse_fraction(self.pick_rate.as_deref())
    }

    /// 样本场次。
    pub fn num_games_value(&self) -> Option<u64> {
        parse_u64(self.num_games.as_deref())
    }

    /// 最适配英雄 id 列表。
    pub fn best_champion_ids(&self) -> Vec<u64> {
        self.best_champion_ids
            .as_deref()
            .map(|raw| {
                raw.split(',')
                    .filter_map(|part| part.trim().parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// 英雄榜的一行（`champions.json` 的 `stats` 块）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionStat {
    /// 英雄 id。
    pub champion_id: u64,
    /// 胜率（字符串小数）。
    #[serde(default)]
    pub win_rate: Option<String>,
    /// 选取率（字符串小数）。
    #[serde(default)]
    pub pick_rate: Option<String>,
    /// 样本场次。
    #[serde(default)]
    pub num_games: Option<String>,
    /// 按胜率的名次（字符串整数）。
    #[serde(default)]
    pub rank: Option<String>,
    /// 口径来源。
    #[serde(default)]
    pub source: Option<String>,
    /// 区服口径。
    #[serde(default)]
    pub region: Option<String>,
}

impl ChampionStat {
    /// 胜率（0~1）。
    pub fn win_rate_fraction(&self) -> Option<f64> {
        parse_fraction(self.win_rate.as_deref())
    }

    /// 选取率（0~1）。
    pub fn pick_rate_fraction(&self) -> Option<f64> {
        parse_fraction(self.pick_rate.as_deref())
    }

    /// 名次（整数）。
    pub fn rank_value(&self) -> Option<i64> {
        parse_i64(self.rank.as_deref())
    }
}

/// 单英雄 × 单强化统计（`matrix/{championId}.json` 的一项）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionAugment {
    /// 强化 id。
    pub augment_id: u64,
    /// 梯队。
    #[serde(default)]
    pub tier: Option<String>,
    /// 旧版 rank（实测接近选取率排名）。
    #[serde(default)]
    pub rank: Option<String>,
    /// 总条数/总场次（旧版 `total`）。
    #[serde(default)]
    pub total: Option<String>,
    /// 选取率。
    #[serde(default)]
    pub pick_rate: Option<String>,
    /// 胜率（样本不足为 `None`）。
    #[serde(default)]
    pub win_rate: Option<String>,
    /// 样本场次。
    #[serde(default)]
    pub num_games: Option<String>,
    /// 胜率口径来源。
    #[serde(default)]
    pub win_rate_source: Option<String>,
    /// 胜率区服口径。
    #[serde(default)]
    pub win_rate_region: Option<String>,
}

impl ChampionAugment {
    /// 胜率（0~1）。
    pub fn win_rate_fraction(&self) -> Option<f64> {
        parse_fraction(self.win_rate.as_deref())
    }

    /// 选取率（0~1）。
    pub fn pick_rate_fraction(&self) -> Option<f64> {
        parse_fraction(self.pick_rate.as_deref())
    }

    /// 样本场次。
    pub fn num_games_value(&self) -> Option<u64> {
        parse_u64(self.num_games.as_deref())
    }

    /// 旧版 rank（解析不了给 `i64::MAX`，用于升序排序）。
    pub fn rank_or_max(&self) -> i64 {
        parse_i64(self.rank.as_deref()).unwrap_or(i64::MAX)
    }
}

/// 单英雄的强化矩阵 + 元信息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChampionMatrix {
    /// 英雄 id。
    pub champion_id: u64,
    /// 补丁号（如 `16.21`）。
    #[serde(default)]
    pub patch: Option<String>,
    /// 数据日期（如 `2026-10-27`）。
    #[serde(default)]
    pub data_date: Option<String>,
    /// 口径来源。
    #[serde(default)]
    pub source: Option<String>,
    /// 区服口径。
    #[serde(default)]
    pub region: Option<String>,
    /// 该英雄的强化行。
    #[serde(default)]
    pub augments: Vec<ChampionAugment>,
}

impl ChampionMatrix {
    /// 该英雄是否没有可用数据。
    pub fn is_empty(&self) -> bool {
        self.augments.is_empty()
    }

    /// 按旧版 `rank` 升序取前 `limit` 个（`AramggDataService.topAugments` 同口径）。
    pub fn top_augments(&self, limit: usize) -> Vec<&ChampionAugment> {
        let mut rows: Vec<&ChampionAugment> = self.augments.iter().collect();
        rows.sort_by_key(|row| row.rank_or_max());
        rows.truncate(limit);
        rows
    }
}

/// 数据包条数（manifest 与 status 共用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleCounts {
    /// 强化定义条数。
    #[serde(default)]
    pub definitions: usize,
    /// 全局榜条数。
    #[serde(default)]
    pub global_stats: usize,
    /// 单英雄矩阵文件数。
    #[serde(default)]
    pub matrices: usize,
}

/// 解析后的完整数据包（离线可用，不保留原始 JSON）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bundle {
    /// 数据版本（来自 manifest / `data-version.txt`）。
    pub version: String,
    /// 全局统计的数据日期（旧版取全局榜第一行第 4 个字段）。
    pub stats_date: Option<String>,
    /// 强化定义（id → 定义）。
    pub definitions: BTreeMap<u64, AugmentDefinition>,
    /// 全局强化榜。
    pub global_stats: Vec<AugmentStat>,
    /// 英雄榜。
    pub champion_stats: Vec<ChampionStat>,
    /// 英雄 id 列表（数据包 `data` 块；缺失时由矩阵目录反推）。
    pub champion_ids: Vec<u64>,
    /// 单英雄矩阵（id → 矩阵）。
    pub matrices: BTreeMap<u64, ChampionMatrix>,
}

impl Bundle {
    /// 是否没有任何可用数据。
    pub fn is_empty(&self) -> bool {
        self.definitions.is_empty()
            && self.global_stats.is_empty()
            && self.champion_stats.is_empty()
            && self.matrices.is_empty()
    }

    /// 条数统计。
    pub fn counts(&self) -> BundleCounts {
        BundleCounts {
            definitions: self.definitions.len(),
            global_stats: self.global_stats.len(),
            matrices: self.matrices.len(),
        }
    }

    /// 按 id 取强化定义。
    pub fn augment_definition(&self, augment_id: u64) -> Option<&AugmentDefinition> {
        self.definitions.get(&augment_id)
    }

    /// 单英雄 top N 强化（旧版 `topAugments(limit)` 同口径）。
    pub fn top_augments(&self, champion_id: u64, limit: usize) -> Vec<&ChampionAugment> {
        self.matrices
            .get(&champion_id)
            .map(|matrix| matrix.top_augments(limit))
            .unwrap_or_default()
    }

    /// 全局榜按胜率降序（无胜率的排最后）；用于榜单页/测试。
    pub fn global_stats_by_win_rate(&self) -> Vec<&AugmentStat> {
        let mut rows: Vec<&AugmentStat> = self.global_stats.iter().collect();
        rows.sort_by(|a, b| {
            let left = a.win_rate_fraction();
            let right = b.win_rate_fraction();
            match (left, right) {
                (Some(left), Some(right)) => right
                    .partial_cmp(&left)
                    .unwrap_or(std::cmp::Ordering::Equal),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
        });
        rows
    }
}

/// 服务器下发的 manifest（`GET {base}/manifest.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleManifest {
    /// 数据版本（单调，例如 `16.21.6`）。
    pub version: String,
    /// 整包文件名（只允许文件名，不允许路径）。
    pub file: String,
    /// 整包 sha256（小写十六进制；旧版允许为空）。
    #[serde(default)]
    pub sha256: Option<String>,
    /// 整包字节数（0 表示不校验）。
    #[serde(default)]
    pub bytes: u64,
    /// 下载冷却小时数（0 表示用默认 36h）。
    #[serde(default)]
    pub min_interval_hours: u64,
    /// 条数（只用于状态展示，不参与完整性校验）。
    #[serde(default)]
    pub counts: BundleCounts,
}

impl BundleManifest {
    /// 从 JSON 文本解析。
    pub fn from_json(raw: &str) -> Result<Self, ParseError> {
        let value: serde_json::Value = serde_json::from_str(raw)?;
        Self::from_value(&value)
    }

    /// 从 JSON 值解析并校验关键字段。
    pub fn from_value(value: &serde_json::Value) -> Result<Self, ParseError> {
        let object = value.as_object().ok_or(ParseError::InvalidManifest(
            "manifest must be a JSON object".into(),
        ))?;
        let version = text(object.get("version"))
            .filter(|text| !text.is_empty())
            .ok_or_else(|| ParseError::InvalidManifest("missing version".into()))?;
        let file = text(object.get("file"))
            .filter(|text| !text.is_empty())
            .ok_or_else(|| ParseError::InvalidManifest("missing file".into()))?;
        if !is_safe_file_name(&file) {
            return Err(ParseError::InvalidFileName(file));
        }
        let sha256 = text(object.get("sha256"))
            .map(|text| text.trim().to_ascii_lowercase())
            .filter(|text| !text.is_empty());
        if let Some(sha256) = &sha256 {
            if sha256.len() != 64 || !sha256.chars().all(|ch| ch.is_ascii_hexdigit()) {
                return Err(ParseError::InvalidManifest(
                    "sha256 must be 64 hex characters".into(),
                ));
            }
        }
        let bytes = object
            .get("bytes")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let min_interval_hours = object
            .get("minIntervalHours")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let counts = object
            .get("counts")
            .map(|value| serde_json::from_value::<BundleCounts>(value.clone()).unwrap_or_default())
            .unwrap_or_default();
        Ok(Self {
            version,
            file,
            sha256,
            bytes,
            min_interval_hours,
            counts,
        })
    }

    /// 下载冷却毫秒数（0 → [`DEFAULT_MIN_INTERVAL_MS`]）。
    pub fn min_interval_ms(&self) -> i64 {
        if self.min_interval_hours == 0 {
            DEFAULT_MIN_INTERVAL_MS
        } else {
            (self.min_interval_hours as i64).saturating_mul(60 * 60 * 1000)
        }
    }
}

fn text(value: Option<&serde_json::Value>) -> Option<String> {
    match value? {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// 文件名安全校验：只允许普通文件名（旧版防御 `/`、`\\`、`..`）。
pub fn is_safe_file_name(file: &str) -> bool {
    !file.is_empty()
        && !file.contains('/')
        && !file.contains('\\')
        && !file.contains("..")
        && !file.contains(':')
        && !file.starts_with('.')
}

/// 下载状态机持久化（`bundle-state.json`，字段与旧版一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BundleState {
    /// 已安装版本。
    pub local_version: Option<String>,
    /// 上次看到的远端版本。
    pub remote_version: Option<String>,
    /// 上次成功下载时间（ISO-8601）。
    pub updated_at: Option<String>,
    /// 上次检查时间（ISO-8601）。
    pub checked_at: Option<String>,
    /// 下次允许检查的时间（Unix 毫秒；0 = 未设置）。
    pub next_check_at: i64,
    /// 连续失败次数（0~6，旧版同口径）。
    pub failure_count: u32,
    /// 上次下载整包字节数。
    pub bytes: u64,
    /// 强化定义条数。
    pub definitions: usize,
    /// 全局榜条数。
    pub global_stats: usize,
    /// 矩阵文件数。
    pub matrices: usize,
}

/// 检查状态机（旧版 `AramggBundleService.State`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckState {
    /// 空闲 / 已最新。
    Idle,
    /// 正在比对版本。
    Checking,
    /// 正在下载。
    Downloading,
    /// 上次失败。
    Error,
}

impl CheckState {
    /// 小写字符串（与旧版 `state.name().toLowerCase()` 一致）。
    pub fn as_str(self) -> &'static str {
        match self {
            CheckState::Idle => "idle",
            CheckState::Checking => "checking",
            CheckState::Downloading => "downloading",
            CheckState::Error => "error",
        }
    }
}

/// 对外状态 DTO（字段名对齐旧版 `AramggBundleService.Summary`，`nextCheckAt` 用 Unix 毫秒）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleStatus {
    /// 是否配置了分发地址（未配置 = 功能关闭）。
    pub configured: bool,
    /// 状态机字符串（idle/checking/downloading/error）。
    pub state: String,
    /// 已安装版本。
    pub local_version: Option<String>,
    /// 远端版本。
    pub remote_version: Option<String>,
    /// 上次成功更新时间（ISO-8601）。
    pub updated_at: Option<String>,
    /// 上次检查时间（ISO-8601）。
    pub checked_at: Option<String>,
    /// 下次检查时间（Unix 毫秒；未设置为 `None`）。
    pub next_check_at: Option<i64>,
    /// 上次下载字节数。
    pub bytes: u64,
    /// 强化定义条数。
    pub definitions: usize,
    /// 全局榜条数。
    pub global_stats: usize,
    /// 矩阵文件数。
    pub matrices: usize,
    /// 当前下载冷却小时数。
    pub min_interval_hours: u64,
    /// 人类可读消息。
    pub message: Option<String>,
    /// 上次错误。
    pub error: Option<String>,
    /// 数据是否已过期/上次失败（离线降级标记）。
    pub stale: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fraction_parsing_matches_legacy_semantics() {
        assert_eq!(parse_fraction(Some("0.6089")), Some(0.6089));
        assert_eq!(parse_fraction(Some(" 0.5 ")), Some(0.5));
        assert_eq!(parse_fraction(Some("50.5")), Some(0.505));
        assert_eq!(parse_fraction(Some("")), None);
        assert_eq!(parse_fraction(None), None);
        assert_eq!(parse_fraction(Some("null")), None);
        assert_eq!(parse_fraction(Some("-0.1")), None);
        assert_eq!(parse_fraction(Some("NaN")), None);
    }

    #[test]
    fn integer_parsing_is_tolerant() {
        assert_eq!(parse_u64(Some("1871533")), Some(1_871_533));
        assert_eq!(parse_u64(Some(" 42 ")), Some(42));
        assert_eq!(parse_u64(Some("x")), None);
        assert_eq!(parse_i64(Some("-3")), Some(-3));
        assert_eq!(parse_i64(None), None);
    }

    #[test]
    fn best_champion_ids_parses_csv() {
        let stat = AugmentStat {
            augment_id: 3176,
            tier: None,
            pick_rate: None,
            win_rate: None,
            num_games: None,
            win_rank: None,
            win_rank_delta: None,
            use_rank: None,
            use_rank_delta: None,
            source: None,
            region: None,
            best_champion_ids: Some("240,427,432,4,76,895".into()),
        };
        assert_eq!(stat.best_champion_ids(), vec![240, 427, 432, 4, 76, 895]);
    }

    #[test]
    fn manifest_parsing_and_validation() {
        let manifest = BundleManifest::from_json(
            r#"{"version":"16.21.6","file":"aramgg-16.21.6.json.gz","sha256":"AA","bytes":100}"#,
        )
        .expect_err("short sha must fail");
        assert!(matches!(manifest, ParseError::InvalidManifest(_)));

        let manifest = BundleManifest::from_json(
            r#"{"version":"16.21.6","file":"../escape.json.gz","bytes":100}"#,
        )
        .expect_err("path traversal must fail");
        assert!(matches!(manifest, ParseError::InvalidFileName(_)));

        let manifest = BundleManifest::from_json(
            r#"{"version":"16.21.6","file":"aramgg-16.21.6.json.gz","bytes":100,
                "minIntervalHours":12,"counts":{"definitions":251,"globalStats":231,"matrices":173}}"#,
        )
        .expect("valid manifest");
        assert_eq!(manifest.version, "16.21.6");
        assert_eq!(manifest.min_interval_ms(), 12 * 60 * 60 * 1000);
        assert_eq!(manifest.counts.matrices, 173);
    }

    #[test]
    fn safe_file_name_rejects_traversal() {
        assert!(is_safe_file_name("aramgg-16.21.6.json.gz"));
        assert!(!is_safe_file_name(""));
        assert!(!is_safe_file_name("../x"));
        assert!(!is_safe_file_name("a/b"));
        assert!(!is_safe_file_name("a\\b"));
        assert!(!is_safe_file_name("a:b"));
    }

    #[test]
    fn top_augments_sorted_by_legacy_rank() {
        let matrix = ChampionMatrix {
            champion_id: 1,
            patch: Some("16.21".into()),
            data_date: None,
            source: Some("rankpeek-self".into()),
            region: Some("CN".into()),
            augments: vec![
                ChampionAugment {
                    augment_id: 10,
                    tier: None,
                    rank: Some("3".into()),
                    total: None,
                    pick_rate: None,
                    win_rate: None,
                    num_games: None,
                    win_rate_source: None,
                    win_rate_region: None,
                },
                ChampionAugment {
                    augment_id: 11,
                    tier: None,
                    rank: Some("1".into()),
                    total: None,
                    pick_rate: None,
                    win_rate: None,
                    num_games: None,
                    win_rate_source: None,
                    win_rate_region: None,
                },
                ChampionAugment {
                    augment_id: 12,
                    tier: None,
                    rank: None,
                    total: None,
                    pick_rate: None,
                    win_rate: None,
                    num_games: None,
                    win_rate_source: None,
                    win_rate_region: None,
                },
            ],
        };
        let top = matrix.top_augments(2);
        assert_eq!(top.len(), 2);
        assert_eq!(top[0].augment_id, 11);
        assert_eq!(top[1].augment_id, 10);
    }
}
