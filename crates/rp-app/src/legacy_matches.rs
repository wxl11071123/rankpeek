//! 战绩页数据源：只读旧版 SQLite 用户库（`rankpeek.db`）里的本地战绩缓存。
//!
//! 边界：数据库读写归 `rp-store`（`LegacySqlite::open_copy/accounts/recent_matches`）；
//! 本模块只负责选择数据源路径、在后台线程加载、整理 UI 需要的摘要与错误状态。
//!
//! 只读保证：
//! - 旧库（含 `-wal`/`-shm`）先复制到新用户目录 `%LOCALAPPDATA%\RankPeek-Rust\legacy-cache`，
//!   再只读打开副本；绝不写旧库；
//! - 旧版进程运行中时也只是复制读取，不锁旧库、不 checkpoint。

use rp_store::legacy_sqlite::{AccountRow, LegacySqlite, MatchRecordRow};
use std::path::PathBuf;

/// 旧库路径覆盖环境变量（验收/测试用）。
pub const LEGACY_DB_ENV: &str = "RANKPEEK_LEGACY_DB";
/// 副本目录覆盖环境变量（默认新用户目录）。
pub const LEGACY_STAGING_ENV: &str = "RANKPEEK_LEGACY_STAGING";

/// 列表展示的最近对局数。
pub const RECENT_LIMIT: usize = 300;

/// 加载失败类型（决定界面空态/错误态文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchesErrorKind {
    /// 旧版数据库不存在（用户没装/没玩过旧版）。
    MissingDatabase,
    /// 数据库存在但打开/复制失败（被占用、损坏、权限）。
    OpenFailed,
    /// 表结构/查询失败（旧库版本过旧或数据异常）。
    QueryFailed,
}

impl MatchesErrorKind {
    /// 中文/英文错误标题。
    pub fn title(self, zh: bool) -> &'static str {
        match (self, zh) {
            (Self::MissingDatabase, true) => "未找到旧版战绩数据库",
            (Self::MissingDatabase, false) => "Legacy match database not found",
            (Self::OpenFailed, true) => "旧版战绩数据库无法读取",
            (Self::OpenFailed, false) => "Legacy match database cannot be read",
            (Self::QueryFailed, true) => "旧版战绩数据查询失败",
            (Self::QueryFailed, false) => "Legacy match data query failed",
        }
    }
}

/// 加载失败详情。
#[derive(Debug, Clone)]
pub struct MatchesError {
    /// 失败类型。
    pub kind: MatchesErrorKind,
    /// 详细错误（脱敏，仅路径/错误文本）。
    pub message: String,
    /// 旧库路径（展示用）。
    pub source_path: PathBuf,
}

/// 单局摘要（首页卡片等轻量展示用）。
#[derive(Debug, Clone, PartialEq)]
pub struct MatchSummary {
    /// 英雄 id（0 表示缺失）。
    pub champion_id: u64,
    /// 英雄名称（缺失回退 `英雄 #id`/—）。
    pub champion_name: String,
    /// 胜负（None 表示未知）。
    pub win: Option<bool>,
    /// KDA 文案。
    pub kda: String,
    /// 队列名称。
    pub queue: String,
    /// 对局时间（`YYYY-MM-DD HH:MM`，UTC）。
    pub time: String,
}

/// 战绩页数据。
#[derive(Debug, Clone)]
pub struct MatchesData {
    /// 旧库源路径。
    pub source_path: PathBuf,
    /// 实际读取的副本路径（只读打开）。
    pub copy_path: PathBuf,
    /// 旧库账号列表。
    pub accounts: Vec<AccountRow>,
    /// 当前选中的账号（无账号时为空）。
    pub account: Option<AccountRow>,
    /// 最近对局（按开始时间降序）。
    pub matches: Vec<MatchRecordRow>,
    /// 当前账号的战绩缓存总行数（无账号时为全库行数）。
    pub total_rows: u64,
    /// 旧库主文件字节数。
    pub db_bytes: u64,
    /// 旧库 -wal 字节数（0 表示无）。
    pub wal_bytes: u64,
    /// 加载时间（Unix 毫秒）。
    pub loaded_at_unix_ms: u64,
    /// 只读打开时的告警（如降级为 query_only）。
    pub warnings: Vec<String>,
}

impl MatchesData {
    /// 当前账号展示名（无账号时返回空）。
    pub fn account_display(&self) -> Option<String> {
        self.account.as_ref().map(|account| {
            account
                .display_name
                .clone()
                .or_else(|| account.game_name.clone())
                .or_else(|| account.summoner_name.clone())
                .unwrap_or_else(|| account.puuid.chars().take(8).collect())
        })
    }

    /// 当前列表里的胜/负场次（仅统计展示的最近 20 局）。
    pub fn recent_wins(&self) -> usize {
        self.matches
            .iter()
            .filter(|record| record.win == Some(1))
            .count()
    }

    /// 当前列表里的胜率（0~1；无对局为 None）。
    pub fn recent_win_rate(&self) -> Option<f64> {
        if self.matches.is_empty() {
            return None;
        }
        Some(self.recent_wins() as f64 / self.matches.len() as f64)
    }

    /// 最近一局的开始时间（Unix 毫秒）。
    pub fn latest_game_creation(&self) -> Option<i64> {
        self.matches
            .iter()
            .filter_map(|record| record.game_creation)
            .max()
    }

    /// 最近 `limit` 局摘要（首页卡片用）。
    pub fn recent_summaries(&self, limit: usize) -> Vec<MatchSummary> {
        self.matches
            .iter()
            .take(limit)
            .map(|record| {
                let champion_id = record.champion_id.unwrap_or(0).max(0) as u64;
                MatchSummary {
                    champion_id,
                    champion_name: if champion_id > 0 {
                        crate::champions::display_name(champion_id)
                    } else {
                        "—".to_owned()
                    },
                    win: record.win.map(|win| win == 1),
                    kda: kda_label(record),
                    queue: queue_label(record),
                    time: game_time_label(record.game_creation)
                        .trim_end_matches(" UTC")
                        .to_owned(),
                }
            })
            .collect()
    }
}

/// 战绩页加载状态。
#[derive(Debug)]
pub enum MatchesLoad {
    /// 后台加载中。
    Loading,
    /// 加载完成（可能无账号/无对局）。
    Ready(Box<MatchesData>),
    /// 加载失败（旧库缺失/无法读取/查询失败）。
    Failed(MatchesError),
}

/// 战绩页 UI 状态（跨帧保存在 App）。
pub struct MatchesUiState {
    /// 加载状态。
    pub load: MatchesLoad,
    pub refreshing: bool,
}

impl Default for MatchesUiState {
    fn default() -> Self {
        Self {
            load: MatchesLoad::Loading,
            refreshing: false,
        }
    }
}

/// Read a particular account from a legacy copy, or choose the legacy default offline.
pub fn load_for_account(puuid: Option<&str>) -> MatchesLoad {
    let source = resolve_legacy_db();
    let staging = resolve_staging_dir();
    let source_path = source.clone();
    if !source.is_file() {
        return MatchesLoad::Failed(MatchesError {
            kind: MatchesErrorKind::MissingDatabase,
            message: format!("未找到旧版数据库: {}", source.display()),
            source_path,
        });
    }
    let db_bytes = std::fs::metadata(&source)
        .map(|meta| meta.len())
        .unwrap_or(0);
    let wal_bytes = std::fs::metadata(PathBuf::from(format!("{}-wal", source.display())))
        .map(|meta| meta.len())
        .unwrap_or(0);
    let db = match LegacySqlite::open_copy(&source, &staging) {
        Ok(db) => db,
        Err(error) => {
            return MatchesLoad::Failed(MatchesError {
                kind: MatchesErrorKind::OpenFailed,
                message: error.to_string(),
                source_path,
            });
        }
    };
    let accounts = match db.accounts() {
        Ok(accounts) => accounts,
        Err(error) => {
            return MatchesLoad::Failed(MatchesError {
                kind: MatchesErrorKind::QueryFailed,
                message: format!("读取账号失败: {error}"),
                source_path,
            });
        }
    };
    let account = match puuid {
        Some(puuid) => accounts.iter().find(|account| account.puuid == puuid),
        None => accounts
            .iter()
            .find(|account| account.last_selected != 0)
            .or_else(|| accounts.first()),
    }
    .cloned();
    let account_puuid = puuid.or_else(|| account.as_ref().map(|account| account.puuid.as_str()));
    let matches = match db.recent_matches(account_puuid, RECENT_LIMIT) {
        Ok(matches) => matches,
        Err(error) => {
            return MatchesLoad::Failed(MatchesError {
                kind: MatchesErrorKind::QueryFailed,
                message: format!("读取最近战绩失败: {error}"),
                source_path,
            });
        }
    };
    let total_rows = match db.match_record_count(account_puuid) {
        Ok(total) => total,
        Err(error) => {
            return MatchesLoad::Failed(MatchesError {
                kind: MatchesErrorKind::QueryFailed,
                message: format!("统计战绩缓存失败: {error}"),
                source_path,
            });
        }
    };
    let copy_path = staging.join(
        source
            .file_name()
            .map(|name| name.to_owned())
            .unwrap_or_else(|| "rankpeek.db".into()),
    );
    MatchesLoad::Ready(Box::new(MatchesData {
        source_path,
        copy_path,
        accounts,
        account,
        matches,
        total_rows,
        db_bytes,
        wal_bytes,
        loaded_at_unix_ms: rp_core::now_unix_ms(),
        warnings: Vec::new(),
    }))
}

/// 旧库路径：环境变量 > `%APPDATA%\RankPeek\rankpeek.db`（旧版 Electron 用户数据）>
/// `%USERPROFILE%\.rankpeek\rankpeek.db`。
/// 便携模式：默认不读旧版用户数据（不回退 `%APPDATA%` / `~/.rankpeek`），除非显式设置 `RANKPEEK_LEGACY_DB`。
pub fn resolve_legacy_db() -> PathBuf {
    if let Some(path) = std::env::var_os(LEGACY_DB_ENV) {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    if crate::storage_bootstrap::is_portable() {
        return std::env::temp_dir()
            .join("RankPeek-Portable")
            .join("legacy-disabled")
            .join("rankpeek.db");
    }
    if let Some(app_data) = std::env::var_os("APPDATA") {
        if !app_data.is_empty() {
            return PathBuf::from(app_data).join("RankPeek").join("rankpeek.db");
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        return PathBuf::from(home).join(".rankpeek").join("rankpeek.db");
    }
    PathBuf::from("rankpeek.db")
}

/// 副本目录：环境变量 > `%LOCALAPPDATA%\RankPeek-Rust\legacy-cache`（新目录，不写旧数据）。
pub fn resolve_staging_dir() -> PathBuf {
    if let Some(path) = std::env::var_os(LEGACY_STAGING_ENV) {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    let local = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    local.join("RankPeek-Rust").join("legacy-cache")
}

/// 最近查询持久化路径覆盖（验收/测试用）。
pub const RECENT_LOOKUPS_ENV: &str = "RANKPEEK_RECENT_LOOKUPS_FILE";
/// 最近查询保留条数（旧版 SummonerView.vue: RECENT_LOOKUP_LIMIT = 7）。
pub const RECENT_LOOKUP_LIMIT: usize = 7;

/// 一条“最近查询”召唤师身份（字段与旧版 localStorage 持久化结构一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentLookup {
    /// 游戏名。
    #[serde(default)]
    pub game_name: String,
    /// 标签（tagLine）。
    #[serde(default)]
    pub tag_line: String,
    /// puuid（旧数据可能为空）。
    #[serde(default)]
    pub puuid: String,
    /// 头像图标 id。
    #[serde(default)]
    pub profile_icon_id: u32,
    /// 召唤师等级。
    #[serde(default)]
    pub summoner_level: u32,
    /// 召唤师 id。
    #[serde(default)]
    pub summoner_id: u64,
}

impl RecentLookup {
    /// 展示名：名称#TAG（无 TAG 时只有名称）。
    pub fn display_name(&self) -> String {
        if self.tag_line.is_empty() {
            self.game_name.clone()
        } else {
            format!("{}#{}", self.game_name, self.tag_line)
        }
    }

    /// 去重键：优先 puuid，其次小写名称。
    pub fn dedupe_key(&self) -> String {
        if !self.puuid.is_empty() {
            format!("puuid:{}", self.puuid)
        } else {
            format!("name:{}", self.display_name().trim().to_lowercase())
        }
    }

    /// 从查询文本构造（尚未拿到 LCU 身份时的占位）。
    pub fn from_query(query: &str) -> Self {
        match query.trim().split_once('#') {
            Some((name, tag)) => Self {
                game_name: name.trim().to_owned(),
                tag_line: tag.trim().to_owned(),
                ..Self::default()
            },
            None => Self {
                game_name: query.trim().to_owned(),
                ..Self::default()
            },
        }
    }
}

/// 查询历史文件结构（与旧版 localStorage rankpeek:summoner:recent-lookups 兼容）。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentLookupsFile {
    /// 最近一次查询名（旧版用于下次进入页面自动恢复）。
    #[serde(default)]
    pub last_lookup_name: String,
    /// 最近查询的召唤师列表（新→旧）。
    #[serde(default)]
    pub summoners: Vec<RecentLookup>,
}

impl RecentLookupsFile {
    /// 记录一次查询（去重 + 置顶 + 截断到上限），返回是否有变化。
    pub fn remember(&mut self, entry: RecentLookup) -> bool {
        if entry.game_name.trim().is_empty() {
            return false;
        }
        let key = entry.dedupe_key();
        let before = self.summoners.clone();
        self.summoners.retain(|item| item.dedupe_key() != key);
        self.summoners.insert(0, entry);
        self.summoners.truncate(RECENT_LOOKUP_LIMIT);
        self.last_lookup_name = self
            .summoners
            .first()
            .map(RecentLookup::display_name)
            .unwrap_or_default();
        self.summoners != before
    }

    /// 用 LCU 返回的真实身份更新同查询名的条目（补全 puuid/头像/等级）。
    pub fn enrich(&mut self, lookup: &RecentLookup) -> bool {
        let same = |item: &RecentLookup| {
            item.dedupe_key() == lookup.dedupe_key()
                || item
                    .display_name()
                    .eq_ignore_ascii_case(&lookup.display_name())
        };
        let Some(index) = self.summoners.iter().position(&same) else {
            return false;
        };
        if self.summoners[index] == *lookup {
            return false;
        }
        self.summoners[index] = lookup.clone();
        true
    }
}

/// 查询历史持久化存储（新数据根下的 JSON 文件，原子写）。
pub struct RecentLookupsStore {
    path: PathBuf,
}

impl RecentLookupsStore {
    /// 指定文件路径。
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 默认路径：环境变量 > LOCALAPPDATA 下 RankPeek-Rust/state/recent-lookups.json。
    pub fn default_path() -> PathBuf {
        if let Some(value) = std::env::var_os(RECENT_LOOKUPS_ENV) {
            if !value.is_empty() {
                return PathBuf::from(value);
            }
        }
        crate::settings_store::ui_data_root()
            .join("state")
            .join("recent-lookups.json")
    }

    /// 文件路径。
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// 读取（文件缺失/损坏时返回空历史，不阻塞页面）。
    pub fn load(&self) -> RecentLookupsFile {
        if self.path.exists() {
            // 文件存在：损坏时按空历史处理（不拿迁移数据覆盖用户最新状态）。
            if let Ok(raw) = std::fs::read_to_string(&self.path) {
                if let Ok(mut parsed) = serde_json::from_str::<RecentLookupsFile>(&raw) {
                    parsed.summoners.truncate(RECENT_LOOKUP_LIMIT);
                    if parsed.last_lookup_name.trim().is_empty() {
                        parsed.last_lookup_name = parsed
                            .summoners
                            .first()
                            .map(RecentLookup::display_name)
                            .unwrap_or_default();
                    }
                    return parsed;
                }
            }
            return RecentLookupsFile::default();
        }
        // 首次运行（新数据根还没有查询历史）：尝试从旧版迁移产物导入一次。
        self.import_from_migrated_settings().unwrap_or_default()
    }

    /// 尝试从 rp-store 迁移产物 settings/local-storage-settings.json 导入旧版查询历史。
    pub fn import_from_migrated_settings(&self) -> Option<RecentLookupsFile> {
        let settings_path = migrated_local_storage_settings_path()?;
        let text = std::fs::read_to_string(settings_path).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let recent = value
            .get("settings")?
            .get("ui")?
            .get("summoner")?
            .get("recentLookups")?;
        let mut file: RecentLookupsFile = serde_json::from_value(recent.clone()).ok()?;
        file.summoners.truncate(RECENT_LOOKUP_LIMIT);
        if file.last_lookup_name.trim().is_empty() {
            file.last_lookup_name = file
                .summoners
                .first()
                .map(RecentLookup::display_name)
                .unwrap_or_default();
        }
        Some(file)
    }

    /// 原子写（tmp + rename）；写失败返回错误字符串，不 panic。
    pub fn save(&self, file: &RecentLookupsFile) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let text = serde_json::to_string_pretty(file).map_err(|error| error.to_string())?;
        let temp = self.path.with_extension(format!(
            "tmp-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        std::fs::write(&temp, text).map_err(|error| error.to_string())?;
        match std::fs::rename(&temp, &self.path) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = std::fs::remove_file(&temp);
                Err(error.to_string())
            }
        }
    }
}

/// rp-store 迁移产物里的旧 Local Storage 设置文件路径。
/// 便携模式不导入任何旧版迁移产物（即使临时目录里残留旧 settings 文件）。
fn migrated_local_storage_settings_path() -> Option<PathBuf> {
    if crate::storage_bootstrap::is_portable() {
        return None;
    }
    if let Some(value) = std::env::var_os("RANKPEEK_MIGRATED_SETTINGS") {
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    let config = crate::storage_bootstrap::StorageConfig::from_env();
    let path = config
        .new_root
        .join("settings")
        .join("local-storage-settings.json");
    path.is_file().then_some(path)
}

/// 队列名称：旧库字段优先，缺失时按 queue id 回退常见映射。
pub fn queue_label(record: &MatchRecordRow) -> String {
    if let Some(name) = record.queue_name.as_deref() {
        if !name.trim().is_empty() {
            return name.to_owned();
        }
    }
    match record.queue_id {
        Some(420) => "单双排".to_owned(),
        Some(440) => "灵活排位".to_owned(),
        Some(450) => "极地大乱斗".to_owned(),
        Some(400) => "普通匹配".to_owned(),
        Some(430) => "匹配模式".to_owned(),
        Some(490) => "快速匹配".to_owned(),
        Some(2400) => "海克斯大乱斗".to_owned(),
        Some(1700) => "斗魂竞技场".to_owned(),
        Some(id) => format!("队列 {id}"),
        None => "—".to_owned(),
    }
}

/// 对局时长文案（秒 → `m:ss`）。
pub fn duration_label(seconds: Option<i64>) -> String {
    match seconds {
        Some(seconds) if seconds >= 0 => {
            format!("{}:{:02}", seconds / 60, seconds % 60)
        }
        _ => "—".to_owned(),
    }
}

/// KDA 文案（缺失显示 —）。
pub fn kda_label(record: &MatchRecordRow) -> String {
    match (record.kills, record.deaths, record.assists) {
        (Some(kills), Some(deaths), Some(assists)) => format!("{kills}/{deaths}/{assists}"),
        _ => "—".to_owned(),
    }
}

/// 对局开始时间（Unix 毫秒 → `YYYY-MM-DD HH:MM UTC`；无时间返回 —）。
pub fn game_time_label(game_creation_ms: Option<i64>) -> String {
    match game_creation_ms {
        Some(ms) if ms > 0 => format_unix_ms_utc(ms),
        _ => "—".to_owned(),
    }
}

/// Unix 毫秒 → `YYYY-MM-DD HH:MM UTC`（不引入时区/chrono 依赖）。
pub fn format_unix_ms_utc(ms: i64) -> String {
    let total_seconds = ms.div_euclid(1000);
    let days = total_seconds.div_euclid(86_400);
    let seconds_of_day = total_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// 公历日期（Howard Hinnant `civil_from_days`，以 1970-01-01 为 0）。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 环境变量相关测试串行执行（进程内 env 是全局的）。
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn record() -> MatchRecordRow {
        MatchRecordRow {
            id: 1,
            region: "HN1".to_owned(),
            match_id: "500961477736".to_owned(),
            account_puuid: "demo-puuid".to_owned(),
            queue_id: Some(2400),
            queue_name: Some("海克斯大乱斗".to_owned()),
            game_mode: Some("KIWI".to_owned()),
            game_version: Some("16.21".to_owned()),
            game_creation: Some(1_795_967_077_353),
            game_duration: Some(864),
            champion_id: Some(517),
            win: Some(1),
            kills: Some(4),
            deaths: Some(8),
            assists: Some(28),
            lane: Some("NONE".to_owned()),
            role: Some("SUPPORT".to_owned()),
            fetched_at: "2026-11-29T15:59:24.801Z".to_owned(),
            updated_at: "2026-11-29T15:59:24.801Z".to_owned(),
            gold_earned: None,
            total_damage_dealt_to_champions: None,
            team_kills: None,
        }
    }

    #[test]
    fn labels_for_queue_duration_kda_and_time() {
        let record = record();
        assert_eq!(queue_label(&record), "海克斯大乱斗");
        assert_eq!(duration_label(record.game_duration), "14:24");
        assert_eq!(duration_label(Some(59)), "0:59");
        assert_eq!(duration_label(None), "—");
        assert_eq!(kda_label(&record), "4/8/28");
        assert_eq!(
            game_time_label(Some(1_795_967_077_353)),
            "2026-11-29 15:44 UTC"
        );
        assert_eq!(game_time_label(None), "—");
        let mut fallback = record.clone();
        fallback.queue_name = None;
        assert_eq!(queue_label(&fallback), "海克斯大乱斗");
        fallback.queue_id = Some(420);
        assert_eq!(queue_label(&fallback), "单双排");
        fallback.queue_id = Some(9999);
        assert_eq!(queue_label(&fallback), "队列 9999");
    }

    #[test]
    fn win_rate_and_latest_game() {
        let mut data = MatchesData {
            source_path: PathBuf::from("C:/legacy/rankpeek.db"),
            copy_path: PathBuf::from("C:/staging/rankpeek.db"),
            accounts: Vec::new(),
            account: None,
            matches: vec![record(), {
                let mut loss = record();
                loss.win = Some(0);
                loss.game_creation = Some(1_795_900_000_000);
                loss
            }],
            total_rows: 368,
            db_bytes: 25_055_232,
            wal_bytes: 0,
            loaded_at_unix_ms: 0,
            warnings: Vec::new(),
        };
        assert_eq!(data.recent_wins(), 1);
        assert_eq!(data.recent_win_rate(), Some(0.5));
        assert_eq!(data.latest_game_creation(), Some(1_795_967_077_353));
        data.matches.clear();
        assert_eq!(data.recent_win_rate(), None);
        assert_eq!(data.latest_game_creation(), None);
    }

    #[test]
    fn recent_summaries_for_home_card() {
        let mut data = MatchesData {
            source_path: PathBuf::from("C:/legacy/rankpeek.db"),
            copy_path: PathBuf::from("C:/staging/rankpeek.db"),
            accounts: Vec::new(),
            account: None,
            matches: vec![record(), {
                let mut loss = record();
                loss.win = Some(0);
                loss.champion_id = Some(157);
                loss.game_creation = Some(1_795_900_000_000);
                loss
            }],
            total_rows: 368,
            db_bytes: 25_055_232,
            wal_bytes: 0,
            loaded_at_unix_ms: 0,
            warnings: Vec::new(),
        };
        let summaries = data.recent_summaries(2);
        assert_eq!(summaries.len(), 2);
        assert_eq!(summaries[0].champion_id, 517);
        assert_eq!(summaries[0].champion_name, "塞拉斯");
        assert_eq!(summaries[0].win, Some(true));
        assert_eq!(summaries[0].kda, "4/8/28");
        assert_eq!(summaries[0].queue, "海克斯大乱斗");
        assert_eq!(summaries[0].time, "2026-11-29 15:44");
        assert_eq!(summaries[1].champion_name, "亚索");
        assert_eq!(summaries[1].win, Some(false));
        assert_eq!(data.recent_summaries(0).len(), 0);
        data.matches.clear();
        assert!(data.recent_summaries(3).is_empty());
    }

    #[test]
    fn resolve_legacy_db_honors_env_override() {
        let _guard = ENV_LOCK.lock().expect("env lock");
        std::env::set_var(LEGACY_DB_ENV, "D:/tmp/override/rankpeek.db");
        assert_eq!(
            resolve_legacy_db(),
            PathBuf::from("D:/tmp/override/rankpeek.db")
        );
        std::env::remove_var(LEGACY_DB_ENV);
    }

    /// 用 test-profiles 副本跑完整加载链路（副本不存在时跳过）。
    #[test]
    fn load_blocking_reads_test_profiles_copy() {
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-profiles/legacy-db/rankpeek.db");
        if !source.is_file() {
            eprintln!(
                "skip: legacy db copy not found at {}（复制旧库副本后可跑）",
                source.display()
            );
            return;
        }
        let _guard = ENV_LOCK.lock().expect("env lock");
        let staging = std::env::temp_dir().join(format!(
            "rankpeek-ui-matches-test-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        std::env::set_var(LEGACY_DB_ENV, &source);
        std::env::set_var(LEGACY_STAGING_ENV, &staging);
        let load = load_for_account(None);
        std::env::remove_var(LEGACY_DB_ENV);
        std::env::remove_var(LEGACY_STAGING_ENV);
        match load {
            MatchesLoad::Ready(data) => {
                assert!(data.account.is_some(), "副本应能读到账号");
                assert!(!data.matches.is_empty(), "副本应有最近战绩");
                assert!(data.matches.len() <= RECENT_LIMIT);
                assert!(data.total_rows >= data.matches.len() as u64);
                let puuid = data
                    .account
                    .as_ref()
                    .map(|account| account.puuid.clone())
                    .unwrap_or_default();
                assert!(data
                    .matches
                    .iter()
                    .all(|record| record.account_puuid == puuid));
                assert!(data.copy_path.is_file(), "只读副本应落盘");
                assert!(data.recent_win_rate().is_some());
            }
            MatchesLoad::Failed(error) => {
                panic!(
                    "加载 test-profiles 副本失败: {:?} {}",
                    error.kind, error.message
                )
            }
            MatchesLoad::Loading => panic!("load_for_account 不应返回 Loading"),
        }
        let _ = std::fs::remove_dir_all(&staging);
    }

    #[test]
    fn recent_lookups_roundtrip_dedupe_and_limit() {
        let dir = std::env::temp_dir().join(format!(
            "rp-recent-lookups-test-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        let path = dir.join("recent-lookups.json");
        let store = RecentLookupsStore::at(&path);
        let mut file = RecentLookupsFile::default();
        for index in 0..9 {
            let entry = RecentLookup {
                game_name: format!("玩家{index}"),
                tag_line: format!("{index:04}"),
                puuid: format!("puuid-{index}"),
                ..RecentLookup::default()
            };
            file.remember(entry);
        }
        assert_eq!(file.summoners.len(), RECENT_LOOKUP_LIMIT);
        assert_eq!(file.summoners[0].display_name(), "玩家8#0008");
        assert_eq!(file.last_lookup_name, "玩家8#0008");
        // 重复记录同一 puuid 只保留一条并置顶。
        let duplicated = RecentLookup {
            game_name: "玩家5".to_owned(),
            tag_line: "0005".to_owned(),
            puuid: "puuid-5".to_owned(),
            profile_icon_id: 7244,
            summoner_level: 418,
            summoner_id: 1,
        };
        assert!(file.enrich(&duplicated));
        let enriched = file
            .summoners
            .iter()
            .find(|entry| entry.puuid == "puuid-5")
            .expect("puuid-5 entry");
        assert_eq!(enriched.profile_icon_id, 7244);
        assert_eq!(enriched.summoner_level, 418);
        store.save(&file).expect("save lookups");
        let loaded = store.load();
        assert_eq!(loaded, file);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_lookups_tolerate_corrupt_file() {
        let dir = std::env::temp_dir().join(format!(
            "rp-recent-lookups-corrupt-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("recent-lookups.json");
        std::fs::write(&path, b"{ not-json").unwrap();
        let store = RecentLookupsStore::at(&path);
        assert!(store.load().summoners.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_lookups_import_only_in_installed_build() {
        let _guard = ENV_LOCK.lock().expect("env lock");
        let dir = std::env::temp_dir().join(format!(
            "rp-recent-lookups-import-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("local-storage-settings.json");
        std::fs::write(
            &settings,
            r#"{
              "schemaVersion": 1,
              "settings": {
                "ui": {
                  "summoner": {
                    "recentLookups": {
                      "lastLookupName": "甲#0001",
                      "summoners": [
                        {"gameName": "甲", "tagLine": "0001", "puuid": "p1", "profileIconId": 1, "summonerLevel": 10, "summonerId": 2},
                        {"gameName": "乙", "tagLine": "0002", "puuid": "p2", "profileIconId": 2, "summonerLevel": 20, "summonerId": 3}
                      ]
                    }
                  }
                }
              }
            }"#,
        )
        .unwrap();
        std::env::set_var("RANKPEEK_MIGRATED_SETTINGS", &settings);
        let state = dir.join("state").join("recent-lookups.json");
        let store = RecentLookupsStore::at(&state);
        let file = store.load();
        std::env::remove_var("RANKPEEK_MIGRATED_SETTINGS");
        if cfg!(feature = "portable") {
            assert!(file.summoners.is_empty());
            assert!(file.last_lookup_name.is_empty());
            assert!(!state.exists());
        } else {
            assert_eq!(file.summoners.len(), 2);
            assert_eq!(file.last_lookup_name, "甲#0001");
            assert_eq!(file.summoners[0].display_name(), "甲#0001");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn portable_mode_ignores_old_db_and_migrated_settings() {
        let _guard = ENV_LOCK.lock().expect("env lock");
        let portable_env = crate::storage_bootstrap::PORTABLE_ENV;
        let previous_portable = std::env::var_os(portable_env);
        let previous_db = std::env::var_os(LEGACY_DB_ENV);
        let previous_migrated = std::env::var_os("RANKPEEK_MIGRATED_SETTINGS");
        let dir = std::env::temp_dir().join(format!(
            "rp-portable-ignore-old-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("local-storage-settings.json");
        std::fs::write(
            &settings,
            r#"{"schemaVersion":1,"settings":{"ui":{"summoner":{"recentLookups":{"lastLookupName":"旧#0001","summoners":[{"gameName":"旧","tagLine":"0001","puuid":"old-p1"}]}}}}}"#,
        )
        .unwrap();
        std::env::set_var(portable_env, "1");
        std::env::remove_var(LEGACY_DB_ENV);
        std::env::set_var("RANKPEEK_MIGRATED_SETTINGS", &settings);
        let db = resolve_legacy_db();
        let store = RecentLookupsStore::at(dir.join("state").join("recent-lookups.json"));
        let file = store.load();
        // 还原环境，避免影响并行测试。
        match previous_portable {
            Some(value) => std::env::set_var(portable_env, value),
            None => std::env::remove_var(portable_env),
        }
        match previous_db {
            Some(value) => std::env::set_var(LEGACY_DB_ENV, value),
            None => std::env::remove_var(LEGACY_DB_ENV),
        }
        match previous_migrated {
            Some(value) => std::env::set_var("RANKPEEK_MIGRATED_SETTINGS", value),
            None => std::env::remove_var("RANKPEEK_MIGRATED_SETTINGS"),
        }
        let db_text = db.to_string_lossy().replace('\\', "/");
        assert!(
            db_text.contains("RankPeek-Portable/legacy-disabled"),
            "便携模式默认旧库应指向临时禁用占位: {db_text}"
        );
        assert!(
            !db_text.contains(".rankpeek") && !db_text.contains("AppData/Roaming/RankPeek"),
            "便携模式不得回退真实旧用户数据目录: {db_text}"
        );
        assert!(
            file.summoners.is_empty(),
            "便携模式不得导入旧版迁移 settings 的查询记录"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_lookup_from_query_splits_name_and_tag() {
        let entry = RecentLookup::from_query("测试玩家甲#12345");
        assert_eq!(entry.game_name, "测试玩家甲");
        assert_eq!(entry.tag_line, "12345");
        let plain = RecentLookup::from_query("hello");
        assert_eq!(plain.game_name, "hello");
        assert!(plain.tag_line.is_empty());
    }
}
