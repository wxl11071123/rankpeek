//! 合成夹具上的迁移框架测试：幂等、中断恢复、回滚、篡改检测、H2 锁检测。

mod common;

use std::path::Path;

use rp_store::checksum::sha256_file;
use rp_store::migrate::{self, MigrateOptions, StepStatus, VerifyOptions};
use rp_store::StoreError;

fn table_rows(report: &rp_store::MigrationReport) -> std::collections::BTreeMap<String, u64> {
    report
        .sqlite
        .as_ref()
        .expect("sqlite report")
        .tables
        .iter()
        .map(|table| (table.table.clone(), table.target_rows))
        .collect()
}

fn has_leftover_temps(root: &Path) -> bool {
    std::fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
        })
        .unwrap_or(false)
}

#[test]
fn synthetic_migrate_verify_and_reuse() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let new_root = directory.path().join("new-user-data");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);

    let report = migrate::migrate(&options).expect("migrate");
    assert!(report.ok);
    assert!(!report.reused_previous_run);
    let rows = table_rows(&report);
    assert_eq!(rows.get("summoner_accounts"), Some(&2));
    assert_eq!(rows.get("match_records"), Some(&5));
    assert_eq!(rows.get("match_details"), Some(&1));
    assert_eq!(rows.get("ai_analysis_results"), Some(&0));
    assert!(report
        .sqlite
        .as_ref()
        .unwrap()
        .tables
        .iter()
        .all(|table| table.matched));

    let user_store = report.user_store.as_ref().expect("user-store report");
    assert_eq!(user_store.merged_tag_ids.len(), 3, "tag-a/tag-b/tag-c");
    assert!(user_store
        .merged_settings_keys
        .iter()
        .any(|key| key == "hextech"));
    assert!(user_store
        .warnings
        .iter()
        .any(|warning| warning.contains("tag id 'tag-a'")));
    // 未知字段必须保留到输出文件。
    let output = rp_store::UserStore::from_file(Path::new(&user_store.output_path)).unwrap();
    assert!(output.unknown.contains_key("futureTopField"));
    assert!(output.tag_configs[0].unknown.contains_key("futureTagField"));

    assert!(report.settings.iter().all(|file| file.copied));
    let local_storage = report.local_storage.as_ref().expect("local storage report");
    assert!(
        local_storage.entries >= 6,
        "entries={}",
        local_storage.entries
    );
    assert_eq!(local_storage.origins, vec!["file://".to_string()]);
    assert!(local_storage.output_sha256.len() == 64);
    let h2 = report.h2.as_ref().expect("h2 report");
    assert!(h2.present && h2.header_ok);
    assert!(h2
        .user_table_markers
        .iter()
        .any(|name| name == "ai_provider_keys"));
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
    .expect("verify");
    assert!(
        verify.ok,
        "verify 应通过: warnings={:?} sqlite={:?} user_store={:?} local_storage={:?}",
        verify.warnings,
        verify.sqlite.as_ref().map(|sqlite| sqlite.matched),
        verify.user_store.as_ref().map(|store| store.matched),
        verify.local_storage.as_ref().map(|store| store.matched)
    );
    assert!(verify.sqlite.as_ref().unwrap().matched);
    assert!(
        verify
            .local_storage
            .as_ref()
            .expect("local storage verify")
            .matched
    );
    let h2_user_data = report.h2_user_data.as_ref().expect("h2 user data report");
    assert_eq!(h2_user_data.status, "pending_product_confirmation");
    assert!(h2_user_data
        .tables
        .iter()
        .any(|name| name == "ai_provider_keys"));

    // 重复运行：直接复用，不重写数据库。
    let db_sha_before = sha256_file(&new_root.join("rankpeek.db")).unwrap();
    let second = migrate::migrate(&options).expect("second migrate");
    assert!(second.reused_previous_run);
    assert_eq!(second.steps[0].status, StepStatus::Skipped);
    assert_eq!(
        sha256_file(&new_root.join("rankpeek.db")).unwrap(),
        db_sha_before
    );
    assert!(!has_leftover_temps(&new_root));
}

#[test]
fn synthetic_interrupted_then_recovered() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let new_root = directory.path().join("new-user-data");

    // 中断点 1：备份 + staging 完成后失败（SQLite 还没迁移）。
    let mut options =
        MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    options.fail_after_step = Some(2);
    let error = migrate::migrate(&options).expect_err("should fail after step 2");
    assert!(matches!(error, StoreError::InjectedFailure(2)));
    assert!(!new_root.join("rankpeek.db").exists());

    // 重跑：应自动续做并成功。
    options.fail_after_step = None;
    let report = migrate::migrate(&options).expect("recovered migrate");
    assert!(report.ok);
    assert_eq!(table_rows(&report).get("match_records"), Some(&5));

    // 中断点 2：复制到第 2 行时崩溃（留下 .tmp- 文件）。
    let new_root_2 = directory.path().join("new-user-data-2");
    let mut options_2 =
        MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root_2);
    options_2.fail_after_sqlite_rows = Some(2);
    let error = migrate::migrate(&options_2).expect_err("should fail during row copy");
    assert!(matches!(error, StoreError::InjectedFailure(0)));
    assert!(!new_root_2.join("rankpeek.db").exists());

    options_2.fail_after_sqlite_rows = None;
    let report_2 = migrate::migrate(&options_2).expect("recovered after row-copy crash");
    assert!(report_2.ok);
    assert!(
        !has_leftover_temps(&new_root_2),
        "重跑应清理残留 .tmp- 文件"
    );
    let verify = migrate::verify(&VerifyOptions::new(
        &fixture.old_root,
        &fixture.electron_user_data,
        &new_root_2,
    ))
    .expect("verify");
    assert!(
        verify.ok,
        "verify failed: warnings={:?} sqlite={:?} user_store={:?} local_storage={:?}",
        verify.warnings,
        verify.sqlite.as_ref().map(|sqlite| sqlite.matched),
        verify.user_store.as_ref().map(|store| store.matched),
        verify.local_storage.as_ref().map(|store| store.matched)
    );
}

#[test]
fn synthetic_rollback_restores_nothing_and_keeps_backup() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let new_root = directory.path().join("new-user-data");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    let report = migrate::migrate(&options).expect("migrate");
    assert!(report.ok);
    let backup_dir = report.backup_dir.clone().expect("backup dir");
    assert!(Path::new(&backup_dir).is_dir());

    let rollback = migrate::rollback(&new_root).expect("rollback");
    assert!(rollback.ok, "rollback warnings: {:?}", rollback.warnings);
    assert!(!new_root.join("rankpeek.db").exists());
    assert!(!new_root.join("user-store").exists());
    assert!(
        Path::new(&backup_dir).join("MANIFEST.json").is_file(),
        "备份必须保留"
    );
    let rollback_dirs = std::fs::read_dir(&new_root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("rollback-"))
        .count();
    assert_eq!(rollback_dirs, 1);
    // 回滚后还能再次迁移。
    let again = migrate::migrate(&options).expect("migrate after rollback");
    assert!(again.ok);
}

#[test]
fn synthetic_verify_detects_tampering() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let new_root = directory.path().join("new-user-data");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    migrate::migrate(&options).expect("migrate");

    let connection = rusqlite::Connection::open(new_root.join("rankpeek.db")).unwrap();
    connection
        .execute(
            "UPDATE match_records SET kills = kills + 1 WHERE id = 1",
            [],
        )
        .unwrap();
    drop(connection);

    let verify = migrate::verify(&VerifyOptions::new(
        &fixture.old_root,
        &fixture.electron_user_data,
        &new_root,
    ))
    .expect("verify");
    assert!(!verify.ok);
    assert!(verify
        .sqlite
        .as_ref()
        .unwrap()
        .tables
        .iter()
        .any(|table| table.table == "match_records" && !table.matched));
}

#[test]
fn synthetic_h2_lock_file_degrades_to_warning() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    std::fs::write(
        fixture.old_root.join("cache/rankpeek-cache.lock.db"),
        b"locked",
    )
    .unwrap();
    let new_root = directory.path().join("new-user-data");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    // M4：旧版仍开着（H2 lock）时不再整体失败；H2 本身不迁移，其余照常完成（partial）。
    let report = migrate::migrate(&options).expect("旧版运行中不应让迁移整体失败");
    assert!(report.ok);
    assert!(report
        .warnings
        .iter()
        .any(|warning| warning.contains("appears to be running")));
    assert!(new_root.join("rankpeek.db").is_file());
}

#[cfg(windows)]
#[test]
fn migrate_degrades_locked_local_storage_and_completes_on_rerun() {
    use std::os::windows::fs::OpenOptionsExt;

    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let leveldb_dir = fixture
        .electron_user_data
        .join("Local Storage")
        .join("leveldb");
    assert!(leveldb_dir.is_dir());
    // 共享模式 0 = 独占：模拟旧版 RankPeek 仍开着时 Chromium LevelDB 文件被锁。
    let target = std::fs::read_dir(&leveldb_dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.is_file())
        .expect("leveldb file");
    let guard = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&target)
        .expect("独占打开 leveldb 文件");

    let new_root = directory.path().join("new-user-data-locked");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    let report = migrate::migrate(&options).expect("locked local storage 不应让整体迁移失败");

    // 整体仍成功（partial），其余步骤照常落报告。
    assert!(report.ok, "warnings={:?}", report.warnings);
    assert!(report.sqlite.is_some());
    assert!(report.user_store.is_some());
    assert!(
        report.local_storage.is_none(),
        "locked leveldb 该步应跳过: {:?}",
        report.local_storage
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("Local Storage LevelDB is locked")),
        "warnings={:?}",
        report.warnings
    );
    let step = report
        .steps
        .iter()
        .find(|step| step.name == "migrate_local_storage")
        .expect("local storage step");
    assert_eq!(step.status, StepStatus::Skipped);
    assert_eq!(table_rows(&report).get("match_records"), Some(&5));

    // 关掉旧版（释放锁）后重跑：journal 未标记 completed，应续做并补齐 local storage。
    drop(guard);
    let rerun = migrate::migrate(&options).expect("rerun after unlock");
    assert!(rerun.ok);
    assert!(
        rerun.local_storage.is_some(),
        "解锁后重跑应补齐 local storage: warnings={:?}",
        rerun.warnings
    );
}

#[test]
fn interrupted_backup_tmp_dirs_are_ignored_cleaned_and_never_chosen_for_rollback() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let new_root = directory.path().join("new-user-data");
    let options = MigrateOptions::new(&fixture.old_root, &fixture.electron_user_data, &new_root);
    let report = migrate::migrate(&options).expect("migrate");
    assert!(report.ok);
    let real_backup = std::path::PathBuf::from(report.backup_dir.clone().expect("backup dir"));
    assert!(real_backup.join("MANIFEST.json").is_file());

    // 模拟上次备份在写出 MANIFEST 后、rename 前崩溃：留下 <ts>.tmp-* 目录（含匹配 fingerprint 的 MANIFEST）。
    let real_manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(real_backup.join("MANIFEST.json")).expect("manifest"),
    )
    .expect("json");
    let backup_root = new_root.join("backup");
    let fake_tmp = backup_root.join("9999999999999.tmp-1");
    std::fs::create_dir_all(&fake_tmp).expect("fake tmp");
    std::fs::write(fake_tmp.join("partial.marker"), b"partial").expect("marker");
    std::fs::write(
        fake_tmp.join("MANIFEST.json"),
        serde_json::to_string(&real_manifest).expect("manifest json"),
    )
    .expect("fake manifest");

    // 回滚必须选正式备份（不能选字典序更大的 .tmp 目录）。
    let rollback = migrate::rollback(&new_root).expect("rollback");
    assert!(rollback.ok, "warnings={:?}", rollback.warnings);
    let chosen = std::path::PathBuf::from(rollback.backup_dir.clone().expect("backup dir"));
    assert_eq!(chosen, real_backup, "回滚应选正式备份而非 .tmp 残留");
    assert!(
        !chosen
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .contains(".tmp-"),
        "回滚不得把 .tmp 当备份: {}",
        chosen.display()
    );

    // 再次迁移：清理残留 tmp、复用正式备份，不把 tmp 当备份。
    let again = migrate::migrate(&options).expect("re-migrate");
    assert!(again.ok);
    assert_eq!(
        again.backup_dir.as_deref(),
        Some(real_backup.to_string_lossy().as_ref()),
        "重复迁移应复用正式备份"
    );
    assert!(!fake_tmp.exists(), "残留 .tmp 备份目录应被清理");
    assert!(real_backup.join("MANIFEST.json").is_file(), "正式备份保持");
}
