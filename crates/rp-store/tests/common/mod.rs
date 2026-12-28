//! 测试公共工具：真实副本路径解析、合成旧数据夹具。
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use rp_store::legacy_sqlite;

/// 真实旧数据副本目录（test-profiles/old-user-data）；不存在时返回 None（测试跳过）。
pub fn profile_dir() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("RP_TEST_PROFILE_DIR") {
        let path = PathBuf::from(value);
        if path.is_dir() {
            return Some(path);
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidate = manifest_dir
        .join("..")
        .join("..")
        .join("test-profiles")
        .join("old-user-data");
    if candidate.is_dir() {
        return Some(candidate);
    }
    None
}

/// 真实副本里的旧后端数据根（~/.rankpeek 的副本）。
pub fn real_old_root(profile: &Path) -> PathBuf {
    profile.join("local-data")
}

/// 真实副本里的 Electron userData。
pub fn real_electron_user_data(profile: &Path) -> PathBuf {
    profile.join("electron-user-data")
}

/// 真实的旧库路径（优先 .research 的新鲜副本，其次 test-profiles 的验收副本）。
pub fn match_detail_db() -> Option<PathBuf> {
    if let Ok(value) = std::env::var("RP_MATCH_DETAIL_DB") {
        let path = PathBuf::from(value);
        if path.is_file() {
            return Some(path);
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let candidates = [
        manifest_dir
            .join("..")
            .join("..")
            .join(".research")
            .join("store-match-detail")
            .join("rankpeek.db"),
        manifest_dir
            .join("..")
            .join("..")
            .join("test-profiles")
            .join("old-user-data")
            .join("electron-user-data")
            .join("rankpeek.db"),
    ];
    candidates.into_iter().find(|path| path.is_file())
}

/// 合成旧数据夹具（含 WAL 未回放的真实场景、3 份 user-store 副本、H2 假文件）。
pub struct SyntheticFixture {
    pub root: PathBuf,
    pub old_root: PathBuf,
    pub electron_user_data: PathBuf,
}

/// 构造合成旧数据目录。
pub fn build_synthetic(root: &Path) -> SyntheticFixture {
    let old_root = root.join("local-data");
    let electron_user_data = root.join("electron-user-data");
    fs::create_dir_all(old_root.join("user-store")).unwrap();
    fs::create_dir_all(old_root.join("cache")).unwrap();
    fs::create_dir_all(electron_user_data.join("user-store")).unwrap();
    fs::create_dir_all(electron_user_data.join("hextech")).unwrap();

    build_wal_sqlite(&root.join("scratch-db"), &electron_user_data);

    // user-store：live（新）与 electron（旧）两份，字段有覆盖也有互补。
    let live = serde_json::json!({
        "schemaVersion": 1,
        "settings": {"match": {"defaultQueueMode": 420}},
        "tagConfigs": [
            {"id": "tag-a", "name": "{N}连胜", "desc": "live", "good": true, "enabled": true, "isDefault": true,
             "condition": {"type": "history", "filters": [{"type": "queue", "ids": [420]}],
                           "refresh": {"type": "streak", "min": 3, "kind": "WIN"}},
             "futureTagField": {"x": 1}},
            {"id": "tag-b", "name": "新标签", "enabled": true}
        ],
        "metadata": {"createdAt": 1000, "updatedAt": 3000},
        "futureTopField": {"keep": true}
    });
    write_json(&old_root.join("user-store/rankpeek-user-store.json"), &live);
    let older = serde_json::json!({
        "schemaVersion": 1,
        "settings": {"match": {"defaultQueueMode": 0}, "hextech": {"contributionEnabled": false}},
        "tagConfigs": [
            {"id": "tag-a", "name": "旧名字", "enabled": true},
            {"id": "tag-c", "name": "旧标签", "enabled": true}
        ],
        "metadata": {"createdAt": 500, "updatedAt": 2000}
    });
    write_json(
        &electron_user_data.join("user-store/rankpeek-user-store.json"),
        &older,
    );
    // 坏文件备份：只应进备份，不参与合并。
    fs::write(
        electron_user_data.join("user-store/rankpeek-user-store.corrupt-20260101000000000.json"),
        b"{not-json",
    )
    .unwrap();

    // 设置/状态文件。
    write_json(
        &electron_user_data.join("window-bounds.json"),
        &serde_json::json!({"x": 1, "y": 2, "width": 3, "height": 4}),
    );
    write_json(
        &electron_user_data.join("hextech/contribution-state.json"),
        &serde_json::json!({"installId": "rp-test", "uploadedGameKeys": ["k1"]}),
    );
    fs::write(electron_user_data.join("install-id"), b"test-install-id\n").unwrap();

    // 合成 Electron Local Storage（LevelDB）设置，验证 LevelDB 解析/默认值/幂等。
    build_synthetic_leveldb(&electron_user_data);

    // 假 H2 文件：MVStore 头 + 用户数据表名 + 缓存表名（只测识别，不解析内容）。
    let mut h2 = Vec::new();
    h2.extend_from_slice(
        b"H:2,block:1df,blockSize:1000,chunk:177fe,created:1a159d6598d,format:2\n",
    );
    h2.extend_from_slice(b"rankpeek-cache");
    h2.extend_from_slice(b"ai_provider_keys");
    h2.extend_from_slice(b"match_cache");
    fs::write(old_root.join("cache/rankpeek-cache.mv.db"), &h2).unwrap();
    fs::write(
        old_root.join("cache/rankpeek-cache.trace.db"),
        b"2026-01-01 trace\n",
    )
    .unwrap();

    SyntheticFixture {
        root: root.to_path_buf(),
        old_root,
        electron_user_data,
    }
}

fn write_json(path: &Path, value: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// 建一个 WAL 模式、且 -wal 里还有未回放事务的 SQLite 旧库副本。
///
/// 做法：在 scratch 目录建库并写入后，保持连接打开，把 db/-wal/-shm 三件套复制到目标目录，
/// 再关闭连接。目标目录里的副本就处于“WAL 有未 checkpoint 事务”的真实旧版状态。
fn build_wal_sqlite(scratch_dir: &Path, electron_user_data: &Path) {
    fs::create_dir_all(scratch_dir).unwrap();
    let scratch_db = scratch_dir.join("rankpeek.db");
    let connection = rusqlite::Connection::open(&scratch_db).unwrap();
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .unwrap();
    connection
        .pragma_update(None, "synchronous", "NORMAL")
        .unwrap();
    connection
        .execute_batch(legacy_sqlite::NEW_SCHEMA_SQL)
        .unwrap();
    {
        let transaction = connection.unchecked_transaction().unwrap();
        for index in 1..=2 {
            transaction
                .execute(
                    "INSERT INTO summoner_accounts(id, region, puuid, game_name, tag_line, last_selected, created_at, updated_at)
                     VALUES (?1, 'HN1', ?2, ?3, '0001', 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    rusqlite::params![index, format!("puuid-{index}"), format!("name-{index}")],
                )
                .unwrap();
        }
        for index in 1..=5 {
            transaction
                .execute(
                    "INSERT INTO match_records(id, region, match_id, account_puuid, queue_id, queue_name, game_mode,
                        game_creation, game_duration, champion_id, win, kills, deaths, assists, raw_summary_json, fetched_at, updated_at)
                     VALUES (?1, 'HN1', ?2, 'puuid-1', 2400, '海斗', 'ARAM', ?3, 1200, 901, 1, 5, 2, 8, '{\"ok\":true}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                    rusqlite::params![index, format!("HN1_{index}"), 1_780_000_000_000i64 + index],
                )
                .unwrap();
        }
        transaction
            .execute(
                "INSERT INTO match_details(id, region, match_id, raw_detail_json, source, schema_version, fetched_at, updated_at)
                 VALUES (1, 'HN1', 'HN1_1', '{\"detail\":true}', 'rankpeek-backend', 1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                [],
            )
            .unwrap();
        for (version, name) in [
            (1, "1_init_user_database"),
            (2, "2_match_record_enhanced_summary_columns"),
            (3, "3_ai_analysis_match_bound_records"),
            (4, "4_remove_rankpeek_server_mock_ai_results"),
            (5, "5_match_records_account_retention_index"),
        ] {
            transaction
                .execute(
                    "INSERT INTO schema_migrations(version, name, applied_at) VALUES (?1, ?2, '2026-01-01T00:00:00Z')",
                    rusqlite::params![version, name],
                )
                .unwrap();
        }
        transaction.commit().unwrap();
    }
    let target_db = electron_user_data.join("rankpeek.db");
    for suffix in ["", "-wal", "-shm"] {
        let source = with_suffix(&scratch_db, suffix);
        if source.is_file() {
            fs::copy(&source, with_suffix(&target_db, suffix)).unwrap();
        }
    }
    connection.close().unwrap();
}

/// 用 rusty-leveldb 造一个 Chromium Local Storage 格式的小 LevelDB。
fn build_synthetic_leveldb(electron_user_data: &Path) {
    let dir = electron_user_data.join("Local Storage").join("leveldb");
    fs::create_dir_all(&dir).unwrap();
    let options = rusty_leveldb::Options {
        create_if_missing: true,
        ..rusty_leveldb::Options::default()
    };
    let mut database = rusty_leveldb::DB::open(&dir, options).unwrap();
    // Chromium 键格式：_<origin>\x00<key>（本机实测新版本还有一个 0x01 前缀字节）。
    let mut put = |origin: &str, key: &str, value: &[u8]| {
        let mut encoded = Vec::new();
        encoded.extend_from_slice(b"_");
        encoded.extend_from_slice(origin.as_bytes());
        encoded.push(0);
        encoded.push(1);
        encoded.extend_from_slice(key.as_bytes());
        database.put(&encoded, value).unwrap();
    };
    // 值格式：首字节 1 = Latin-1/UTF-8；0 = UTF-16LE。
    put("file://", "rankpeek-theme", b"\x01light");
    put("file://", "rankpeek.locale", b"\x01en-US");
    put("file://", "rankpeek.hextech.overlayAutoOpen", b"\x011");
    put("file://", "hextech.inGamePanelPinned", b"\x011");
    put("file://", "rankpeek.privacyMode", b"\x010");
    let mut utf16_value = vec![0u8];
    for unit in "{\"lastLookupName\":\"测试乙#12345\"}".encode_utf16() {
        utf16_value.extend_from_slice(&unit.to_le_bytes());
    }
    put("file://", "rankpeek:summoner:recent-lookups", &utf16_value);
    database.put(b"META:file://", b"\x08\x01").unwrap();
    let _ = database.close();
}

/// 追加文件后缀。
pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}
