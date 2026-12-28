//! LevelDB（Electron Local Storage）解析/设置映射/幂等/默认值兜底测试。

mod common;

use std::path::Path;

use rp_store::leveldb_settings::{
    build_settings, decode_local_storage_value, migrate_local_storage, parse_local_storage_key,
    read_local_storage_copy, LocalStorageEntry, LocalStorageFile, LocalStorageInventory,
    OUTPUT_FILE_NAME,
};

fn real_leveldb_dir() -> Option<std::path::PathBuf> {
    let profile = common::profile_dir()?;
    let dir = common::real_electron_user_data(&profile)
        .join("Local Storage")
        .join("leveldb");
    if dir.is_dir() {
        Some(dir)
    } else {
        None
    }
}

#[test]
fn parse_key_handles_chromium_formats() {
    let with_marker = b"_file://\x00\x01rankpeek.privacyMode";
    let parsed = parse_local_storage_key(with_marker).expect("parse key");
    assert_eq!(parsed.0, "file://");
    assert_eq!(parsed.1, "rankpeek.privacyMode");

    // 旧格式没有 0x01 前缀字节。
    let without_marker = b"_http://localhost:5173\x00rankpeek.locale";
    let parsed = parse_local_storage_key(without_marker).expect("parse old key");
    assert_eq!(parsed.0, "http://localhost:5173");
    assert_eq!(parsed.1, "rankpeek.locale");

    assert!(parse_local_storage_key(b"META:file://").is_none());
    assert!(parse_local_storage_key(b"_file://\x00").is_none());
}

#[test]
fn decode_value_handles_latin1_utf16_and_empty() {
    let (kind, text, json) = decode_local_storage_value(b"\x01{\"a\":1}");
    assert_eq!(kind, "latin1");
    assert_eq!(text, "{\"a\":1}");
    assert_eq!(json, Some(serde_json::json!({"a": 1})));

    let mut utf16 = vec![0u8];
    for unit in "深色".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let (kind, text, _) = decode_local_storage_value(&utf16);
    assert_eq!(kind, "utf16");
    assert_eq!(text, "深色");

    let (kind, text, json) = decode_local_storage_value(b"");
    assert_eq!(kind, "empty");
    assert!(text.is_empty());
    assert!(json.is_none());
}

#[test]
fn build_settings_applies_defaults_when_missing() {
    let inventory = LocalStorageInventory {
        present: true,
        directory: "synthetic".to_string(),
        files: vec![LocalStorageFile {
            name: "CURRENT".to_string(),
            bytes: 16,
        }],
        origins: Vec::new(),
        entries: Vec::new(),
        meta_entries: 0,
        warnings: Vec::new(),
    };
    let settings = build_settings(&inventory);
    assert_eq!(settings.settings["theme"], serde_json::json!("dark"));
    assert_eq!(settings.settings["locale"], serde_json::json!("zh-CN"));
    assert_eq!(
        settings.settings["privacy"]["mode"],
        serde_json::json!(false)
    );
    assert_eq!(
        settings.settings["ui"]["sidebarWidth"],
        serde_json::json!(252)
    );
    assert_eq!(
        settings.settings["ui"]["overlay"]["inGamePanelPinned"],
        serde_json::json!(false)
    );
    assert_eq!(
        settings.settings["ui"]["overlay"]["champSelectAutoOpen"],
        serde_json::json!(false)
    );
    let applied = settings.applied_defaults.join(",");
    for expected in [
        "theme",
        "locale",
        "privacy.mode",
        "ui.sidebarWidth",
        "ui.overlay.inGamePanelPinned",
        "ui.overlay.autoOpen",
        "ui.overlay.champSelectAutoOpen",
    ] {
        assert!(
            applied.contains(expected),
            "missing default {expected}: {applied}"
        );
    }
    assert!(settings.unmapped.is_empty());
}

#[test]
fn synthetic_leveldb_roundtrip_and_mapping() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let source_dir = fixture
        .electron_user_data
        .join("Local Storage")
        .join("leveldb");
    let staging = directory.path().join("leveldb-staging");
    let inventory = read_local_storage_copy(&source_dir, &staging).expect("read synthetic leveldb");
    assert!(inventory.present);
    assert_eq!(inventory.meta_entries, 1);
    assert!(
        inventory.entries.len() >= 6,
        "entries={}",
        inventory.entries.len()
    );
    assert!(inventory.origins.iter().any(|origin| origin == "file://"));

    let settings = build_settings(&inventory);
    assert_eq!(settings.settings["theme"], serde_json::json!("light"));
    assert_eq!(settings.settings["locale"], serde_json::json!("en-US"));
    assert_eq!(
        settings.settings["ui"]["overlay"]["autoOpen"],
        serde_json::json!(true)
    );
    assert_eq!(
        settings.settings["ui"]["overlay"]["inGamePanelPinned"],
        serde_json::json!(true)
    );
    assert_eq!(
        settings.settings["privacy"]["mode"],
        serde_json::json!(false)
    );
    assert_eq!(
        settings.settings["ui"]["summoner"]["recentLookups"]["lastLookupName"],
        serde_json::json!("测试乙#12345")
    );
    // 合成夹具没写 sidebarWidth / champSelectAutoOpen，应回落到默认值。
    assert!(!settings.applied_defaults.contains(&"theme".to_string()));
    assert!(!settings.applied_defaults.contains(&"locale".to_string()));
    assert!(settings
        .applied_defaults
        .contains(&"ui.sidebarWidth".to_string()));
    assert!(settings
        .applied_defaults
        .contains(&"ui.overlay.champSelectAutoOpen".to_string()));
}

#[test]
fn migrate_local_storage_is_idempotent() {
    let directory = tempfile::tempdir().expect("tempdir");
    let fixture = common::build_synthetic(directory.path());
    let source_dir = fixture
        .electron_user_data
        .join("Local Storage")
        .join("leveldb");
    let staging = directory.path().join("leveldb-staging");
    let target = directory.path().join("settings");

    let first = migrate_local_storage(&source_dir, &staging, &target).expect("first migrate");
    assert!(!first.skipped_write);
    assert!(first.output_sha256.len() == 64);
    let output_path = target.join(OUTPUT_FILE_NAME);
    assert!(output_path.is_file());
    let bytes_first = std::fs::metadata(&output_path).unwrap().len();
    assert_eq!(bytes_first, first.output_bytes);

    let second = migrate_local_storage(&source_dir, &staging, &target).expect("second migrate");
    assert!(second.skipped_write, "第二次不应重写");
    assert_eq!(second.output_sha256, first.output_sha256);
    assert_eq!(std::fs::metadata(&output_path).unwrap().len(), bytes_first);
}

#[test]
fn real_leveldb_parse_and_defaults() {
    let Some(source_dir) = real_leveldb_dir() else {
        eprintln!("skip: real Local Storage leveldb copy not present");
        return;
    };
    let directory = tempfile::tempdir().expect("tempdir");
    let staging = directory.path().join("staging");
    let inventory = read_local_storage_copy(&source_dir, &staging).expect("read real leveldb");
    assert!(inventory.present);
    assert!(inventory.meta_entries >= 1);
    assert!(
        inventory.entries.len() >= 20,
        "real entries={}",
        inventory.entries.len()
    );
    assert!(inventory.origins.iter().any(|origin| origin == "file://"));

    let settings = build_settings(&inventory);
    // 真实副本里没有显式主题/语言键，必须落到默认值。
    assert_eq!(settings.settings["theme"], serde_json::json!("dark"));
    assert_eq!(settings.settings["locale"], serde_json::json!("zh-CN"));
    assert_eq!(
        settings.settings["privacy"]["mode"],
        serde_json::json!(true)
    );
    assert_eq!(
        settings.settings["ui"]["overlay"]["autoOpen"],
        serde_json::json!(true)
    );
    assert_eq!(
        settings.settings["ui"]["overlay"]["champSelectAutoOpen"],
        serde_json::json!(true)
    );
    assert_eq!(
        settings.settings["ui"]["overlay"]["inGamePanelPinned"],
        serde_json::json!(false)
    );
    assert!(settings.applied_defaults.contains(&"theme".to_string()));
    assert!(settings.applied_defaults.contains(&"locale".to_string()));
    // devtools 自己的键不属于 RankPeek 设置。
    assert!(settings
        .unmapped
        .iter()
        .all(|key| !key.starts_with("rankpeek")));
    // recent-lookups 是 UTF-16 中文值，必须正确解码。
    let entry = inventory
        .find("rankpeek:summoner:recent-lookups")
        .expect("recent lookups entry");
    assert_eq!(entry.value_kind, "utf16");
    assert!(entry.text.contains("lastLookupName"));
    let json = entry.json.as_ref().expect("recent lookups json");
    assert!(json.get("lastLookupName").is_some());
}

#[test]
fn real_leveldb_migrate_idempotent() {
    let Some(source_dir) = real_leveldb_dir() else {
        eprintln!("skip: real Local Storage leveldb copy not present");
        return;
    };
    let directory = tempfile::tempdir().expect("tempdir");
    let staging = directory.path().join("staging");
    let target = directory.path().join("settings");
    let first = migrate_local_storage(&source_dir, &staging, &target).expect("first real migrate");
    assert!(!first.skipped_write);
    let second =
        migrate_local_storage(&source_dir, &staging, &target).expect("second real migrate");
    assert!(second.skipped_write);
    assert_eq!(second.output_sha256, first.output_sha256);
    let loaded = rp_store::leveldb_settings::load_settings_file(&target.join(OUTPUT_FILE_NAME))
        .expect("load settings file");
    assert_eq!(loaded.schema_version, 1);
    assert_eq!(loaded.settings["theme"], serde_json::json!("dark"));
    assert!(!loaded.raw.is_empty(), "原始键值必须保留");
}

// 保持对未使用导入的显式引用（clippy 严格模式）。
#[allow(dead_code)]
fn _type_checks(_: &LocalStorageEntry, _: &Path) {}
