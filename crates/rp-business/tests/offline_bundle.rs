//! 离线集成测试：用**旧数据副本**夹具验证海斗自采数据包链路，不联网。
//!
//! 覆盖：
//! - 旧版目录布局（`<root>/hextech/aramgg`）可直接读取；
//! - 旧版 `bundle-state.json` 字段兼容；
//! - 网络失败时返回缓存并标记 stale（离线降级）；
//! - 整包安装 → 重载 → 条数一致。
//!
//! 真实旧用户目录只在显式设置 `RANKPEEK_LEGACY_DATA_ROOT` 时做只读校验（默认跳过）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rp_business::hextech::{
    BundleConfig, BundleSnapshot, BundleStore, CheckResult, HextechService, SnapshotSource,
};
use rp_business::http::mock::MockTransport;
use rp_business::http::HttpError;
use rp_business::paths::BusinessPaths;
use rp_business::time::ManualClock;

const NOW: i64 = 1_793_109_247_445; // 2026-10-27T13:54:07.445Z

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("rp-biz-it-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create dir");
    for entry in fs::read_dir(from).expect("read dir").flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy file");
        }
    }
}

fn prepare_legacy_package(tag: &str) -> (PathBuf, BusinessPaths, BundleStore) {
    let root = temp_root(tag);
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init layout");
    copy_dir(&fixture_dir().join("legacy"), &paths.hextech_bundle_dir());
    let store = BundleStore::new(paths.hextech_bundle_dir());
    (root, paths, store)
}

#[test]
fn legacy_bundle_is_readable_offline() {
    let (root, _paths, store) = prepare_legacy_package("read");
    let loaded = store.load().expect("load legacy bundle");
    assert!(loaded.warnings.is_empty(), "warnings={:?}", loaded.warnings);
    assert_eq!(loaded.bundle.version, "16.21.6");
    assert_eq!(loaded.bundle.stats_date.as_deref(), Some("2026-10-27"));
    assert_eq!(loaded.bundle.counts().definitions, 8);
    assert_eq!(loaded.bundle.counts().global_stats, 8);
    assert_eq!(loaded.bundle.champion_stats.len(), 8);
    assert_eq!(loaded.bundle.champion_ids.len(), 8);
    assert_eq!(loaded.bundle.counts().matrices, 2);
    assert_eq!(loaded.bundle.top_augments(1, 3).len(), 3);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn legacy_state_file_is_compatible() {
    let (root, _paths, store) = prepare_legacy_package("state");
    let state = store.load_state();
    assert_eq!(state.local_version.as_deref(), Some("16.21.6"));
    assert_eq!(state.remote_version.as_deref(), Some("16.21.6"));
    assert_eq!(state.failure_count, 0);
    assert_eq!(state.bytes, 438_580);
    assert_eq!(state.definitions, 251);
    assert_eq!(state.global_stats, 231);
    assert_eq!(state.matrices, 173);
    assert_eq!(state.next_check_at, 1_796_094_922_281);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn network_failure_returns_cached_bundle_marked_stale() {
    let (root, _paths, store) = prepare_legacy_package("offline");
    let clock = Arc::new(ManualClock::new(NOW));
    let service = HextechService::new(
        store.clone(),
        MockTransport::new(vec![Err(HttpError::Connect("offline in test".into()))]),
        clock,
        BundleConfig::new("https://bundle.invalid/aramgg"),
    );
    let CheckResult {
        configured,
        updated,
        downloaded,
        stale,
        error,
        status,
    } = service.check(true);
    assert!(configured);
    assert!(!updated);
    assert!(!downloaded);
    assert!(stale, "缓存存在时网络失败必须标记 stale");
    assert!(error.is_some());
    assert_eq!(status.local_version.as_deref(), Some("16.21.6"));
    assert_eq!(service.transport().request_count(), 1);
    // 缓存仍可离线读取
    let snapshot: BundleSnapshot = service.snapshot();
    assert!(snapshot.available);
    assert!(snapshot.stale);
    assert_eq!(snapshot.source, SnapshotSource::Cache);
    let bundle = snapshot.bundle.expect("cached bundle");
    assert_eq!(bundle.counts().definitions, 8);
    assert_eq!(bundle.counts().matrices, 2);
    // 状态文件记录失败与退避
    let state = store.load_state();
    assert_eq!(state.failure_count, 1);
    assert!(state.next_check_at > NOW);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn install_from_bundle_document_then_reload() {
    let root = temp_root("install");
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init");
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let document = fs::read_to_string(fixture_dir().join("bundle").join("bundle-16.21.6.json"))
        .expect("read bundle fixture");
    let report = store.install_json("16.21.6", &document).expect("install");
    assert_eq!(report.definitions, 8);
    assert_eq!(report.global_stats, 8);
    assert_eq!(report.matrices, 2);
    let loaded = store.load().expect("reload");
    assert_eq!(
        loaded.bundle.counts(),
        rp_business::hextech::BundleCounts {
            definitions: 8,
            global_stats: 8,
            matrices: 2,
        }
    );
    fs::remove_dir_all(&root).ok();
}

/// 可选的真机只读校验：设置 `RANKPEEK_LEGACY_DATA_ROOT`（如 `C:\\Users\\<user>\\.rankpeek`）
/// 后运行 `cargo test -p rp-business --test offline_bundle -- --nocapture`。
#[test]
fn real_legacy_data_root_is_verified_when_env_set() {
    let Ok(root) = std::env::var("RANKPEEK_LEGACY_DATA_ROOT") else {
        eprintln!("skip: RANKPEEK_LEGACY_DATA_ROOT 未设置");
        return;
    };
    let paths = BusinessPaths::new(root);
    let store = BundleStore::new(paths.hextech_bundle_dir());
    let loaded = store.load().expect("load real legacy bundle");
    assert!(!loaded.bundle.version.is_empty());
    assert!(loaded.bundle.counts().definitions > 0);
    assert!(loaded.bundle.counts().matrices > 0);
    eprintln!(
        "real legacy bundle: version={} definitions={} globalStats={} matrices={}",
        loaded.bundle.version,
        loaded.bundle.counts().definitions,
        loaded.bundle.counts().global_stats,
        loaded.bundle.counts().matrices
    );
}
