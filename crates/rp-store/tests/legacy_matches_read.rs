//! 旧库只读查询 API 测试（账号 / 最近战绩 / 行数）。
//!
//! 使用 `test-profiles/legacy-db/rankpeek.db` 副本（仓库 gitignore，本机由工位2 复制）；
//! 副本不存在时跳过并打印原因，保证 `cargo test -p rp-store` 在无用户数据的机器上也能跑。

use std::path::PathBuf;

use rp_store::legacy_sqlite::LegacySqlite;

fn fixture_db() -> Option<PathBuf> {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-profiles/legacy-db/rankpeek.db");
    if path.is_file() {
        Some(path)
    } else {
        eprintln!(
            "skip: legacy db copy not found at {}（复制旧库副本到 test-profiles/legacy-db/ 后可跑）",
            path.display()
        );
        None
    }
}

#[test]
fn accounts_and_recent_matches_are_read_only() {
    let Some(source) = fixture_db() else {
        return;
    };
    let staging = tempfile::tempdir().expect("tempdir");
    let source_bytes = std::fs::metadata(&source).expect("source metadata").len();
    let db = LegacySqlite::open_copy(&source, staging.path()).expect("open legacy copy");

    // 源库只被复制读取，大小不变；副本落在 staging。
    assert_eq!(
        std::fs::metadata(&source).expect("source metadata").len(),
        source_bytes
    );
    assert!(staging.path().join("rankpeek.db").is_file());

    let accounts = db.accounts().expect("accounts");
    assert!(!accounts.is_empty(), "副本应有账号行");
    assert!(
        accounts
            .iter()
            .any(|account| account.puuid.len() > 10 && account.region.len() >= 2),
        "账号应包含 puuid/region"
    );

    let recent = db.recent_matches(None, 5).expect("recent matches");
    assert!(!recent.is_empty(), "副本应有战绩行");
    assert!(recent.len() <= 5);
    assert!(
        recent
            .windows(2)
            .all(|pair| pair[0].game_creation.unwrap_or(0) >= pair[1].game_creation.unwrap_or(0)),
        "应按 game_creation 降序"
    );
    let total_all = db.match_record_count(None).expect("count all");
    assert!(total_all >= recent.len() as u64);

    let account = &accounts[0];
    let scoped = db
        .recent_matches(Some(&account.puuid), 20)
        .expect("scoped matches");
    assert!(scoped
        .iter()
        .all(|record| record.account_puuid == account.puuid));
    assert!(scoped.len() <= 20);
    let total_scoped = db
        .match_record_count(Some(&account.puuid))
        .expect("count scoped");
    assert!(total_scoped >= scoped.len() as u64);
}

#[test]
fn missing_source_reports_invalid_data() {
    let staging = tempfile::tempdir().expect("tempdir");
    let missing = staging.path().join("missing.db");
    match LegacySqlite::open_copy(&missing, &staging.path().join("copy")) {
        Ok(_) => panic!("missing source must fail"),
        Err(error) => assert!(
            matches!(error, rp_store::StoreError::InvalidData(_)),
            "unexpected error: {error}"
        ),
    }
}
