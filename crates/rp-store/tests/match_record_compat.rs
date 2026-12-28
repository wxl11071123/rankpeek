//! MatchRecordRow 新增字段（gold/damage/team_kills）与旧库缺列/旧缓存 JSON 兼容测试。
//!
//! 覆盖：
//! - 全列旧库：gold_earned / total_damage_dealt_to_champions 读取；team_kills 由 raw_summary_json 同队 kills 求和；
//! - 异常 raw（畸形 JSON、缺 kills、找不到本人、空摘要）→ team_kills=None，不臆造；
//! - 旧 schema 缺 raw_summary_json / gold / total_damage / lane / role 等列 → 查询不失败，缺字段 None；
//! - 旧 schema 缺 account_puuid / id 列 → 不失败，行可读、team_kills=None；
//! - 旧缓存 row_json 无新字段 → serde(default) 反序列化为 None；

use rp_store::legacy_sqlite::{LegacySqlite, MatchRecordRow};
use rusqlite::Connection;

fn insert_row(conn: &Connection, args: &[&dyn rusqlite::ToSql]) {
    conn.execute(
        "INSERT INTO match_records
            (region, match_id, account_puuid, queue_id, game_creation, champion_id,
             kills, deaths, assists, gold_earned, total_damage_dealt_to_champions,
             raw_summary_json, fetched_at, updated_at)
         VALUES ('HN1', ?1, ?2, 2400, ?3, ?4, ?5, 0, 0, ?6, ?7, ?8, 't', 't')",
        args,
    )
    .expect("insert row");
}

#[test]
fn reads_gold_damage_and_team_kills_and_tolerates_bad_raw() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("full.db");
    {
        let conn = Connection::open(&path).expect("db");
        conn.execute_batch(
            "CREATE TABLE match_records (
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
                raw_summary_json TEXT,
                fetched_at TEXT NOT NULL,
                updated_at TEXT NOT NULL,
                hit_gold INTEGER,
                gold_earned INTEGER,
                total_damage_dealt_to_champions INTEGER
            );",
        )
        .expect("schema");
    }

    let summary_self = r#"{
        "gameId": 1,
        "participants": [
            {"participantId":1,"teamId":100,"championId":904,"stats":{"kills":7}},
            {"participantId":2,"teamId":100,"championId":1,"stats":{"kills":3}},
            {"participantId":3,"teamId":100,"championId":2,"stats":{"kills":4}},
            {"participantId":4,"teamId":200,"championId":3,"stats":{"kills":9}},
            {"participantId":5,"teamId":200,"championId":4,"kills":1}
        ],
        "participantIdentities": [
            {"participantId":1,"player":{"puuid":"self-puuid"}},
            {"participantId":2,"player":{"puuid":"teammate-a"}}
        ]
    }"#;
    let summary_other = r#"{
        "participants": [
            {"participantId":1,"teamId":100,"puuid":"other-puuid","stats":{"kills":5}},
            {"participantId":2,"teamId":100,"puuid":"teammate-b","stats":{"kills":6}},
            {"participantId":3,"teamId":200,"stats":{"kills":99}}
        ]
    }"#;
    // 同队队友缺 kills（无 stats.kills 也无 participant.kills）：不得按 0 臆造，应 None。
    let summary_missing_kills = r#"{
        "participants": [
            {"participantId":1,"teamId":100,"puuid":"self-puuid","stats":{"kills":2}},
            {"participantId":2,"teamId":100,"stats":{"deaths":1}}
        ]
    }"#;

    {
        let conn = Connection::open(&path).expect("db");
        // 行 1：本人 self-puuid 在 team100；team100 = 7+3+4 = 14。
        insert_row(
            &conn,
            &[
                &"m-self",
                &"self-puuid",
                &2000_i64,
                &904_i64,
                &7_i64,
                &Some(12345_i64),
                &Some(67890_i64),
                &summary_self,
            ],
        );
        // 行 2：另一账号 other-puuid；participant 直带 puuid（无 identities）；team100 = 5+6 = 11。
        insert_row(
            &conn,
            &[
                &"m-other",
                &"other-puuid",
                &3000_i64,
                &10_i64,
                &5_i64,
                &None::<i64>,
                &None::<i64>,
                &summary_other,
            ],
        );
        // 行 3：同队缺 kills → None。
        insert_row(
            &conn,
            &[
                &"m-missing-kills",
                &"self-puuid",
                &1000_i64,
                &1_i64,
                &2_i64,
                &None::<i64>,
                &None::<i64>,
                &summary_missing_kills,
            ],
        );
        // 行 4：畸形 raw JSON → None。
        insert_row(
            &conn,
            &[
                &"m-bad-raw",
                &"self-puuid",
                &500_i64,
                &2_i64,
                &0_i64,
                &None::<i64>,
                &None::<i64>,
                &"{not-json",
            ],
        );
        // 行 5b：raw 只有本人 1 个 participant（LCU query summary 形态）→ team_kills 必须 None，
        // 不能把本人击杀当 teamKills（避免参团虚高）。
        insert_row(
            &conn,
            &[
                &"m-single-participant",
                &"self-puuid",
                &600_i64,
                &5_i64,
                &5_i64,
                &None::<i64>,
                &None::<i64>,
                &r#"{"participants":[{"participantId":1,"teamId":100,"puuid":"self-puuid","stats":{"kills":5}}]}"#,
            ],
        );
        // 行 5：raw 合法但找不到本人 → None。
        insert_row(
            &conn,
            &[
                &"m-no-self",
                &"self-puuid",
                &400_i64,
                &3_i64,
                &0_i64,
                &None::<i64>,
                &None::<i64>,
                &r#"{"participants":[{"participantId":1,"teamId":100,"stats":{"kills":8}}]}"#,
            ],
        );
    }

    let sqlite = LegacySqlite::open(&path).expect("open");
    let rows = sqlite.recent_matches(None, 10).expect("recent");
    assert_eq!(rows.len(), 6, "六条均应可读");
    let by_id: std::collections::BTreeMap<&str, &MatchRecordRow> = rows
        .iter()
        .map(|row| (row.match_id.as_str(), row))
        .collect();

    let self_row = by_id.get("m-self").expect("m-self");
    assert_eq!(self_row.gold_earned, Some(12345));
    assert_eq!(self_row.total_damage_dealt_to_champions, Some(67890));
    assert_eq!(self_row.team_kills, Some(14), "team100 = 7+3+4");

    let other_row = by_id.get("m-other").expect("m-other");
    assert_eq!(other_row.gold_earned, None);
    assert_eq!(other_row.total_damage_dealt_to_champions, None);
    assert_eq!(
        other_row.team_kills,
        Some(11),
        "team100 = 5+6，不含 team200 的 99"
    );

    assert_eq!(
        by_id["m-missing-kills"].team_kills, None,
        "队友缺 kills 不得按 0 算"
    );
    assert_eq!(
        by_id["m-single-participant"].team_kills, None,
        "同队仅本人 1 个 participant 时不得把本人击杀当 teamKills"
    );
    assert_eq!(by_id["m-bad-raw"].team_kills, None, "畸形 raw JSON → None");
    assert_eq!(by_id["m-no-self"].team_kills, None, "找不到本人 → None");

    // 账号过滤 + 顺序（game_creation 降序）。
    let scoped = sqlite
        .recent_matches(Some("self-puuid"), 10)
        .expect("scoped");
    assert_eq!(
        scoped
            .iter()
            .map(|row| row.match_id.as_str())
            .collect::<Vec<_>>(),
        vec![
            "m-self",
            "m-missing-kills",
            "m-single-participant",
            "m-bad-raw",
            "m-no-self"
        ]
    );
    let latest = sqlite.recent_matches(None, 1).expect("limit 1");
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].match_id, "m-other");
    assert_eq!(sqlite.match_record_count(Some("self-puuid")).unwrap(), 5);
    assert_eq!(sqlite.match_record_count(None).unwrap(), 6);
}

#[test]
fn tolerates_old_schema_missing_raw_and_new_columns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("old-schema.db");
    {
        let conn = Connection::open(&path).expect("db");
        // 旧迁移前 schema：没有 raw_summary_json / gold_earned / total_damage / lane / role 等列。
        conn.execute_batch(
            "CREATE TABLE match_records (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                region TEXT NOT NULL,
                match_id TEXT NOT NULL,
                account_puuid TEXT NOT NULL,
                queue_id INTEGER,
                game_creation INTEGER,
                champion_id INTEGER,
                win INTEGER,
                kills INTEGER,
                deaths INTEGER,
                assists INTEGER,
                fetched_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            INSERT INTO match_records
                (region, match_id, account_puuid, queue_id, game_creation, champion_id,
                 win, kills, deaths, assists, fetched_at, updated_at)
            VALUES ('HN1','old-match','self-puuid',420,1000,233,0,2,5,9,'t','t');",
        )
        .expect("old schema");
    }
    let sqlite = LegacySqlite::open(&path).expect("open old schema");
    let rows = sqlite
        .recent_matches(Some("self-puuid"), 10)
        .expect("must not fail");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.match_id, "old-match");
    assert_eq!(row.gold_earned, None);
    assert_eq!(row.total_damage_dealt_to_champions, None);
    assert_eq!(row.team_kills, None);
    assert_eq!(row.lane, None);
    assert_eq!(row.role, None);
    assert_eq!(row.queue_name, None);
    assert_eq!(row.game_mode, None);
    assert_eq!(row.game_version, None);
    assert_eq!(row.game_duration, None);
    assert_eq!(sqlite.match_record_count(Some("self-puuid")).unwrap(), 1);
    assert_eq!(sqlite.match_record_count(None).unwrap(), 1);
}

#[test]
fn tolerates_old_schema_missing_account_puuid_and_id_columns() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("very-old.db");
    {
        let conn = Connection::open(&path).expect("db");
        conn.execute_batch(
            "CREATE TABLE match_records (
                region TEXT NOT NULL,
                match_id TEXT NOT NULL,
                raw_summary_json TEXT,
                fetched_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            INSERT INTO match_records (region, match_id, raw_summary_json, fetched_at, updated_at)
            VALUES ('HN1','ancient-match','{\"participants\":[{\"participantId\":1,\"teamId\":100,\"stats\":{\"kills\":3}}]}','t','t');",
        )
        .expect("minimal schema");
    }
    let sqlite = LegacySqlite::open(&path).expect("open minimal");
    let rows = sqlite.recent_matches(None, 10).expect("must not fail");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].match_id, "ancient-match");
    assert_eq!(rows[0].account_puuid, "");
    assert_eq!(
        rows[0].team_kills, None,
        "无 account_puuid 无法定位本人 → None"
    );
    assert_eq!(sqlite.match_record_count(None).unwrap(), 1);
    assert_eq!(sqlite.match_record_count(Some("self-puuid")).unwrap(), 0);
    assert!(sqlite
        .recent_matches(Some("self-puuid"), 10)
        .expect("filter on missing column")
        .is_empty());
}

#[test]
fn old_cached_row_json_without_new_fields_deserializes_to_none() {
    // 模拟旧版 match_cache.games.row_json（无新字段）：serde(default) 应补 None。
    let old_json = r#"{
        "id": 1,
        "region": "HN1",
        "match_id": "500961477736",
        "account_puuid": "demo-puuid",
        "queue_id": 2400,
        "queue_name": "海克斯大乱斗",
        "game_mode": "KIWI",
        "game_version": "16.21",
        "game_creation": 1795967077353,
        "game_duration": 864,
        "champion_id": 517,
        "win": 1,
        "kills": 4,
        "deaths": 8,
        "assists": 28,
        "lane": "NONE",
        "role": "SUPPORT",
        "fetched_at": "2026-11-29T15:59:24.801Z",
        "updated_at": "2026-11-29T15:59:24.801Z"
    }"#;
    let row: MatchRecordRow = serde_json::from_str(old_json).expect("old cache row");
    assert_eq!(row.match_id, "500961477736");
    assert_eq!(row.gold_earned, None);
    assert_eq!(row.total_damage_dealt_to_champions, None);
    assert_eq!(row.team_kills, None);

    // 新字段 roundtrip 保持。
    let mut updated = row.clone();
    updated.gold_earned = Some(18456);
    updated.total_damage_dealt_to_champions = Some(105346);
    updated.team_kills = Some(46);
    let encoded = serde_json::to_string(&updated).expect("serialize");
    let decoded: MatchRecordRow = serde_json::from_str(&encoded).expect("deserialize");
    assert_eq!(decoded, updated);
}
