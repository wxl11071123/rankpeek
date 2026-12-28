//! 真实副本上的 user-store 解析/合并测试（副本不存在时自动跳过）。

mod common;

use rp_store::user_store::{merge_variants, UserStore, UserStoreVariant};

fn live_path() -> Option<std::path::PathBuf> {
    let profile = common::profile_dir()?;
    let path = common::real_old_root(&profile).join("user-store/rankpeek-user-store.json");
    if path.is_file() {
        Some(path)
    } else {
        None
    }
}

#[test]
fn parse_real_user_store_and_roundtrip() {
    let Some(path) = live_path() else {
        eprintln!("skip: test-profiles/old-user-data not present");
        return;
    };
    let store = UserStore::from_file(&path).expect("parse real user-store");
    assert_eq!(store.schema_version, 1);
    assert_eq!(store.tag_configs.len(), 8, "旧版默认 8 个标签");
    let ids = store.tag_ids();
    assert_eq!(ids.first().map(String::as_str), Some("default_streak_win"));
    assert!(ids.iter().any(|id| id == "default_smolder"));
    assert_eq!(store.default_queue_mode(), Some(0));
    assert_eq!(store.updated_at_ms(), Some(1795957497890));
    assert!(
        store.validate().is_empty(),
        "live user-store 不应有结构告警"
    );

    // 序列化 → 再解析：内容必须等价（未知字段保留）。
    let json = store.to_json_string().expect("serialize");
    let again = UserStore::from_json_bytes(json.as_bytes()).expect("re-parse");
    assert_eq!(store, again);

    // 条件树原样保留。
    let condition = store.tag_configs[0].condition.as_ref().expect("condition");
    assert_eq!(
        condition.get("type").and_then(|value| value.as_str()),
        Some("history")
    );
}

#[test]
fn merge_real_user_store_variants() {
    let Some(profile) = common::profile_dir() else {
        eprintln!("skip: test-profiles/old-user-data not present");
        return;
    };
    let old_root = common::real_old_root(&profile);
    let electron = common::real_electron_user_data(&profile);
    let candidates = [
        old_root.join("user-store/rankpeek-user-store.json"),
        electron.join("user-store/rankpeek-user-store.json"),
        electron.join("local-data/user-store/rankpeek-user-store.json"),
    ];
    let mut variants = Vec::new();
    for path in candidates {
        if path.is_file() {
            variants.push(UserStoreVariant::load(&path).expect("load variant"));
        }
    }
    assert_eq!(
        variants.len(),
        3,
        "应找到 live/electron/local-data 三份副本"
    );

    let (merged, report) = merge_variants(&variants);
    assert_eq!(merged.schema_version, 1);
    assert_eq!(merged.tag_configs.len(), 8, "按 id 去重后仍是 8 个默认标签");
    assert_eq!(report.merged_tag_ids.len(), 8);
    assert_eq!(merged.default_queue_mode(), Some(0));
    // 旧副本的互补设置要保留。
    assert!(merged.settings.contains_key("hextech"));
    assert_eq!(
        merged
            .settings
            .get("hextech")
            .and_then(|value| value.get("contributionEnabled"))
            .and_then(|value| value.as_bool()),
        Some(false)
    );
    // 时间戳取极值。
    assert_eq!(merged.updated_at_ms(), Some(1795957497890));
    assert!(merged.created_at_ms().unwrap_or(i64::MAX) <= 1781767534301);

    let json = merged.to_pretty_json_string().expect("serialize merged");
    let reparsed = UserStore::from_json_bytes(json.as_bytes()).expect("re-parse merged");
    assert_eq!(merged, reparsed);
}

#[test]
fn unknown_fields_are_preserved() {
    let raw = r#"{
        "schemaVersion": 1,
        "settings": {"match": {"defaultQueueMode": 420}, "futureSetting": {"a": [1, 2]}},
        "tagConfigs": [
            {
                "id": "custom-1",
                "name": "自定义",
                "enabled": true,
                "condition": {"type": "and", "conditions": [{"type": "currentQueue", "ids": [2400]}]},
                "futureTagField": {"keep": true}
            }
        ],
        "metadata": {"createdAt": 1, "updatedAt": 2},
        "futureTopField": {"keep": "yes"}
    }"#
    .as_bytes();
    let store = UserStore::from_json_bytes(raw).expect("parse with unknown fields");
    assert_eq!(store.tag_configs.len(), 1);
    assert!(store.unknown.contains_key("futureTopField"));
    assert!(store.tag_configs[0].unknown.contains_key("futureTagField"));
    let json = store.to_json_string().expect("serialize");
    let reparsed = UserStore::from_json_bytes(json.as_bytes()).expect("re-parse");
    assert_eq!(store, reparsed);
    assert_eq!(
        reparsed.unknown.get("futureTopField"),
        Some(&serde_json::json!({"keep": "yes"}))
    );
    assert_eq!(
        reparsed.settings.get("futureSetting"),
        Some(&serde_json::json!({"a": [1, 2]}))
    );
}
