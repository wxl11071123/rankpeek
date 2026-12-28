//! 海斗榜单页的数据加载与查询（只读本地自采数据包）。
//!
//! 数据来源：旧版 RankPeek 的"海斗自采数据包"（`<dataRoot>/hextech/aramgg/`），
//! 由 `rp-business` 解析与查询，本模块只负责：
//! - 后台线程加载数据包（不阻塞界面）；
//! - 保存榜单页的 UI 状态（标签页/排序/搜索/展示条数）；
//! - 把查询结果整理成界面直接可用的行（含英雄 id → 名称映射）。
//!
//! 约束：只读旧数据根，不写用户目录；界面不联网、不直接访问 LCU。

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use eframe::egui::{self, Color32};
use rp_business::hextech::{
    parse_definitions_value, parse_global_stats_value, AugmentBoardRow, Bundle, BundleCounts,
    BundleState, BundleStore, ChampionBoardRow, HextechQuery, LoadedBundle,
};
use rp_business::paths::BusinessPaths;

use crate::champions;
use crate::i18n::Lang;
use crate::theme::Palette;

/// 数据根覆盖环境变量（与 rp-business 保持一致，便于验收用测试根）。
pub const DATA_ROOT_ENV: &str = "RANKPEEK_LOCAL_DATA_ROOT";

/// 已加载的海斗数据包 + 数据源诊断信息。
#[derive(Debug)]
pub struct ArenaData {
    /// 只读查询接口。
    pub query: HextechQuery,
    /// 数据版本（如 16.21.6）。
    pub version: String,
    /// 全局榜数据日期（数据包字段）。
    pub stats_date: Option<String>,
    /// 数据包条数。
    pub counts: BundleCounts,
    /// 下载状态机（bundle-state.json）。
    pub state: BundleState,
    /// 数据根目录。
    pub data_root: PathBuf,
    /// 解析告警（非致命）。
    pub warnings: Vec<String>,
    /// 加载时间（Unix 毫秒）。
    pub loaded_at_unix_ms: u64,
    /// 数据可能过期（下载失败或已到检查时间）。
    pub stale: bool,
    /// 已到数据包的检查时间（本地数据仍可用，只是提示）。
    pub overdue: bool,
}

/// 强化榜摘要行（首页卡片等轻量展示用）。
#[derive(Debug, Clone, PartialEq)]
pub struct AugmentPreview {
    /// 强化 id。
    pub augment_id: u64,
    /// 显示名。
    pub name: String,
    /// 稀有度（0/1/2）。
    pub rarity: Option<u8>,
    /// 胜率（0~1）。
    pub win_rate: f64,
}

impl ArenaData {
    /// 数据包是否可用。
    pub fn is_available(&self) -> bool {
        self.query.is_available()
    }

    /// 英雄常用名；缺失时回退 `英雄 #id`。
    pub fn champion_name(&self, champion_id: u64) -> String {
        champions::display_name(champion_id)
    }

    /// 英雄称号（用于 tooltip）。
    pub fn champion_title(&self, champion_id: u64) -> Option<&str> {
        champions::title(champion_id)
    }
}

/// 数据包加载状态。
#[derive(Debug)]
pub enum ArenaLoad {
    /// 后台加载中。
    Loading,
    /// 加载完成（数据包可能不可用，通过 `is_available` 区分）。
    Ready(Box<ArenaData>),
    /// 加载线程异常。
    Failed(String),
}

/// 海斗榜单的标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArenaTab {
    /// 强化榜。
    Augments,
    /// 英雄榜。
    Champions,
}

/// 强化榜排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AugmentSort {
    /// 按胜率降序。
    WinRate,
    /// 按选取率降序。
    PickRate,
    /// 按胜率名次升序。
    WinRank,
}

/// 英雄榜排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChampionSort {
    /// 按胜率降序。
    WinRate,
    /// 按选取率降序。
    PickRate,
    /// 按名次升序。
    Rank,
}

/// 首页用的海斗数据轻量摘要（只解析 definitions/global-stats + 版本/状态，不加载英雄与矩阵）。
///
/// 目的：启动时只保留小体积摘要，完整榜单/英雄/矩阵数据在首次打开海斗榜单页时才加载，
/// 降低局外常驻内存；首页「海斗强化」卡片仍显示版本/数据日期/top3 强化。
#[derive(Debug, Clone)]
pub struct ArenaSummary {
    /// 数据版本（如 16.21.6）。
    pub version: String,
    /// 全局榜数据日期。
    pub stats_date: Option<String>,
    /// 上次成功下载时间（ISO）。
    pub updated_at: Option<String>,
    /// 数据包条数（来自 bundle-state）。
    pub counts: BundleCounts,
    /// 胜率 top N 强化（首页卡片）。
    pub top_augments: Vec<AugmentPreview>,
    /// 数据根目录。
    pub data_root: PathBuf,
    /// 数据可能过期（下载失败或已到检查时间）。
    pub stale: bool,
    /// 非致命告警（缺文件/解析失败）。
    pub warnings: Vec<String>,
    /// 加载时间（Unix 毫秒）。
    pub loaded_at_unix_ms: u64,
}

/// 轻量摘要加载状态。
#[derive(Debug)]
pub enum ArenaSummaryLoad {
    /// 后台加载中。
    Loading,
    /// 加载完成（即使数据包不完整也返回，由 warnings/top_augments 体现）。
    Ready(Box<ArenaSummary>),
    /// 加载线程异常。
    Failed(String),
}

/// 榜单页 UI 状态（跨帧保存在 App 里）。
pub struct ArenaUiState {
    /// 首页摘要加载状态。
    pub summary: ArenaSummaryLoad,
    /// 完整榜单加载状态（首次打开海斗榜单页时才开始加载）。
    pub full: ArenaLoad,
    /// 当前标签页。
    pub tab: ArenaTab,
    /// 强化榜排序。
    pub augment_sort: AugmentSort,
    /// 英雄榜排序。
    pub champion_sort: ChampionSort,
    /// 强化搜索词。
    pub augment_search: String,
    /// 英雄搜索词。
    pub champion_search: String,
    /// 每次展示的最大行数（“显示更多”递增）。
    pub limit: usize,
    /// 英雄榜里点开详情的英雄 id。
    pub selected_champion: Option<u64>,
}

impl Default for ArenaUiState {
    fn default() -> Self {
        Self {
            summary: ArenaSummaryLoad::Loading,
            full: ArenaLoad::Loading,
            tab: ArenaTab::Augments,
            augment_sort: AugmentSort::WinRate,
            champion_sort: ChampionSort::Rank,
            augment_search: String::new(),
            champion_search: String::new(),
            limit: 100,
            selected_champion: None,
        }
    }
}

/// 在后台线程加载本地海斗数据包，返回结果接收端；加载完成后请求一次重绘。
pub fn start_loader(ctx: egui::Context) -> Receiver<ArenaLoad> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("rp-arena-loader".to_owned())
        .spawn(move || {
            let result = match catch_unwind(AssertUnwindSafe(load_blocking)) {
                Ok(load) => load,
                Err(_) => ArenaLoad::Failed("海斗数据加载线程异常退出（详见调试日志）".to_owned()),
            };
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    rx
}

/// 在后台线程加载轻量摘要（启动时调用，内存占用远小于完整数据包）。
pub fn start_summary_loader(ctx: egui::Context) -> Receiver<ArenaSummaryLoad> {
    let (tx, rx) = mpsc::channel();
    let _ = thread::Builder::new()
        .name("rp-arena-summary".to_owned())
        .spawn(move || {
            let result = match catch_unwind(AssertUnwindSafe(load_summary_blocking)) {
                Ok(load) => load,
                Err(_) => {
                    ArenaSummaryLoad::Failed("海斗摘要加载线程异常退出（详见调试日志）".to_owned())
                }
            };
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    rx
}

/// 同步加载轻量摘要（后台线程内执行；只读磁盘，不联网）。
pub fn load_summary_blocking() -> ArenaSummaryLoad {
    load_summary_from(&resolve_data_root())
}

/// 从指定数据根加载轻量摘要（测试/验收用）。
///
/// 只读 `data-version.txt`、`definitions.json`、`global-stats.json`、`bundle-state.json`；
/// **不读** `champions.json` 与 `matrix/*.json`（这两块是完整加载的主要内存来源）。
pub fn load_summary_from(root: &Path) -> ArenaSummaryLoad {
    let paths = BusinessPaths::new(root.to_path_buf());
    let bundle_dir = paths.hextech_bundle_dir();
    let store = BundleStore::new(bundle_dir.clone());
    let state = store.load_state();
    let mut warnings = Vec::new();
    let version = match std::fs::read_to_string(store.version_path()) {
        Ok(raw) => raw.trim().to_owned(),
        Err(error) => {
            warnings.push(format!("缺少 data-version.txt: {error}"));
            state.local_version.clone().unwrap_or_default()
        }
    };
    let definitions = match std::fs::read_to_string(bundle_dir.join("definitions.json")) {
        Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(value) => parse_definitions_value(&value),
            Err(error) => {
                warnings.push(format!("definitions.json 解析失败: {error}"));
                Default::default()
            }
        },
        Err(error) => {
            warnings.push(format!("缺少 definitions.json: {error}"));
            Default::default()
        }
    };
    let (global_stats, stats_date) =
        match std::fs::read_to_string(bundle_dir.join("global-stats.json")) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(value) => parse_global_stats_value(&value),
                Err(error) => {
                    warnings.push(format!("global-stats.json 解析失败: {error}"));
                    (Vec::new(), None)
                }
            },
            Err(error) => {
                warnings.push(format!("缺少 global-stats.json: {error}"));
                (Vec::new(), None)
            }
        };
    // 用 definitions + global-stats 组成“轻量 Bundle”，只为了复用 rp-business 的榜单排序口径；
    // champion_stats/champion_ids/matrices 留空，不占内存。
    let bundle = Bundle {
        version: version.clone(),
        stats_date: stats_date.clone(),
        definitions,
        global_stats,
        champion_stats: Vec::new(),
        champion_ids: Vec::new(),
        matrices: std::collections::BTreeMap::new(),
    };
    let query = HextechQuery::from_bundle(bundle);
    let top_augments = query
        .augment_board()
        .into_iter()
        .take(3)
        .map(|row| AugmentPreview {
            augment_id: row.augment_id,
            name: row.name,
            rarity: row.rarity,
            win_rate: row.win_rate,
        })
        .collect();
    let now = rp_core::now_unix_ms();
    let overdue = state.next_check_at > 0 && (now as i64) > state.next_check_at;
    let stale = state.failure_count > 0 || overdue;
    ArenaSummaryLoad::Ready(Box::new(ArenaSummary {
        version,
        stats_date,
        updated_at: state.updated_at.clone(),
        counts: BundleCounts {
            definitions: state.definitions,
            global_stats: state.global_stats,
            matrices: state.matrices,
        },
        top_augments,
        data_root: root.to_path_buf(),
        stale,
        warnings,
        loaded_at_unix_ms: now,
    }))
}

/// 同步加载（后台线程内执行；只读磁盘，不联网）。
pub fn load_blocking() -> ArenaLoad {
    let root = resolve_data_root();
    let paths = BusinessPaths::new(root.clone());
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let state = store.load_state();
    let (query, warnings, version, stats_date, counts) = match store.load() {
        Ok(LoadedBundle { bundle, warnings }) => {
            let version = bundle.version.clone();
            let stats_date = bundle.stats_date.clone();
            let counts = bundle.counts();
            (
                HextechQuery::from_bundle(bundle),
                warnings,
                version,
                stats_date,
                counts,
            )
        }
        Err(error) => {
            let warnings = vec![format!("数据包不可用: {error}")];
            let version = state.local_version.clone().unwrap_or_default();
            (
                HextechQuery::from_optional(None, warnings.clone()),
                warnings,
                version,
                None,
                BundleCounts::default(),
            )
        }
    };
    let now = rp_core::now_unix_ms();
    let overdue = state.next_check_at > 0 && (now as i64) > state.next_check_at;
    let stale = state.failure_count > 0 || overdue;
    ArenaLoad::Ready(Box::new(ArenaData {
        query,
        version,
        stats_date,
        counts,
        state,
        data_root: root,
        warnings,
        loaded_at_unix_ms: now,
        stale,
        overdue,
    }))
}

/// 解析数据根：环境变量 > 旧版 `~/.rankpeek`（存在海斗包时）> rp-business 默认规则。
pub fn resolve_data_root() -> PathBuf {
    if let Some(root) = std::env::var_os(DATA_ROOT_ENV) {
        if !root.is_empty() {
            return PathBuf::from(root);
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let legacy = PathBuf::from(home).join(".rankpeek");
        if legacy.join("hextech").join("aramgg").is_dir() {
            return legacy;
        }
    }
    BusinessPaths::default_root()
}

/// 过滤并排序后的强化榜。
pub fn augment_rows(data: &ArenaData, search: &str, sort: AugmentSort) -> Vec<AugmentBoardRow> {
    let search = search.trim().to_lowercase();
    let mut rows: Vec<AugmentBoardRow> = data
        .query
        .augment_board()
        .into_iter()
        .filter(|row| {
            search.is_empty()
                || row.name.to_lowercase().contains(&search)
                || row.augment_id.to_string().contains(&search)
        })
        .collect();
    match sort {
        AugmentSort::WinRate => rows.sort_by(|left, right| {
            right
                .win_rate
                .partial_cmp(&left.win_rate)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(left.win_rank.cmp(&right.win_rank))
        }),
        AugmentSort::PickRate => rows.sort_by(|left, right| {
            right
                .pick_rate
                .partial_cmp(&left.pick_rate)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(left.pick_rank.cmp(&right.pick_rank))
        }),
        AugmentSort::WinRank => rows.sort_by_key(|row| row.win_rank),
    }
    rows
}

/// 过滤并排序后的英雄榜。
pub fn champion_rows(data: &ArenaData, search: &str, sort: ChampionSort) -> Vec<ChampionBoardRow> {
    let search = search.trim().to_lowercase();
    let mut rows: Vec<ChampionBoardRow> = data
        .query
        .champion_board()
        .into_iter()
        .filter(|row| {
            if search.is_empty() {
                return true;
            }
            if row.champion_id.to_string().contains(&search) {
                return true;
            }
            let name = champions::name(row.champion_id).unwrap_or_default();
            let title = champions::title(row.champion_id).unwrap_or_default();
            name.to_lowercase().contains(&search) || title.to_lowercase().contains(&search)
        })
        .collect();
    match sort {
        ChampionSort::WinRate => rows.sort_by(|left, right| {
            right
                .win_rate
                .partial_cmp(&left.win_rate)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(rank_key(left.win_rank).cmp(&rank_key(right.win_rank)))
        }),
        ChampionSort::PickRate => rows.sort_by(|left, right| {
            right
                .pick_rate
                .partial_cmp(&left.pick_rate)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(rank_key(left.win_rank).cmp(&rank_key(right.win_rank)))
        }),
        ChampionSort::Rank => rows.sort_by_key(|row| rank_key(row.win_rank)),
    }
    rows
}

fn rank_key(rank: i64) -> i64 {
    if rank <= 0 {
        i64::MAX
    } else {
        rank
    }
}

/// 百分比文案；样本不足（None）显示 “—”，不当 0。
pub fn format_percent(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{:.1}%", value * 100.0),
        None => "—".to_owned(),
    }
}

/// 榜单行的百分比（0 视为缺值，显示 “—”）。
pub fn format_rate(value: f64) -> String {
    if value > 0.0 {
        format!("{:.1}%", value * 100.0)
    } else {
        "—".to_owned()
    }
}

/// 名次变化文案（数据包字段，0 表示无变化/缺失）。
pub fn format_rank_change(change: i32) -> String {
    match change {
        0 => "—".to_owned(),
        value if value > 0 => format!("+{value}"),
        value => value.to_string(),
    }
}

/// 稀有度文案：0 银 / 1 金 / 2 棱彩。
pub fn rarity_label(lang: Lang, rarity: Option<u8>) -> &'static str {
    match (lang, rarity) {
        (Lang::Zh, Some(0)) => "银",
        (Lang::Zh, Some(1)) => "金",
        (Lang::Zh, Some(2)) => "棱彩",
        (Lang::En, Some(0)) => "Silver",
        (Lang::En, Some(1)) => "Gold",
        (Lang::En, Some(2)) => "Prismatic",
        _ => "—",
    }
}

/// 稀有度颜色。
pub fn rarity_color(palette: &Palette, rarity: Option<u8>) -> Color32 {
    match rarity {
        Some(0) => palette.text_secondary,
        Some(1) => palette.gold,
        Some(2) => palette.accent,
        _ => palette.text_tertiary,
    }
}

/// 数据包更新时间（ISO-8601 → 紧凑展示）。
pub fn short_iso(iso: &str) -> String {
    let text = iso.trim();
    if text.len() < 16 {
        return text.to_owned();
    }
    let mut out = String::with_capacity(20);
    for (index, ch) in text.chars().take(16).enumerate() {
        if index == 10 && ch == 'T' {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

/// 过期/离线原因（用于徽标 tooltip）。
pub fn stale_reason(lang: Lang, data: &ArenaData) -> Option<String> {
    if data.state.failure_count > 0 {
        return Some(match lang {
            Lang::Zh => format!(
                "上次检查失败 {} 次，继续使用本地数据",
                data.state.failure_count
            ),
            Lang::En => format!(
                "Last check failed {} time(s); local data is still used",
                data.state.failure_count
            ),
        });
    }
    if data.overdue {
        return Some(match lang {
            Lang::Zh => "已到数据包检查时间（界面不联网，仅提示）".to_owned(),
            Lang::En => "Bundle check is due (UI is offline; informational only)".to_owned(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rp_business::hextech::model::{
        AugmentDefinition, AugmentStat, Bundle, ChampionAugment, ChampionMatrix, ChampionStat,
    };

    fn fixture_data() -> ArenaData {
        let mut definitions = std::collections::BTreeMap::new();
        definitions.insert(
            1,
            AugmentDefinition {
                id: 1,
                name: Some("AugA".into()),
                display_name: Some("风语者的祝福".into()),
                description: Some("desc-a".into()),
                tooltip: None,
                rarity: 2,
                enabled: true,
                icon_small: None,
                icon_large: None,
            },
        );
        definitions.insert(
            2,
            AugmentDefinition {
                id: 2,
                name: Some("AugB".into()),
                display_name: Some("亮出你的剑".into()),
                description: None,
                tooltip: None,
                rarity: 1,
                enabled: true,
                icon_small: None,
                icon_large: None,
            },
        );
        definitions.insert(
            3,
            AugmentDefinition {
                id: 3,
                name: Some("AugC".into()),
                display_name: Some("蓝色屏障".into()),
                description: None,
                tooltip: None,
                rarity: 0,
                enabled: true,
                icon_small: None,
                icon_large: None,
            },
        );
        let stat = |id: u64, win: &str, pick: &str, rank: &str| AugmentStat {
            augment_id: id,
            tier: None,
            pick_rate: Some(pick.into()),
            win_rate: Some(win.into()),
            num_games: None,
            win_rank: Some(rank.into()),
            win_rank_delta: None,
            use_rank: None,
            use_rank_delta: None,
            source: None,
            region: None,
            best_champion_ids: None,
        };
        let global_stats = vec![
            stat(1, "0.5870", "0.0010", "1"),
            stat(2, "0.5800", "0.0040", "2"),
            stat(3, "0.5360", "0.0030", "3"),
        ];
        let champion_stats = vec![
            ChampionStat {
                champion_id: 157,
                win_rate: Some("0.5869".into()),
                pick_rate: Some("0.0119".into()),
                num_games: Some("178770".into()),
                rank: Some("1".into()),
                source: None,
                region: None,
            },
            ChampionStat {
                champion_id: 1,
                win_rate: Some("0.5000".into()),
                pick_rate: Some("0.0100".into()),
                num_games: None,
                rank: Some("2".into()),
                source: None,
                region: None,
            },
        ];
        let mut matrices = std::collections::BTreeMap::new();
        matrices.insert(
            157,
            ChampionMatrix {
                champion_id: 157,
                patch: Some("16.21".to_owned()),
                data_date: Some("2026-10-27".to_owned()),
                source: Some("rankpeek-self".to_owned()),
                region: Some("CN".to_owned()),
                augments: vec![ChampionAugment {
                    augment_id: 1,
                    tier: Some("1".to_owned()),
                    rank: Some("1".to_owned()),
                    total: None,
                    pick_rate: Some("0.1200".to_owned()),
                    win_rate: Some("0.6100".to_owned()),
                    num_games: Some("1234".to_owned()),
                    win_rate_source: None,
                    win_rate_region: Some("CN".to_owned()),
                }],
            },
        );
        let bundle = Bundle {
            version: "16.21.6".to_owned(),
            stats_date: Some("2026-10-27".to_owned()),
            definitions,
            global_stats,
            champion_stats,
            champion_ids: vec![157, 1],
            matrices,
        };
        ArenaData {
            query: HextechQuery::from_bundle(bundle),
            version: "16.21.6".to_owned(),
            stats_date: Some("2026-10-27".to_owned()),
            counts: BundleCounts {
                definitions: 3,
                global_stats: 3,
                matrices: 0,
            },
            state: BundleState::default(),
            data_root: PathBuf::from("C:/test-root"),
            warnings: Vec::new(),
            loaded_at_unix_ms: 0,
            stale: false,
            overdue: false,
        }
    }

    #[test]
    fn augment_rows_filter_and_sort() {
        let data = fixture_data();
        let all = augment_rows(&data, "", AugmentSort::WinRate);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].name, "风语者的祝福");
        assert_eq!(all[1].name, "亮出你的剑");
        let filtered = augment_rows(&data, "剑", AugmentSort::WinRate);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].augment_id, 2);
        let by_pick = augment_rows(&data, "", AugmentSort::PickRate);
        assert_eq!(by_pick[0].augment_id, 2);
        let by_id = augment_rows(&data, "3", AugmentSort::WinRank);
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].augment_id, 3);
    }

    #[test]
    fn champion_rows_filter_by_name_and_id() {
        let data = fixture_data();
        let all = champion_rows(&data, "", ChampionSort::Rank);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].champion_id, 157);
        let by_name = champion_rows(&data, "亚索", ChampionSort::WinRate);
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].champion_id, 157);
        let by_title = champion_rows(&data, "黑暗之女", ChampionSort::Rank);
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].champion_id, 1);
        let by_id = champion_rows(&data, "157", ChampionSort::Rank);
        assert_eq!(by_id.len(), 1);
        assert_eq!(data.champion_name(157), "亚索");
        assert_eq!(data.champion_name(999), "英雄 #999");
    }

    #[test]
    fn summary_loader_reads_lightweight_bundle() {
        let fixture =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../rp-business/tests/fixtures/legacy");
        if !fixture.join("definitions.json").is_file() {
            eprintln!("skip: rp-business legacy fixtures not found");
            return;
        }
        let root = std::env::temp_dir().join(format!(
            "rp-arena-summary-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        let bundle_dir = root.join("hextech").join("aramgg");
        std::fs::create_dir_all(&bundle_dir).expect("create fixture dir");
        for name in [
            "definitions.json",
            "global-stats.json",
            "data-version.txt",
            "bundle-state.json",
        ] {
            std::fs::copy(fixture.join(name), bundle_dir.join(name)).expect("copy fixture");
        }
        match load_summary_from(&root) {
            ArenaSummaryLoad::Ready(data) => {
                assert_eq!(data.version, "16.21.6");
                assert!(data.stats_date.is_some(), "应解析出数据日期");
                assert!(!data.top_augments.is_empty(), "应产出首页 top 强化");
                assert!(data.top_augments.len() <= 3);
                assert!(data.counts.definitions > 0);
                assert!(data.counts.global_stats > 0);
                assert!(!data.stale || data.counts.definitions > 0);
                assert!(data.warnings.is_empty(), "warnings: {:?}", data.warnings);
            }
            ArenaSummaryLoad::Failed(error) => panic!("摘要加载失败: {error}"),
            ArenaSummaryLoad::Loading => panic!("load_summary_from 不应返回 Loading"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn champion_detail_and_best_augments() {
        let data = fixture_data();
        let detail = data
            .query
            .champion_detail(157)
            .expect("fixture matrix must parse");
        assert_eq!(detail.champion_id, 157);
        assert_eq!(detail.augments.len(), 1);
        assert_eq!(detail.augments[0].name, "风语者的祝福");
        assert_eq!(detail.augments[0].tier.as_deref(), Some("1"));
        let best = data.query.best_augments(157, 3);
        assert_eq!(best.len(), 1);
        assert_eq!(best[0].augment_id, 1);
        // 榜单里有该英雄但数据包没有矩阵时，详情存在但强化为空；完全未知的英雄返回 None。
        let no_matrix = data.query.champion_detail(1).expect("champion stat exists");
        assert!(no_matrix.augments.is_empty());
        assert!(data.query.champion_detail(999).is_none());
    }

    #[test]
    fn formatting_helpers() {
        assert_eq!(format_percent(Some(0.587)), "58.7%");
        assert_eq!(format_percent(None), "—");
        assert_eq!(format_rate(0.0), "—");
        assert_eq!(format_rate(0.5869), "58.7%");
        assert_eq!(format_rank_change(0), "—");
        assert_eq!(format_rank_change(2), "+2");
        assert_eq!(format_rank_change(-3), "-3");
        assert_eq!(short_iso("2026-10-27T13:54:07.445Z"), "2026-10-27 13:54");
        assert_eq!(rarity_label(Lang::Zh, Some(2)), "棱彩");
        assert_eq!(rarity_label(Lang::En, Some(1)), "Gold");
    }
}
