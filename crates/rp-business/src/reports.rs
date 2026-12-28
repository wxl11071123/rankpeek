//! 报告落盘与历史读取（离线可复验）。
//!
//! 旧版 AI 分析结果主要存在 H2（`ai_runs` / `cost_events`）与前端兜底 store 里；
//! Rust 版本把**用户可见的报告**（局前分析 / 局后复盘 / 教练总结）落成
//! `<dataRoot>/reports/<id>.json`，供历史列表/详情读取，不依赖数据库和网络。
//!
//! 设计要点：
//! - 一条报告一个 JSON 文件，原子写（tmp + rename），损坏文件不会拖垮整个列表；
//! - `list` 返回摘要（不含正文），按创建时间倒序，支持按类型/英雄过滤与分页；
//! - 报告 id 由调用方生成（[`create_id`] 提供稳定可读的默认格式），只允许安全字符；
//! - 字段对齐旧版 AI 分析链路：endpoint/provider/model/usage 作为可选元数据保留，
//!   正文用 markdown，结构化结果用 `serde_json::Value` 原样保存。
//!
//! 安全边界（用户数据）：报告正文可能含玩家数据，只落本机 `reports/` 目录、**不上传**；
//! 保存时会拒绝包含 token/密钥标记的记录（`api_key`、`authorization: bearer`、`sk-` 等），
//! 避免把 AI Key 误写进报告文件。报告记录本身也没有任何密钥字段。
//!
//! 后续 AI 接入（BYOK）只需调用 [`ReportStore::save`]；本轮不发起任何 AI 请求。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::time::format_iso8601_utc;

/// 报告 id 最大长度。
const MAX_ID_LEN: usize = 96;
static ID_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 报告类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportKind {
    /// 局前分析。
    Pregame,
    /// 局后复盘。
    Postgame,
    /// 教练总结。
    CoachSummary,
    /// 其他/导入。
    Other,
}

impl ReportKind {
    /// 字符串形式（落盘与 CLI 过滤用）。
    pub fn as_str(self) -> &'static str {
        match self {
            ReportKind::Pregame => "pregame",
            ReportKind::Postgame => "postgame",
            ReportKind::CoachSummary => "coach-summary",
            ReportKind::Other => "other",
        }
    }

    /// 从字符串解析（大小写不敏感）。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pregame" => Some(ReportKind::Pregame),
            "postgame" => Some(ReportKind::Postgame),
            "coach-summary" | "coachsummary" | "coach_summary" => Some(ReportKind::CoachSummary),
            "other" => Some(ReportKind::Other),
            _ => None,
        }
    }
}

/// 报告来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportSource {
    /// 本机 AI 分析（BYOK）。
    LocalAi,
    /// 用户导入/迁移。
    Imported,
    /// 其他。
    Other,
}

/// AI 用量/费用元数据（旧版 `ai_runs` 字段子集）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReportUsage {
    /// 输入 tokens。
    pub prompt_tokens: u64,
    /// 输出 tokens。
    pub completion_tokens: u64,
    /// 总 tokens。
    pub total_tokens: u64,
    /// 总费用（人民币，字符串保留精度）。
    pub total_cny: Option<String>,
}

/// 报告关联对局的最小上下文（旧版历史卡 .report-context：账号｜胜负·队列·位置｜英雄｜KDA）。
///
/// 旧版由渲染进程保存分析结果时一并写入 postgameRun.match；新版请求协议只带 snapshot，
/// 因此由调用方在生成请求里可选携带本结构，服务端落盘；缺失时历史卡按旧版降级为
/// 「账号 + 单局/账号报告」两个 chip，不伪造对局数据。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReportMatchContext {
    /// 对局 id（可回查本地战绩；旧版 matchId）。
    pub match_id: Option<String>,
    /// 胜负（None = 未知）。
    pub win: Option<bool>,
    /// 队列 id（旧版 queueId）。
    pub queue_id: Option<u32>,
    /// 队列显示名（旧版 queueName，例如 Ranked Solo；为空时按 queueId 映射）。
    pub queue_name: Option<String>,
    /// 位置（teamPosition/individualPosition，例如 JUNGLE）。
    pub position: Option<String>,
    /// 英雄 id。
    pub champion_id: Option<u64>,
    /// 英雄显示名（旧版 championName；避免 UI 再查表）。
    pub champion_name: Option<String>,
    /// 击杀。
    pub kills: Option<u32>,
    /// 死亡。
    pub deaths: Option<u32>,
    /// 助攻。
    pub assists: Option<u32>,
}

/// 一条报告。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportRecord {
    /// 报告 id（文件名，只允许 `[A-Za-z0-9._-]`）。
    pub id: String,
    /// 类型。
    pub kind: ReportKind,
    /// 标题。
    pub title: String,
    /// 创建时间（Unix 毫秒）。
    pub created_at_ms: i64,
    /// 更新时间（Unix 毫秒）。
    pub updated_at_ms: i64,
    /// 英雄 id（局前/局后分析）。
    #[serde(default)]
    pub champion_id: Option<u64>,
    /// 对局 id（局后复盘）。
    #[serde(default)]
    pub match_id: Option<String>,
    /// 报告关联对局上下文（旧版历史卡 .report-context；局后/夸夸机可能有，其它类型为 None）。
    #[serde(default)]
    pub match_context: Option<ReportMatchContext>,
    /// AI 提供方（如 `deepseek`）。
    #[serde(default)]
    pub provider: Option<String>,
    /// AI 模型（如 `deepseek-v4-flash`）。
    #[serde(default)]
    pub model: Option<String>,
    /// 本地 AI 端点（如 `/api/v1/ai/postgame/stream`）。
    #[serde(default)]
    pub endpoint: Option<String>,
    /// 正文（markdown）。
    pub content: String,
    /// 结构化结果（旧版 responseRawJson 解析后的对象；可选）。
    #[serde(default)]
    pub structured: Option<serde_json::Value>,
    /// 用量/费用元数据。
    #[serde(default)]
    pub usage: ReportUsage,
    /// 来源。
    #[serde(default = "default_source")]
    pub source: ReportSource,
}

fn default_source() -> ReportSource {
    ReportSource::LocalAi
}

impl ReportRecord {
    /// 检查正文/结构化结果/标题里是否出现 token/密钥标记；返回命中的标记。
    ///
    /// 这是"防止误存 AI Key"的轻量防线，不是通用密钥扫描器。
    pub fn secret_marker(&self) -> Option<&'static str> {
        const MARKERS: [&str; 8] = [
            "api_key",
            "apikey",
            "api key",
            "authorization: bearer",
            "bearer ",
            "access_token",
            "refresh_token",
            "sk-",
        ];
        let structured = self
            .structured
            .as_ref()
            .map(|value| value.to_string())
            .unwrap_or_default();
        let haystack =
            format!("{}\n{}\n{}", self.title, self.content, structured).to_ascii_lowercase();
        MARKERS
            .iter()
            .copied()
            .find(|marker| haystack.contains(marker))
    }
}

/// 列表项摘要（不含正文，避免列表页传输大文本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    /// 报告 id。
    pub id: String,
    /// 类型。
    pub kind: ReportKind,
    /// 标题。
    pub title: String,
    /// 创建时间（Unix 毫秒）。
    pub created_at_ms: i64,
    /// 更新时间（Unix 毫秒）。
    pub updated_at_ms: i64,
    /// 英雄 id。
    pub champion_id: Option<u64>,
    /// 对局 id。
    pub match_id: Option<String>,
    /// 报告关联对局上下文（旧版历史卡 .report-context；无则 UI 降级为账号+报告范围）。
    pub match_context: Option<ReportMatchContext>,
    /// AI 提供方。
    pub provider: Option<String>,
    /// AI 模型。
    pub model: Option<String>,
    /// 正文字符数（列表页展示/排序用）。
    pub content_chars: usize,
}

impl ReportSummary {
    fn from_record(record: &ReportRecord) -> Self {
        Self {
            id: record.id.clone(),
            kind: record.kind,
            title: record.title.clone(),
            created_at_ms: record.created_at_ms,
            updated_at_ms: record.updated_at_ms,
            champion_id: record.champion_id,
            match_id: record.match_id.clone(),
            match_context: record.match_context.clone(),
            provider: record.provider.clone(),
            model: record.model.clone(),
            content_chars: record.content.chars().count(),
        }
    }
}

/// 列表查询条件。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReportQuery {
    /// 只看某类型。
    pub kind: Option<ReportKind>,
    /// 只看某英雄。
    pub champion_id: Option<u64>,
    /// 分页大小（默认 20，上限 200）。
    pub limit: usize,
    /// 分页偏移。
    pub offset: usize,
}

impl ReportQuery {
    /// 默认分页（20 条）。
    pub fn new() -> Self {
        Self {
            kind: None,
            champion_id: None,
            limit: 20,
            offset: 0,
        }
    }

    /// 过滤类型。
    pub fn with_kind(mut self, kind: ReportKind) -> Self {
        self.kind = Some(kind);
        self
    }

    /// 过滤英雄。
    pub fn with_champion(mut self, champion_id: u64) -> Self {
        self.champion_id = Some(champion_id);
        self
    }

    /// 设置分页。
    pub fn with_page(mut self, limit: usize, offset: usize) -> Self {
        self.limit = limit;
        self.offset = offset;
        self
    }
}

/// 列表结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportList {
    /// 过滤后的总条数（分页前）。
    pub total: usize,
    /// 当前页摘要。
    pub items: Vec<ReportSummary>,
    /// 读取时跳过的损坏文件告警。
    pub warnings: Vec<String>,
}

/// 报告存储错误。
#[derive(Debug, Error)]
pub enum ReportError {
    /// 报告 id 非法。
    #[error("invalid report id: {0}")]
    InvalidId(String),
    /// 报告记录非法（如标题为空）。
    #[error("invalid report record: {0}")]
    InvalidRecord(String),
    /// 报告不存在。
    #[error("report not found: {0}")]
    NotFound(String),
    /// 文件 IO 错误。
    #[error("report io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: String,
        /// 原始错误。
        #[source]
        source: io::Error,
    },
    /// JSON 解析错误。
    #[error("report json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// 报告存储（`<dataRoot>/reports/`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportStore {
    root: PathBuf,
}

impl ReportStore {
    /// 指定报告目录。
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// 报告目录。
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 报告文件路径（id 必须合法）。
    pub fn report_path(&self, id: &str) -> Result<PathBuf, ReportError> {
        validate_id(id)?;
        Ok(self.root.join(format!("{id}.json")))
    }

    /// 保存报告（原子写；同 id 覆盖）。
    ///
    /// 拒绝空标题与包含 token/密钥标记的记录（用户数据安全，见模块文档）。
    pub fn save(&self, record: &ReportRecord) -> Result<PathBuf, ReportError> {
        validate_id(&record.id)?;
        if record.title.trim().is_empty() {
            return Err(ReportError::InvalidRecord("title is empty".to_string()));
        }
        if let Some(marker) = record.secret_marker() {
            return Err(ReportError::InvalidRecord(format!(
                "report contains secret marker: {marker}"
            )));
        }
        fs::create_dir_all(&self.root).map_err(|error| ReportError::Io {
            path: self.root.to_string_lossy().into_owned(),
            source: error,
        })?;
        let path = self.report_path(&record.id)?;
        let bytes = serde_json::to_vec_pretty(record)?;
        write_atomic(&path, &bytes)?;
        Ok(path)
    }

    /// 读取单条报告。
    pub fn load(&self, id: &str) -> Result<ReportRecord, ReportError> {
        let path = self.report_path(id)?;
        if !path.is_file() {
            return Err(ReportError::NotFound(id.to_string()));
        }
        let bytes = fs::read(&path).map_err(|error| ReportError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// 列出报告（创建时间倒序，支持过滤/分页）。
    pub fn list(&self, query: &ReportQuery) -> Result<ReportList, ReportError> {
        let mut records = Vec::new();
        let mut warnings = Vec::new();
        if self.root.is_dir() {
            let read_dir = fs::read_dir(&self.root).map_err(|error| ReportError::Io {
                path: self.root.to_string_lossy().into_owned(),
                source: error,
            })?;
            for entry in read_dir {
                let entry = entry.map_err(|error| ReportError::Io {
                    path: self.root.to_string_lossy().into_owned(),
                    source: error,
                })?;
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                match fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<ReportRecord>(&bytes).ok())
                {
                    Some(record) => records.push(record),
                    None => warnings.push(format!("跳过损坏报告: {}", path.display())),
                }
            }
        }
        records.retain(|record| {
            query.kind.is_none_or(|kind| record.kind == kind)
                && query
                    .champion_id
                    .is_none_or(|champion_id| record.champion_id == Some(champion_id))
        });
        records.sort_by(|left, right| {
            right
                .created_at_ms
                .cmp(&left.created_at_ms)
                .then_with(|| right.id.cmp(&left.id))
        });
        let total = records.len();
        let limit = query.limit.clamp(1, 200);
        let items = records
            .iter()
            .skip(query.offset)
            .take(limit)
            .map(ReportSummary::from_record)
            .collect();
        Ok(ReportList {
            total,
            items,
            warnings,
        })
    }

    /// 删除报告；返回是否确实删掉。
    pub fn delete(&self, id: &str) -> Result<bool, ReportError> {
        let path = self.report_path(id)?;
        if !path.is_file() {
            return Ok(false);
        }
        fs::remove_file(&path).map_err(|error| ReportError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
        Ok(true)
    }

    /// 按类型批量删除报告（旧版 AI 分析「删除」按类型删除；返回实际删除数量）。
    ///
    /// 损坏/非法记录不参与类型删除（保留原文件，避免误删无法判断类型的报告）。
    pub fn delete_by_kinds(&self, kinds: &[ReportKind]) -> Result<usize, ReportError> {
        if kinds.is_empty() {
            return Ok(0);
        }
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => {
                return Err(ReportError::Io {
                    path: self.root.to_string_lossy().into_owned(),
                    source: error,
                })
            }
        };
        let mut deleted = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let is_json = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
            if !is_json {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            let record = match self.load(id) {
                Ok(record) => record,
                Err(ReportError::Json(_))
                | Err(ReportError::InvalidRecord(_))
                | Err(ReportError::InvalidId(_)) => continue,
                Err(error) => return Err(error),
            };
            if kinds.contains(&record.kind) && self.delete(id)? {
                deleted += 1;
            }
        }
        Ok(deleted)
    }

    /// 报告文件数（含损坏文件）。
    pub fn count_files(&self) -> usize {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .count()
    }
}

/// 生成默认报告 id：`<kind>-<epoch ms>-<序号>`，只含安全字符且按时间可读。
pub fn create_id(kind: ReportKind, now_ms: i64) -> String {
    let sequence = ID_SEQUENCE.fetch_add(1, Ordering::Relaxed) & 0xffff;
    format!("{}-{now_ms}-{sequence:04x}", kind.as_str())
}

/// 报告创建时间格式化（CLI/UI 展示用）。
pub fn format_created_at(record: &ReportRecord) -> String {
    format_iso8601_utc(record.created_at_ms)
}

fn validate_id(id: &str) -> Result<(), ReportError> {
    if id.is_empty()
        || id.len() > MAX_ID_LEN
        || id.contains("..")
        || id.starts_with('.')
        || !id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(ReportError::InvalidId(id.to_string()));
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), ReportError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| ReportError::Io {
        path: parent.to_string_lossy().into_owned(),
        source: error,
    })?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "report.json".to_string());
    let temp = parent.join(format!(".{file_name}.tmp"));
    fs::write(&temp, bytes).map_err(|error| ReportError::Io {
        path: temp.to_string_lossy().into_owned(),
        source: error,
    })?;
    if path.exists() {
        fs::remove_file(path).map_err(|error| ReportError::Io {
            path: path.to_string_lossy().into_owned(),
            source: error,
        })?;
    }
    fs::rename(&temp, path).map_err(|error| ReportError::Io {
        path: path.to_string_lossy().into_owned(),
        source: error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("rp-biz-reports-{tag}-{unique}"));
        fs::create_dir_all(&root).expect("create temp root");
        root
    }

    fn report(id: &str, kind: ReportKind, created_at_ms: i64, title: &str) -> ReportRecord {
        ReportRecord {
            id: id.to_string(),
            kind,
            title: title.to_string(),
            created_at_ms,
            updated_at_ms: created_at_ms,
            champion_id: Some(1),
            match_id: None,
            match_context: None,
            provider: Some("deepseek".to_string()),
            model: Some("deepseek-v4-flash".to_string()),
            endpoint: Some("/api/v1/ai/postgame/stream".to_string()),
            content: "# 复盘\n打得不错".to_string(),
            structured: Some(serde_json::json!({"score": 88})),
            usage: ReportUsage {
                prompt_tokens: 100,
                completion_tokens: 200,
                total_tokens: 300,
                total_cny: Some("0.0012".to_string()),
            },
            source: ReportSource::LocalAi,
        }
    }

    #[test]
    fn save_load_roundtrip() {
        let root = temp_root("roundtrip");
        let store = ReportStore::new(&root);
        let record = report("postgame-1", ReportKind::Postgame, 1_000, "复盘");
        let path = store.save(&record).expect("save");
        assert!(path.is_file());
        assert_eq!(store.load("postgame-1").expect("load"), record);
        assert_eq!(store.count_files(), 1);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn save_overwrites_atomically() {
        let root = temp_root("overwrite");
        let store = ReportStore::new(&root);
        let mut record = report("r1", ReportKind::Pregame, 1, "v1");
        store.save(&record).expect("save v1");
        record.title = "v2".to_string();
        record.updated_at_ms = 2;
        store.save(&record).expect("save v2");
        let loaded = store.load("r1").expect("load");
        assert_eq!(loaded.title, "v2");
        assert_eq!(loaded.updated_at_ms, 2);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn list_sorts_filters_and_paginates() {
        let root = temp_root("list");
        let store = ReportStore::new(&root);
        store
            .save(&report("a", ReportKind::Pregame, 100, "a"))
            .expect("save a");
        store
            .save(&report("b", ReportKind::Postgame, 300, "b"))
            .expect("save b");
        store
            .save(&report("c", ReportKind::Postgame, 200, "c"))
            .expect("save c");
        let all = store.list(&ReportQuery::new()).expect("list");
        assert_eq!(all.total, 3);
        assert_eq!(
            all.items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
        assert!(all.items.iter().all(|item| item.content_chars > 0));
        let postgame = store
            .list(&ReportQuery::new().with_kind(ReportKind::Postgame))
            .expect("list postgame");
        assert_eq!(postgame.total, 2);
        let page = store
            .list(&ReportQuery::new().with_page(1, 1))
            .expect("list page");
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, "c");
        let by_champion = store
            .list(&ReportQuery::new().with_champion(1))
            .expect("list champion");
        assert_eq!(by_champion.total, 3);
        let none = store
            .list(&ReportQuery::new().with_champion(999))
            .expect("list none");
        assert_eq!(none.total, 0);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn delete_by_kinds_deletes_only_selected_kinds() {
        let root = temp_root("delete-kinds");
        let store = ReportStore::new(&root);
        store
            .save(&report("coach", ReportKind::CoachSummary, 1, "coach"))
            .expect("save coach");
        store
            .save(&report("postgame", ReportKind::Postgame, 2, "postgame"))
            .expect("save postgame");
        store
            .save(&report("praise", ReportKind::Other, 3, "praise"))
            .expect("save praise");
        store
            .save(&report("pregame", ReportKind::Pregame, 4, "pregame"))
            .expect("save pregame");
        let deleted = store
            .delete_by_kinds(&[ReportKind::CoachSummary, ReportKind::Other])
            .expect("delete by kinds");
        assert_eq!(deleted, 2);
        assert_eq!(store.count_files(), 2);
        assert!(matches!(store.load("coach"), Err(ReportError::NotFound(_))));
        assert!(matches!(
            store.load("praise"),
            Err(ReportError::NotFound(_))
        ));
        assert!(store.load("postgame").is_ok());
        assert!(store.load("pregame").is_ok());
        assert_eq!(store.delete_by_kinds(&[]).expect("empty kinds"), 0);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn delete_reports() {
        let root = temp_root("delete");
        let store = ReportStore::new(&root);
        store
            .save(&report("x", ReportKind::Other, 1, "x"))
            .expect("save");
        assert!(store.delete("x").expect("delete"));
        assert!(!store.delete("x").expect("delete missing"));
        assert!(matches!(store.load("x"), Err(ReportError::NotFound(_))));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn corrupt_files_are_skipped_in_list_but_fail_load() {
        let root = temp_root("corrupt");
        let store = ReportStore::new(&root);
        store
            .save(&report("ok", ReportKind::Postgame, 1, "ok"))
            .expect("save");
        fs::write(root.join("broken.json"), b"{not json").expect("write broken");
        let list = store.list(&ReportQuery::new()).expect("list");
        assert_eq!(list.total, 1);
        assert_eq!(list.items[0].id, "ok");
        assert_eq!(list.warnings.len(), 1);
        assert!(store.load("broken").is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn invalid_ids_and_titles_are_rejected() {
        let root = temp_root("invalid");
        let store = ReportStore::new(&root);
        for id in ["", "..", "../x", "a/b", ".hidden", "with space"] {
            assert!(matches!(store.load(id), Err(ReportError::InvalidId(_))));
        }
        let mut record = report("ok", ReportKind::Other, 1, "ok");
        record.title = "   ".to_string();
        assert!(matches!(
            store.save(&record),
            Err(ReportError::InvalidRecord(_))
        ));
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn secret_markers_are_rejected() {
        let root = temp_root("secrets");
        let store = ReportStore::new(&root);
        let mut record = report("r1", ReportKind::Postgame, 1, "复盘");
        record.content = "调用时使用 api_key: sk-xxxx".to_string();
        let error = store.save(&record).expect_err("secret");
        assert!(matches!(error, ReportError::InvalidRecord(_)));
        assert!(record.secret_marker().is_some());
        let clean = report("r2", ReportKind::Postgame, 1, "复盘");
        assert!(clean.secret_marker().is_none());
        store.save(&clean).expect("clean save");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn create_id_is_safe_and_sortable() {
        let id = create_id(ReportKind::CoachSummary, 1_793_109_247_445);
        assert!(id.starts_with("coach-summary-1793109247445-"));
        assert!(validate_id(&id).is_ok());
        let other = create_id(ReportKind::Pregame, 1_793_109_247_445);
        assert_ne!(id, other);
        let record = report(&id, ReportKind::CoachSummary, 1, "x");
        assert_eq!(format_created_at(&record), "1970-01-01T00:00:00.001Z");
    }
}
