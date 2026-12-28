//! 公告中心离线集成测试：夹具模式、HTTP 信封、已读/忽略持久化、未读角标、启动弹窗。
//!
//! 不请求真实云端：HTTP 路径用 MockTransport，离线路径读 `fixtures/ui-parity/announcements.json`（合成数据）。

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use rp_business::http::mock::MockTransport;
use rp_business::http::{HttpError, HttpResponse};
use rp_business::legacy_frontend::announcements::{
    AnnouncementCenter, AnnouncementConfig, AnnouncementQuery, AnnouncementSource,
    AnnouncementStateStore,
};
use rp_business::time::ManualClock;

const NOW: i64 = 1_793_109_247_445;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("ui-parity")
        .join("announcements.json")
}

fn temp_dir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("rp-biz-announcements-{tag}-{unique}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn offline(config: AnnouncementConfig, state_path: PathBuf) -> AnnouncementCenter<MockTransport> {
    AnnouncementCenter::new(
        MockTransport::default(),
        config,
        AnnouncementStateStore::new(state_path),
        Arc::new(ManualClock::new(NOW)),
    )
}

fn ok(body: serde_json::Value) -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse {
        status: 200,
        body: serde_json::to_vec(&body).expect("serialize response"),
    })
}

#[test]
fn fixture_mode_builds_unread_and_modal() {
    let dir = temp_dir("fixture");
    let center = offline(
        AnnouncementConfig::default().with_fixture(fixture_path()),
        dir.join("announcements.json"),
    );
    let snapshot = center.refresh();
    assert_eq!(snapshot.source, AnnouncementSource::Fixture);
    assert_eq!(snapshot.active.len(), 3);
    assert_eq!(snapshot.unread_count, 3);
    assert_eq!(
        snapshot
            .modal
            .as_ref()
            .map(|view| view.announcement.id.as_str()),
        Some("ann-2")
    );
    assert!(snapshot.errors.is_empty());
    assert_eq!(center.unread_count(), 3);
    assert!(center.modal().is_some());

    // 标记已读 → 未读数减一；持久化后新实例仍读到
    let snapshot = center.mark_read("ann-1").expect("mark read");
    assert_eq!(snapshot.unread_count, 2);
    let reloaded = offline(
        AnnouncementConfig::default().with_fixture(fixture_path()),
        dir.join("announcements.json"),
    );
    let snapshot = reloaded.refresh();
    assert_eq!(snapshot.unread_count, 2);
    assert!(
        snapshot
            .active
            .iter()
            .find(|view| view.announcement.id == "ann-1")
            .expect("ann-1")
            .read
    );

    // 忽略 modal 公告 → 不再弹窗、未读再减一
    let snapshot = center.dismiss("ann-2").expect("dismiss");
    assert!(snapshot.modal.is_none());
    assert_eq!(snapshot.unread_count, 1);

    // 打开面板全部已读
    let snapshot = center.mark_all_read().expect("mark all read");
    assert_eq!(snapshot.unread_count, 0);
    assert!(snapshot.active.iter().all(|view| view.read));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn http_mode_parses_envelope_and_query() {
    let active = serde_json::json!({
        "success": true,
        "data": [
            {"id": "a", "title": "A", "body": "正文", "level": "warning", "display": "panel"},
            {"id": "b", "title": "B", "body": "正文", "level": "info", "display": "modal"}
        ]
    });
    let archive = serde_json::json!({
        "success": true,
        "data": [{"id": "old", "title": "旧公告", "body": "旧", "level": "info"}]
    });
    let transport = MockTransport::new(vec![ok(active), ok(archive)]);
    let dir = temp_dir("http");
    let center = AnnouncementCenter::new(
        transport,
        AnnouncementConfig::default()
            .with_base_url("https://cloud.example/")
            .with_query(AnnouncementQuery {
                version: "1.6.1".into(),
                platform: "win32".into(),
                locale: "zh-CN".into(),
                channel: "stable".into(),
            }),
        AnnouncementStateStore::new(dir.join("announcements.json")),
        Arc::new(ManualClock::new(NOW)),
    );
    let snapshot = center.refresh();
    assert_eq!(snapshot.source, AnnouncementSource::Network);
    assert_eq!(snapshot.active.len(), 2);
    assert_eq!(snapshot.archive.len(), 1);
    assert_eq!(snapshot.unread_count, 2);
    assert_eq!(
        snapshot
            .modal
            .as_ref()
            .map(|view| view.announcement.id.as_str()),
        Some("b")
    );
    assert_eq!(snapshot.panel_announcements().len(), 3);
    let requests = center.transport().requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].url.contains("/app/announcements?version=1.6.1"));
    assert!(requests[0].url.contains("platform=win32"));
    assert!(requests[0].url.contains("locale=zh-CN"));
    assert!(requests[0].url.contains("channel=stable"));
    assert!(requests[1].url.contains("/app/announcements/archive?"));
    assert!(requests[1].url.contains("&limit=20"));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn http_errors_are_non_fatal() {
    let failed = serde_json::json!({"success": false, "error": {"message": "boom"}});
    let transport = MockTransport::new(vec![
        ok(failed.clone()),
        Ok(HttpResponse {
            status: 500,
            body: Vec::new(),
        }),
    ]);
    let dir = temp_dir("errors");
    let center = AnnouncementCenter::new(
        transport,
        AnnouncementConfig::default().with_base_url("https://cloud.example"),
        AnnouncementStateStore::new(dir.join("announcements.json")),
        Arc::new(ManualClock::new(NOW)),
    );
    let snapshot = center.refresh();
    assert!(snapshot.active.is_empty());
    assert_eq!(snapshot.errors.len(), 2);
    assert_eq!(snapshot.unread_count, 0);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn unconfigured_mode_is_silent() {
    let dir = temp_dir("unconfigured");
    let center = offline(
        AnnouncementConfig::default(),
        dir.join("announcements.json"),
    );
    let snapshot = center.refresh();
    assert_eq!(snapshot.source, AnnouncementSource::Unavailable);
    assert!(snapshot.active.is_empty());
    assert!(snapshot.errors.is_empty());
    fs::remove_dir_all(&dir).ok();
}
