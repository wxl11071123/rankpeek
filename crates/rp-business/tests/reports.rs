//! 报告落盘/历史读取的离线集成测试（用户数据，只落本机 reports/ 目录）。
//!
//! 覆盖：导入旧报告 JSON → 列表（倒序/过滤/分页）→ 详情 → 删除；损坏文件容错；
//! 含 token/密钥标记的报告必须被拒绝。

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rp_business::paths::BusinessPaths;
use rp_business::reports::{
    create_id, ReportError, ReportKind, ReportList, ReportQuery, ReportRecord, ReportSource,
    ReportStore, ReportUsage,
};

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
    let root = std::env::temp_dir().join(format!("rp-biz-reports-it-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn sample_report() -> ReportRecord {
    let raw = fs::read_to_string(fixture_dir().join("reports").join("sample-postgame.json"))
        .expect("read sample report");
    serde_json::from_str(&raw).expect("parse sample report")
}

fn report(id: &str, kind: ReportKind, created_at_ms: i64, title: &str) -> ReportRecord {
    ReportRecord {
        id: id.to_string(),
        kind,
        title: title.to_string(),
        created_at_ms,
        updated_at_ms: created_at_ms,
        champion_id: Some(157),
        match_id: None,
        match_context: None,
        provider: Some("deepseek".to_string()),
        model: Some("deepseek-v4-flash".to_string()),
        endpoint: None,
        content: format!("# {title}\n正文"),
        structured: None,
        usage: ReportUsage::default(),
        source: ReportSource::Imported,
    }
}

#[test]
fn imported_report_roundtrip_and_listing() {
    let root = temp_root("roundtrip");
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init");
    let store = ReportStore::new(paths.reports_dir());

    let imported = sample_report();
    store.save(&imported).expect("save imported");
    assert_eq!(store.load(&imported.id).expect("load"), imported);

    store
        .save(&report("pregame-1", ReportKind::Pregame, 100, "局前"))
        .expect("save pregame");
    let list: ReportList = store.list(&ReportQuery::new()).expect("list");
    assert_eq!(list.total, 2);
    // 创建时间倒序：导入报告（1793109247445）在前
    assert_eq!(list.items[0].id, imported.id);
    assert_eq!(list.items[0].kind, ReportKind::Postgame);
    assert_eq!(list.items[0].champion_id, Some(157));
    assert!(list.items[0].content_chars > 0);

    let pregame = store
        .list(&ReportQuery::new().with_kind(ReportKind::Pregame))
        .expect("filter");
    assert_eq!(pregame.total, 1);
    assert_eq!(pregame.items[0].id, "pregame-1");

    let page = store
        .list(&ReportQuery::new().with_page(1, 1))
        .expect("page");
    assert_eq!(page.total, 2);
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, "pregame-1");

    assert!(store.delete(&imported.id).expect("delete"));
    assert_eq!(store.list(&ReportQuery::new()).expect("list").total, 1);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn corrupt_and_secret_reports_are_handled_safely() {
    let root = temp_root("safe");
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init");
    let store = ReportStore::new(paths.reports_dir());
    store
        .save(&report("ok", ReportKind::Other, 1, "ok"))
        .expect("save");
    fs::write(paths.reports_dir().join("broken.json"), b"{oops").expect("broken");
    let list = store.list(&ReportQuery::new()).expect("list");
    assert_eq!(list.total, 1);
    assert_eq!(list.warnings.len(), 1);

    let mut leaky = report("leaky", ReportKind::Postgame, 2, "复盘");
    leaky.content = "请求头 Authorization: Bearer sk-test-123".to_string();
    let error = store.save(&leaky).expect_err("secret rejected");
    assert!(matches!(error, ReportError::InvalidRecord(_)));
    assert!(!paths.reports_dir().join("leaky.json").exists());

    let mut blank = report("blank", ReportKind::Postgame, 3, "   ");
    blank.title = "   ".to_string();
    assert!(matches!(
        store.save(&blank),
        Err(ReportError::InvalidRecord(_))
    ));
    fs::remove_dir_all(&root).ok();
}

#[test]
fn generated_ids_are_stable_and_safe() {
    let now = 1_793_109_247_445;
    let first = create_id(ReportKind::CoachSummary, now);
    let second = create_id(ReportKind::CoachSummary, now);
    assert_ne!(first, second);
    assert!(first.starts_with("coach-summary-1793109247445-"));
    assert!(first
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-')));
    let store = ReportStore::new(std::env::temp_dir().join("rp-biz-reports-id-unused"));
    assert!(store.report_path(&first).is_ok());
    assert!(store.report_path("../escape").is_err());
}
