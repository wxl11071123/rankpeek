//! AI 成本计算与聚合（旧 `io.rankpeek.cost` 的离线移植）。
//!
//! 旧版语义：
//! - `AiPricingCatalog` 只给 DeepSeek 4 个模型内置价格（CNY / 百万 tokens），其它模型价格未知；
//! - 价格优先级：设置里的自定义 pricing > 内置 catalog（旧版 `pricingForSettings`）；
//! - 成本 = 命中缓存输入×价 + 未命中输入×价 + 输出×价（BigDecimal 18 位 HALF_UP）；Rust 用 f64，
//!   展示时保留 6 位小数，测试按 1e-12 容差；
//! - `CostService` 只做聚合：today / currentMonth / lastMonth 总额 + coach/pregame/postgame 计数与累计；
//! - 成本统计失败**不能**让一次成功的 AI 调用失败（旧版 try/catch 忽略）。
//!
//! 存储：`<aux>/ai/cost.json`（事件列表上限 500，原子写；只存金额/来源/日期，不存 Key/正文）。

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::time::now_ms;

use super::provider::{AiProviderPricing, CONFIGURATION_REQUIRED_MESSAGE};
use super::{AiError, AiTokenUsage};

/// 事件列表上限（超出丢最旧，避免无界增长）。
pub const MAX_COST_EVENTS: usize = 500;

/// 内置 DeepSeek 价格（与旧 `AiPricingCatalog` 完全一致）。
pub fn catalog_pricing(provider_id: &str, model: &str) -> Option<AiProviderPricing> {
    let provider = provider_id.trim().to_ascii_lowercase();
    let model = model.trim().to_ascii_lowercase();
    if provider != "deepseek" {
        return None;
    }
    let (hit, miss, output) = match model.as_str() {
        "deepseek-v4-pro" => (0.025, 3.0, 6.0),
        "deepseek-reasoner" => (1.0, 4.0, 16.0),
        "deepseek-v4-flash" | "deepseek-chat" => (0.02, 1.0, 2.0),
        _ => return None,
    };
    Some(AiProviderPricing {
        currency: "CNY".to_string(),
        input_cache_hit_cny_per_million_tokens: Some(hit),
        input_cache_miss_cny_per_million_tokens: Some(miss),
        output_cny_per_million_tokens: Some(output),
    })
}

/// 实际生效价格：自定义优先，其次内置 catalog（旧 `pricingForSettings`）。
pub fn effective_pricing(
    provider_id: &str,
    model: &str,
    custom: Option<&AiProviderPricing>,
) -> Option<AiProviderPricing> {
    custom
        .cloned()
        .and_then(AiProviderPricing::normalize)
        .or_else(|| catalog_pricing(provider_id, model))
}

/// 一次调用的成本明细（旧 `AiCostBreakdown`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCostBreakdown {
    /// 服务商。
    pub provider: String,
    /// 模型。
    pub model: String,
    /// 币种。
    pub currency: String,
    /// 命中缓存输入费用（价格未知时 None）。
    pub input_cache_hit_cny: Option<f64>,
    /// 未命中缓存输入费用。
    pub input_cache_miss_cny: Option<f64>,
    /// 输出费用。
    pub output_cny: Option<f64>,
    /// 合计。
    pub total_cny: Option<f64>,
    /// 使用的价格（未知时 None）。
    pub pricing: Option<AiProviderPricing>,
}

impl AiCostBreakdown {
    /// 价格未知（旧 `AiCostCalculator.unknown`）。
    pub fn unknown(usage: &AiTokenUsage) -> Self {
        Self {
            provider: usage.provider.clone(),
            model: usage.model.clone(),
            currency: "CNY".to_string(),
            input_cache_hit_cny: None,
            input_cache_miss_cny: None,
            output_cny: None,
            total_cny: None,
            pricing: None,
        }
    }

    /// 是否为已知成本。
    pub fn is_known(&self) -> bool {
        self.total_cny.is_some()
    }
}

/// 计算一次调用成本（旧 `AiCostCalculator.calculate` 的 f64 版）。
pub fn calculate_cost(
    usage: &AiTokenUsage,
    pricing: Option<&AiProviderPricing>,
) -> AiCostBreakdown {
    let Some(pricing) = pricing.cloned().and_then(AiProviderPricing::normalize) else {
        return AiCostBreakdown::unknown(usage);
    };
    let cost = |tokens: u64, price: Option<f64>| -> Option<f64> {
        let price = price?;
        if tokens == 0 {
            return Some(0.0);
        }
        Some(tokens as f64 * price / 1_000_000.0)
    };
    let hit = cost(
        usage.prompt_cache_hit_tokens,
        pricing.input_cache_hit_cny_per_million_tokens,
    );
    let miss = cost(
        usage.prompt_cache_miss_tokens,
        pricing.input_cache_miss_cny_per_million_tokens,
    );
    let output = cost(
        usage.completion_tokens,
        pricing.output_cny_per_million_tokens,
    );
    let total = match (hit, miss, output) {
        (Some(hit), Some(miss), Some(output)) => Some(hit + miss + output),
        _ => None,
    };
    AiCostBreakdown {
        provider: usage.provider.clone(),
        model: usage.model.clone(),
        currency: pricing.currency.clone(),
        input_cache_hit_cny: hit,
        input_cache_miss_cny: miss,
        output_cny: output,
        total_cny: total,
        pricing: Some(pricing),
    }
}

/// 一条成本事件（内部存储）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct StoredCostEvent {
    day_key: String,
    month_key: String,
    source: String,
    provider: String,
    model: String,
    amount_cny: f64,
    created_at: i64,
}

/// 成本存储文件。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CostFile {
    schema_version: u32,
    events: Vec<StoredCostEvent>,
}

/// 成本汇总（旧 `CostRollup` 的可展示字段）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCostSummary {
    /// 今日总费用。
    pub today_total_cny: f64,
    /// 本月总费用。
    pub current_month_total_cny: f64,
    /// 上月总费用。
    pub last_month_total_cny: f64,
    /// 电子教练（coach）次数。
    pub coach_count: u64,
    /// 电子教练累计费用。
    pub coach_total_cny: f64,
    /// 赛前分析次数。
    pub pregame_count: u64,
    /// 赛前分析累计费用。
    pub pregame_total_cny: f64,
    /// 赛后复盘次数（含夸夸机，旧版同一 bucket）。
    pub postgame_count: u64,
    /// 赛后复盘累计费用。
    pub postgame_total_cny: f64,
    /// 更新时间（Unix 毫秒）。
    pub updated_at: i64,
}

/// 成本事件存储（`<aux>/ai/cost.json`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiCostStore {
    path: PathBuf,
}

impl AiCostStore {
    /// 指定文件路径。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 默认路径：`<aux>/ai/cost.json`。
    pub fn default_in(user_aux_dir: &Path) -> Self {
        Self::new(user_aux_dir.join("ai").join("cost.json"))
    }

    /// 文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> CostFile {
        let Ok(bytes) = fs::read(&self.path) else {
            return CostFile::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    fn save(&self, file: &CostFile) -> Result<(), AiError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|error| AiError::Io {
            path: parent.to_string_lossy().into_owned(),
            message: error.to_string(),
        })?;
        let bytes = serde_json::to_vec_pretty(file)
            .map_err(|error| AiError::InvalidResponse(format!("cost.json serialize: {error}")))?;
        let temp = parent.join(".cost.json.tmp");
        fs::write(&temp, &bytes).map_err(|error| AiError::Io {
            path: temp.to_string_lossy().into_owned(),
            message: error.to_string(),
        })?;
        if self.path.exists() {
            fs::remove_file(&self.path).map_err(|error| AiError::Io {
                path: self.path.to_string_lossy().into_owned(),
                message: error.to_string(),
            })?;
        }
        fs::rename(&temp, &self.path).map_err(|error| AiError::Io {
            path: self.path.to_string_lossy().into_owned(),
            message: error.to_string(),
        })
    }

    /// 记录一次 AI 分析成本（旧 `CostService.recordAiAnalysis`）。
    pub fn record(
        &self,
        day_key: &str,
        month_key: &str,
        source: &str,
        breakdown: &AiCostBreakdown,
    ) -> Result<(), AiError> {
        let amount = breakdown.total_cny.unwrap_or(0.0);
        let mut file = self.load();
        file.schema_version = 1;
        file.events.push(StoredCostEvent {
            day_key: day_key.to_string(),
            month_key: month_key.to_string(),
            source: normalize_source(source),
            provider: breakdown.provider.clone(),
            model: breakdown.model.clone(),
            amount_cny: amount,
            created_at: now_ms(),
        });
        if file.events.len() > MAX_COST_EVENTS {
            let excess = file.events.len() - MAX_COST_EVENTS;
            file.events.drain(0..excess);
        }
        self.save(&file)
    }

    /// 汇总（旧 `CostService.aiUsageSummary` + 今日/本月/上月）。
    pub fn summary(&self, today_key: &str, month_key: &str) -> AiCostSummary {
        let current_month = month_key.to_string();
        let last_month = previous_month_key(&current_month);
        let mut summary = AiCostSummary {
            updated_at: now_ms(),
            ..AiCostSummary::default()
        };
        for event in self.load().events {
            if event.day_key == today_key {
                summary.today_total_cny += event.amount_cny;
            }
            if event.month_key == current_month {
                summary.current_month_total_cny += event.amount_cny;
            }
            if Some(&event.month_key) == last_month.as_ref() {
                summary.last_month_total_cny += event.amount_cny;
            }
            match event.source.as_str() {
                "coach" => {
                    summary.coach_count += 1;
                    summary.coach_total_cny += event.amount_cny;
                }
                "pregame" => {
                    summary.pregame_count += 1;
                    summary.pregame_total_cny += event.amount_cny;
                }
                _ => {
                    summary.postgame_count += 1;
                    summary.postgame_total_cny += event.amount_cny;
                }
            }
        }
        summary
    }
}

fn normalize_source(source: &str) -> String {
    match source.trim().to_ascii_lowercase().as_str() {
        "coach" | "coach-summary" => "coach".to_string(),
        "pregame" => "pregame".to_string(),
        _ => "postgame".to_string(),
    }
}

/// 金额展示：旧版 formatCny 规则（>=1 元显示 2 位小数，否则 6 位），带 ¥ 前缀。
pub fn format_cny(value: f64) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    if value >= 1.0 {
        format!("¥{value:.2}")
    } else {
        format!("¥{value:.6}")
    }
}

/// 从数据根读取 AI 成本汇总（UI 直接调用，避免重复拼日期/路径）。
///
/// 等价于 AiCostStore::default_in(paths.user_aux_dir()) + 用本地时区算今日/本月 + summary。
pub fn load_ai_cost_summary(
    paths: &crate::paths::BusinessPaths,
    utc_offset_minutes: i32,
) -> AiCostSummary {
    let now = crate::time::now_ms();
    let day_key = crate::time::format_local_date(now, utc_offset_minutes);
    let month_key = month_key_for_day(&day_key);
    AiCostStore::default_in(&paths.user_aux_dir()).summary(&day_key, &month_key)
}
/// 从 `YYYY-MM-DD` 取 `YYYY-MM`。
pub fn month_key_for_day(day_key: &str) -> String {
    day_key.get(..7).unwrap_or(day_key).to_string()
}

/// 上一个自然月（`YYYY-MM` → `YYYY-MM`）。
pub fn previous_month_key(month_key: &str) -> Option<String> {
    let (year, month) = month_key.split_once('-')?;
    let mut year: i32 = year.parse().ok()?;
    let mut month: i32 = month.parse().ok()?;
    month -= 1;
    if month == 0 {
        month = 12;
        year -= 1;
    }
    Some(format!("{year:04}-{month:02}"))
}

impl AiError {
    /// 未配置时给 UI 的提示（旧版同文案）。
    pub fn not_configured() -> Self {
        let _ = CONFIGURATION_REQUIRED_MESSAGE;
        AiError::NotConfigured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage() -> AiTokenUsage {
        AiTokenUsage {
            provider: "deepseek".to_string(),
            model: "deepseek-v4-flash".to_string(),
            prompt_tokens: 1_000_000,
            completion_tokens: 1_000_000,
            total_tokens: 2_000_000,
            prompt_cache_hit_tokens: 400_000,
            prompt_cache_miss_tokens: 600_000,
        }
    }

    #[test]
    fn catalog_matches_old_deepseek_prices() {
        let flash = catalog_pricing("deepseek", "deepseek-v4-flash").expect("flash");
        assert_eq!(flash.input_cache_hit_cny_per_million_tokens, Some(0.02));
        assert_eq!(flash.input_cache_miss_cny_per_million_tokens, Some(1.0));
        assert_eq!(flash.output_cny_per_million_tokens, Some(2.0));
        assert!(catalog_pricing("deepseek", "deepseek-chat").is_some());
        assert!(catalog_pricing("deepseek", "deepseek-reasoner").is_some());
        assert!(catalog_pricing("deepseek", "deepseek-v4-pro").is_some());
        assert!(catalog_pricing("qwen", "qwen-max").is_none());
        assert!(catalog_pricing("deepseek", "unknown").is_none());
    }

    #[test]
    fn calculates_cost_with_cache_split() {
        let pricing = catalog_pricing("deepseek", "deepseek-v4-flash").expect("pricing");
        let breakdown = calculate_cost(&usage(), Some(&pricing));
        // 0.4M×0.02 + 0.6M×1.0 + 1M×2.0 = 0.008 + 0.6 + 2 = 2.608
        let total = breakdown.total_cny.expect("known total");
        assert!((total - 2.608).abs() < 1e-12, "total={total}");
        let hit = breakdown.input_cache_hit_cny.expect("hit");
        assert!((hit - 0.008).abs() < 1e-12);
        let unknown = calculate_cost(&usage(), None);
        assert!(!unknown.is_known());
        assert!(unknown.total_cny.is_none());
    }

    #[test]
    fn custom_pricing_overrides_catalog_and_negative_values_ignored() {
        let custom = AiProviderPricing {
            currency: "CNY".to_string(),
            input_cache_hit_cny_per_million_tokens: Some(0.0),
            input_cache_miss_cny_per_million_tokens: Some(10.0),
            output_cny_per_million_tokens: Some(20.0),
        };
        let pricing =
            effective_pricing("deepseek", "deepseek-v4-flash", Some(&custom)).expect("custom");
        assert_eq!(pricing.input_cache_miss_cny_per_million_tokens, Some(10.0));
        let broken = AiProviderPricing {
            currency: String::new(),
            input_cache_hit_cny_per_million_tokens: Some(-1.0),
            input_cache_miss_cny_per_million_tokens: Some(-2.0),
            output_cny_per_million_tokens: Some(-3.0),
        };
        assert!(
            effective_pricing("deepseek", "deepseek-v4-flash", Some(&broken)).is_some(),
            "回退 catalog"
        );
    }

    #[test]
    fn cost_store_rolls_up_today_month_and_sources() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-biz-ai-cost-{unique}"));
        let store = AiCostStore::default_in(&dir);
        let pricing = catalog_pricing("deepseek", "deepseek-v4-flash").expect("pricing");
        let breakdown = calculate_cost(&usage(), Some(&pricing));
        store
            .record("2026-12-01", "2026-12", "coach-summary", &breakdown)
            .expect("record");
        store
            .record("2026-12-01", "2026-12", "pregame", &breakdown)
            .expect("record");
        store
            .record("2026-11-30", "2026-11", "postgame", &breakdown)
            .expect("record");
        let summary = store.summary("2026-12-01", "2026-12");
        assert!((summary.today_total_cny - 2.608 * 2.0).abs() < 1e-9);
        assert!((summary.current_month_total_cny - 2.608 * 2.0).abs() < 1e-9);
        assert!((summary.last_month_total_cny - 2.608).abs() < 1e-9);
        assert_eq!(summary.coach_count, 1);
        assert_eq!(summary.pregame_count, 1);
        assert_eq!(summary.postgame_count, 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn formats_cny_like_old_ui() {
        assert_eq!(format_cny(0.0), "¥0.000000");
        assert_eq!(format_cny(0.0001106), "¥0.000111");
        assert_eq!(format_cny(0.0001104), "¥0.000110");
        assert_eq!(format_cny(1.2345), "¥1.23");
        assert_eq!(format_cny(12.0), "¥12.00");
        assert_eq!(format_cny(f64::NAN), "¥0.000000");
    }

    #[test]
    fn loads_cost_summary_from_data_root() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-biz-ai-cost-load-{unique}"));
        let paths = crate::paths::BusinessPaths::new(&dir);
        let store = AiCostStore::default_in(&paths.user_aux_dir());
        let pricing = catalog_pricing("deepseek", "deepseek-v4-flash").expect("pricing");
        let breakdown = calculate_cost(&usage(), Some(&pricing));
        let now = crate::time::now_ms();
        let day = crate::time::format_local_date(now, 480);
        let month = month_key_for_day(&day);
        store
            .record(&day, &month, "coach", &breakdown)
            .expect("record");
        let summary = load_ai_cost_summary(&paths, 480);
        assert_eq!(summary.coach_count, 1);
        assert!(summary.today_total_cny > 0.0);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cost_card_values_match_report_usage_totals() {
        // 口径（lead 裁决用）：成本卡今日/本月 = 同日/同月 cost 事件金额之和，且等于报告 usage.totalCny 之和。
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("rp-biz-ai-cost-card-{unique}"));
        let paths = crate::paths::BusinessPaths::new(&dir);
        let store = AiCostStore::default_in(&paths.user_aux_dir());
        let pricing = catalog_pricing("deepseek", "deepseek-v4-flash").expect("pricing");
        // 两次 coach 调用：usage 与 M1 实测一致（100/20 tokens，30 命中）→ 单条 0.0001106，两条合计 0.0002212。
        let mock_usage = AiTokenUsage {
            provider: "deepseek".to_string(),
            model: "deepseek-v4-flash".to_string(),
            prompt_tokens: 100,
            completion_tokens: 20,
            total_tokens: 120,
            prompt_cache_hit_tokens: 30,
            prompt_cache_miss_tokens: 70,
        };
        let breakdown = calculate_cost(&mock_usage, Some(&pricing));
        let single = breakdown.total_cny.expect("known");
        assert!((single - 0.0001106).abs() < 1e-12);
        let now = crate::time::now_ms();
        let day = crate::time::format_local_date(now, 480);
        let month = month_key_for_day(&day);
        store.record(&day, &month, "coach", &breakdown).expect("r1");
        store.record(&day, &month, "coach", &breakdown).expect("r2");
        let summary = load_ai_cost_summary(&paths, 480);
        let two = single * 2.0;
        assert!((summary.today_total_cny - two).abs() < 1e-12);
        assert!((summary.current_month_total_cny - two).abs() < 1e-12);
        assert!((summary.coach_total_cny - two).abs() < 1e-12);
        assert_eq!(summary.coach_count, 2);
        // 卡面按旧 formatCny：0.0002212 → ¥0.000221（6 位小数）
        assert_eq!(format_cny(summary.today_total_cny), "¥0.000221");
        assert_eq!(format_cny(summary.current_month_total_cny), "¥0.000221");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn month_helpers() {
        assert_eq!(month_key_for_day("2026-12-01"), "2026-12");
        assert_eq!(previous_month_key("2026-12"), Some("2026-11".to_string()));
        assert_eq!(previous_month_key("2026-01"), Some("2025-12".to_string()));
    }
}
