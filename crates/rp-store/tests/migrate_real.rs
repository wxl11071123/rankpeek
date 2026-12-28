//! 真实旧数据副本上的迁移验收：行数/摘要一致、幂等、中断恢复、回滚、源目录不被修改。

mod common;

use std::path::{Path, PathBuf};

use rp_store::checksum::sha256_file;
use rp_store::migrate::{self, MigrateOptions, VerifyOptions};
use rp_store::StoreError;

struct RealFixture {
    old_root: PathBuf,
    electron_user_data: PathBuf,
}

fn real_fixture() -> Option<RealFixture> {
    let profile = common::profile_dir()?;
    let old_root = common::real_old_root(&profile);
    let electron_user_data = common::real_electron_user_data(&profile);
    if !old_root.is_dir() || !electron_user_data.join("rankpeek.db").is_file() {
        return None;
    }
    Some(RealFixture {
        old_root,
        electron_user_data,
    })
}

fn rows(report: &rp_store::MigrationReport) -> std::collections::BTreeMap<String, u64> {
    report
        .sqlite
        .as_ref()
        .expect("sqlite report")
        .tables
        .iter()
        .map(|table| (table.table.clone(), table.target_rows))
        .collect()
}

#[test]
fn real_migrate_verify_idempotent_rollback() {
    let Some(fixture) = real_fixture() else {
        eprintln!("skip: test-profiles/old-user-data not present");
        return;
    };
    let source_db = fixture.electron_user_data.join("rankpeek.db");
    let source_user_store = fixture.old_root.join("user-store/rankpeek-user-store.json");
    let source_h2 = fixture.old_root.join("cache/rankpeek-cache.mv.db");
    let db_before = sha256_file(&source_db).expect("db sha before");
    let user_store_before = sha256_file(&source_user_store).expect("user-store sha before");
    let h2_before = sha256_file(&source_h2).expect("h2 sha before");

    let directory = tempfile::tempdir().expect("tempdir");
    let new_root = directory.path().join("new-user-data");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    let report = migrate::migrate(&options).expect("real migrate");
    assert!(report.ok);
    assert!(!report.reused_previous_run);
    assert_eq!(report.sqlite.as_ref().unwrap().integrity_check, "ok");
    let row_counts = rows(&report);
    assert_eq!(row_counts.get("summoner_accounts"), Some(&3));
    assert_eq!(row_counts.get("match_records"), Some(&368));
    assert_eq!(row_counts.get("match_details"), Some(&129));
    assert_eq!(row_counts.get("ai_analysis_results"), Some(&0));
    assert!(report
        .sqlite
        .as_ref()
        .unwrap()
        .tables
        .iter()
        .all(|table| table.matched));

    let user_store = report.user_store.as_ref().expect("user-store report");
    assert_eq!(user_store.merged_tag_ids.len(), 8);
    assert!(user_store
        .merged_settings_keys
        .iter()
        .any(|key| key == "match"));
    assert!(user_store
        .merged_settings_keys
        .iter()
        .any(|key| key == "hextech"));
    assert_eq!(
        user_store.output_sha256,
        sha256_file(Path::new(&user_store.output_path)).expect("output sha")
    );

    let local_storage = report
        .local_storage
        .as_ref()
        .expect("real local storage report");
    assert!(
        local_storage.entries >= 20,
        "real leveldb entries={}",
        local_storage.entries
    );
    assert!(local_storage
        .origins
        .iter()
        .any(|origin| origin == "file://"));
    assert!(Path::new(&local_storage.output_path).is_file());

    let h2_user_data = report.h2_user_data.as_ref().expect("h2 user data report");
    assert_eq!(h2_user_data.status, "pending_product_confirmation");
    assert!(h2_user_data
        .notes
        .iter()
        .any(|note| note.contains("待产品确认")));

    let h2 = report.h2.as_ref().expect("h2 report");
    assert!(h2.present, "旧 H2 缓存应被识别");
    assert!(h2.header_ok, "H2 MVStore 头应被识别");
    assert_eq!(h2.main_bytes, 49_762_304, "live H2 缓存大小");
    for table in ["ai_provider_keys", "ai_analysis_runs", "cost_events"] {
        assert!(
            h2.user_table_markers.iter().any(|name| name == table),
            "H2 文件里应能扫到用户数据表 {table}"
        );
    }
    assert!(h2
        .export_command
        .as_deref()
        .unwrap_or("")
        .contains("org.h2.tools.Script"));

    let verify = migrate::verify(&VerifyOptions::new(
        &fixture.old_root,
        &fixture.electron_user_data,
        &new_root,
    ))
    .expect("real verify");
    assert!(verify.ok, "verify 应通过: {:?}", verify.warnings);
    assert!(verify.sqlite.as_ref().unwrap().matched);
    assert!(verify.user_store.as_ref().unwrap().matched);
    assert!(
        verify
            .local_storage
            .as_ref()
            .expect("local storage verify")
            .matched
    );

    // 源目录只读：迁移前后哈希不变。
    assert_eq!(sha256_file(&source_db).unwrap(), db_before);
    assert_eq!(sha256_file(&source_user_store).unwrap(), user_store_before);
    assert_eq!(sha256_file(&source_h2).unwrap(), h2_before);

    // 重复运行：复用上次结果，不重写数据库。
    let db_sha = sha256_file(&new_root.join("rankpeek.db")).unwrap();
    let second = migrate::migrate(&options).expect("second real migrate");
    assert!(second.reused_previous_run);
    assert_eq!(sha256_file(&new_root.join("rankpeek.db")).unwrap(), db_sha);

    // 回滚：新目录产物移入 rollback-*，备份保留，旧目录仍不动。
    let backup_dir = report.backup_dir.clone().expect("backup dir");
    let rollback = migrate::rollback(&new_root).expect("rollback");
    assert!(rollback.ok, "rollback warnings: {:?}", rollback.warnings);
    assert!(!new_root.join("rankpeek.db").exists());
    assert!(Path::new(&backup_dir).join("MANIFEST.json").is_file());
    assert_eq!(sha256_file(&source_db).unwrap(), db_before);
}

#[test]
fn real_interrupted_migration_recovers() {
    let Some(fixture) = real_fixture() else {
        eprintln!("skip: test-profiles/old-user-data not present");
        return;
    };
    let directory = tempfile::tempdir().expect("tempdir");
    let new_root = directory.path().join("new-user-data");
    let mut options =
        MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    options.fail_after_step = Some(3);
    let error = migrate::migrate(&options).expect_err("should fail after sqlite step");
    assert!(matches!(error, StoreError::InjectedFailure(3)));
    assert!(new_root.join("rankpeek.db").is_file(), "SQLite 步骤已完成");

    options.fail_after_step = None;
    let report = migrate::migrate(&options).expect("recovered real migrate");
    assert!(report.ok);
    let row_counts = rows(&report);
    assert_eq!(row_counts.get("match_records"), Some(&368));
    let verify = migrate::verify(&VerifyOptions::new(
        &fixture.old_root,
        &fixture.electron_user_data,
        &new_root,
    ))
    .expect("verify after recovery");
    assert!(verify.ok);
}
