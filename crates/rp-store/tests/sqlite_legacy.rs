//! 旧 SQLite 只读兼容测试：合成 WAL 场景 + 真实副本盘点。

mod common;

use rp_store::legacy_sqlite::{self, LegacySqlite};

#[test]
fn synthetic_wal_is_replayed_on_copy() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let db_path = fixture.electron_user_data.join("rankpeek.db");
    let wal_path = common::with_suffix(&db_path, "-wal");
    assert!(wal_path.is_file(), "合成夹具应带 -wal 文件");
    assert!(
        std::fs::metadata(&wal_path).unwrap().len() > 0,
        "-wal 应包含未回放事务"
    );

    let legacy = LegacySqlite::open(&db_path).expect("open legacy db");
    let inventory = legacy.inventory().expect("inventory");
    assert_eq!(inventory.integrity_check, "ok");
    assert_eq!(inventory.journal_mode.to_lowercase(), "wal");
    let rows: std::collections::BTreeMap<_, _> = inventory
        .tables
        .iter()
        .map(|table| (table.name.clone(), table.rows))
        .collect();
    assert_eq!(rows.get("summoner_accounts"), Some(&2));
    assert_eq!(rows.get("match_records"), Some(&5));
    assert_eq!(rows.get("match_details"), Some(&1));
    assert_eq!(rows.get("ai_analysis_results"), Some(&0));
    assert_eq!(
        inventory
            .schema_migrations
            .iter()
            .map(|row| row.version)
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );
}

#[test]
fn copy_user_tables_into_target_matches_digest() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let db_path = fixture.electron_user_data.join("rankpeek.db");
    let legacy = LegacySqlite::open(&db_path).expect("open legacy db");
    let source_digests = legacy.digest_user_tables().expect("source digests");

    let target_path = directory.path().join("target.db");
    let connection = legacy_sqlite::open_target(&target_path).expect("open target");
    legacy_sqlite::create_schema(&connection).expect("schema");
    let report = legacy
        .copy_user_tables_into(&connection, |_, _| Ok(()))
        .expect("copy");
    assert!(
        report.tables.iter().all(|table| table.matched),
        "digest 必须一致"
    );
    assert_eq!(report.schema_migrations_rows, 5);
    for digest in source_digests {
        let target = legacy_sqlite::digest_table(
            &connection,
            &digest.table,
            &legacy_sqlite::table_column_names(&connection, &digest.table).unwrap(),
        )
        .unwrap();
        assert_eq!(target.rows, digest.rows, "{} 行数", digest.table);
        assert_eq!(target.sha256, digest.sha256, "{} 内容摘要", digest.table);
    }
}

#[test]
fn real_inventory_matches_expected_counts() {
    let Some(profile) = common::profile_dir() else {
        eprintln!("skip: test-profiles/old-user-data not present");
        return;
    };
    let db_path = common::real_electron_user_data(&profile).join("rankpeek.db");
    if !db_path.is_file() {
        eprintln!("skip: real rankpeek.db not present");
        return;
    }
    let before = rp_store::checksum::sha256_file(&db_path).expect("sha before");
    let legacy = LegacySqlite::open(&db_path).expect("open real db");
    let inventory = legacy.inventory().expect("inventory");
    assert_eq!(inventory.integrity_check, "ok");
    let rows: std::collections::BTreeMap<_, _> = inventory
        .tables
        .iter()
        .map(|table| (table.name.clone(), table.rows))
        .collect();
    assert_eq!(rows.get("summoner_accounts"), Some(&3));
    assert_eq!(rows.get("match_records"), Some(&368));
    assert_eq!(rows.get("match_details"), Some(&129));
    assert_eq!(rows.get("ai_analysis_results"), Some(&0));
    assert_eq!(
        inventory
            .schema_migrations
            .iter()
            .map(|row| row.version)
            .collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );
    let after = rp_store::checksum::sha256_file(&db_path).expect("sha after");
    assert_eq!(before, after, "只读盘点不得修改源文件");
}
