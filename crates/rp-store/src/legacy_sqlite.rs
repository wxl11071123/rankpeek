//! 旧版 SQLite 用户库（better-sqlite3 写出的 rankpeek.db）的只读兼容读取与迁移复制。
//!
//! 旧版 schema 见 rankpeek-frontend/src/main/database/migrations.ts（v1→v5）。
//! 迁移目标沿用同一 schema（旧版可回退读取），另加 rp_* 迁移状态表。

use std::path::{Path, PathBuf};

use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::checksum::sha256_file;
use crate::error::{IoContext, Result, StoreError};

/// 旧版用户库里的业务表（迁移必须逐行复制）。
pub const USER_TABLES: &[&str] = &[
    "summoner_accounts",
    "match_records",
    "match_details",
    "ai_analysis_results",
];

/// 旧版 schema 管理表（复制版本记录）。
pub const SCHEMA_MIGRATIONS_TABLE: &str = "schema_migrations";

/// 新库 schema（等价旧版 v5，另加 rp_* 表；旧版 better-sqlite3 仍可读）。
pub const NEW_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS summoner_accounts (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  region TEXT NOT NULL,
  puuid TEXT NOT NULL,
  game_name TEXT,
  tag_line TEXT,
  summoner_name TEXT,
  display_name TEXT,
  profile_icon_id INTEGER,
  summoner_level INTEGER,
  last_selected INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(region, puuid)
);
CREATE INDEX IF NOT EXISTS idx_summoner_accounts_puuid ON summoner_accounts(puuid);
CREATE INDEX IF NOT EXISTS idx_summoner_accounts_last_selected ON summoner_accounts(last_selected);

CREATE TABLE IF NOT EXISTS match_records (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  region TEXT NOT NULL,
  match_id TEXT NOT NULL,
  account_puuid TEXT NOT NULL,
  queue_id INTEGER,
  queue_name TEXT,
  game_mode TEXT,
  game_version TEXT,
  game_creation INTEGER,
  game_duration INTEGER,
  champion_id INTEGER,
  win INTEGER,
  kills INTEGER,
  deaths INTEGER,
  assists INTEGER,
  lane TEXT,
  role TEXT,
  raw_summary_json TEXT NOT NULL,
  fetched_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  spell1_id INTEGER,
  spell2_id INTEGER,
  gold_earned INTEGER,
  total_damage_dealt_to_champions INTEGER,
  double_kills INTEGER,
  triple_kills INTEGER,
  quadra_kills INTEGER,
  penta_kills INTEGER,
  largest_killing_spree INTEGER,
  legendary_count INTEGER,
  perk0 INTEGER,
  player_augment1 INTEGER,
  player_augment2 INTEGER,
  player_augment3 INTEGER,
  player_augment4 INTEGER,
  UNIQUE(region, match_id, account_puuid)
);
CREATE INDEX IF NOT EXISTS idx_match_records_account_time ON match_records(account_puuid, game_creation DESC);
CREATE INDEX IF NOT EXISTS idx_match_records_match_id ON match_records(match_id);
CREATE INDEX IF NOT EXISTS idx_match_records_game_version ON match_records(game_version);
CREATE INDEX IF NOT EXISTS idx_match_records_account_retention ON match_records(account_puuid, COALESCE(game_creation, 0) DESC, id DESC);

CREATE TABLE IF NOT EXISTS match_details (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  region TEXT NOT NULL,
  match_id TEXT NOT NULL,
  raw_detail_json TEXT NOT NULL,
  normalized_detail_json TEXT,
  source TEXT,
  schema_version INTEGER NOT NULL DEFAULT 1,
  fetched_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE(region, match_id)
);
CREATE INDEX IF NOT EXISTS idx_match_details_match_id ON match_details(match_id);

CREATE TABLE IF NOT EXISTS ai_analysis_results (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  account_puuid TEXT NOT NULL,
  match_id TEXT,
  analysis_type TEXT NOT NULL,
  subject_key TEXT,
  game_version TEXT,
  model_name TEXT,
  prompt_version TEXT,
  input_hash TEXT,
  output_json TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ai_analysis_account ON ai_analysis_results(account_puuid, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_ai_analysis_match ON ai_analysis_results(match_id);
CREATE INDEX IF NOT EXISTS idx_ai_analysis_type ON ai_analysis_results(analysis_type);
CREATE INDEX IF NOT EXISTS idx_ai_analysis_input_hash ON ai_analysis_results(input_hash);
CREATE UNIQUE INDEX IF NOT EXISTS idx_ai_analysis_account_match_type ON ai_analysis_results(account_puuid, match_id, analysis_type);

CREATE TABLE IF NOT EXISTS schema_migrations (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  version INTEGER NOT NULL UNIQUE,
  name TEXT NOT NULL,
  applied_at TEXT NOT NULL
);
"#;

/// 迁移状态表（新库独有，不参与旧库校验）。
pub const STATE_TABLE: &str = "rp_migration_state";

/// 迁移状态表 DDL。
pub const STATE_TABLE_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS rp_migration_state (
  step TEXT PRIMARY KEY,
  status TEXT NOT NULL,
  detail_json TEXT,
  updated_at_ms INTEGER NOT NULL
);
"#;

/// 列信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ColumnInfo {
    /// 列名。
    pub name: String,
    /// 声明类型。
    pub decl_type: String,
    /// NOT NULL 约束。
    pub not_null: bool,
    /// 主键列。
    pub primary_key: bool,
}

/// 表清单项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableInventory {
    /// 表名。
    pub name: String,
    /// 列。
    pub columns: Vec<ColumnInfo>,
    /// 行数。
    pub rows: u64,
}

/// schema_migrations 一行。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationRow {
    /// 版本号。
    pub version: i64,
    /// 迁移名。
    pub name: String,
    /// 应用时间（旧版 ISO 字符串）。
    pub applied_at: String,
}

/// 旧库只读盘点结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqliteInventory {
    /// 源文件路径。
    pub path: String,
    /// 主库字节数。
    pub bytes: u64,
    /// 主库 sha256。
    pub sha256: String,
    /// 同目录 -wal 字节数（0 表示没有）。
    pub wal_bytes: u64,
    /// 同目录 -shm 字节数（0 表示没有）。
    pub shm_bytes: u64,
    /// PRAGMA integrity_check 结果。
    pub integrity_check: String,
    /// PRAGMA journal_mode 结果。
    pub journal_mode: String,
    /// 页大小。
    pub page_size: u32,
    /// 页数。
    pub page_count: u32,
    /// PRAGMA user_version。
    pub user_version: i64,
    /// 表清单。
    pub tables: Vec<TableInventory>,
    /// 旧库中存在、但迁移未覆盖的表。
    pub unknown_tables: Vec<String>,
    /// schema_migrations 记录。
    pub schema_migrations: Vec<MigrationRow>,
    /// 告警（例如缺表、只读打开失败后降级）。
    pub warnings: Vec<String>,
}

/// 一张表的内容摘要（行数 + 行内容 sha256）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableDigest {
    /// 表名。
    pub table: String,
    /// 行数。
    pub rows: u64,
    /// 内容 sha256（列名 + 按 rowid 排序的逐行类型化编码）。
    pub sha256: String,
}

/// 单表复制结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableCopyReport {
    /// 表名。
    pub table: String,
    /// 源行数。
    pub source_rows: u64,
    /// 目标行数。
    pub copied_rows: u64,
    /// 源内容摘要。
    pub source_sha256: String,
    /// 目标内容摘要。
    pub target_sha256: String,
    /// 是否一致。
    pub matched: bool,
    /// 源库有、目标 schema 没有的列（不会复制）。
    pub dropped_columns: Vec<String>,
    /// 目标 schema 有、源库没有的列（保持默认值）。
    pub missing_columns: Vec<String>,
}

/// 复制结果汇总。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyReport {
    /// 各表结果。
    pub tables: Vec<TableCopyReport>,
    /// 复制的 schema_migrations 行数。
    pub schema_migrations_rows: u64,
    /// 源库未知表（未复制）。
    pub unknown_tables: Vec<String>,
}

/// 旧库账号行（`summoner_accounts`，字段与旧表一致）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRow {
    /// 自增主键。
    pub id: i64,
    /// 区服。
    pub region: String,
    /// PUUID。
    pub puuid: String,
    /// 游戏名（拳头 ID 前半段）。
    pub game_name: Option<String>,
    /// 标签（拳头 ID 后半段）。
    pub tag_line: Option<String>,
    /// 召唤师名（旧字段）。
    pub summoner_name: Option<String>,
    /// 展示名（含 #tag）。
    pub display_name: Option<String>,
    /// 头像 id。
    pub profile_icon_id: Option<i64>,
    /// 召唤师等级。
    pub summoner_level: Option<i64>,
    /// 是否上次选中。
    pub last_selected: i64,
    /// 创建时间（旧版 ISO 字符串）。
    pub created_at: String,
    /// 更新时间（旧版 ISO 字符串）。
    pub updated_at: String,
}

/// 旧库战绩摘要行（`match_records`，字段与旧表一致；详情 JSON 不在本结构内）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchRecordRow {
    /// 自增主键。
    pub id: i64,
    /// 区服。
    pub region: String,
    /// 对局 id。
    pub match_id: String,
    /// 账号 PUUID。
    pub account_puuid: String,
    /// 队列 id。
    pub queue_id: Option<i64>,
    /// 队列名称（旧库已本地化，如"海克斯大乱斗"）。
    pub queue_name: Option<String>,
    /// 游戏模式（如 KIWI）。
    pub game_mode: Option<String>,
    /// 游戏版本（如 16.21）。
    pub game_version: Option<String>,
    /// 对局开始时间（Unix 毫秒）。
    pub game_creation: Option<i64>,
    /// 对局时长（秒）。
    pub game_duration: Option<i64>,
    /// 英雄 id。
    pub champion_id: Option<i64>,
    /// 是否获胜（1/0）。
    pub win: Option<i64>,
    /// 击杀。
    pub kills: Option<i64>,
    /// 死亡。
    pub deaths: Option<i64>,
    /// 助攻。
    pub assists: Option<i64>,
    /// 分路。
    pub lane: Option<String>,
    /// 位置。
    pub role: Option<String>,
    /// 写入缓存时间（ISO）。
    pub fetched_at: String,
    /// 缓存更新时间（ISO）。
    pub updated_at: String,
    /// 对局金币（旧表 `gold_earned` 列；旧库缺列/无值/旧缓存无字段 → None，不臆造）。
    #[serde(default)]
    pub gold_earned: Option<i64>,
    /// 对英雄造成伤害（旧表 `total_damage_dealt_to_champions` 列；缺列/无值/旧缓存无字段 → None）。
    #[serde(default)]
    pub total_damage_dealt_to_champions: Option<i64>,
    /// 本人所在队伍总击杀：由 `raw_summary_json` 中与本人同 `teamId` 的 participants kills 求和；
    /// 缺 `raw_summary_json` 列/摘要缺字段/无法定位本人 → None，不臆造。旧缓存 row_json 无字段 → None。
    #[serde(default)]
    pub team_kills: Option<i64>,
}

/// 宽松读取 JSON 整数（数字或数字字符串）；缺失/非数字 → None。
fn json_i64_loose(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|value| value.fract() == 0.0)
                .map(|value| value as i64)
        }),
        serde_json::Value::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// 从旧版 `raw_summary_json` 计算本人所在队伍总击杀：
/// 先按 `participantIdentities[].player.puuid == account_puuid` 定位本人 participant（也支持 participant.puuid），
/// 取本人 `teamId`，再对该 teamId 的全部 participants 的 `stats.kills`（或 participant.kills）求和。
/// 任一环节缺失/畸形（无 raw、无 participants、缺 teamId/kills、找不到本人）→ None，不臆造。
fn team_kills_from_summary(raw_summary: &str, account_puuid: &str) -> Option<i64> {
    if account_puuid.is_empty() {
        return None;
    }
    let doc: serde_json::Value = serde_json::from_str(raw_summary).ok()?;
    let participants = doc.get("participants")?.as_array()?;
    if participants.is_empty() {
        return None;
    }
    let identity_puuid = |participant_id: i64| -> Option<&str> {
        doc.get("participantIdentities")?
            .as_array()?
            .iter()
            .find_map(|identity| {
                let id = identity.get("participantId").and_then(json_i64_loose)?;
                if id != participant_id {
                    return None;
                }
                identity
                    .get("player")
                    .and_then(|player| player.get("puuid"))
                    .and_then(serde_json::Value::as_str)
            })
    };
    let self_participant = participants.iter().find(|participant| {
        participant.get("puuid").and_then(serde_json::Value::as_str) == Some(account_puuid)
            || participant
                .get("participantId")
                .and_then(json_i64_loose)
                .is_some_and(|participant_id| identity_puuid(participant_id) == Some(account_puuid))
    })?;
    let team_id = self_participant.get("teamId").and_then(json_i64_loose)?;
    // 与 legacy_match_detail::team_kills_for 的 MatchSummary 守卫一致：同队只有本人 1 个 participant
    // （如 LCU query summary 单参与者形态）时无法得知队友击杀，不能用本人击杀冒充 teamKills → None。
    let team_participants: Vec<&serde_json::Value> = participants
        .iter()
        .filter(|participant| participant.get("teamId").and_then(json_i64_loose) == Some(team_id))
        .collect();
    if team_participants.len() <= 1 {
        return None;
    }
    let mut total = 0_i64;
    for participant in team_participants {
        let kills = participant
            .get("stats")
            .and_then(|stats| stats.get("kills"))
            .or_else(|| participant.get("kills"))
            .and_then(json_i64_loose)?;
        if kills < 0 {
            return None;
        }
        total = total.checked_add(kills)?;
    }
    Some(total)
}

/// 旧库只读句柄。
pub struct LegacySqlite {
    connection: Connection,
    path: PathBuf,
    warnings: Vec<String>,
}

impl LegacySqlite {
    /// 以只读方式打开旧库。
    ///
    /// 注意：WAL 模式库在只读连接下可能需要 -shm，因此调用方应传入“副本”路径；
    /// 只读打开失败时会降级为可写连接 + PRAGMA query_only=ON（仍不写数据）。
    pub fn open(path: &Path) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut warnings = Vec::new();
        let connection = match Connection::open_with_flags(path, flags) {
            Ok(connection) => connection,
            Err(error) => {
                warnings.push(format!(
                    "read-only open failed ({error}); falling back to query_only connection on the copy"
                ));
                let connection = Connection::open(path)?;
                connection.pragma_update(None, "query_only", true)?;
                connection
            }
        };
        if let Err(error) = connection.pragma_update(None, "query_only", true) {
            warnings.push(format!("failed to set query_only: {error}"));
        }
        Ok(Self {
            connection,
            path: path.to_path_buf(),
            warnings,
        })
    }

    /// 源库路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 盘点旧库结构与行数。
    pub fn inventory(&self) -> Result<SqliteInventory> {
        let path = &self.path;
        let bytes = std::fs::metadata(path).ctx(path)?.len();
        let sha256 = sha256_file(path)?;
        let wal_path = sibling_with_suffix(path, "-wal");
        let shm_path = sibling_with_suffix(path, "-shm");
        let wal_bytes = file_len(&wal_path);
        let shm_bytes = file_len(&shm_path);

        let integrity_check: String = self
            .connection
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap_or_else(|error| format!("error: {error}"));
        let journal_mode: String = self
            .connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap_or_else(|error| format!("error: {error}"));
        let page_size: u32 = self
            .connection
            .query_row("PRAGMA page_size", [], |row| row.get(0))
            .unwrap_or(0);
        let page_count: u32 = self
            .connection
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap_or(0);
        let user_version: i64 = self
            .connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap_or(0);

        let mut tables = Vec::new();
        let mut unknown_tables = Vec::new();
        let mut warnings = self.warnings.clone();
        for name in self.table_names()? {
            let columns = self.columns(&name)?;
            let rows = self.row_count(&name)?;
            let is_known = USER_TABLES.contains(&name.as_str()) || name == SCHEMA_MIGRATIONS_TABLE;
            if !is_known {
                unknown_tables.push(name.clone());
            }
            tables.push(TableInventory {
                name,
                columns,
                rows,
            });
        }
        for expected in USER_TABLES {
            if !tables.iter().any(|table| table.name == *expected) {
                warnings.push(format!(
                    "expected table '{expected}' is missing in legacy db"
                ));
            }
        }

        let schema_migrations = self.schema_migrations().unwrap_or_default();
        if schema_migrations.is_empty() {
            warnings.push("legacy db has no schema_migrations rows".to_string());
        }

        Ok(SqliteInventory {
            path: path.display().to_string(),
            bytes,
            sha256,
            wal_bytes,
            shm_bytes,
            integrity_check,
            journal_mode,
            page_size,
            page_count,
            user_version,
            tables,
            unknown_tables,
            schema_migrations,
            warnings,
        })
    }

    /// 表名列表（不含 sqlite_ 内部表）。
    pub fn table_names(&self) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }

    /// 表的列信息。
    pub fn columns(&self, table: &str) -> Result<Vec<ColumnInfo>> {
        let sql = format!("PRAGMA table_info({})", quote_identifier(table));
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map([], |row| {
            Ok(ColumnInfo {
                name: row.get::<_, String>(1)?,
                decl_type: row.get::<_, String>(2).unwrap_or_default(),
                not_null: row.get::<_, i64>(3).unwrap_or(0) != 0,
                primary_key: row.get::<_, i64>(5).unwrap_or(0) != 0,
            })
        })?;
        let mut columns = Vec::new();
        for row in rows {
            columns.push(row?);
        }
        Ok(columns)
    }

    /// 表行数。
    pub fn row_count(&self, table: &str) -> Result<u64> {
        let sql = format!("SELECT COUNT(*) FROM {}", quote_identifier(table));
        let count: i64 = self
            .connection
            .query_row(&sql, [], |row| row.get(0))
            .unwrap_or(0);
        Ok(count.max(0) as u64)
    }

    /// 把旧库（含 -wal/-shm）复制到 `staging_dir` 后只读打开，返回句柄。
    ///
    /// 用途：WAL 模式库在只读连接下可能需要 -shm，直接打开用户目录里的旧库还可能被旧版进程
    /// 占用；因此先复制副本再读。**绝不写源库**，也不删除 staging 目录（由调用方管理生命周期）。
    pub fn open_copy(source: &Path, staging_dir: &Path) -> Result<Self> {
        if !source.is_file() {
            return Err(StoreError::InvalidData(format!(
                "legacy db not found: {}",
                source.display()
            )));
        }
        std::fs::create_dir_all(staging_dir).ctx(staging_dir)?;
        let file_name = source.file_name().ok_or_else(|| {
            StoreError::InvalidData(format!("invalid db path: {}", source.display()))
        })?;
        let target = staging_dir.join(file_name);
        if target.exists()
            && std::fs::canonicalize(source).ctx(source)?
                == std::fs::canonicalize(&target).ctx(&target)?
        {
            return Err(StoreError::InvalidData(
                "legacy source and staging file are the same".to_owned(),
            ));
        }
        // 覆盖上一次刷新留下的副本（副本目录在 rp-app 的新用户目录下，不属于旧数据）。
        for suffix in ["", "-wal", "-shm"] {
            let from = sibling_with_suffix(source, suffix);
            let to = sibling_with_suffix(&target, suffix);
            if to.is_file() {
                std::fs::remove_file(&to).ctx(&to)?;
            }
            if suffix.is_empty() || from.is_file() {
                std::fs::copy(&from, &to).ctx(&from)?;
            }
        }
        Self::open(&target)
    }

    /// 旧库账号列表（上次选中优先，其次更新时间倒序）。
    pub fn accounts(&self) -> Result<Vec<AccountRow>> {
        if !self
            .table_names()?
            .iter()
            .any(|name| name == "summoner_accounts")
        {
            return Ok(Vec::new());
        }
        let mut statement = self.connection.prepare(
            "SELECT id, region, puuid, game_name, tag_line, summoner_name, display_name, profile_icon_id, summoner_level, last_selected, created_at, updated_at
             FROM summoner_accounts
             ORDER BY last_selected DESC, updated_at DESC, id ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(AccountRow {
                id: row.get(0)?,
                region: row.get(1)?,
                puuid: row.get(2)?,
                game_name: row.get(3)?,
                tag_line: row.get(4)?,
                summoner_name: row.get(5)?,
                display_name: row.get(6)?,
                profile_icon_id: row.get(7)?,
                summoner_level: row.get(8)?,
                last_selected: row.get(9)?,
                created_at: row.get(10)?,
                updated_at: row.get(11)?,
            })
        })?;
        let mut accounts = Vec::new();
        for row in rows {
            accounts.push(row?);
        }
        Ok(accounts)
    }

    /// `match_records` 实际存在的列名集合（兼容旧 schema 缺列：缺列按 NULL 读取，绝不让整表查询失败）。
    fn match_record_columns(&self) -> Result<std::collections::BTreeSet<String>> {
        let mut statement = self
            .connection
            .prepare("PRAGMA table_info(match_records)")?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(names.into_iter().collect())
    }

    /// 最近战绩摘要（按对局开始时间降序；`account_puuid=None` 时不限账号）。
    ///
    /// 兼容性：旧库若缺 `raw_summary_json` / `gold_earned` / `total_damage_dealt_to_champions` 等列，
    /// 查询按实际列动态拼 SELECT，缺列读为 NULL（对应字段 None），不会因缺列整表失败。
    pub fn recent_matches(
        &self,
        account_puuid: Option<&str>,
        limit: usize,
    ) -> Result<Vec<MatchRecordRow>> {
        if !self
            .table_names()?
            .iter()
            .any(|name| name == "match_records")
        {
            return Ok(Vec::new());
        }
        let columns = self.match_record_columns()?;
        let col = |name: &str| -> String {
            if columns.contains(name) {
                format!("\"{name}\"")
            } else {
                "NULL".to_owned()
            }
        };
        let id_expr = if columns.contains("id") {
            "\"id\"".to_owned()
        } else {
            "rowid".to_owned()
        };
        let select_list: Vec<String> = vec![
            id_expr.clone(),
            col("region"),
            col("match_id"),
            col("account_puuid"),
            col("queue_id"),
            col("queue_name"),
            col("game_mode"),
            col("game_version"),
            col("game_creation"),
            col("game_duration"),
            col("champion_id"),
            col("win"),
            col("kills"),
            col("deaths"),
            col("assists"),
            col("lane"),
            col("role"),
            col("fetched_at"),
            col("updated_at"),
            col("gold_earned"),
            col("total_damage_dealt_to_champions"),
            col("raw_summary_json"),
        ];
        let account_filter = if columns.contains("account_puuid") {
            "(?1 IS NULL OR \"account_puuid\" = ?1)"
        } else {
            "?1 IS NULL"
        };
        // 缺列时不能 `ORDER BY 0`（SQLite 会当作列序号报错）；按存在的列拼排序。
        let order_by = match (columns.contains("game_creation"), columns.contains("id")) {
            (true, true) => "COALESCE(\"game_creation\", 0) DESC, \"id\" DESC",
            (true, false) => "COALESCE(\"game_creation\", 0) DESC, rowid DESC",
            (false, true) => "\"id\" DESC",
            (false, false) => "rowid DESC",
        };
        let sql = format!(
            "SELECT {} FROM match_records WHERE {} ORDER BY {} LIMIT ?2",
            select_list.join(", "),
            account_filter,
            order_by
        );
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params![account_puuid, limit], |row| {
            let id: i64 = row.get::<_, Option<i64>>(0)?.unwrap_or(0);
            let region: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let match_id: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            let account_puuid: String = row.get::<_, Option<String>>(3)?.unwrap_or_default();
            let fetched_at: String = row.get::<_, Option<String>>(17)?.unwrap_or_default();
            let updated_at: String = row.get::<_, Option<String>>(18)?.unwrap_or_default();
            let raw_summary: Option<String> = row.get(21)?;
            let team_kills = raw_summary
                .as_deref()
                .and_then(|raw| team_kills_from_summary(raw, &account_puuid));
            Ok(MatchRecordRow {
                id,
                region,
                match_id,
                account_puuid,
                queue_id: row.get(4)?,
                queue_name: row.get(5)?,
                game_mode: row.get(6)?,
                game_version: row.get(7)?,
                game_creation: row.get(8)?,
                game_duration: row.get(9)?,
                champion_id: row.get(10)?,
                win: row.get(11)?,
                kills: row.get(12)?,
                deaths: row.get(13)?,
                assists: row.get(14)?,
                lane: row.get(15)?,
                role: row.get(16)?,
                fetched_at,
                updated_at,
                gold_earned: row.get(19)?,
                total_damage_dealt_to_champions: row.get(20)?,
                team_kills,
            })
        })?;
        let mut matches = Vec::new();
        for row in rows {
            matches.push(row?);
        }
        Ok(matches)
    }

    /// 战绩缓存总行数（`account_puuid=None` 时不限账号）。
    /// 旧库缺 `account_puuid` 列时：不限账号返回全表行数，指定账号返回 0（不报错）。
    pub fn match_record_count(&self, account_puuid: Option<&str>) -> Result<u64> {
        if !self
            .table_names()?
            .iter()
            .any(|name| name == "match_records")
        {
            return Ok(0);
        }
        let columns = self.match_record_columns()?;
        let count: i64 = if columns.contains("account_puuid") {
            self.connection.query_row(
                "SELECT COUNT(*) FROM match_records WHERE (?1 IS NULL OR \"account_puuid\" = ?1)",
                rusqlite::params![account_puuid],
                |row| row.get(0),
            )?
        } else if account_puuid.is_none() {
            self.connection
                .query_row("SELECT COUNT(*) FROM match_records", [], |row| row.get(0))?
        } else {
            0
        };
        Ok(count.max(0) as u64)
    }

    /// schema_migrations 记录。
    pub fn schema_migrations(&self) -> Result<Vec<MigrationRow>> {
        if !self
            .table_names()?
            .iter()
            .any(|name| name == SCHEMA_MIGRATIONS_TABLE)
        {
            return Ok(Vec::new());
        }
        let mut statement = self
            .connection
            .prepare("SELECT version, name, applied_at FROM schema_migrations ORDER BY version")?;
        let rows = statement.query_map([], |row| {
            Ok(MigrationRow {
                version: row.get(0)?,
                name: row.get(1)?,
                applied_at: row.get(2)?,
            })
        })?;
        let mut migrations = Vec::new();
        for row in rows {
            migrations.push(row?);
        }
        Ok(migrations)
    }

    /// 对四张业务表计算内容摘要（迁移前基线）。
    pub fn digest_user_tables(&self) -> Result<Vec<TableDigest>> {
        let mut digests = Vec::new();
        for table in USER_TABLES {
            let columns = self.column_names(table)?;
            digests.push(digest_table(&self.connection, table, &columns)?);
        }
        Ok(digests)
    }

    /// 对单表计算内容摘要。
    pub fn digest_table(&self, table: &str) -> Result<TableDigest> {
        let columns = self.column_names(table)?;
        digest_table(&self.connection, table, &columns)
    }

    /// 把四张业务表 + schema_migrations 复制进目标库（目标库需已建 schema）。
    ///
    /// progress 回调参数：(表名, 已复制行数)，用于测试中断/进度上报。
    pub fn copy_user_tables_into(
        &self,
        target: &Connection,
        mut progress: impl FnMut(&str, u64) -> Result<()>,
    ) -> Result<CopyReport> {
        let mut tables = Vec::new();
        for table in USER_TABLES {
            let source_columns = self.column_names(table)?;
            let target_columns = table_column_names(target, table)?;
            let dropped_columns: Vec<String> = source_columns
                .iter()
                .filter(|column| !target_columns.contains(column))
                .cloned()
                .collect();
            let missing_columns: Vec<String> = target_columns
                .iter()
                .filter(|column| !source_columns.contains(column))
                .cloned()
                .collect();
            let copy_columns: Vec<String> = source_columns
                .iter()
                .filter(|column| target_columns.contains(column))
                .cloned()
                .collect();

            let source_rows = self.row_count(table)?;
            let copied = copy_table(
                &self.connection,
                target,
                table,
                &copy_columns,
                &mut progress,
            )?;
            let source_digest = digest_table(&self.connection, table, &copy_columns)?;
            let target_digest = digest_table(target, table, &copy_columns)?;
            tables.push(TableCopyReport {
                table: (*table).to_string(),
                source_rows,
                copied_rows: copied,
                source_sha256: source_digest.sha256.clone(),
                target_sha256: target_digest.sha256.clone(),
                matched: source_digest.rows == target_digest.rows
                    && source_digest.sha256 == target_digest.sha256,
                dropped_columns,
                missing_columns,
            });
        }

        // schema_migrations：按版本复制（旧库没有则跳过，由调用方补记）。
        let mut schema_migrations_rows = 0u64;
        if self
            .table_names()?
            .iter()
            .any(|name| name == SCHEMA_MIGRATIONS_TABLE)
        {
            let columns = vec![
                "id".to_string(),
                "version".to_string(),
                "name".to_string(),
                "applied_at".to_string(),
            ];
            let target_has =
                table_column_names(target, SCHEMA_MIGRATIONS_TABLE).unwrap_or_default();
            if columns.iter().all(|column| target_has.contains(column)) {
                schema_migrations_rows = copy_table(
                    &self.connection,
                    target,
                    SCHEMA_MIGRATIONS_TABLE,
                    &columns,
                    &mut |_, _| Ok(()),
                )?;
            }
        }

        let unknown_tables = self
            .table_names()?
            .into_iter()
            .filter(|name| !USER_TABLES.contains(&name.as_str()) && name != SCHEMA_MIGRATIONS_TABLE)
            .collect();
        Ok(CopyReport {
            tables,
            schema_migrations_rows,
            unknown_tables,
        })
    }

    fn column_names(&self, table: &str) -> Result<Vec<String>> {
        Ok(self
            .columns(table)?
            .into_iter()
            .map(|column| column.name)
            .collect())
    }
}

/// 给路径追加后缀（rankpeek.db -> rankpeek.db-wal）。
pub fn sibling_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}

/// 目标库中某表的列名（迁移复制时做列交集）。
pub fn table_column_names(connection: &Connection, table: &str) -> Result<Vec<String>> {
    let sql = format!("PRAGMA table_info({})", quote_identifier(table));
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    let mut columns = Vec::new();
    for row in rows {
        columns.push(row?);
    }
    Ok(columns)
}

fn copy_table(
    source: &Connection,
    target: &Connection,
    table: &str,
    columns: &[String],
    progress: &mut impl FnMut(&str, u64) -> Result<()>,
) -> Result<u64> {
    if columns.is_empty() {
        return Ok(0);
    }
    let column_list = columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    let placeholders = (1..=columns.len())
        .map(|index| format!("?{index}"))
        .collect::<Vec<_>>()
        .join(", ");
    let select_sql = format!(
        "SELECT {column_list} FROM {} ORDER BY rowid",
        quote_identifier(table)
    );
    let insert_sql = format!(
        "INSERT OR REPLACE INTO {} ({column_list}) VALUES ({placeholders})",
        quote_identifier(table)
    );

    let mut select_statement = source.prepare(&select_sql)?;
    let mut insert_statement = target.prepare(&insert_sql)?;
    let mut rows = select_statement.query([])?;
    let mut copied = 0u64;
    while let Some(row) = rows.next()? {
        let mut values: Vec<Value> = Vec::with_capacity(columns.len());
        for (index, column) in columns.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(value) => Value::Integer(value),
                ValueRef::Real(value) => Value::Real(value),
                ValueRef::Text(bytes) => {
                    let text = std::str::from_utf8(bytes)
                        .map_err(|error| {
                            StoreError::InvalidData(format!(
                                "table {table}: column {column} is not valid UTF-8: {error}"
                            ))
                        })?
                        .to_string();
                    Value::Text(text)
                }
                ValueRef::Blob(bytes) => Value::Blob(bytes.to_vec()),
            };
            values.push(value);
        }
        insert_statement.execute(rusqlite::params_from_iter(values.iter()))?;
        copied += 1;
        progress(table, copied)?;
    }
    Ok(copied)
}

/// 对一张表计算内容摘要（列名 + 按 rowid 排序的逐行类型化编码）。
pub fn digest_table(
    connection: &Connection,
    table: &str,
    columns: &[String],
) -> Result<TableDigest> {
    let mut hasher = Sha256::new();
    hasher.update(b"rp-store-table-digest-v1\n");
    hasher.update(table.as_bytes());
    hasher.update(b"\n");
    hasher.update(columns.join(",").as_bytes());
    hasher.update(b"\n");
    let column_list = columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    let select_sql = format!(
        "SELECT {column_list} FROM {} ORDER BY rowid",
        quote_identifier(table)
    );
    let mut statement = connection.prepare(&select_sql)?;
    let mut rows = statement.query([])?;
    let mut count = 0u64;
    while let Some(row) = rows.next()? {
        hasher.update(b"ROW");
        for index in 0..columns.len() {
            match row.get_ref(index)? {
                ValueRef::Null => hasher.update([0u8]),
                ValueRef::Integer(value) => {
                    hasher.update([1u8]);
                    hasher.update(value.to_be_bytes());
                }
                ValueRef::Real(value) => {
                    hasher.update([2u8]);
                    hasher.update(value.to_bits().to_be_bytes());
                }
                ValueRef::Text(bytes) => {
                    hasher.update([3u8]);
                    hasher.update((bytes.len() as u64).to_be_bytes());
                    hasher.update(bytes);
                }
                ValueRef::Blob(bytes) => {
                    hasher.update([4u8]);
                    hasher.update((bytes.len() as u64).to_be_bytes());
                    hasher.update(bytes);
                }
            }
        }
        count += 1;
    }
    let digest = hasher.finalize();
    Ok(TableDigest {
        table: table.to_string(),
        rows: count,
        sha256: crate::checksum::to_hex(&digest),
    })
}

/// SQLite 标识符加双引号转义。
pub fn quote_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

/// 在目标库中建立完整 schema（旧版 v5 等价 + rp 状态表）。
pub fn create_schema(connection: &Connection) -> Result<()> {
    connection.execute_batch(NEW_SCHEMA_SQL)?;
    connection.execute_batch(STATE_TABLE_SQL)?;
    Ok(())
}

/// 打开新建的目标库（读写）。
pub fn open_target(path: &Path) -> Result<Connection> {
    // 迁移目标库保持默认 journal 模式（DELETE），避免留下 -wal/-shm 空文件；
    // 新 Rust 版运行时按需切 WAL（旧版 better-sqlite3 也会自己设 WAL）。
    let connection = Connection::open(path)?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    connection.pragma_update(None, "busy_timeout", 5000)?;
    Ok(connection)
}

/// 记录迁移状态（新库内 rp_migration_state）。
pub fn record_state(
    connection: &Connection,
    step: &str,
    status: &str,
    detail_json: Option<&str>,
) -> Result<()> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    connection.execute(
        "INSERT INTO rp_migration_state(step, status, detail_json, updated_at_ms) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(step) DO UPDATE SET status = excluded.status, detail_json = excluded.detail_json, updated_at_ms = excluded.updated_at_ms",
        rusqlite::params![step, status, detail_json, now_ms],
    )?;
    Ok(())
}
