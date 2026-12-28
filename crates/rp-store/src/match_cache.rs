//! Native history cache. Legacy databases are never passed to this writer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use crate::error::{IoContext, JsonContext, Result, StoreError};
use crate::{parse_match_detail_json, AccountRow, MatchDetail, MatchDetailSource, MatchRecordRow};

/// Clear the native cache only. Keep the DB in place for active readers.
pub fn clear_cached_games(path: &Path) -> Result<()> {
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_secs(2))?;
    let tx = db.transaction()?;
    for table in ["timeline_cache", "games", "accounts"] {
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [table],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
    }
    tx.commit()?;
    db.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
    Ok(())
}

pub struct CachedMatches {
    pub account: AccountRow,
    pub rows: Vec<MatchRecordRow>,
}

pub struct MatchCache {
    db: Connection,
    path: PathBuf,
}

impl MatchCache {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).ctx(parent)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS accounts (
                 puuid TEXT PRIMARY KEY,
                 profile_json TEXT NOT NULL,
                 synced_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS games (
                 puuid TEXT NOT NULL,
                 game_id TEXT NOT NULL,
                 started_at INTEGER,
                 row_json TEXT,
                 summary_json TEXT,
                 detail_json TEXT,
                 PRIMARY KEY (puuid, game_id)
             );
             CREATE INDEX IF NOT EXISTS games_by_account_time ON games(puuid, started_at DESC);",
        )?;
        Ok(Self {
            db,
            path: path.to_owned(),
        })
    }

    pub fn open_readonly(path: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        Ok(Self {
            db,
            path: path.to_owned(),
        })
    }

    /// A refresh commits the account and all its rows together, keeping earlier cached games.
    pub fn save_recent(
        &mut self,
        account: &AccountRow,
        rows: &[(MatchRecordRow, String)],
        limit: usize,
    ) -> Result<()> {
        let profile = serde_json::to_string(account).ctx(&self.path)?;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO accounts VALUES (?1, ?2, ?3)
             ON CONFLICT(puuid) DO UPDATE SET profile_json=excluded.profile_json, synced_at=excluded.synced_at",
            params![account.puuid, profile, rp_core::now_unix_ms() as i64],
        )?;
        {
            let mut write = tx.prepare(
                "INSERT INTO games (puuid, game_id, started_at, row_json, summary_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(puuid, game_id) DO UPDATE SET started_at=excluded.started_at,
                      row_json=excluded.row_json, summary_json=excluded.summary_json",
            )?;
            for (row, summary) in rows {
                if row.account_puuid != account.puuid {
                    return Err(StoreError::InvalidData("战绩与待同步账号不匹配".to_owned()));
                }
                let row_json = serde_json::to_string(row).ctx(&self.path)?;
                write.execute(params![
                    account.puuid,
                    row.match_id,
                    row.game_creation,
                    row_json,
                    summary
                ])?;
            }
        }
        tx.execute(
            "DELETE FROM games WHERE puuid = ?1 AND game_id IN (
                 SELECT game_id FROM games WHERE puuid = ?1 AND row_json IS NOT NULL
                 ORDER BY started_at DESC, game_id DESC LIMIT -1 OFFSET ?2
             )",
            params![account.puuid, limit as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Offline starts use the last synced account. A known account never falls back to another.
    pub fn recent(&self, puuid: Option<&str>, limit: usize) -> Result<Option<CachedMatches>> {
        let profile = self
            .db
            .query_row(
                "SELECT profile_json FROM accounts WHERE ?1 IS NULL OR puuid = ?1
             ORDER BY synced_at DESC, rowid DESC LIMIT 1",
                [puuid],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        let Some(profile) = profile else {
            return Ok(None);
        };
        let account: AccountRow = serde_json::from_str(&profile).ctx(&self.path)?;
        let mut query = self.db.prepare(
            "SELECT row_json FROM games WHERE puuid = ?1 AND row_json IS NOT NULL
             ORDER BY started_at DESC, game_id DESC LIMIT ?2",
        )?;
        let rows = query.query_map(params![account.puuid, limit as i64], |row| {
            row.get::<_, String>(0)
        })?;
        let rows = rows
            .map(|row| {
                let row = row?;
                serde_json::from_str(&row).ctx(&self.path)
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Some(CachedMatches { account, rows }))
    }

    pub fn detail(&self, puuid: &str, game_id: &str) -> Result<Option<MatchDetail>> {
        let raw = self
            .db
            .query_row(
                "SELECT detail_json, summary_json FROM games WHERE puuid = ?1 AND game_id = ?2",
                params![puuid, game_id],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?;
        Ok(raw.and_then(|(detail, summary)| {
            detail
                .as_deref()
                .and_then(|raw| parse_match_detail_json(raw, None, MatchDetailSource::MatchDetails))
                .or_else(|| {
                    summary.as_deref().and_then(|raw| {
                        parse_match_detail_json(raw, None, MatchDetailSource::MatchSummary)
                    })
                })
        }))
    }

    pub fn save_detail(&self, puuid: &str, game_id: &str, raw: &str) -> Result<MatchDetail> {
        let detail = parse_match_detail_json(raw, None, MatchDetailSource::MatchDetails)
            .filter(|game| game.match_id == game_id && has_opponents(game))
            .ok_or_else(|| {
                StoreError::InvalidData("游戏客户端未返回双方完整对局数据".to_owned())
            })?;
        // When the response identifies all the participants, reject an unrelated game.
        if detail
            .participants
            .iter()
            .all(|player| player.puuid.is_some())
            && !detail
                .participants
                .iter()
                .any(|player| player.puuid.as_deref() == Some(puuid))
        {
            return Err(StoreError::InvalidData(
                "对局详情与所选玩家不匹配".to_owned(),
            ));
        }
        self.db.execute(
            "INSERT INTO games (puuid, game_id, detail_json) VALUES (?1, ?2, ?3)
             ON CONFLICT(puuid, game_id) DO UPDATE SET detail_json=excluded.detail_json",
            params![puuid, game_id, raw],
        )?;
        Ok(detail)
    }
}

fn has_opponents(game: &MatchDetail) -> bool {
    let mut teams = game
        .participants
        .iter()
        .map(|player| player.team_id)
        .filter(|team| *team > 0);
    teams
        .next()
        .is_some_and(|first| teams.any(|team| team != first))
}
