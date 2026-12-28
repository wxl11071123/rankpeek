//! 排位时间线缓存（按区服 + gameId 隔离，供 RP 指数/线图离线复用）。
//!
//! 表结构（key = region + game_id）：
//!
//!   timeline_cache(
//!       region TEXT NOT NULL,
//!       game_id INTEGER NOT NULL,
//!       payload_json TEXT NOT NULL,
//!       source TEXT,
//!       fetched_at_unix_ms INTEGER NOT NULL,
//!       PRIMARY KEY(region, game_id)
//!   )
//!
//! 设计边界（与 lead/lcu 对齐）：
//! - 只 CREATE TABLE IF NOT EXISTS timeline_cache，不触碰其它表、不改 journal_mode / user_version 等库级设置；
//!   可与 match-history.sqlite3 等既有 native 缓存库共用同一文件，也可独立文件。
//! - 旧库/新库/缺失表均兼容：open_readonly 遇到缺失表时 get()=None、is_fresh()=false、remove()=false，不报错；
//!   open() 可写时自动补建该表（其它数据原样保留）。
//! - region 按调用方规范化值（trim + 大写如 "HN1"/"KR"）原样 trim 存取，模块不改大小写；
//!   game_id 为 i64；payload_json 存原始 JSON 文本；source 如 Some("sgp")；fetched_at_unix_ms 毫秒。
//! - 不设 WAL/journal_mode：若共用库由其它模块设为 WAL，则继承既有模式；备份/迁移复制该库时请连同
//!   -wal/-shm（若存在）一起复制或在关闭连接后复制，避免漏掉未 checkpoint 的数据。
//! - 本缓存可重建（旧版 H2 时间线缓存不迁移），不纳入旧数据迁移的必需产物；备份副本/迁移 staging
//!   上用 open_readonly 读取即可。

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::{IoContext, Result, StoreError};

/// 时间线缓存表名。
pub const TIMELINE_CACHE_TABLE: &str = "timeline_cache";
/// 创建时间线缓存表的 DDL（幂等）。
pub const TIMELINE_CACHE_SCHEMA_SQL: &str = "CREATE TABLE IF NOT EXISTS timeline_cache (
    region TEXT NOT NULL,
    game_id INTEGER NOT NULL,
    payload_json TEXT NOT NULL,
    source TEXT,
    fetched_at_unix_ms INTEGER NOT NULL,
    PRIMARY KEY(region, game_id)
)";

/// 一行时间线缓存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimelineCacheRow {
    /// 区服（调用方规范值，store 只 trim）。
    pub region: String,
    /// 对局 gameId。
    pub game_id: i64,
    /// 原始规范化 JSON（如 SGP DETAILS 规范化结果）。
    pub payload_json: String,
    /// 数据来源（如 "sgp"；旧/无来源时为 None）。
    pub source: Option<String>,
    /// 写入/获取时间（Unix 毫秒）。
    pub fetched_at_unix_ms: i64,
}

/// 时间线缓存库句柄（单连接；可写或只读）。
#[derive(Debug)]
pub struct TimelineCache {
    db: Connection,
    path: PathBuf,
}

impl TimelineCache {
    /// 以可写方式打开缓存库：自动创建父目录；仅确保 timeline_cache 表存在，不改其它表/journal_mode。
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).ctx(parent)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let cache = Self {
            db,
            path: path.to_owned(),
        };
        cache.ensure_schema()?;
        Ok(cache)
    }

    /// 以只读方式打开缓存库（旧库/备份副本/迁移 staging）；缺失 timeline_cache 表不报错。
    pub fn open_readonly(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(2))?;
        Ok(Self {
            db,
            path: path.to_owned(),
        })
    }

    /// 打开的库文件路径。
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// timeline_cache 表是否存在（旧库/缺表只读场景可先探测）。
    pub fn table_exists(&self) -> Result<bool> {
        let exists: Option<i64> = self
            .db
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [TIMELINE_CACHE_TABLE],
                |row| row.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    /// 确保 timeline_cache 表存在（幂等；只建本表）。
    pub fn ensure_schema(&self) -> Result<()> {
        self.db.execute_batch(TIMELINE_CACHE_SCHEMA_SQL)?;
        Ok(())
    }

    /// 读取一行缓存；表缺失/无记录返回 None。
    pub fn get(&self, region: &str, game_id: i64) -> Result<Option<TimelineCacheRow>> {
        let region = region.trim();
        if region.is_empty() || game_id <= 0 {
            return Ok(None);
        }
        if !self.table_exists()? {
            return Ok(None);
        }
        let row = self
            .db
            .query_row(
                "SELECT region, game_id, payload_json, source, fetched_at_unix_ms
                 FROM timeline_cache WHERE region = ?1 AND game_id = ?2",
                params![region, game_id],
                |row| {
                    Ok(TimelineCacheRow {
                        region: row.get(0)?,
                        game_id: row.get(1)?,
                        payload_json: row.get(2)?,
                        source: row.get(3)?,
                        fetched_at_unix_ms: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// 写入/覆盖一行缓存（upsert；失败时旧行保留，事务原子）。
    pub fn put(
        &self,
        region: &str,
        game_id: i64,
        payload_json: &str,
        source: Option<&str>,
        fetched_at_unix_ms: i64,
    ) -> Result<()> {
        let row = TimelineCacheRow {
            region: region.trim().to_owned(),
            game_id,
            payload_json: payload_json.to_owned(),
            source: source.map(str::to_owned),
            fetched_at_unix_ms,
        };
        self.put_row(&row)
    }

    /// 按行写入/覆盖缓存（校验同 put）。
    pub fn put_row(&self, row: &TimelineCacheRow) -> Result<()> {
        let region = row.region.trim();
        if region.is_empty() {
            return Err(StoreError::InvalidData(
                "timeline cache region 不能为空".to_owned(),
            ));
        }
        if row.game_id <= 0 {
            return Err(StoreError::InvalidData(
                "timeline cache game_id 必须为正整数".to_owned(),
            ));
        }
        if row.payload_json.trim().is_empty() {
            return Err(StoreError::InvalidData(
                "timeline cache payload_json 不能为空".to_owned(),
            ));
        }
        if !self.table_exists()? {
            self.ensure_schema()?;
        }
        self.db.execute(
            "INSERT INTO timeline_cache (region, game_id, payload_json, source, fetched_at_unix_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(region, game_id) DO UPDATE SET
                 payload_json = excluded.payload_json,
                 source = excluded.source,
                 fetched_at_unix_ms = excluded.fetched_at_unix_ms",
            params![
                region,
                row.game_id,
                row.payload_json,
                row.source,
                row.fetched_at_unix_ms
            ],
        )?;
        self.db.execute("DELETE FROM timeline_cache WHERE rowid IN (
          SELECT rowid FROM timeline_cache ORDER BY fetched_at_unix_ms DESC,rowid DESC LIMIT -1 OFFSET 300)", [])?;
        Ok(())
    }

    /// 缓存是否新鲜：存在且 now_unix_ms - fetched_at_unix_ms <= max_age_ms。
    /// - max_age_ms < 0 恒为 false；行缺失/空 key 为 false；
    /// - fetched_at 在未来（时钟回拨）时按 age<=0 视为 fresh（调用方可用 get 再判断）。
    pub fn is_fresh(
        &self,
        region: &str,
        game_id: i64,
        now_unix_ms: i64,
        max_age_ms: i64,
    ) -> Result<bool> {
        if max_age_ms < 0 {
            return Ok(false);
        }
        let Some(row) = self.get(region, game_id)? else {
            return Ok(false);
        };
        let age = now_unix_ms.saturating_sub(row.fetched_at_unix_ms);
        Ok(age <= max_age_ms)
    }

    /// 未知区服时，只允许使用没有跨区歧义的缓存。
    pub fn unique_by_game(&self, game_id: i64) -> Result<Option<TimelineCacheRow>> {
        if game_id <= 0 || !self.table_exists()? {
            return Ok(None);
        }
        let region: Option<String> = self
            .db
            .query_row(
                "SELECT MIN(region) FROM timeline_cache WHERE game_id = ?1 HAVING COUNT(*) = 1",
                params![game_id],
                |row| row.get(0),
            )
            .optional()?;
        match region {
            Some(region) => self.get(&region, game_id),
            None => Ok(None),
        }
    }

    /// 按 game_id 取最新一行（离线无 region hint 时兜底；可能来自任意 region）。
    /// 排序：fetched_at_unix_ms DESC, rowid DESC LIMIT 1；表缺失/无记录返回 None。
    /// 有明确 region 时请优先调用 get(region, game_id) 做精确隔离。
    pub fn get_latest_by_game(&self, game_id: i64) -> Result<Option<TimelineCacheRow>> {
        if game_id <= 0 {
            return Ok(None);
        }
        if !self.table_exists()? {
            return Ok(None);
        }
        let row = self
            .db
            .query_row(
                "SELECT region, game_id, payload_json, source, fetched_at_unix_ms
                 FROM timeline_cache WHERE game_id = ?1
                 ORDER BY fetched_at_unix_ms DESC, rowid DESC LIMIT 1",
                params![game_id],
                |row| {
                    Ok(TimelineCacheRow {
                        region: row.get(0)?,
                        game_id: row.get(1)?,
                        payload_json: row.get(2)?,
                        source: row.get(3)?,
                        fetched_at_unix_ms: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// 删除一行缓存；返回是否确实删除了一行（表缺失/无记录为 false）。
    pub fn remove(&self, region: &str, game_id: i64) -> Result<bool> {
        let region = region.trim();
        if region.is_empty() || game_id <= 0 {
            return Ok(false);
        }
        if !self.table_exists()? {
            return Ok(false);
        }
        let changed = self.db.execute(
            "DELETE FROM timeline_cache WHERE region = ?1 AND game_id = ?2",
            params![region, game_id],
        )?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checksum::sha256_file;

    const T0: i64 = 1_700_000_000_000;

    fn payload(tag: &str) -> String {
        format!(r#"{{"tag":"{tag}","frames":[]}}"#)
    }

    #[test]
    fn prune_and_clear_isolated_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("match-history.sqlite3");
        let db = TimelineCache::open(&path).unwrap();
        db.db
            .execute_batch("CREATE TABLE keep_me (value TEXT); INSERT INTO keep_me VALUES ('safe')")
            .unwrap();
        for id in 1..=301 {
            db.put("HN1", id, &payload("test"), None, T0 + id).unwrap();
        }
        assert!(db.get("HN1", 1).unwrap().is_none());
        assert!(db.get("HN1", 2).unwrap().is_some());
        crate::match_cache::clear_cached_games(&path).unwrap();
        assert!(db.get("HN1", 2).unwrap().is_none());
        assert_eq!(
            db.db
                .query_row("SELECT value FROM keep_me", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "safe"
        );
    }
    #[test]
    fn schema_matches_contract_and_roundtrips_with_chinese_space_path() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("中文 路径 with spaces/timeline-cache.db");
        let cache = TimelineCache::open(&path).expect("open");
        assert!(cache.table_exists().expect("table exists"));

        // 表结构契约：5 列 + (region, game_id) 复合主键。
        let conn = Connection::open(&path).expect("inspect db");
        let mut stmt = conn
            .prepare("PRAGMA table_info(timeline_cache)")
            .expect("pragma");
        let columns: Vec<(String, String, i64)> = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .expect("map")
            .collect::<std::result::Result<_, _>>()
            .expect("collect");
        assert_eq!(
            columns,
            vec![
                ("region".to_owned(), "TEXT".to_owned(), 1),
                ("game_id".to_owned(), "INTEGER".to_owned(), 2),
                ("payload_json".to_owned(), "TEXT".to_owned(), 0),
                ("source".to_owned(), "TEXT".to_owned(), 0),
                ("fetched_at_unix_ms".to_owned(), "INTEGER".to_owned(), 0),
            ]
        );
        drop(stmt);
        drop(conn);

        let p1 = payload("one");
        let p2 = payload("two");
        cache
            .put("KR", 12345678901, &p1, Some("sgp"), T0)
            .expect("put 1");
        cache
            .put("HN1", 12345678901, &p2, Some("sgp"), T0 + 10)
            .expect("put 2");
        let row = cache.get(" KR ", 12345678901).expect("get").expect("row");
        assert_eq!(row.region, "KR");
        assert_eq!(row.game_id, 12345678901);
        assert_eq!(row.payload_json, p1);
        assert_eq!(row.source.as_deref(), Some("sgp"));
        assert_eq!(row.fetched_at_unix_ms, T0);
        assert_eq!(
            cache.get("KR", 12345678901).unwrap().unwrap().payload_json,
            p1
        );
        assert_eq!(
            cache.get("HN1", 12345678901).unwrap().unwrap().payload_json,
            p2
        );
        assert!(cache.get("KR", 999).unwrap().is_none());
        assert!(cache.get("EUW1", 12345678901).unwrap().is_none());

        // 同 key 覆盖：payload/source/时间全部替换，不产生第二行。
        let p1b = payload("one-updated");
        cache
            .put("KR", 12345678901, &p1b, None, T0 + 500)
            .expect("upsert");
        let row = cache.get("KR", 12345678901).unwrap().unwrap();
        assert_eq!(row.payload_json, p1b);
        assert_eq!(row.source, None);
        assert_eq!(row.fetched_at_unix_ms, T0 + 500);

        // 关闭后重开（及只读打开）仍可读。
        drop(cache);
        let ro = TimelineCache::open_readonly(&path).expect("open readonly");
        assert_eq!(
            ro.get("KR", 12345678901).unwrap().unwrap().payload_json,
            p1b
        );
        assert_eq!(
            ro.get("HN1", 12345678901).unwrap().unwrap().payload_json,
            p2
        );
        assert!(ro.remove("KR", 12345678901).is_err(), "只读连接不可删");
        drop(ro);

        let cache = TimelineCache::open(&path).expect("reopen rw");
        assert!(cache.remove("KR", 12345678901).expect("remove"));
        assert!(!cache.remove("KR", 12345678901).expect("remove again"));
        assert!(cache.get("KR", 12345678901).unwrap().is_none());
        assert_eq!(
            cache.get("HN1", 12345678901).unwrap().unwrap().payload_json,
            p2
        );
    }

    #[test]
    fn freshness_boundaries_and_clock_skew() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("fresh.db");
        let cache = TimelineCache::open(&path).expect("open");
        // 缺失行恒不新鲜。
        assert!(!cache.is_fresh("KR", 7, T0, 60_000).unwrap());
        cache.put("KR", 7, &payload("x"), Some("sgp"), T0).unwrap();
        assert!(cache.is_fresh("KR", 7, T0, 0).unwrap(), "age=0 <= 0");
        assert!(cache.is_fresh("KR", 7, T0 + 59_999, 60_000).unwrap());
        assert!(cache.is_fresh("KR", 7, T0 + 60_000, 60_000).unwrap());
        assert!(!cache.is_fresh("KR", 7, T0 + 60_001, 60_000).unwrap());
        assert!(!cache.is_fresh("KR", 7, T0, -1).unwrap());
        // 极大 now / max_age 不得溢出；超出 max_age 仍判过期。
        assert!(cache.is_fresh("KR", 7, i64::MAX, i64::MAX).unwrap());
        assert!(!cache.is_fresh("KR", 7, i64::MAX, 60_000).unwrap());
        // 未来时间戳（时钟回拨）按 fresh 处理；不会因负数 age 溢出。
        assert!(cache.is_fresh("KR", 7, T0 - 5_000, 60_000).unwrap());
        // 其它 region / game_id 不串。
        assert!(!cache.is_fresh("HN1", 7, T0, 60_000).unwrap());
        assert!(!cache.is_fresh("KR", 8, T0, 60_000).unwrap());
    }

    #[test]
    fn readonly_tolerates_missing_table_and_open_adds_only_own_table() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("legacy-or-new.db");
        // 模拟旧库/新库：含其它表与数据，但没有 timeline_cache。
        {
            let conn = Connection::open(&path).expect("legacy db");
            conn.execute_batch(
                "CREATE TABLE other_cache (id INTEGER PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO other_cache (id, value) VALUES (1, 'kv-1'), (2, 'kv-2');
                 CREATE TABLE meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
                 INSERT INTO meta (k, v) VALUES ('version', '1.6.1');",
            )
            .expect("legacy schema");
        }
        let before = sha256_file(&path).expect("sha before");

        // 只读打开缺失表：不报错、不改文件；查询/新鲜度/删除均为安全空值。
        let ro = TimelineCache::open_readonly(&path).expect("open readonly legacy");
        assert!(!ro.table_exists().unwrap());
        assert_eq!(ro.get("KR", 1).unwrap(), None);
        assert!(!ro.is_fresh("KR", 1, T0, 60_000).unwrap());
        assert!(!ro.remove("KR", 1).unwrap());
        assert!(ro.put("KR", 1, &payload("x"), Some("sgp"), T0).is_err());
        drop(ro);
        assert_eq!(sha256_file(&path).unwrap(), before, "只读打开不得修改旧库");

        // 可写打开：仅新增 timeline_cache，既有表与行原样保留。
        let cache = TimelineCache::open(&path).expect("open rw legacy");
        assert!(cache.table_exists().unwrap());
        cache.put("KR", 1, &payload("x"), Some("sgp"), T0).unwrap();
        assert!(cache.is_fresh("KR", 1, T0 + 1, 60_000).unwrap());
        drop(cache);

        let conn = Connection::open(&path).expect("inspect");
        let other: Vec<(i64, String)> = conn
            .prepare("SELECT id, value FROM other_cache ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(other, vec![(1, "kv-1".to_owned()), (2, "kv-2".to_owned())]);
        let meta: String = conn
            .query_row("SELECT v FROM meta WHERE k = 'version'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(meta, "1.6.1");
        // 仍然只有这两个业务表 + timeline_cache（未创建多余对象）。
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(tables, vec!["meta", "other_cache", "timeline_cache"]);
    }

    #[test]
    fn backup_and_migration_copies_keep_rows_readable() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("data/timeline-cache.db");
        let cache = TimelineCache::open(&path).expect("open");
        let p = payload("backup-row");
        cache.put("KR", 42, &p, Some("sgp"), T0).unwrap();
        drop(cache);
        let original_sha = sha256_file(&path).expect("sha original");

        // 备份/迁移副本：直接文件复制后只读读取。
        let backup_dir = root.path().join("backup/迁移 副本");
        std::fs::create_dir_all(&backup_dir).unwrap();
        let backup_path = backup_dir.join("timeline-cache.db");
        std::fs::copy(&path, &backup_path).expect("copy backup");
        let ro = TimelineCache::open_readonly(&backup_path).expect("open backup");
        let row = ro.get("KR", 42).unwrap().expect("backup row");
        assert_eq!(row.payload_json, p);
        assert_eq!(row.fetched_at_unix_ms, T0);
        assert!(ro.is_fresh("KR", 42, T0 + 10, 60_000).unwrap());
        drop(ro);
        assert_eq!(
            sha256_file(&path).unwrap(),
            original_sha,
            "备份读取不碰原库"
        );

        // 回滚式覆盖：把旧备份复制回原路径，仍可读且不破坏既有表。
        let cache = TimelineCache::open(&path).expect("reopen");
        cache
            .put("KR", 42, &payload("newer"), Some("sgp"), T0 + 100)
            .unwrap();
        drop(cache);
        std::fs::copy(&backup_path, &path).expect("restore backup");
        let cache = TimelineCache::open(&path).expect("open restored");
        assert_eq!(
            cache.get("KR", 42).unwrap().unwrap().payload_json,
            p,
            "恢复备份后应回到旧内容"
        );
    }

    #[test]
    fn coexists_with_existing_wal_db_and_other_connections() {
        // 场景：lcu 计划把 timeline_cache 放进 rp-app ui_data_root 的 match-history.sqlite3，
        // 该库由 match_history_data 以 WAL 模式使用且已有其它表/活动连接。
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("match-history.sqlite3");
        let existing = Connection::open(&path).expect("existing db");
        let mode_before: String = existing
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
            .expect("set WAL");
        assert_eq!(mode_before.to_lowercase(), "wal");
        existing
            .execute_batch(
                "CREATE TABLE matches (id INTEGER PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO matches (id, value) VALUES (1, 'legacy-row');",
            )
            .expect("existing schema");

        // 另一连接保持打开（模拟 match_history_data 正在使用该库）。
        let cache = TimelineCache::open(&path).expect("open shared WAL db");
        let mode_after: String = cache
            .db
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("read journal mode");
        assert_eq!(
            mode_after.to_lowercase(),
            "wal",
            "open 不得改动既有库的 journal_mode"
        );

        let p = payload("from-timeline");
        cache
            .put("KR", 99, &p, Some("sgp"), T0)
            .expect("put into shared db");
        // 已有连接能看到新表数据；既有表数据也保持可见。
        let got: String = existing
            .query_row(
                "SELECT payload_json FROM timeline_cache WHERE region = 'KR' AND game_id = 99",
                [],
                |row| row.get(0),
            )
            .expect("existing conn reads timeline row");
        assert_eq!(got, p);
        let count: i64 = existing
            .query_row("SELECT COUNT(*) FROM matches", [], |row| row.get(0))
            .expect("count matches");
        assert_eq!(count, 1);
        existing
            .execute("INSERT INTO matches (id, value) VALUES (2, 'new-row')", [])
            .expect("existing conn writes matches");
        let count: i64 = cache
            .db
            .query_row("SELECT COUNT(*) FROM matches", [], |row| row.get(0))
            .expect("timeline conn counts matches");
        assert_eq!(count, 2, "timeline 连接不得破坏/替换既有表");

        drop(cache);
        drop(existing);
        // 关闭后只读打开仍可读（WAL 已随最后连接关闭 checkpoint）。
        let ro = TimelineCache::open_readonly(&path).expect("open readonly wal db");
        let row = ro.get("KR", 99).expect("get").expect("row");
        assert_eq!(row.payload_json, p);
        assert_eq!(row.source.as_deref(), Some("sgp"));
        assert_eq!(row.fetched_at_unix_ms, T0);
        let matches: i64 = ro
            .db
            .query_row("SELECT COUNT(*) FROM matches", [], |row| row.get(0))
            .expect("readonly count matches");
        assert_eq!(matches, 2);
    }

    #[test]
    fn latest_by_game_falls_back_across_regions_and_prefers_newest() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("latest.db");
        let cache = TimelineCache::open(&path).expect("open");
        // 空表/非法 game_id 安全返回 None。
        assert!(cache.get_latest_by_game(42).unwrap().is_none());
        assert!(cache.get_latest_by_game(0).unwrap().is_none());
        assert!(cache.get_latest_by_game(-1).unwrap().is_none());

        // 同一 game_id 跨 region（离线 region 未知）：取 fetched_at 最新的一行。
        cache
            .put("HN1", 42, &payload("hn1-old"), Some("sgp"), T0)
            .expect("put hn1");
        cache
            .put("KR", 42, &payload("kr-new"), Some("sgp"), T0 + 500)
            .expect("put kr");
        cache
            .put("EUW1", 42, &payload("euw-older"), Some("sgp"), T0 + 100)
            .expect("put euw1");
        let latest = cache.get_latest_by_game(42).unwrap().expect("latest row");
        assert_eq!(latest.region, "KR");
        assert_eq!(latest.payload_json, payload("kr-new"));
        assert_eq!(latest.fetched_at_unix_ms, T0 + 500);
        // 精确 get 仍按 region 隔离，不被最新行串味。
        assert_eq!(
            cache.get("HN1", 42).unwrap().unwrap().payload_json,
            payload("hn1-old")
        );
        assert!(cache.get("NA1", 42).unwrap().is_none());
        // 其它 game_id 不受影响。
        assert!(cache.get_latest_by_game(43).unwrap().is_none());

        // 同毫秒并列：后写入者（rowid 更大）胜出。
        cache
            .put("KR", 42, &payload("kr-tie"), Some("sgp"), T0 + 500)
            .expect("put kr tie");
        cache
            .put("NA1", 42, &payload("na-tie"), Some("sgp"), T0 + 500)
            .expect("put na tie");
        let latest = cache.get_latest_by_game(42).unwrap().expect("latest tie");
        assert_eq!(latest.region, "NA1");
        assert_eq!(latest.payload_json, payload("na-tie"));

        // 只读旧库缺表：兜底查询同样安全返回 None，不报错。
        let legacy = root.path().join("legacy-missing-table.db");
        {
            let conn = Connection::open(&legacy).expect("legacy");
            conn.execute_batch("CREATE TABLE other (id INTEGER PRIMARY KEY);")
                .expect("legacy schema");
        }
        let ro = TimelineCache::open_readonly(&legacy).expect("open readonly");
        assert!(ro.get_latest_by_game(42).unwrap().is_none());
    }

    #[test]
    fn invalid_inputs_and_bad_paths_are_rejected() {
        let root = tempfile::tempdir().expect("tempdir");
        let path = root.path().join("validation.db");
        let cache = TimelineCache::open(&path).expect("open");
        for (region, game_id, payload_json) in [
            ("", 1, "{}"),
            ("   ", 1, "{}"),
            ("KR", 0, "{}"),
            ("KR", -5, "{}"),
            ("KR", 1, ""),
            ("KR", 1, "   "),
        ] {
            let error = cache
                .put(region, game_id, payload_json, None, T0)
                .expect_err("invalid input must be rejected");
            assert!(
                matches!(error, StoreError::InvalidData(_)),
                "unexpected error: {error}"
            );
        }
        // 非法 key 查询为安全空值，不写坏数据。
        assert!(cache.get("", 1).unwrap().is_none());
        assert!(cache.get("KR", -1).unwrap().is_none());
        assert!(!cache.is_fresh("KR", 0, T0, 1_000).unwrap());
        assert!(!cache.remove("", 1).unwrap());

        // 打开目录路径 / 不存在路径打开只读 → 明确错误。
        assert!(TimelineCache::open(root.path()).is_err());
        assert!(TimelineCache::open_readonly(&root.path().join("missing.db")).is_err());
    }
}
