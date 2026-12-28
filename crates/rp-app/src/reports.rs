//! 报告页数据：本地 `<dataRoot>/reports/` 的只读列表/详情/删除。
//!
//! 存储与文件格式归 `rp-business::reports`（`ReportStore`）；本模块只负责：
//! - 解析报告目录路径（与海斗/战绩共用数据根）；
//! - 列表过滤/排序（纯函数，便于单测）；
//! - 详情加载与删除（文件级操作，失败返回可读错误）。

use std::path::{Path, PathBuf};

use rp_business::reports::{ReportKind, ReportQuery, ReportRecord, ReportStore, ReportSummary};

/// 列表最多读取条数（rp-business 上限 200）。
pub const REPORT_LIMIT: usize = 200;

/// 报告列表数据。
#[derive(Debug, Clone)]
pub struct ReportsData {
    /// 报告目录。
    pub dir: PathBuf,
    /// 原始列表（已按创建时间倒序）。
    pub items: Vec<ReportSummary>,
    /// 过滤前总条数。
    pub total: usize,
    /// 读取时跳过的损坏文件告警。
    pub warnings: Vec<String>,
    /// 加载时间（Unix 毫秒）。
    pub loaded_at_unix_ms: u64,
}

/// 报告详情。
#[derive(Debug, Clone)]
pub struct ReportDetail {
    /// 完整报告记录（含 markdown 正文）。
    pub record: ReportRecord,
    /// 文件路径。
    pub path: PathBuf,
}

/// 报告列表加载状态。
#[derive(Debug, Clone, Default)]
pub enum ReportsLoad {
    /// 尚未加载/加载中。
    #[default]
    Loading,
    /// 加载完成。
    Ready(Box<ReportsData>),
    /// 加载失败。
    Failed(String),
}

/// 报告列表排序方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReportSort {
    /// 创建时间倒序（默认）。
    #[default]
    TimeDesc,
    /// 标题升序。
    TitleAsc,
    /// 类型分组。
    Kind,
}

/// 报告页 UI 状态（跨帧保存在 App）。
#[derive(Debug, Default)]
pub struct ReportsUiState {
    /// 列表加载状态。
    pub load: ReportsLoad,
    /// 当前选中报告的详情（加载中/成功/失败）。
    pub detail: Option<Result<ReportDetail, String>>,
    /// 当前选中报告 id。
    pub selected_id: Option<String>,
    /// 搜索词（标题/id/英雄名/英雄 id）。
    pub search: String,
    /// 类型过滤（None = 全部）。
    pub kind_filter: Option<ReportKind>,
    /// 排序方式。
    pub sort: ReportSort,
    /// 待确认删除的报告 id。
    pub confirm_delete: Option<String>,
}

/// 报告目录：`<dataRoot>/reports`（旧版数据根；RANKPEEK_LOCAL_DATA_ROOT 可覆盖）。
pub fn reports_dir() -> PathBuf {
    if let Some(root) = std::env::var_os("RANKPEEK_LOCAL_DATA_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    {
        return root.join("reports");
    }
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let root = PathBuf::from(home).join(".rankpeek");
        if root.join("hextech").is_dir() || root.join("reports").is_dir() {
            return root.join("reports");
        }
    }
    let old = rp_business::paths::BusinessPaths::from_env().reports_dir();
    if old.is_dir() {
        old
    } else {
        crate::settings_store::ai_paths().reports_dir()
    }
}

/// 从指定目录读取报告列表。
pub fn load_reports_from(dir: &Path) -> ReportsLoad {
    let store = ReportStore::new(dir);
    match store.list(&ReportQuery::new().with_page(REPORT_LIMIT, 0)) {
        Ok(list) => ReportsLoad::Ready(Box::new(ReportsData {
            dir: dir.to_path_buf(),
            items: list.items,
            total: list.total,
            warnings: list.warnings,
            loaded_at_unix_ms: rp_core::now_unix_ms(),
        })),
        Err(error) => ReportsLoad::Failed(format!("读取报告目录失败: {error}")),
    }
}

/// 读取默认数据根下的报告列表。
pub fn load_reports() -> ReportsLoad {
    load_reports_from(&reports_dir())
}

/// 加载单条报告详情。
pub fn load_detail_from(dir: &Path, id: &str) -> Result<ReportDetail, String> {
    let store = ReportStore::new(dir);
    let path = store.report_path(id).map_err(|error| error.to_string())?;
    let record = store.load(id).map_err(|error| error.to_string())?;
    Ok(ReportDetail { record, path })
}

/// 删除单条报告；返回是否确实删除。
pub fn delete_report_from(dir: &Path, id: &str) -> Result<bool, String> {
    ReportStore::new(dir)
        .delete(id)
        .map_err(|error| error.to_string())
}

/// 按类型批量删除报告（AI 分析页删除对话框）；返回实际删除数量。
pub fn delete_reports_by_kinds(dir: &Path, kinds: &[ReportKind]) -> Result<usize, String> {
    ReportStore::new(dir)
        .delete_by_kinds(kinds)
        .map_err(|error| error.to_string())
}

/// 过滤 + 排序报告列表（纯函数，页面每帧调用，便于单测）。
pub fn filter_and_sort(
    items: &[ReportSummary],
    search: &str,
    kind: Option<ReportKind>,
    sort: ReportSort,
) -> Vec<ReportSummary> {
    let needle = search.trim().to_lowercase();
    let mut rows: Vec<ReportSummary> = items
        .iter()
        .filter(|item| {
            if kind.is_some_and(|kind| item.kind != kind) {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            if item.title.to_lowercase().contains(&needle)
                || item.id.to_lowercase().contains(&needle)
            {
                return true;
            }
            match item.champion_id {
                Some(champion_id) => {
                    crate::champions::display_name(champion_id)
                        .to_lowercase()
                        .contains(&needle)
                        || champion_id.to_string().contains(&needle)
                }
                None => false,
            }
        })
        .cloned()
        .collect();
    match sort {
        ReportSort::TimeDesc => rows.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then_with(|| right.id.cmp(&left.id))
        }),
        ReportSort::TitleAsc => rows.sort_by(|left, right| {
            left.title
                .to_lowercase()
                .cmp(&right.title.to_lowercase())
                .then_with(|| right.created_at_ms.cmp(&left.created_at_ms))
        }),
        ReportSort::Kind => rows.sort_by(|left, right| {
            left.kind
                .as_str()
                .cmp(right.kind.as_str())
                .then_with(|| right.created_at_ms.cmp(&left.created_at_ms))
        }),
    }
    rows
}

/// 报告类型文案。
pub fn kind_label(kind: ReportKind, zh: bool) -> &'static str {
    match (kind, zh) {
        (ReportKind::Pregame, true) => "局前分析",
        (ReportKind::Pregame, false) => "Pregame",
        (ReportKind::Postgame, true) => "局后复盘",
        (ReportKind::Postgame, false) => "Postgame",
        (ReportKind::CoachSummary, true) => "教练总结",
        (ReportKind::CoachSummary, false) => "Coach summary",
        (ReportKind::Other, true) => "其他",
        (ReportKind::Other, false) => "Other",
    }
}

/// 报告时间文案（UTC）。
pub fn format_time(ms: i64) -> String {
    crate::legacy_matches::format_unix_ms_utc(ms)
}

/// 报告英雄文案（无英雄返回 None）。
pub fn champion_label(champion_id: Option<u64>) -> Option<String> {
    champion_id.map(crate::champions::display_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rp_business::reports::{ReportRecord, ReportSource, ReportUsage};

    fn summary(
        id: &str,
        title: &str,
        kind: ReportKind,
        created_at_ms: i64,
        champion: Option<u64>,
    ) -> ReportSummary {
        ReportSummary {
            id: id.to_owned(),
            kind,
            title: title.to_owned(),
            created_at_ms,
            updated_at_ms: created_at_ms,
            champion_id: champion,
            match_id: None,
            match_context: None,
            provider: Some("deepseek".to_owned()),
            model: Some("deepseek-v4-flash".to_owned()),
            content_chars: 120,
        }
    }

    fn fixture() -> Vec<ReportSummary> {
        vec![
            summary(
                "postgame-3",
                "亚索对局复盘",
                ReportKind::Postgame,
                300,
                Some(157),
            ),
            summary(
                "pregame-1",
                "局前阵容分析",
                ReportKind::Pregame,
                100,
                Some(1),
            ),
            summary(
                "coach-2",
                "最近20局教练总结",
                ReportKind::CoachSummary,
                200,
                None,
            ),
        ]
    }

    #[test]
    fn filter_by_kind_and_search() {
        let items = fixture();
        let all = filter_and_sort(&items, "", None, ReportSort::TimeDesc);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].id, "postgame-3");
        assert_eq!(all[2].id, "pregame-1");

        let only_post =
            filter_and_sort(&items, "", Some(ReportKind::Postgame), ReportSort::TimeDesc);
        assert_eq!(only_post.len(), 1);
        assert_eq!(only_post[0].id, "postgame-3");

        let by_title = filter_and_sort(&items, "教练", None, ReportSort::TimeDesc);
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, "coach-2");

        let by_champion = filter_and_sort(&items, "亚索", None, ReportSort::TimeDesc);
        assert_eq!(by_champion.len(), 1);
        assert_eq!(by_champion[0].champion_id, Some(157));

        let by_id = filter_and_sort(&items, "pregame-1", None, ReportSort::TimeDesc);
        assert_eq!(by_id.len(), 1);
    }

    #[test]
    fn sort_modes() {
        let items = fixture();
        let by_title = filter_and_sort(&items, "", None, ReportSort::TitleAsc);
        // Unicode 码点顺序：亚(4E9A) < 局(5C40) < 最(6700)
        assert_eq!(by_title[0].id, "postgame-3");
        assert_eq!(by_title[2].id, "coach-2");
        let by_kind = filter_and_sort(&items, "", None, ReportSort::Kind);
        assert_eq!(by_kind[0].kind, ReportKind::CoachSummary); // coach-summary 字典序最前
        assert!(by_kind
            .windows(2)
            .all(|pair| pair[0].kind.as_str() <= pair[1].kind.as_str()));
    }

    #[test]
    fn labels_and_time() {
        assert_eq!(kind_label(ReportKind::Postgame, true), "局后复盘");
        assert_eq!(kind_label(ReportKind::CoachSummary, false), "Coach summary");
        assert_eq!(format_time(1_795_967_077_353), "2026-11-29 15:44 UTC");
        assert_eq!(champion_label(Some(157)), Some("亚索".to_owned()));
        assert_eq!(champion_label(None), None);
    }

    #[test]
    fn store_roundtrip_list_detail_delete() {
        let dir = std::env::temp_dir().join(format!(
            "rp-app-reports-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        let store = ReportStore::new(&dir);
        let record = |id: &str, kind: ReportKind, title: &str, created_at_ms: i64| ReportRecord {
            id: id.to_owned(),
            kind,
            title: title.to_owned(),
            created_at_ms,
            updated_at_ms: created_at_ms,
            champion_id: Some(157),
            match_id: None,
            match_context: None,
            provider: None,
            model: None,
            endpoint: None,
            content: "# 标题\n\n- 要点一\n- 要点二\n".to_owned(),
            structured: None,
            usage: ReportUsage::default(),
            source: ReportSource::LocalAi,
        };
        store
            .save(&record("r1", ReportKind::Pregame, "局前分析", 100))
            .expect("save r1");
        store
            .save(&record("r2", ReportKind::Postgame, "局后复盘", 200))
            .expect("save r2");

        let loaded = match load_reports_from(&dir) {
            ReportsLoad::Ready(data) => data,
            other => panic!("列表加载失败: {other:?}"),
        };
        assert_eq!(loaded.total, 2);
        assert_eq!(loaded.items[0].id, "r2");

        let detail = load_detail_from(&dir, "r1").expect("detail");
        assert_eq!(detail.record.title, "局前分析");
        assert!(detail.record.content.contains("要点一"));
        assert!(detail.path.is_file());

        assert!(delete_report_from(&dir, "r1").expect("delete"));
        assert!(!delete_report_from(&dir, "r1").expect("delete missing"));
        let after = match load_reports_from(&dir) {
            ReportsLoad::Ready(data) => data,
            other => panic!("列表加载失败: {other:?}"),
        };
        assert_eq!(after.total, 1);
        assert!(load_detail_from(&dir, "r1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_dir_is_ready_with_no_items() {
        let dir = std::env::temp_dir().join(format!(
            "rp-app-reports-empty-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        match load_reports_from(&dir) {
            ReportsLoad::Ready(data) => {
                assert!(data.items.is_empty());
                assert_eq!(data.total, 0);
            }
            other => panic!("空目录应返回空列表: {other:?}"),
        }
    }
}
