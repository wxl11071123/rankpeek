//! OP.GG 英雄榜单/详情数据模型 + 真实数据链路 + 离线夹具。
//!
//! 真实链路对照旧版 1.6.1 本地后端 io.rankpeek.opgg.RealOpggSourceClient：
//! 直连 lol-api-champion.op.gg（/{region}/champions/{mode}/versions → list/detail），
//! 归一化为旧后端 DTO 形状；缓存 30 分钟并带 fetched_at 时间戳，网络失败时回退到
//! 明确标时的真实缓存，无缓存则返回错误交由 UI 错误+重试。
//! 旧离线夹具（2026-12-01 真实响应快照，OP.GG 16.23）只用于单测与显式
//! RANKPEEK_OPGG_OFFLINE=1 离线模式（UI 标“离线夹具·非实时”），绝不当实时数据展示。
//!
//! 夹具文件：
//! - fixtures/opgg/list_*.json、detail_*.json：旧后端归一化响应（离线模式/旧测试）；
//! - fixtures/opgg/upstream/*.json：2026-12-15 19:0x 直连上游真实响应裁剪样本（解析/归一化测试）。

use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 离线夹具来源说明（离线模式下 UI 必须展示，避免把夹具当实时榜单）。
pub const OFFLINE_SOURCE_LABEL: &str = "离线夹具 · 旧版 1.6.1 真实响应快照（OP.GG 16.23）· 非实时";

/// 旧版 1.6.1 本地后端直连的上游与请求口径。
pub const DEFAULT_BASE_URL: &str = "https://lol-api-champion.op.gg";
pub const REGION: &str = "kr";
pub const USER_AGENT: &str = "RankPeek/opgg-client";
pub const CACHE_TTL_MS: i64 = 30 * 60 * 1000;
const CONNECT_TIMEOUT_MS: u64 = 5_000;
const READ_TIMEOUT_MS: u64 = 10_000;
const MAX_RESPONSE_BYTES: u64 = 2_000_000;
const CACHE_SCHEMA: u32 = 1;

/// 旧版 OpggChampionController 支持的模式/段位/位置。
pub const SUPPORTED_MODES: [&str; 6] = ["ranked", "aram", "arena", "nexus_blitz", "urf", "normal"];
pub const SUPPORTED_TIERS: [&str; 10] = [
    "all",
    "ibsg",
    "gold_plus",
    "platinum_plus",
    "emerald_plus",
    "diamond_plus",
    "master",
    "master_plus",
    "grandmaster",
    "challenger",
];
pub const RANKED_POSITIONS: [&str; 5] = ["top", "jungle", "mid", "adc", "support"];

/// OP.GG 数据/请求错误（Copy，便于缓存回退时保留原因）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum OpggError {
    #[error("OP.GG 响应解析失败")]
    Parse,
    #[error("OP.GG 数据不可用")]
    Unavailable,
    #[error("OP.GG 不支持的模式或筛选")]
    Unsupported,
    #[error("OP.GG 网络请求失败，请检查网络后重试")]
    Network,
    #[error("OP.GG 请求超时，请稍后重试")]
    Timeout,
    #[error("OP.GG 返回 HTTP 错误，请稍后重试")]
    Http,
    #[error("OP.GG 返回风控页面，请稍后重试")]
    RiskControl,
    #[error("OP.GG 响应超过大小上限")]
    TooLarge,
}

#[derive(Debug, Deserialize)]
struct Envelope<T> {
    data: T,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggChampionList {
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub tier: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub items: Vec<OpggChampionListItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggChampionListItem {
    pub champion_id: i32,
    #[serde(default)]
    pub tier: i32,
    #[serde(default)]
    pub rank: i32,
    #[serde(default)]
    pub stats: Option<OpggStats>,
    #[serde(default)]
    pub positions: Vec<OpggPositionStats>,
}

/// 旧后端 OpggChampionStats：winRate/pickRate/banRate/kda 为可空 Double。
/// 大乱斗无 ban_rate、斗魂无 win_rate/kda，缺失必须保留为 None（UI 显示 "-"）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggStats {
    #[serde(default)]
    pub games: i64,
    #[serde(default)]
    pub win_rate: Option<f64>,
    #[serde(default)]
    pub pick_rate: Option<f64>,
    #[serde(default)]
    pub ban_rate: Option<f64>,
    #[serde(default)]
    pub kda: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggPositionStats {
    pub position: String,
    #[serde(default)]
    pub tier: i32,
    #[serde(default)]
    pub rank: i32,
    #[serde(default)]
    pub stats: Option<OpggStats>,
    #[serde(default)]
    pub counters: Vec<OpggCounter>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggCounter {
    #[serde(default)]
    pub champion_id: i32,
    #[serde(default)]
    pub games: i64,
    #[serde(default)]
    pub wins: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggChampionDetail {
    pub champion_id: i32,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub tier: String,
    #[serde(default)]
    pub position: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub stats: OpggStats,
    #[serde(default)]
    pub summoner_spells: Vec<OpggBuildOption>,
    #[serde(default)]
    pub runes: Vec<OpggBuildOption>,
    #[serde(default)]
    pub skill_orders: Vec<OpggBuildOption>,
    #[serde(default)]
    pub starter_items: Vec<OpggBuildOption>,
    #[serde(default)]
    pub boots: Vec<OpggBuildOption>,
    #[serde(default)]
    pub core_items: Vec<OpggBuildOption>,
    #[serde(default)]
    pub last_items: Vec<OpggBuildOption>,
    #[serde(default)]
    pub augments: Vec<OpggBuildOption>,
}

/// 一组出装/符文/技能/召唤师技能搭配。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpggBuildOption {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub ids: Vec<i32>,
    #[serde(default)]
    pub order: Vec<i32>,
    #[serde(default)]
    pub games: i64,
    #[serde(default)]
    pub win_rate: f64,
    #[serde(default)]
    pub pick_rate: f64,
}

impl OpggChampionList {
    /// 按位置过滤（只保留该位置有数据/排名的英雄），并按该位置排名升序。
    pub fn rows_for_position(
        &self,
        position: &str,
    ) -> Vec<(&OpggChampionListItem, &OpggPositionStats)> {
        if position.is_empty() || position == "all" {
            return Vec::new();
        }
        let mut rows: Vec<_> = self
            .items
            .iter()
            .filter_map(|item| {
                item.positions
                    .iter()
                    .find(|entry| {
                        entry.position == position && entry.stats.is_some() && entry.rank > 0
                    })
                    .map(|entry| (item, entry))
            })
            .collect();
        rows.sort_by_key(|(_, entry)| entry.rank);
        rows
    }

    /// 不筛位置时按总榜排名排。
    pub fn rows_overall(&self) -> Vec<&OpggChampionListItem> {
        let mut items: Vec<_> = self
            .items
            .iter()
            .filter(|item| item.stats.is_some() && item.rank > 0)
            .collect();
        items.sort_by_key(|item| item.rank);
        items
    }
}

impl OpggChampionListItem {
    pub fn position_stats(&self, position: &str) -> Option<&OpggPositionStats> {
        self.positions
            .iter()
            .find(|entry| entry.position == position)
    }
}

/// 解析旧后端 OP.GG 列表响应（含 code/message/data 包装）。
pub fn parse_list_response(body: &str) -> Result<OpggChampionList, OpggError> {
    let envelope: Envelope<OpggChampionList> =
        serde_json::from_str(body).map_err(|_| OpggError::Parse)?;
    Ok(envelope.data)
}

/// 解析旧后端 OP.GG 英雄详情响应。
pub fn parse_detail_response(body: &str) -> Result<OpggChampionDetail, OpggError> {
    let envelope: Envelope<OpggChampionDetail> =
        serde_json::from_str(body).map_err(|_| OpggError::Parse)?;
    Ok(envelope.data)
}

/// 离线夹具列表：mode + tier。
pub fn offline_list(mode: &str, tier: &str) -> Option<OpggChampionList> {
    let body = match (mode, tier) {
        ("ranked", "emerald_plus") => {
            include_str!("../fixtures/opgg/list_ranked_emerald_plus.json")
        }
        ("aram", "all") => include_str!("../fixtures/opgg/list_aram_all.json"),
        ("arena", "all") => include_str!("../fixtures/opgg/list_arena_all.json"),
        _ => return None,
    };
    parse_list_response(body).ok()
}

/// 离线夹具详情（当前快照只覆盖这几位英雄的 ranked/mid）。
pub fn offline_detail(champion_id: i32) -> Option<OpggChampionDetail> {
    let body = match champion_id {
        103 => include_str!("../fixtures/opgg/detail_103_ranked_mid.json"),
        4 => include_str!("../fixtures/opgg/detail_4_ranked_mid.json"),
        1 => include_str!("../fixtures/opgg/detail_1_ranked_mid.json"),
        7 => include_str!("../fixtures/opgg/detail_7_ranked_mid.json"),
        84 => include_str!("../fixtures/opgg/detail_84_ranked_mid.json"),
        127 => include_str!("../fixtures/opgg/detail_127_ranked_mid.json"),
        142 => include_str!("../fixtures/opgg/detail_142_ranked_mid.json"),
        711 => include_str!("../fixtures/opgg/detail_711_ranked_mid.json"),
        86 => include_str!("../fixtures/opgg/detail_86_ranked_mid.json"),
        3 => include_str!("../fixtures/opgg/detail_3_ranked_mid.json"),
        41 => include_str!("../fixtures/opgg/detail_41_ranked_mid.json"),
        79 => include_str!("../fixtures/opgg/detail_79_ranked_mid.json"),
        104 => include_str!("../fixtures/opgg/detail_104_ranked_mid.json"),
        238 => include_str!("../fixtures/opgg/detail_238_ranked_mid.json"),
        55 => include_str!("../fixtures/opgg/detail_55_ranked_mid.json"),
        _ => return None,
    };
    parse_detail_response(body).ok()
}

// ============================================================================
// 真实数据链路：版本发现 → 列表/详情 → 归一化 → 带时间戳缓存 → 失败回退
// ============================================================================

/// 真实网络请求函数（默认 ureq；测试注入假实现，不联网）。
pub type OpggHttp = Arc<dyn Fn(&str) -> Result<String, OpggError> + Send + Sync>;

/// 一次真实拉取的结果元数据；UI 必须据此明确标时/标注缓存/实时。
#[derive(Debug, Clone)]
pub struct OpggFetched<T> {
    pub data: T,
    pub version: String,
    pub fetched_at_ms: i64,
    /// 本地时间 "MM-DD HH:MM"（写入缓存时生成，后续缓存命中直接复用）。
    pub fetched_local: String,
    pub from_cache: bool,
    pub stale: bool,
    pub stale_error: Option<OpggError>,
}

impl<T> OpggFetched<T> {
    /// 本次是否来自网络实时拉取（非缓存）。
    pub fn is_live(&self) -> bool {
        !self.from_cache
    }

    /// 网络失败后回退到的旧缓存。
    pub fn is_stale_cache(&self) -> bool {
        self.from_cache && self.stale
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheEnvelope<T> {
    schema: u32,
    fetched_at_ms: i64,
    fetched_local: String,
    version: String,
    data: T,
}

/// OP.GG 真实数据客户端（旧版 RealOpggSourceClient 的 Rust 对应物）。
#[derive(Clone)]
pub struct OpggClient {
    base_url: String,
    cache_dir: Option<PathBuf>,
    http: OpggHttp,
    ttl_ms: i64,
}

impl OpggClient {
    /// 产品构造：base_url 可用 RANKPEEK_OPGG_BASE_URL 覆盖（仅取证/故障演练），
    /// 缓存目录由调用方按隔离数据根传入（None 表示只用内存不落盘）。
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let base_url = std::env::var("RANKPEEK_OPGG_BASE_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_BASE_URL.to_owned());
        Self {
            base_url,
            cache_dir,
            http: Arc::new(http_get_ureq),
            ttl_ms: CACHE_TTL_MS,
        }
    }

    /// 测试/证剧构造：注入假 HTTP 与任意 base_url（不读环境变量）。
    pub fn with_http(
        base_url: impl Into<String>,
        cache_dir: Option<PathBuf>,
        http: OpggHttp,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            cache_dir,
            http,
            ttl_ms: CACHE_TTL_MS,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn cache_dir(&self) -> Option<&std::path::Path> {
        self.cache_dir.as_deref()
    }

    /// 版本列表（上游 data[0] 为当前实际版本）。
    pub fn fetch_versions(&self, mode: &str) -> Result<Vec<String>, OpggError> {
        let mode = canonical_mode(mode).ok_or(OpggError::Unsupported)?;
        let raw = (self.http)(&self.versions_url(mode))?;
        parse_versions(&raw)
    }

    /// 当前实际版本（上游 data[0]）。
    pub fn fetch_latest_version(&self, mode: &str) -> Result<String, OpggError> {
        let mode = canonical_mode(mode).ok_or(OpggError::Unsupported)?;
        self.fetch_latest_version_canonical(mode)
    }

    fn fetch_latest_version_canonical(&self, mode: &'static str) -> Result<String, OpggError> {
        let raw = (self.http)(&self.versions_url(mode))?;
        parse_latest_version(&raw)
    }

    fn versions_url(&self, mode: &str) -> String {
        format!("{}/api/{REGION}/champions/{mode}/versions", self.base_url)
    }

    fn list_url(&self, mode: &str, tier: &str, version: &str) -> String {
        format!(
            "{}/api/{REGION}/champions/{mode}?tier={tier}&version={version}",
            self.base_url
        )
    }

    fn detail_url(
        &self,
        champion_id: i32,
        mode: &str,
        tier: &str,
        position: &str,
        version: &str,
    ) -> String {
        let head = format!(
            "{}/api/{REGION}/champions/{mode}/{champion_id}",
            self.base_url
        );
        if mode == "arena" {
            format!("{head}?tier={tier}&version={version}")
        } else {
            format!("{head}/{position}?tier={tier}&version={version}")
        }
    }

    /// 拉取榜单：force=false 时 30 分钟内缓存直接命中；网络失败回退到带时间戳的旧缓存。
    pub fn fetch_list(
        &self,
        mode: &str,
        tier: &str,
        force: bool,
    ) -> Result<OpggFetched<OpggChampionList>, OpggError> {
        let (mode, tier) = validate_list_query(mode, tier)?;
        let key = format!("list-{mode}-{tier}");
        let now = now_ms();
        if !force {
            if let Some(entry) = read_cache::<OpggChampionList>(&self.cache_dir, &key) {
                if !entry.data.items.is_empty()
                    && now.saturating_sub(entry.fetched_at_ms) < self.ttl_ms
                {
                    return Ok(fetched_from_cache(entry, false, None));
                }
            }
        }
        match self.fetch_list_network(mode, tier) {
            Ok(fetched) => {
                write_cache(&self.cache_dir, &key, &fetched);
                Ok(fetched)
            }
            Err(error) => {
                if let Some(entry) = read_cache::<OpggChampionList>(&self.cache_dir, &key) {
                    if !entry.data.items.is_empty() {
                        return Ok(fetched_from_cache(entry, true, Some(error)));
                    }
                }
                Err(error)
            }
        }
    }

    fn fetch_list_network(
        &self,
        mode: &'static str,
        tier: &'static str,
    ) -> Result<OpggFetched<OpggChampionList>, OpggError> {
        let version = self.fetch_latest_version_canonical(mode)?;
        let raw = (self.http)(&self.list_url(mode, tier, &version))?;
        let fetched_at_ms = now_ms();
        let data = normalize_upstream_list(&raw, mode, tier, &version, fetched_at_ms)?;
        let version = data.version.clone();
        Ok(OpggFetched {
            data,
            version,
            fetched_at_ms,
            fetched_local: format_local_time(fetched_at_ms),
            from_cache: false,
            stale: false,
            stale_error: None,
        })
    }

    /// 拉取英雄详情：ranked 必须 tier≠all + 5 个分路之一；其它模式 tier=all/position=none。
    pub fn fetch_detail(
        &self,
        champion_id: i32,
        mode: &str,
        tier: &str,
        position: &str,
        force: bool,
    ) -> Result<OpggFetched<OpggChampionDetail>, OpggError> {
        let (champion_id, mode, tier, position) =
            validate_detail_query(champion_id, mode, tier, position)?;
        let key = format!("detail-{champion_id}-{mode}-{tier}-{position}");
        let now = now_ms();
        if !force {
            if let Some(entry) = read_cache::<OpggChampionDetail>(&self.cache_dir, &key) {
                if detail_cache_usable(&entry.data)
                    && now.saturating_sub(entry.fetched_at_ms) < self.ttl_ms
                {
                    return Ok(fetched_from_cache(entry, false, None));
                }
            }
        }
        match self.fetch_detail_network(champion_id, mode, tier, position) {
            Ok(fetched) => {
                write_cache(&self.cache_dir, &key, &fetched);
                Ok(fetched)
            }
            Err(error) => {
                if let Some(entry) = read_cache::<OpggChampionDetail>(&self.cache_dir, &key) {
                    if detail_cache_usable(&entry.data) {
                        return Ok(fetched_from_cache(entry, true, Some(error)));
                    }
                }
                Err(error)
            }
        }
    }

    fn fetch_detail_network(
        &self,
        champion_id: i32,
        mode: &'static str,
        tier: &'static str,
        position: &'static str,
    ) -> Result<OpggFetched<OpggChampionDetail>, OpggError> {
        let version = self.fetch_latest_version_canonical(mode)?;
        let raw = (self.http)(&self.detail_url(champion_id, mode, tier, position, &version))?;
        let fetched_at_ms = now_ms();
        let data = normalize_upstream_detail(
            &raw,
            champion_id,
            mode,
            tier,
            position,
            &version,
            fetched_at_ms,
        )?;
        Ok(OpggFetched {
            data,
            version,
            fetched_at_ms,
            fetched_local: format_local_time(fetched_at_ms),
            from_cache: false,
            stale: false,
            stale_error: None,
        })
    }
}

fn detail_cache_usable(detail: &OpggChampionDetail) -> bool {
    detail.champion_id > 0 && (detail.mode != "ranked" || !detail.skill_orders.is_empty())
}

fn fetched_from_cache<T>(
    entry: CacheEnvelope<T>,
    stale: bool,
    stale_error: Option<OpggError>,
) -> OpggFetched<T> {
    OpggFetched {
        data: entry.data,
        version: entry.version,
        fetched_at_ms: entry.fetched_at_ms,
        fetched_local: entry.fetched_local,
        from_cache: true,
        stale,
        stale_error,
    }
}

fn read_cache<T: DeserializeOwned>(dir: &Option<PathBuf>, key: &str) -> Option<CacheEnvelope<T>> {
    let dir = dir.as_ref()?;
    let text = std::fs::read_to_string(dir.join(format!("{key}.json"))).ok()?;
    let entry: CacheEnvelope<T> = serde_json::from_str(&text).ok()?;
    if entry.schema != CACHE_SCHEMA {
        return None;
    }
    Some(entry)
}

fn write_cache<T: Serialize>(dir: &Option<PathBuf>, key: &str, fetched: &OpggFetched<T>) {
    let Some(dir) = dir.as_ref() else {
        return;
    };
    let envelope = CacheEnvelope {
        schema: CACHE_SCHEMA,
        fetched_at_ms: fetched.fetched_at_ms,
        fetched_local: fetched.fetched_local.clone(),
        version: fetched.version.clone(),
        data: &fetched.data,
    };
    let Ok(text) = serde_json::to_string(&envelope) else {
        return;
    };
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!("{key}.json.tmp"));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{key}.json")));
    }
}

// ---------------------------- 校验与归一化 ----------------------------

pub fn canonical_mode(mode: &str) -> Option<&'static str> {
    let lowered = mode.trim().to_ascii_lowercase();
    SUPPORTED_MODES
        .iter()
        .copied()
        .find(|item| *item == lowered)
}

pub fn canonical_tier(tier: &str) -> Option<&'static str> {
    let lowered = tier.trim().to_ascii_lowercase();
    SUPPORTED_TIERS
        .iter()
        .copied()
        .find(|item| *item == lowered)
}

/// 校验列表查询（对照旧 Controller.validateList：mode/tier 白名单；非排位强制 all）。
pub fn validate_list_query(
    mode: &str,
    tier: &str,
) -> Result<(&'static str, &'static str), OpggError> {
    let mode = canonical_mode(mode).ok_or(OpggError::Unsupported)?;
    let tier = canonical_tier(tier).ok_or(OpggError::Unsupported)?;
    if mode == "ranked" {
        Ok((mode, tier))
    } else {
        Ok((mode, "all"))
    }
}

/// 校验详情查询（对照旧 Controller.validate：ranked 需 tier≠all 且位置有效；其它模式 all/none）。
pub fn validate_detail_query(
    champion_id: i32,
    mode: &str,
    tier: &str,
    position: &str,
) -> Result<(i32, &'static str, &'static str, &'static str), OpggError> {
    if champion_id <= 0 {
        return Err(OpggError::Unsupported);
    }
    let mode = canonical_mode(mode).ok_or(OpggError::Unsupported)?;
    if mode == "ranked" {
        let tier = canonical_tier(tier).ok_or(OpggError::Unsupported)?;
        if tier == "all" {
            return Err(OpggError::Unsupported);
        }
        let wanted = position.trim().to_ascii_lowercase();
        let pos = RANKED_POSITIONS
            .iter()
            .copied()
            .find(|item| *item == wanted)
            .ok_or(OpggError::Unsupported)?;
        Ok((champion_id, mode, tier, pos))
    } else {
        Ok((champion_id, mode, "all", "none"))
    }
}

pub fn parse_versions(raw: &str) -> Result<Vec<String>, OpggError> {
    let root: serde_json::Value = serde_json::from_str(raw).map_err(|_| OpggError::Parse)?;
    let data = root
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or(OpggError::Parse)?;
    let versions: Vec<String> = data
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| valid_version(value))
        .map(str::to_owned)
        .collect();
    if versions.is_empty() {
        return Err(OpggError::Parse);
    }
    Ok(versions)
}

fn parse_latest_version(raw: &str) -> Result<String, OpggError> {
    let versions = parse_versions(raw)?;
    versions.into_iter().next().ok_or(OpggError::Parse)
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
}

fn normalize_position(value: Option<&str>) -> String {
    match value.map(|text| text.trim().to_ascii_lowercase()) {
        None => "none".to_owned(),
        Some(text) if text.is_empty() => "none".to_owned(),
        Some(text) => match text.as_str() {
            "middle" => "mid".to_owned(),
            "bottom" => "adc".to_owned(),
            "utility" => "support".to_owned(),
            other => other.to_owned(),
        },
    }
}

fn parse_stats(node: Option<&serde_json::Value>) -> OpggStats {
    let Some(node) = node else {
        return OpggStats::default();
    };
    OpggStats {
        games: node
            .get("play")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0),
        win_rate: node.get("win_rate").and_then(serde_json::Value::as_f64),
        pick_rate: node.get("pick_rate").and_then(serde_json::Value::as_f64),
        ban_rate: node.get("ban_rate").and_then(serde_json::Value::as_f64),
        kda: node.get("kda").and_then(serde_json::Value::as_f64),
    }
}

fn int_list(node: Option<&serde_json::Value>) -> Vec<i32> {
    let Some(items) = node.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(serde_json::Value::as_i64)
        .filter(|value| *value > 0 && *value <= i32::MAX as i64)
        .map(|value| value as i32)
        .collect()
}

fn skill_id_list(node: Option<&serde_json::Value>) -> Vec<i32> {
    let Some(items) = node.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for item in items {
        if let Some(number) = item.as_i64() {
            if (1..=4).contains(&number) {
                ids.push(number as i32);
            }
            continue;
        }
        let Some(token) = item.as_str() else {
            continue;
        };
        match token.trim().to_ascii_uppercase().as_str() {
            "Q" => ids.push(1),
            "W" => ids.push(2),
            "E" => ids.push(3),
            "R" => ids.push(4),
            _ => {}
        }
    }
    ids
}

fn parse_option(
    label: &str,
    ids: Vec<i32>,
    order: Vec<i32>,
    node: &serde_json::Value,
) -> OpggBuildOption {
    let games = node
        .get("play")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let mut win_rate = node.get("win_rate").and_then(serde_json::Value::as_f64);
    if win_rate.is_none() && games > 0 {
        if let Some(wins) = node.get("win").and_then(serde_json::Value::as_i64) {
            win_rate = Some(wins as f64 / games as f64);
        }
    }
    OpggBuildOption {
        label: label.to_owned(),
        ids,
        order,
        games,
        win_rate: win_rate.unwrap_or(0.0),
        pick_rate: node
            .get("pick_rate")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0),
    }
}

fn parse_options(
    array: Option<&serde_json::Value>,
    label: &str,
    limit: usize,
) -> Vec<OpggBuildOption> {
    let Some(items) = array.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut options = Vec::new();
    for node in items {
        let ids = int_list(node.get("ids"));
        options.push(parse_option(label, ids, Vec::new(), node));
        if options.len() >= limit {
            break;
        }
    }
    options
}

fn parse_rune_options(array: Option<&serde_json::Value>, limit: usize) -> Vec<OpggBuildOption> {
    let Some(items) = array.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut options = Vec::new();
    for node in items {
        let mut ids = int_list(node.get("ids"));
        if ids.is_empty() {
            if let Some(page) = node
                .get("primary_page_id")
                .and_then(serde_json::Value::as_i64)
            {
                if (0 < page) && (page <= i32::MAX as i64) {
                    ids.push(page as i32);
                }
            }
            if let Some(page) = node
                .get("secondary_page_id")
                .and_then(serde_json::Value::as_i64)
            {
                if (0 < page) && (page <= i32::MAX as i64) {
                    ids.push(page as i32);
                }
            }
            ids.extend(int_list(node.get("primary_rune_ids")));
            ids.extend(int_list(node.get("secondary_rune_ids")));
            ids.extend(int_list(node.get("stat_mod_ids")));
        }
        options.push(parse_option("runes", ids, Vec::new(), node));
        if options.len() >= limit {
            break;
        }
    }
    options
}

fn parse_skill_options(array: Option<&serde_json::Value>, limit: usize) -> Vec<OpggBuildOption> {
    let Some(items) = array.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut options = Vec::new();
    for node in items {
        let ids = skill_id_list(node.get("ids"));
        let fallback = skill_id_list(node.get("skill_order"));
        if let Some(builds) = node.get("builds").and_then(serde_json::Value::as_array) {
            if !builds.is_empty() {
                for build in builds {
                    let mut order = skill_id_list(build.get("order"));
                    if order.is_empty() {
                        order = skill_id_list(build.get("skill_order"));
                    }
                    if order.is_empty() {
                        continue;
                    }
                    options.push(parse_option("skill_order", ids.clone(), order, build));
                    if options.len() >= limit {
                        return options;
                    }
                }
                if options.len() >= limit {
                    break;
                }
                continue;
            }
        }
        options.push(parse_option("skill_order", ids, fallback, node));
        if options.len() >= limit {
            break;
        }
    }
    options
}

fn matches_position(source: &str, requested: &str) -> bool {
    source == requested
        || (source == "middle" && requested == "mid")
        || (source == "bottom" && requested == "adc")
        || (source == "utility" && requested == "support")
}

/// 归一化上游榜单响应（对照旧 RealOpggSourceClient.parseList）。
pub fn normalize_upstream_list(
    raw: &str,
    mode: &str,
    tier: &str,
    resolved_version: &str,
    fetched_at_ms: i64,
) -> Result<OpggChampionList, OpggError> {
    let root: serde_json::Value = serde_json::from_str(raw).map_err(|_| OpggError::Parse)?;
    let data = root
        .get("data")
        .and_then(serde_json::Value::as_array)
        .ok_or(OpggError::Parse)?;
    let mut items = Vec::new();
    for item in data {
        let Some(champion_id) = item.get("id").and_then(serde_json::Value::as_i64) else {
            continue;
        };
        if champion_id <= 0 || champion_id > i32::MAX as i64 {
            continue;
        }
        let average = item.get("average_stats");
        let tier = average
            .and_then(|node| node.get("tier"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let rank = average
            .and_then(|node| node.get("rank"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32;
        let mut positions = Vec::new();
        if let Some(entries) = item.get("positions").and_then(serde_json::Value::as_array) {
            for entry in entries {
                let position =
                    normalize_position(entry.get("name").and_then(serde_json::Value::as_str));
                let stats_node = entry.get("stats");
                let tier_data = stats_node.and_then(|node| node.get("tier_data"));
                let position_tier = tier_data
                    .and_then(|node| node.get("tier"))
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0) as i32;
                let position_rank = tier_data
                    .and_then(|node| node.get("rank"))
                    .and_then(serde_json::Value::as_i64)
                    .unwrap_or(0) as i32;
                let mut counters = Vec::new();
                if let Some(list) = entry.get("counters").and_then(serde_json::Value::as_array) {
                    for counter in list {
                        let Some(counter_id) = counter
                            .get("champion_id")
                            .and_then(serde_json::Value::as_i64)
                        else {
                            continue;
                        };
                        if counter_id <= 0 || counter_id > i32::MAX as i64 {
                            continue;
                        }
                        counters.push(OpggCounter {
                            champion_id: counter_id as i32,
                            games: counter
                                .get("play")
                                .and_then(serde_json::Value::as_i64)
                                .unwrap_or(0),
                            wins: counter
                                .get("win")
                                .and_then(serde_json::Value::as_i64)
                                .unwrap_or(0),
                        });
                    }
                }
                positions.push(OpggPositionStats {
                    position,
                    tier: position_tier,
                    rank: position_rank,
                    stats: Some(parse_stats(stats_node)),
                    counters,
                });
            }
        }
        items.push(OpggChampionListItem {
            champion_id: champion_id as i32,
            tier,
            rank,
            stats: Some(parse_stats(average)),
            positions,
        });
    }
    if items.is_empty() {
        return Err(OpggError::Unavailable);
    }
    let meta_version = root
        .get("meta")
        .and_then(|meta| meta.get("version"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| valid_version(value));
    let version = meta_version.unwrap_or(resolved_version).to_owned();
    Ok(OpggChampionList {
        mode: mode.to_owned(),
        region: REGION.to_owned(),
        tier: tier.to_owned(),
        version,
        updated_at: format_iso_utc(fetched_at_ms),
        items,
    })
}

fn resolve_stats_node<'a>(
    summary: &'a serde_json::Value,
    position: &str,
) -> Option<&'a serde_json::Value> {
    if !position.is_empty() && position != "none" {
        if let Some(positions) = summary
            .get("positions")
            .and_then(serde_json::Value::as_array)
        {
            for item in positions {
                let name = item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches_position(&name, position) {
                    if let Some(stats) = item.get("stats") {
                        if !stats.is_null() {
                            return Some(stats);
                        }
                    }
                }
            }
        }
    }
    summary.get("average_stats")
}

/// 归一化上游详情响应（对照旧 RealOpggSourceClient.parseDetail）。
/// ranked 详情缺技能顺序时判不可用（旧后端 validateDetail 同样拒绝缓存这种响应）。
pub fn normalize_upstream_detail(
    raw: &str,
    champion_id: i32,
    mode: &str,
    tier: &str,
    position: &str,
    resolved_version: &str,
    fetched_at_ms: i64,
) -> Result<OpggChampionDetail, OpggError> {
    let root: serde_json::Value = serde_json::from_str(raw).map_err(|_| OpggError::Parse)?;
    let data = root
        .get("data")
        .and_then(serde_json::Value::as_object)
        .ok_or(OpggError::Parse)?;
    let summary = data.get("summary").ok_or(OpggError::Parse)?;
    let stats = parse_stats(resolve_stats_node(summary, position));
    let summoner_spells = parse_options(data.get("summoner_spells"), "summoner_spells", 4);
    let runes = parse_rune_options(data.get("runes"), 4);
    let skill_orders = parse_skill_options(data.get("skill_masteries"), 4);
    let starter_items = parse_options(data.get("starter_items"), "starter_items", 4);
    let boots = parse_options(data.get("boots"), "boots", 4);
    let core_items = parse_options(data.get("core_items"), "core_items", 5);
    let last_items = parse_options(data.get("last_items"), "last_items", 15);
    // 旧版 1.6.1 parseDetail 的 augments 固定为空列表（上游 arena 为 augment_group，旧前端仅
    // detail.augments 非空才显示“强化符文”），保持一致。
    let augments = Vec::new();
    if mode == "ranked" && skill_orders.is_empty() {
        return Err(OpggError::Unavailable);
    }
    Ok(OpggChampionDetail {
        champion_id,
        mode: mode.to_owned(),
        region: REGION.to_owned(),
        tier: tier.to_owned(),
        position: position.to_owned(),
        version: resolved_version.to_owned(),
        updated_at: format_iso_utc(fetched_at_ms),
        stats,
        summoner_spells,
        runes,
        skill_orders,
        starter_items,
        boots,
        core_items,
        last_items,
        augments,
    })
}

// ---------------------------- HTTP / 时间 ----------------------------

fn http_get_ureq(url: &str) -> Result<String, OpggError> {
    // 与 sgp.rs 相同：ureq 的 native-tls 特性需显式传入 TlsConnector（否则报 no TLS backend）。
    let tls = native_tls::TlsConnector::new().map_err(|_| OpggError::Network)?;
    let response = ureq::AgentBuilder::new()
        .tls_connector(Arc::new(tls))
        .redirects(0)
        .timeout_connect(Duration::from_millis(CONNECT_TIMEOUT_MS))
        .timeout_read(Duration::from_millis(READ_TIMEOUT_MS))
        .build()
        .get(url)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "application/json")
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(_, _) => OpggError::Http,
            ureq::Error::Transport(transport) => {
                if std::env::var("RANKPEEK_OPGG_DEBUG").ok().as_deref() == Some("1") {
                    eprintln!("[opgg] transport error url={url} detail={transport}");
                }
                let text = transport.to_string().to_ascii_lowercase();
                if text.contains("timed out") || text.contains("timeout") {
                    OpggError::Timeout
                } else {
                    OpggError::Network
                }
            }
        })?;
    let status = response.status();
    if !(200..300).contains(&status) {
        return Err(OpggError::Http);
    }
    let mut body = Vec::new();
    response
        .into_reader()
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_end(&mut body)
        .map_err(|_| OpggError::Network)?;
    if body.len() as u64 > MAX_RESPONSE_BYTES {
        return Err(OpggError::TooLarge);
    }
    let text = String::from_utf8(body).map_err(|_| OpggError::Parse)?;
    let lower = text.to_ascii_lowercase();
    if lower.contains("captcha") || lower.contains("risk control") {
        return Err(OpggError::RiskControl);
    }
    Ok(text)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 本地时区偏移（秒）。中国区无夏令时；取一次当前本地时间与 UTC 差值，四舍五入到分钟。
fn local_offset_secs() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct LocalSystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(out: *mut LocalSystemTime);
        }
        // SAFETY: GetLocalTime 只写入调用方提供的 SYSTEMTIME，无指针逃逸。
        unsafe {
            let mut local = LocalSystemTime {
                year: 0,
                month: 0,
                day_of_week: 0,
                day: 0,
                hour: 0,
                minute: 0,
                second: 0,
                millis: 0,
            };
            GetLocalTime(&mut local);
            if local.year >= 1970 && local.month >= 1 && local.day >= 1 {
                let local_epoch =
                    days_from_civil(local.year as i64, local.month as u32, local.day as u32)
                        * 86_400
                        + local.hour as i64 * 3_600
                        + local.minute as i64 * 60
                        + local.second as i64;
                let utc_epoch = now_ms().div_euclid(1_000);
                let diff = local_epoch - utc_epoch;
                if diff.abs() <= 18 * 3_600 {
                    return ((diff + 30) / 60) * 60;
                }
            }
        }
        8 * 3_600
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// epoch 毫秒 → 本地 "MM-DD HH:MM"（缓存落盘时生成，保证跨重启仍能明示拉取时间）。
pub fn format_local_time(epoch_ms: i64) -> String {
    let local_secs = epoch_ms.div_euclid(1_000) + local_offset_secs();
    let (_, month, day, hour, minute, _) = civil_from_epoch(local_secs);
    format!("{month:02}-{day:02} {hour:02}:{minute:02}")
}

fn format_iso_utc(epoch_ms: i64) -> String {
    let (year, month, day, hour, minute, second) = civil_from_epoch(epoch_ms.div_euclid(1_000));
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn civil_from_epoch(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u32;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, rem / 3_600, (rem % 3_600) / 60, rem % 60)
}

/// Howard Hinnant civil_from_days。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let mp = if month > 2 {
        month as i64 - 3
    } else {
        month as i64 + 9
    };
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    const RAW_RANKED: &str = include_str!("../fixtures/opgg/upstream/list_ranked.json");
    const RAW_ARAM: &str = include_str!("../fixtures/opgg/upstream/list_aram.json");
    const RAW_ARENA: &str = include_str!("../fixtures/opgg/upstream/list_arena.json");
    const RAW_DETAIL_RANKED: &str =
        include_str!("../fixtures/opgg/upstream/detail_103_ranked_mid.json");
    const RAW_DETAIL_ARAM: &str = include_str!("../fixtures/opgg/upstream/detail_103_aram.json");
    const RAW_DETAIL_ARENA: &str = include_str!("../fixtures/opgg/upstream/detail_103_arena.json");
    const FIXED_MS: i64 = 1_700_000_000_000;

    fn temp_cache(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("rp-opgg-test-{}-{tag}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp cache dir");
        dir
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    // ---------------- 旧离线夹具（离线模式/旧测试） ----------------

    #[test]
    fn parses_ranked_list_fixture() {
        let list = offline_list("ranked", "emerald_plus").expect("ranked fixture");
        assert_eq!(list.mode, "ranked");
        assert_eq!(list.version, "16.23");
        assert_eq!(list.items.len(), 173);
        let first = &list.items[0];
        assert_eq!(first.champion_id, 86);
        assert_eq!(first.rank, 104);
        assert_eq!(first.tier, 4);
        let stats = first.stats.as_ref().expect("stats");
        assert!(stats.win_rate.expect("win_rate") > 0.4);
        assert!(stats.win_rate.expect("win_rate") < 0.6);
        assert!(!first.positions.is_empty());
    }

    #[test]
    fn filters_by_position_and_sorts_by_position_rank() {
        let list = offline_list("ranked", "emerald_plus").expect("fixture");
        let rows = list.rows_for_position("mid");
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|(_, entry)| entry.position == "mid"));
        let ranks: Vec<i32> = rows.iter().map(|(_, entry)| entry.rank).collect();
        let mut sorted = ranks.clone();
        sorted.sort();
        assert_eq!(ranks, sorted);
        let (item, stats) = rows[0];
        assert!(item.champion_id > 0);
        assert!(stats.stats.as_ref().is_some_and(|stats| stats.games > 0));
    }

    #[test]
    fn parses_detail_fixture() {
        let detail = offline_detail(103).expect("detail fixture");
        assert_eq!(detail.champion_id, 103);
        assert_eq!(detail.position, "mid");
        assert!(detail.stats.games > 0);
        assert!(detail.stats.win_rate.is_some());
        assert!(!detail.summoner_spells.is_empty());
        assert!(!detail.runes.is_empty());
        assert!(!detail.core_items.is_empty());
        assert_eq!(detail.summoner_spells[0].ids.len(), 2);
        assert!(detail.runes[0].ids.len() >= 9);
    }

    #[test]
    fn offline_coverage_and_errors() {
        assert!(offline_list("ranked", "all").is_none());
        assert!(offline_list("unknown", "all").is_none());
        assert!(offline_detail(9999).is_none());
        assert_eq!(parse_list_response("not-json"), Err(OpggError::Parse));
        assert_eq!(parse_detail_response("{}"), Err(OpggError::Parse));
    }

    #[test]
    fn all_detail_fixtures_parse() {
        for champion_id in [103, 86, 3, 41, 79, 104, 238, 55, 4, 127, 142, 84, 1, 7, 711] {
            let detail = offline_detail(champion_id)
                .unwrap_or_else(|| panic!("detail fixture {champion_id} parse failed"));
            assert_eq!(detail.champion_id, champion_id);
            assert!(
                !detail.core_items.is_empty(),
                "champion {champion_id} core items"
            );
        }
    }

    #[test]
    fn other_modes_have_items() {
        assert_eq!(offline_list("aram", "all").expect("aram").items.len(), 173);
        assert_eq!(
            offline_list("arena", "all").expect("arena").items.len(),
            261
        );
    }

    // ---------------- 请求口径（对照旧 Controller/RealOpggSourceClient） ----------------

    fn no_http() -> OpggHttp {
        Arc::new(|_url: &str| Err(OpggError::Network))
    }

    #[test]
    fn urls_match_old_backend_contract() {
        let client = OpggClient::with_http("https://og.test/", None, no_http());
        assert_eq!(client.base_url(), "https://og.test");
        assert_eq!(
            client.versions_url("ranked"),
            "https://og.test/api/kr/champions/ranked/versions"
        );
        assert_eq!(
            client.list_url("ranked", "emerald_plus", "16.24"),
            "https://og.test/api/kr/champions/ranked?tier=emerald_plus&version=16.24"
        );
        assert_eq!(
            client.detail_url(103, "ranked", "emerald_plus", "mid", "16.24"),
            "https://og.test/api/kr/champions/ranked/103/mid?tier=emerald_plus&version=16.24"
        );
        assert_eq!(
            client.detail_url(103, "aram", "all", "none", "16.24"),
            "https://og.test/api/kr/champions/aram/103/none?tier=all&version=16.24"
        );
        assert_eq!(
            client.detail_url(103, "arena", "all", "none", "16.24"),
            "https://og.test/api/kr/champions/arena/103?tier=all&version=16.24"
        );
    }

    #[test]
    fn validation_matches_old_controller() {
        assert_eq!(
            validate_list_query(" RANKED ", "emerald_plus"),
            Ok(("ranked", "emerald_plus"))
        );
        // 非排位强制 all（旧前端固定 all；后端只校验白名单）。
        assert_eq!(
            validate_list_query("aram", "emerald_plus"),
            Ok(("aram", "all"))
        );
        assert_eq!(validate_list_query("arena", "all"), Ok(("arena", "all")));
        assert_eq!(
            validate_list_query("unknown", "all"),
            Err(OpggError::Unsupported)
        );
        assert_eq!(
            validate_list_query("ranked", "bogus"),
            Err(OpggError::Unsupported)
        );

        // ranked 详情必须 tier≠all + 5 分路之一。
        assert_eq!(
            validate_detail_query(103, "ranked", "emerald_plus", "MID"),
            Ok((103, "ranked", "emerald_plus", "mid"))
        );
        assert_eq!(
            validate_detail_query(103, "ranked", "all", "mid"),
            Err(OpggError::Unsupported)
        );
        assert_eq!(
            validate_detail_query(103, "ranked", "emerald_plus", "none"),
            Err(OpggError::Unsupported)
        );
        assert_eq!(
            validate_detail_query(0, "ranked", "emerald_plus", "mid"),
            Err(OpggError::Unsupported)
        );
        // 非排位详情固定 all/none。
        assert_eq!(
            validate_detail_query(103, "aram", "emerald_plus", "mid"),
            Ok((103, "aram", "all", "none"))
        );
        assert_eq!(
            validate_detail_query(103, "arena", "all", "none"),
            Ok((103, "arena", "all", "none"))
        );
    }

    #[test]
    fn versions_parse_and_validate() {
        assert_eq!(
            parse_versions(r#"{"data":["16.24","16.23"]}"#),
            Ok(vec!["16.24".to_owned(), "16.23".to_owned()])
        );
        assert_eq!(
            parse_latest_version(r#"{"data":["16.24","16.23"]}"#),
            Ok("16.24".to_owned())
        );
        assert_eq!(
            parse_latest_version(r#"{"data":[]}"#),
            Err(OpggError::Parse)
        );
        assert_eq!(parse_latest_version("not-json"), Err(OpggError::Parse));
        assert_eq!(
            parse_versions(r#"{"data":["16.24?x"]}"#),
            Err(OpggError::Parse)
        );
        assert!(valid_version("16.24"));
        assert!(!valid_version("16.24/../x"));
    }

    // ---------------- 真实上游样本归一化 ----------------

    #[test]
    fn normalizes_live_ranked_list() {
        let list = normalize_upstream_list(RAW_RANKED, "ranked", "emerald_plus", "16.24", FIXED_MS)
            .expect("normalize ranked");
        assert_eq!(list.mode, "ranked");
        assert_eq!(list.region, "kr");
        assert_eq!(list.tier, "emerald_plus");
        assert_eq!(list.version, "16.24");
        assert_eq!(list.updated_at, "2023-11-14T22:13:20Z");
        assert_eq!(list.items.len(), 9);
        let first = &list.items[0];
        assert_eq!(first.champion_id, 86);
        assert_eq!(first.tier, 3);
        assert_eq!(first.rank, 112);
        let stats = first.stats.as_ref().expect("stats");
        assert_eq!(stats.games, 6970);
        assert!(close(stats.win_rate.expect("wr"), 0.50043));
        assert!(close(stats.pick_rate.expect("pr"), 0.0353528));
        assert!(close(stats.ban_rate.expect("br"), 0.0139377));
        assert!(close(stats.kda.expect("kda"), 1.859767));
        let top = &first.positions[0];
        assert_eq!(top.position, "top");
        assert_eq!(top.tier, 3);
        assert_eq!(top.rank, 25);
        assert_eq!(top.counters.len(), 3);
        assert_eq!(top.counters[0].champion_id, 19);
        assert!(top.counters[0].games > 0);
        assert!(top.counters[0].wins > 0);

        // 位置大写/别名归一化与多位置英雄。
        let ahri = list
            .items
            .iter()
            .find(|item| item.champion_id == 3)
            .expect("ahri");
        let positions: Vec<&str> = ahri.positions.iter().map(|p| p.position.as_str()).collect();
        assert_eq!(positions, vec!["mid", "support"]);
        let ashe = list
            .items
            .iter()
            .find(|item| item.champion_id == 119)
            .expect("ashe");
        assert_eq!(ashe.positions[0].position, "adc");

        // 位置榜按位置 rank 升序；总榜按 total rank 升序。
        let mids = list.rows_for_position("mid");
        assert!(!mids.is_empty());
        assert!(mids.iter().all(|(_, entry)| entry.position == "mid"));
        let mids_ranks: Vec<i32> = mids.iter().map(|(_, entry)| entry.rank).collect();
        let mut sorted = mids_ranks.clone();
        sorted.sort();
        assert_eq!(mids_ranks, sorted);
        let extra = list.rows_for_position("adc");
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].0.champion_id, 119);

        let overall = list.rows_overall();
        let overall_ranks: Vec<i32> = overall.iter().map(|item| item.rank).collect();
        let mut sorted = overall_ranks.clone();
        sorted.sort();
        assert_eq!(overall_ranks, sorted);
    }

    #[test]
    fn normalizes_live_aram_and_arena_lists() {
        let aram = normalize_upstream_list(RAW_ARAM, "aram", "all", "16.258", FIXED_MS)
            .expect("normalize aram");
        assert_eq!(aram.version, "16.24", "上游 meta.version 覆盖兜底版本");
        assert_eq!(aram.items.len(), 5);
        let first = &aram.items[0];
        assert_eq!(first.champion_id, 86);
        let stats = first.stats.as_ref().expect("stats");
        assert_eq!(stats.games, 4195);
        assert!(stats.win_rate.is_some());
        assert!(stats.ban_rate.is_none(), "大乱斗无 ban_rate 必须保持 None");
        assert!(first.positions.is_empty());

        let arena = normalize_upstream_list(RAW_ARENA, "arena", "all", "16.24", FIXED_MS)
            .expect("normalize arena");
        assert_eq!(arena.version, "16.24");
        assert_eq!(arena.items.len(), 5);
        let first = &arena.items[0];
        assert_eq!(first.champion_id, 86);
        assert_eq!(first.tier, 2);
        assert_eq!(first.rank, 32);
        let stats = first.stats.as_ref().expect("stats");
        assert_eq!(stats.games, 2531);
        assert!(
            stats.win_rate.is_none(),
            "斗魂无 win_rate 必须保持 None（UI 显示 -）"
        );
        assert!(stats.kda.is_none(), "斗魂无 kda 必须保持 None");
        assert!(close(stats.pick_rate.expect("pr"), 0.120272));
        assert!(close(stats.ban_rate.expect("br"), 0.0971773));
        assert!(first.positions.is_empty());
    }

    #[test]
    fn normalizes_live_ranked_detail() {
        let detail = normalize_upstream_detail(
            RAW_DETAIL_RANKED,
            103,
            "ranked",
            "emerald_plus",
            "mid",
            "16.24",
            FIXED_MS,
        )
        .expect("normalize ranked detail");
        assert_eq!(detail.champion_id, 103);
        assert_eq!(detail.mode, "ranked");
        assert_eq!(detail.tier, "emerald_plus");
        assert_eq!(detail.position, "mid");
        assert_eq!(detail.version, "16.24");
        assert_eq!(detail.updated_at, "2023-11-14T22:13:20Z");
        // 排位详情取所选位置（MID）的 stats：play=17475, win_rate=0.516109。
        assert_eq!(detail.stats.games, 17475);
        assert!(close(detail.stats.win_rate.expect("wr"), 0.516109));
        assert!(detail.stats.ban_rate.is_some());
        assert!(detail.stats.kda.is_some());

        // 召唤师技能：limit 4；上游无 win_rate，按 win/play 计算。
        assert_eq!(detail.summoner_spells.len(), 4);
        let spells = &detail.summoner_spells[0];
        assert_eq!(spells.label, "summoner_spells");
        assert_eq!(spells.ids, vec![4, 14]);
        assert_eq!(spells.games, 10090);
        assert!(close(spells.win_rate, 5277.0 / 10090.0));
        assert!(close(spells.pick_rate, 0.6411));

        // 符文：主副系 + 主符文 + 副符文 + 属性碎片，顺序对照旧后端。
        assert_eq!(detail.runes.len(), 4);
        assert_eq!(
            detail.runes[0].ids,
            vec![8100, 8200, 8112, 8139, 8140, 8106, 8210, 8226, 5005, 5008, 5001]
        );

        // 技能：Q/W/E/R → 1..4；builds.order 展开为 15 项顺序。
        assert_eq!(detail.skill_orders.len(), 4);
        let skills = &detail.skill_orders[0];
        assert_eq!(skills.label, "skill_order");
        assert_eq!(skills.ids, vec![1, 2, 3]);
        assert_eq!(
            skills.order,
            vec![2, 1, 3, 1, 1, 4, 1, 2, 1, 2, 4, 2, 2, 3, 3]
        );
        assert_eq!(skills.games, 6268);
        assert!(close(skills.win_rate, 3782.0 / 6268.0));

        // 出装：limit 4/4/5/15。
        assert_eq!(detail.starter_items.len(), 4);
        assert_eq!(detail.starter_items[0].ids, vec![1056, 2003, 2003]);
        assert_eq!(detail.boots.len(), 4);
        assert_eq!(detail.core_items.len(), 5);
        assert_eq!(detail.core_items[0].ids, vec![3118, 4645, 3157]);
        assert_eq!(detail.last_items.len(), 15);
        assert!(detail.augments.is_empty());
    }

    #[test]
    fn normalizes_live_aram_detail() {
        let detail = normalize_upstream_detail(
            RAW_DETAIL_ARAM,
            103,
            "aram",
            "all",
            "none",
            "16.24",
            FIXED_MS,
        )
        .expect("normalize aram detail");
        assert_eq!(detail.mode, "aram");
        assert_eq!(detail.tier, "all");
        assert_eq!(detail.position, "none");
        assert_eq!(detail.version, "16.24");
        assert_eq!(detail.stats.games, 7718);
        assert!(close(detail.stats.win_rate.expect("wr"), 0.486784));
        assert!(detail.stats.ban_rate.is_none());
        assert!(detail.stats.kda.is_some());
        assert_eq!(detail.summoner_spells.len(), 4);
        assert_eq!(detail.runes.len(), 4);
        assert_eq!(detail.skill_orders.len(), 4);
        assert_eq!(detail.starter_items.len(), 4);
        assert_eq!(detail.boots.len(), 4);
        assert_eq!(detail.core_items.len(), 5);
        assert_eq!(detail.last_items.len(), 15);
        assert!(detail.augments.is_empty());
    }

    #[test]
    fn normalizes_live_arena_detail() {
        let detail = normalize_upstream_detail(
            RAW_DETAIL_ARENA,
            103,
            "arena",
            "all",
            "none",
            "16.24",
            FIXED_MS,
        )
        .expect("normalize arena detail");
        assert_eq!(detail.mode, "arena");
        assert_eq!(detail.tier, "all");
        assert_eq!(detail.position, "none");
        assert_eq!(detail.version, "16.24");
        // 斗魂：无 win_rate/kda（None），pick/ban 保留；无召唤师技能/符文/出门装。
        assert_eq!(detail.stats.games, 2381);
        assert!(detail.stats.win_rate.is_none());
        assert!(detail.stats.kda.is_none());
        assert!(close(detail.stats.pick_rate.expect("pr"), 0.113144));
        assert!(close(detail.stats.ban_rate.expect("br"), 0.0135906));
        assert!(detail.summoner_spells.is_empty());
        assert!(detail.runes.is_empty());
        assert!(detail.starter_items.is_empty());
        // 技能与三件套/神装仍来自真实上游。
        assert!(!detail.skill_orders.is_empty());
        assert!(!detail.boots.is_empty());
        assert!(!detail.core_items.is_empty());
        assert!(!detail.last_items.is_empty());
        assert!(
            detail.augments.is_empty(),
            "旧 1.6.1 不展示强化符文（augments 恒空）"
        );
    }

    #[test]
    fn normalization_rejects_broken_responses() {
        assert_eq!(
            normalize_upstream_list("not-json", "ranked", "emerald_plus", "16.24", FIXED_MS),
            Err(OpggError::Parse)
        );
        assert_eq!(
            normalize_upstream_list(
                r#"{"data":[]}"#,
                "ranked",
                "emerald_plus",
                "16.24",
                FIXED_MS
            ),
            Err(OpggError::Unavailable)
        );
        assert_eq!(
            normalize_upstream_detail(
                "{}",
                103,
                "ranked",
                "emerald_plus",
                "mid",
                "16.24",
                FIXED_MS
            ),
            Err(OpggError::Parse)
        );
        // ranked 详情无技能顺序 → 不可用（不缓存、不回退为静默空技能）。
        let no_skills =
            RAW_DETAIL_RANKED.replace("\"skill_masteries\":", "\"skill_masteries_disabled\":");
        assert_eq!(
            normalize_upstream_detail(
                &no_skills,
                103,
                "ranked",
                "emerald_plus",
                "mid",
                "16.24",
                FIXED_MS
            ),
            Err(OpggError::Unavailable)
        );
    }

    // ---------------- 客户端：缓存 / 失败回退 / 错误 ----------------

    fn fixture_http(
        requests: Arc<Mutex<Vec<String>>>,
        fail_all: Arc<Mutex<bool>>,
        broken: Arc<Mutex<bool>>,
    ) -> OpggHttp {
        Arc::new(move |url: &str| {
            requests.lock().unwrap().push(url.to_owned());
            if *fail_all.lock().unwrap() {
                return Err(OpggError::Network);
            }
            if *broken.lock().unwrap() {
                return Ok("not-json".to_owned());
            }
            if url.ends_with("/ranked/versions") {
                return Ok(r#"{"data":["16.24","16.23"]}"#.to_owned());
            }
            if url.contains("/champions/ranked?tier=emerald_plus") {
                return Ok(RAW_RANKED.to_owned());
            }
            if url.contains("/champions/ranked/103/mid") {
                return Ok(RAW_DETAIL_RANKED.to_owned());
            }
            Err(OpggError::Network)
        })
    }

    #[test]
    fn client_fetches_live_and_serves_fresh_cache() {
        let cache = temp_cache("fresh");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let broken = Arc::new(Mutex::new(false));
        let client = OpggClient::with_http(
            "https://og.test",
            Some(cache.clone()),
            fixture_http(requests.clone(), fail.clone(), broken.clone()),
        );

        let first = client
            .fetch_list("ranked", "emerald_plus", false)
            .expect("live list");
        assert!(first.is_live());
        assert!(!first.from_cache && !first.stale && first.stale_error.is_none());
        assert_eq!(first.version, "16.24");
        assert_eq!(first.data.items.len(), 9);
        assert!(first.fetched_at_ms > 0);
        assert_eq!(first.fetched_local.len(), 11);
        {
            let log = requests.lock().unwrap();
            assert_eq!(log.len(), 2, "版本发现 + 榜单各一次");
            assert_eq!(log[0], "https://og.test/api/kr/champions/ranked/versions");
            assert_eq!(
                log[1],
                "https://og.test/api/kr/champions/ranked?tier=emerald_plus&version=16.24"
            );
        }
        // 缓存落盘。
        assert!(cache.join("list-ranked-emerald_plus.json").exists());

        // 30 分钟内再取：直接命中缓存，不再发请求。
        let second = client
            .fetch_list("ranked", "emerald_plus", false)
            .expect("cached list");
        assert!(second.from_cache && !second.stale && second.stale_error.is_none());
        assert_eq!(second.version, "16.24");
        assert_eq!(second.data.items.len(), 9);
        assert_eq!(second.fetched_at_ms, first.fetched_at_ms);
        assert_eq!(requests.lock().unwrap().len(), 2);

        // 刷新（force）：重新走网络。
        let forced = client
            .fetch_list("ranked", "emerald_plus", true)
            .expect("forced list");
        assert!(forced.is_live());
        assert_eq!(requests.lock().unwrap().len(), 4);

        // 详情：实时 → 缓存 → 刷新。
        let detail = client
            .fetch_detail(103, "ranked", "emerald_plus", "mid", false)
            .expect("live detail");
        assert!(detail.is_live());
        assert_eq!(detail.data.champion_id, 103);
        assert_eq!(detail.version, "16.24");
        assert_eq!(detail.data.skill_orders.len(), 4);
        let detail_cached = client
            .fetch_detail(103, "ranked", "emerald_plus", "mid", false)
            .expect("cached detail");
        assert!(detail_cached.from_cache && !detail_cached.stale);
        let detail_forced = client
            .fetch_detail(103, "ranked", "emerald_plus", "mid", true)
            .expect("forced detail");
        assert!(detail_forced.is_live());

        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn client_falls_back_to_timestamped_cache_on_network_failure() {
        let cache = temp_cache("stale");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let broken = Arc::new(Mutex::new(false));
        let client = OpggClient::with_http(
            "https://og.test",
            Some(cache.clone()),
            fixture_http(requests.clone(), fail.clone(), broken.clone()),
        );

        let live = client
            .fetch_list("ranked", "emerald_plus", false)
            .expect("seed list");
        let live_detail = client
            .fetch_detail(103, "ranked", "emerald_plus", "mid", false)
            .expect("seed detail");

        // 网络失败 + force：回退到真实缓存，保留原拉取时间与错误原因。
        *fail.lock().unwrap() = true;
        let stale = client
            .fetch_list("ranked", "emerald_plus", true)
            .expect("stale list");
        assert!(stale.from_cache && stale.stale);
        assert_eq!(stale.stale_error, Some(OpggError::Network));
        assert_eq!(stale.fetched_at_ms, live.fetched_at_ms);
        assert_eq!(stale.fetched_local, live.fetched_local);
        assert_eq!(stale.version, "16.24");
        assert_eq!(stale.data.items.len(), 9);

        let stale_detail = client
            .fetch_detail(103, "ranked", "emerald_plus", "mid", true)
            .expect("stale detail");
        assert!(stale_detail.from_cache && stale_detail.stale);
        assert_eq!(stale_detail.stale_error, Some(OpggError::Network));
        assert_eq!(stale_detail.fetched_at_ms, live_detail.fetched_at_ms);
        assert_eq!(stale_detail.data.champion_id, 103);

        // 上游返回坏 JSON：同样回退旧缓存并标 Parse 原因。
        *fail.lock().unwrap() = false;
        *broken.lock().unwrap() = true;
        let broken_fallback = client
            .fetch_list("ranked", "emerald_plus", true)
            .expect("fallback");
        assert!(broken_fallback.from_cache && broken_fallback.stale);
        assert_eq!(broken_fallback.stale_error, Some(OpggError::Parse));

        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn client_without_cache_returns_error_for_retry() {
        let cache = temp_cache("empty");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(true));
        let broken = Arc::new(Mutex::new(false));
        let client = OpggClient::with_http(
            "https://og.test",
            Some(cache.clone()),
            fixture_http(requests.clone(), fail.clone(), broken.clone()),
        );
        assert_eq!(
            client.fetch_list("ranked", "emerald_plus", false).err(),
            Some(OpggError::Network)
        );
        assert_eq!(
            client
                .fetch_detail(103, "ranked", "emerald_plus", "mid", false)
                .err(),
            Some(OpggError::Network)
        );
        // 无缓存时坏 JSON 直接报 Parse。
        *fail.lock().unwrap() = false;
        *broken.lock().unwrap() = true;
        assert_eq!(
            client.fetch_list("ranked", "emerald_plus", false).err(),
            Some(OpggError::Parse)
        );
        // 非法查询不发请求。
        let before = requests.lock().unwrap().len();
        assert_eq!(
            client.fetch_list("bogus", "all", false).err(),
            Some(OpggError::Unsupported)
        );
        assert_eq!(
            client
                .fetch_detail(103, "ranked", "all", "mid", false)
                .err(),
            Some(OpggError::Unsupported)
        );
        assert_eq!(requests.lock().unwrap().len(), before);
        let _ = std::fs::remove_dir_all(&cache);
    }

    #[test]
    fn versions_endpoint_and_time_helpers() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let fail = Arc::new(Mutex::new(false));
        let broken = Arc::new(Mutex::new(false));
        let client = OpggClient::with_http(
            "https://og.test",
            None,
            fixture_http(requests.clone(), fail, broken),
        );
        assert_eq!(
            client.fetch_versions("ranked"),
            Ok(vec!["16.24".to_owned(), "16.23".to_owned()])
        );
        assert_eq!(
            client.fetch_latest_version("ranked"),
            Ok("16.24".to_owned())
        );
        assert_eq!(
            client.fetch_latest_version("bogus"),
            Err(OpggError::Unsupported)
        );

        assert_eq!(format_iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso_utc(FIXED_MS), "2023-11-14T22:13:20Z");
        let local = format_local_time(FIXED_MS);
        assert_eq!(local.len(), 11, "MM-DD HH:MM: {local}");
        assert!(local.contains(':'));
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2024, 2, 29), 19_782);
    }

    /// 只读真实联网冒烟（默认忽略；手动 cargo test -p rp-client --lib opgg -- --ignored 运行）。
    #[test]
    #[ignore = "只读真实 OP.GG 联网冒烟，需网络；默认单测不联网"]
    fn live_upstream_smoke_read_only() {
        let client = OpggClient::new(None);
        let versions = client.fetch_versions("ranked").expect("versions");
        assert!(!versions.is_empty());
        let latest = versions[0].clone();
        assert!(valid_version(&latest), "version {latest}");

        let ranked = client
            .fetch_list("ranked", "emerald_plus", true)
            .expect("live ranked list");
        assert!(ranked.is_live());
        assert_eq!(ranked.version, latest, "ranked list 应使用实际最新版本");
        assert!(
            ranked.data.items.len() > 100,
            "items {}",
            ranked.data.items.len()
        );

        let aram = client
            .fetch_list("aram", "all", true)
            .expect("live aram list");
        assert_eq!(aram.version, latest);
        assert!(aram.data.items.len() > 100);

        let arena = client
            .fetch_list("arena", "all", true)
            .expect("live arena list");
        assert_eq!(arena.version, latest);
        assert!(arena.data.items.len() > 100);

        let ranked_detail = client
            .fetch_detail(103, "ranked", "emerald_plus", "mid", true)
            .expect("live ranked detail");
        assert_eq!(ranked_detail.version, latest);
        assert_eq!(ranked_detail.data.champion_id, 103);
        assert!(!ranked_detail.data.skill_orders.is_empty());
        assert!(!ranked_detail.data.core_items.is_empty());

        let aram_detail = client
            .fetch_detail(103, "aram", "all", "none", true)
            .expect("live aram detail");
        assert_eq!(aram_detail.version, latest);
        assert!(!aram_detail.data.skill_orders.is_empty());

        let arena_detail = client
            .fetch_detail(103, "arena", "all", "none", true)
            .expect("live arena detail");
        assert_eq!(arena_detail.version, latest);
        assert!(!arena_detail.data.skill_orders.is_empty());
        assert!(arena_detail.data.stats.win_rate.is_none());
        eprintln!(
            "live smoke ok version={latest} ranked={} aram={} arena={}",
            ranked.data.items.len(),
            aram.data.items.len(),
            arena.data.items.len()
        );
    }
}
