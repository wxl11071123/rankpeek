//! AI 报告生成服务（旧 LocalAiAnalysisService 的四类报告链路移植）。
//!
//! 链路：Provider 配置 -> OpenAI 兼容客户端 -> prompt -> 模型输出 -> 规范化/解析
//!      -> run 记录（started/succeeded/failed）-> 成本记录 -> 报告落盘（reports/<id>.json）。
//!
//! 旧版对应关系：
//! - 教练总结：POST /api/v1/ai/coach-summary（非流式，JSON 对象，前端 prompt 传入）；
//! - 赛前分析：POST /api/v1/ai/pregame/stream（SSE，player_insight_result.v1 NDJSON）；
//! - 赛后复盘：POST /api/v1/ai/postgame/stream，mode=review（postgame_review_result.v1）；
//! - 夸夸机：同上 mode=praise（postgame_praise_result.v1），报告类型落到 Other（UI 文案“夸夸机”）。
//!
//! 成本/run 记录失败绝不让一次成功的报告生成失败（旧版 try/catch 忽略）；报告落盘失败只记 warning，
//! 返回的 outcome 仍带 run/usage/cost，UI 仍可展示本次结果。

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::HttpTransport;
use crate::paths::BusinessPaths;
use crate::reports::{
    ReportKind, ReportMatchContext, ReportRecord, ReportSource, ReportStore, ReportUsage,
};
use crate::time::{format_iso8601_utc, format_local_date, now_ms};

use super::client::{
    AiChatMessage, AiChatResult, AiTokenUsage, ChatOptions, OpenAiCompatibleClient,
};
use super::cost::{
    calculate_cost, effective_pricing, month_key_for_day, AiCostBreakdown, AiCostStore,
};
use super::prompt::{self, CoachReportMeta};
use super::provider::AiProviderStore;
use super::runs::{request_hash, AiRunRecord, AiRunStore};
use super::AiError;

/// 报告生成的服务配置（全部本地路径）。
#[derive(Debug, Clone)]
pub struct AiServiceConfig {
    /// Provider 配置存储。
    pub provider_store: AiProviderStore,
    /// 报告落盘目录（dataRoot/reports）。
    pub report_store: ReportStore,
    /// AI run 记录。
    pub run_store: AiRunStore,
    /// 成本事件。
    pub cost_store: AiCostStore,
    /// 单次请求超时。
    pub timeout: Duration,
    /// 计算“今天/本月”时的本地 UTC 偏移分钟（默认 +480，与产品主要时区一致）。
    pub utc_offset_minutes: i32,
}

impl AiServiceConfig {
    /// 从数据根布局构造（UI 直接用 BusinessPaths::from_env()）。
    pub fn from_paths(paths: &BusinessPaths) -> Self {
        let aux = paths.user_aux_dir();
        Self {
            provider_store: AiProviderStore::default_in(&aux),
            report_store: ReportStore::new(paths.reports_dir()),
            run_store: AiRunStore::default_in(&aux),
            cost_store: AiCostStore::default_in(&aux),
            timeout: Duration::from_secs(90),
            utc_offset_minutes: 8 * 60,
        }
    }

    /// 覆盖本地 UTC 偏移。
    pub fn with_utc_offset(mut self, minutes: i32) -> Self {
        self.utc_offset_minutes = minutes;
        self
    }

    /// 覆盖请求超时。
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// 赛前分析请求（旧 PregameAnalysisRequest）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PregameAnalysisRequest {
    /// teammate / opponent。
    pub mode: String,
    /// 补丁 key（透传，不参与提示词）。
    pub patch_key: Option<String>,
    /// 队列 id（透传）。
    pub queue_id: Option<i64>,
    /// 英雄 id（透传 + 报告元数据）。
    pub champion_id: Option<u64>,
    /// 位置（透传）。
    pub role: Option<String>,
    /// 我方 tag 行（旧 allyTeamTags）。
    pub ally_team_tags: Vec<String>,
    /// 敌方 tag 行（旧 enemyTeamTags）。
    pub enemy_team_tags: Vec<String>,
    /// 快照 schema 版本。
    pub snapshot_schema_version: String,
    /// 快照（前端生成的 JSON；提示词只展开 analysisBrief 事实）。
    pub snapshot: Option<Value>,
}

/// 赛后分析 / 夸夸机请求（旧 PostgameAnalysisRequest）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PostgameAnalysisRequest {
    /// review / praise。
    pub mode: String,
    /// 快照 schema 版本。
    pub snapshot_schema_version: String,
    /// 快照。
    pub snapshot: Option<Value>,
    /// 历史卡对局上下文（旧版由客户端保存 postgameRun.match；缺省时历史卡降级为账号+范围）。
    #[serde(default)]
    pub match_context: Option<ReportMatchContext>,
}

/// 教练总结请求（旧 CoachSummaryAnalysisRequest；prompt 由前端生成）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachSummaryAnalysisRequest {
    /// 输入 hash（旧版要求非空）。
    pub input_hash: String,
    /// 快照 schema 版本。
    pub snapshot_schema_version: String,
    /// prompt 版本。
    pub prompt_version: String,
    /// 数据质量置信度。
    pub data_quality_confidence: String,
    /// system prompt。
    pub system_prompt: String,
    /// user prompt。
    pub user_prompt: String,
}

/// 一次报告生成结果。
#[derive(Debug, Clone)]
pub struct AiReportOutcome {
    /// 已落盘的报告（含 id/title/kind/content 等）。
    pub report: ReportRecord,
    /// 落盘路径（保存失败时为 None）。
    pub report_path: Option<PathBuf>,
    /// 落盘失败原因（正常情况下 None）。
    pub report_warning: Option<String>,
    /// token 用量。
    pub usage: AiTokenUsage,
    /// 成本明细。
    pub cost: AiCostBreakdown,
    /// 本次 run 记录（succeeded）。
    pub run: AiRunRecord,
}

impl AiReportOutcome {
    /// 报告是否**实际落盘成功**（任务5：首页只有 true 才允许显示完成态）。
    pub fn saved(&self) -> bool {
        self.report_path.is_some()
    }

    /// 落盘失败原因（saved()==false 时给 UI 的错误提示）。
    pub fn save_failure_message(&self) -> Option<&str> {
        self.report_warning.as_deref()
    }
}

enum OutputMode {
    JsonObject,
    Ndjson,
}

/// AI 报告服务（不持有 UI；可被 rp-app/CLI 复用）。
pub struct AiAnalysisService<T: HttpTransport> {
    transport: T,
    config: AiServiceConfig,
}

impl<T: HttpTransport> AiAnalysisService<T> {
    /// 构造服务。
    pub fn new(transport: T, config: AiServiceConfig) -> Self {
        Self { transport, config }
    }

    /// 配置引用。
    pub fn config(&self) -> &AiServiceConfig {
        &self.config
    }

    /// 生成教练总结（旧 generateCoachSummary；prompt 由调用方传入）。
    pub fn generate_coach_summary(
        &self,
        request: &CoachSummaryAnalysisRequest,
    ) -> Result<AiReportOutcome, AiError> {
        self.generate_coach_summary_with_callbacks(request, |_| {}, |_| {})
    }

    /// 生成教练总结（带 delta/usage 回调）。
    pub fn generate_coach_summary_with_callbacks(
        &self,
        request: &CoachSummaryAnalysisRequest,
        on_delta: impl FnMut(&str),
        on_usage: impl FnMut(&AiTokenUsage),
    ) -> Result<AiReportOutcome, AiError> {
        let messages = prompt::build_coach_messages(&request.system_prompt, &request.user_prompt);
        let request_json = serde_json::to_value(request)
            .map_err(|error| AiError::InvalidResponse(format!("request serialize: {error}")))?;
        let run = self.execute(
            AnalysisKind::CoachSummary,
            &request_json,
            messages,
            true,
            OutputMode::JsonObject,
            on_delta,
            on_usage,
        )?;
        let meta = CoachReportMeta {
            input_hash: &request.input_hash,
            snapshot_schema_version: &request.snapshot_schema_version,
            prompt_version: &request.prompt_version,
            data_quality_confidence: &request.data_quality_confidence,
            model_name: &run.model,
            generated_at: &format_iso8601_utc(run.updated_at),
        };
        let report = prompt::normalize_coach_report(&run.response_text, &meta)?;
        let content = render_coach_markdown(&report);
        self.persist(
            &run,
            AnalysisKind::CoachSummary,
            Some(report),
            &content,
            None,
            None,
        )
    }

    /// 赛前分析（非流式收集；旧 SSE 流式接口的同步版）。
    pub fn analyze_pregame(
        &self,
        request: &PregameAnalysisRequest,
    ) -> Result<AiReportOutcome, AiError> {
        self.stream_pregame(request, |_| {}, |_| {})
    }

    /// 赛前分析（带 delta/usage 回调）。
    pub fn stream_pregame(
        &self,
        request: &PregameAnalysisRequest,
        on_delta: impl FnMut(&str),
        on_usage: impl FnMut(&AiTokenUsage),
    ) -> Result<AiReportOutcome, AiError> {
        let selected_keys = selected_player_keys(&request.snapshot);
        let snapshot_text =
            prompt::format_pregame_snapshot_text(&request.ally_team_tags, &request.enemy_team_tags);
        let messages = prompt::build_pregame_messages(
            &request.mode,
            &request.snapshot_schema_version,
            &selected_keys,
            &snapshot_text,
        );
        let request_json = serde_json::to_value(request)
            .map_err(|error| AiError::InvalidResponse(format!("request serialize: {error}")))?;
        let run = self.execute(
            AnalysisKind::Pregame,
            &request_json,
            messages,
            false,
            OutputMode::Ndjson,
            on_delta,
            on_usage,
        )?;
        let structured = parse_ndjson(&run.response_text);
        let content = run.response_text.clone();
        self.persist(
            &run,
            AnalysisKind::Pregame,
            structured,
            &content,
            request.champion_id,
            None,
        )
    }

    /// 赛后复盘 / 夸夸机（非流式收集；旧 SSE 流式接口的同步版）。
    pub fn analyze_postgame(
        &self,
        request: &PostgameAnalysisRequest,
    ) -> Result<AiReportOutcome, AiError> {
        self.stream_postgame(request, |_| {}, |_| {})
    }

    /// 赛后复盘 / 夸夸机（带 delta/usage 回调）。
    pub fn stream_postgame(
        &self,
        request: &PostgameAnalysisRequest,
        on_delta: impl FnMut(&str),
        on_usage: impl FnMut(&AiTokenUsage),
    ) -> Result<AiReportOutcome, AiError> {
        let praise = request.mode.eq_ignore_ascii_case("praise");
        let snapshot_text = prompt::format_postgame_snapshot_text(request.snapshot.as_ref());
        let messages = prompt::build_postgame_messages(
            &request.mode,
            &request.snapshot_schema_version,
            &snapshot_text,
        );
        let request_json = serde_json::to_value(request)
            .map_err(|error| AiError::InvalidResponse(format!("request serialize: {error}")))?;
        let kind = if praise {
            AnalysisKind::Praise
        } else {
            AnalysisKind::Postgame
        };
        let run = self.execute(
            kind,
            &request_json,
            messages,
            false,
            OutputMode::Ndjson,
            on_delta,
            on_usage,
        )?;
        let parsed = prompt::extract_json_object(&run.response_text)
            .ok()
            .and_then(|json_text| serde_json::from_str::<Value>(&json_text).ok());
        let content = if praise {
            render_praise_markdown(parsed.as_ref(), &run.response_text)
        } else {
            render_postgame_markdown(parsed.as_ref(), &run.response_text)
        };
        self.persist(
            &run,
            kind,
            parsed,
            &content,
            None,
            request.match_context.clone(),
        )
    }

    /// 运行记录列表（旧 listRuns）。
    pub fn list_runs(
        &self,
        endpoint: Option<&str>,
        status: Option<&str>,
        limit: usize,
        offset: usize,
    ) -> super::runs::AiRunList {
        self.config.run_store.list(endpoint, status, limit, offset)
    }

    /// 运行记录详情（旧 getRun）。
    pub fn get_run(&self, run_id: u64) -> Option<AiRunRecord> {
        self.config.run_store.get(run_id)
    }

    /// 成本汇总（旧 /api/v1/ai/usage/summary；today/month 按配置时区）。
    pub fn cost_summary(&self) -> super::cost::AiCostSummary {
        let now = now_ms();
        let day_key = format_local_date(now, self.config.utc_offset_minutes);
        let month_key = month_key_for_day(&day_key);
        self.config.cost_store.summary(&day_key, &month_key)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute(
        &self,
        kind: AnalysisKind,
        request_json: &Value,
        messages: Vec<AiChatMessage>,
        json_object: bool,
        output_mode: OutputMode,
        mut on_delta: impl FnMut(&str),
        mut on_usage: impl FnMut(&AiTokenUsage),
    ) -> Result<AiRunRecord, AiError> {
        let runnable = self.config.provider_store.resolve_runnable()?;
        let request_bytes = serde_json::to_vec(request_json)
            .map_err(|error| AiError::InvalidResponse(format!("request serialize: {error}")))?;
        let run = self.config.run_store.start(
            kind.endpoint(),
            &runnable.provider_id,
            &runnable.model,
            &request_hash(&request_bytes),
        )?;
        let options = ChatOptions::new(
            &runnable.provider_id,
            &runnable.base_url,
            &runnable.model,
            &runnable.api_key,
        )
        .with_timeout(self.config.timeout)
        .with_web_search(runnable.web_search_enabled)
        .with_deep_thinking(runnable.deep_thinking_enabled)
        .with_json_object(json_object);
        let client = OpenAiCompatibleClient::new(&self.transport);
        let callbacks = |delta: &str| on_delta(delta);
        let usage_cb = |usage: &AiTokenUsage| on_usage(usage);
        let result: Result<AiChatResult, AiError> = match output_mode {
            OutputMode::JsonObject | OutputMode::Ndjson => {
                client.stream_chat(&options, &messages, callbacks, usage_cb)
            }
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let _ =
                    self.config
                        .run_store
                        .finish_failed(run.id, error.code(), &error.to_string());
                return Err(error);
            }
        };
        let run = self
            .config
            .run_store
            .finish_succeeded(run.id, &result.text, &result.usage)?;
        let pricing = effective_pricing(
            &runnable.provider_id,
            &runnable.model,
            runnable.pricing.as_ref(),
        );
        let cost = calculate_cost(&result.usage, pricing.as_ref());
        let _ = self.config.run_store.update_cost(run.id, &cost);
        self.record_cost(kind.cost_source(), &cost);
        Ok(run)
    }

    fn record_cost(&self, source: &str, cost: &AiCostBreakdown) {
        if cost.total_cny.is_none() {
            return;
        }
        let now = now_ms();
        let day_key = format_local_date(now, self.config.utc_offset_minutes);
        let month_key = month_key_for_day(&day_key);
        let _ = self
            .config
            .cost_store
            .record(&day_key, &month_key, source, cost);
    }

    fn persist(
        &self,
        run: &AiRunRecord,
        kind: AnalysisKind,
        structured: Option<Value>,
        content: &str,
        champion_id: Option<u64>,
        match_context: Option<ReportMatchContext>,
    ) -> Result<AiReportOutcome, AiError> {
        let pricing = effective_pricing(
            &run.provider,
            &run.model,
            self.config
                .provider_store
                .resolve_runnable()
                .ok()
                .and_then(|r| r.pricing)
                .as_ref(),
        );
        let cost = calculate_cost(&run.usage, pricing.as_ref());
        let now = now_ms();
        let day_key = format_local_date(now, self.config.utc_offset_minutes);
        // 报告卡标题优先用模型输出里的标题（旧版历史卡/详情头显示报告标题，而不是泛化的类型名）。
        let title = preferred_report_title(kind, structured.as_ref())
            .unwrap_or_else(|| format!("{} · {day_key}", kind.report_title()));
        let match_id = match_context
            .as_ref()
            .and_then(|context| context.match_id.clone());
        let champion_id = match_context
            .as_ref()
            .and_then(|context| context.champion_id)
            .or(champion_id);
        let record = ReportRecord {
            id: format!("ai-{:08}", run.id),
            kind: kind.report_kind(),
            title,
            created_at_ms: now,
            updated_at_ms: now,
            champion_id,
            match_id,
            match_context,
            provider: Some(run.provider.clone()),
            model: Some(run.model.clone()),
            endpoint: Some(kind.endpoint().to_string()),
            content: content.to_string(),
            structured,
            usage: ReportUsage {
                prompt_tokens: run.usage.prompt_tokens,
                completion_tokens: run.usage.completion_tokens,
                total_tokens: run.usage.total_tokens,
                total_cny: cost.total_cny.map(|value| format!("{value:.8}")),
            },
            source: ReportSource::LocalAi,
        };
        let (report_path, report_warning) = match self.config.report_store.save(&record) {
            Ok(path) => (Some(path), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Ok(AiReportOutcome {
            report: record,
            report_path,
            report_warning,
            usage: run.usage.clone(),
            cost,
            run: run.clone(),
        })
    }
}

/// 报告类型（内部）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnalysisKind {
    CoachSummary,
    Pregame,
    Postgame,
    Praise,
}

impl AnalysisKind {
    fn endpoint(self) -> &'static str {
        match self {
            AnalysisKind::CoachSummary => "coach-summary",
            AnalysisKind::Pregame => "pregame",
            AnalysisKind::Postgame | AnalysisKind::Praise => "postgame",
        }
    }

    fn report_kind(self) -> ReportKind {
        match self {
            AnalysisKind::CoachSummary => ReportKind::CoachSummary,
            AnalysisKind::Pregame => ReportKind::Pregame,
            AnalysisKind::Postgame => ReportKind::Postgame,
            // ReportKind 没有 Praise 变体（rp-app 现按 Other 显示“夸夸机”，先增量兼容不新增枚举）；
            // 结构化结果里的 schemaVersion 会标 postgame_praise_result.v1。
            AnalysisKind::Praise => ReportKind::Other,
        }
    }

    fn report_title(self) -> &'static str {
        match self {
            AnalysisKind::CoachSummary => "电子教练",
            AnalysisKind::Pregame => "赛前分析",
            AnalysisKind::Postgame => "赛后复盘",
            AnalysisKind::Praise => "夸夸机",
        }
    }

    fn cost_source(self) -> &'static str {
        match self {
            AnalysisKind::CoachSummary => "coach",
            AnalysisKind::Pregame => "pregame",
            AnalysisKind::Postgame | AnalysisKind::Praise => "postgame",
        }
    }
}

fn selected_player_keys(snapshot: &Option<Value>) -> Vec<String> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    // 兼容旧 snapshot 结构：selectedPlayers / allyTeam / enemyTeam 数组里的 playerKey（或 key）。
    let mut keys = Vec::new();
    for field in ["selectedPlayers", "allyTeam", "enemyTeam"] {
        let Some(players) = snapshot.get(field).and_then(Value::as_array) else {
            continue;
        };
        for player in players {
            let key = player
                .get("playerKey")
                .or_else(|| player.get("key"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|key| !key.is_empty());
            if let Some(key) = key {
                if !keys.iter().any(|existing| existing == key) {
                    keys.push(key.to_string());
                }
            }
        }
    }
    keys
}

fn parse_ndjson(text: &str) -> Option<Value> {
    let mut values = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            values.push(value);
        }
    }
    if values.is_empty() {
        None
    } else {
        Some(Value::Array(values))
    }
}

fn preferred_report_title(kind: AnalysisKind, structured: Option<&Value>) -> Option<String> {
    let structured = structured?;
    let candidate = match kind {
        AnalysisKind::CoachSummary => structured.get("title"),
        AnalysisKind::Praise => structured.get("headline"),
        AnalysisKind::Postgame => structured
            .get("title")
            .or_else(|| structured.get("summary")),
        AnalysisKind::Pregame => None,
    };
    candidate
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(|title| title.chars().take(48).collect())
}

fn render_coach_markdown(report: &Value) -> String {
    let mut lines = Vec::new();
    if let Some(title) = report.get("title").and_then(Value::as_str) {
        lines.push(format!("# {title}"));
    }
    if let Some(summary) = report.get("summary").and_then(Value::as_str) {
        lines.push(String::new());
        lines.push(summary.to_string());
    }
    if let Some(verdict) = report.get("verdict") {
        let label = verdict
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let score = verdict
            .get("score")
            .map(Value::to_string)
            .unwrap_or_default();
        let confidence = verdict
            .get("confidence")
            .and_then(Value::as_str)
            .unwrap_or_default();
        lines.push(String::new());
        lines.push(format!("判定：{label}（{score} 分，置信度 {confidence}）"));
    }
    append_markdown_items(
        &mut lines,
        report.get("keyFindings"),
        "关键发现",
        |item| {
            let claim = item
                .get("claim")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let evidence = item
                .get("evidence")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let advice = item
                .get("advice")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut line = format!("- {claim}");
            if !evidence.is_empty() {
                line.push_str(&format!("（证据：{evidence}）"));
            }
            if !advice.is_empty() {
                line.push_str(&format!("；观察方向：{advice}"));
            }
            line
        },
    );
    for (field, title) in [
        ("trainingPlan", "后续观察"),
        ("championAdvice", "英雄池建议"),
        ("warnings", "数据缺口"),
    ] {
        append_markdown_items(&mut lines, report.get(field), title, |item| {
            format!("- {}", item_text(item))
        });
    }
    if let Some(final_summary) = report.get("finalSummary").and_then(Value::as_str) {
        lines.push(String::new());
        lines.push(final_summary.to_string());
    }
    lines.join("\n")
}

fn append_markdown_items(
    lines: &mut Vec<String>,
    field: Option<&Value>,
    title: &str,
    render: impl Fn(&Value) -> String,
) {
    let Some(items) = field
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    else {
        return;
    };
    lines.push(String::new());
    lines.push(format!("## {title}"));
    for item in items {
        lines.push(render(item));
    }
}

fn item_text(item: &Value) -> String {
    match item {
        Value::String(text) => text.clone(),
        Value::Object(object) => object
            .get("text")
            .or_else(|| object.get("claim"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => item.to_string(),
    }
}

fn render_postgame_markdown(parsed: Option<&Value>, raw: &str) -> String {
    let Some(parsed) = parsed else {
        return raw.to_string();
    };
    let mut lines = Vec::new();
    if let Some(summary) = parsed.get("summary").and_then(Value::as_str) {
        lines.push(summary.to_string());
    }
    if let Some(levels) = parsed.get("levels").and_then(Value::as_array) {
        for level in levels {
            let label = level
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(players) = level.get("players").and_then(Value::as_array) else {
                continue;
            };
            if players.is_empty() {
                continue;
            }
            lines.push(String::new());
            lines.push(format!("## {label}"));
            for player in players {
                let reference = player
                    .get("playerRef")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let phrase = player
                    .get("phrase")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                lines.push(format!("- {reference}：{phrase}"));
            }
        }
    }
    lines.join("\n")
}

fn render_praise_markdown(parsed: Option<&Value>, raw: &str) -> String {
    let Some(parsed) = parsed else {
        return raw.to_string();
    };
    let mut lines = Vec::new();
    if let Some(headline) = parsed.get("headline").and_then(Value::as_str) {
        lines.push(format!("# {headline}"));
    }
    if let Some(paragraphs) = parsed.get("paragraphs").and_then(Value::as_array) {
        for paragraph in paragraphs.iter().filter_map(Value::as_str) {
            lines.push(String::new());
            lines.push(paragraph.to_string());
        }
    }
    if lines.is_empty() {
        raw.to_string()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::mock_server::{MockServer, MockServerConfig};
    use crate::http::UreqTransport;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// 本模块测试会启动本地 mock server、读写临时目录；串行执行避免并发干扰
    /// （历史 flake：workspace 并行跑时 not_configured_and_failures_are_recorded 偶发失败）。
    fn test_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 独立临时目录：进程 id + 原子序号，避免同一纳秒内多个测试/进程撞名。
    fn unique_service_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rp-biz-ai-service-{tag}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    struct Harness {
        service: AiAnalysisService<UreqTransport>,
        dir: PathBuf,
    }

    /// 本地 mock loopback 在 Windows 并行负载下偶发 Connect(10053)；测试内做有限重试，
    /// 不改变被测服务行为（仅重试“连接失败”这一类瞬态错误）。
    fn with_connect_retry<T>(
        mut operation: impl FnMut() -> Result<T, AiError>,
    ) -> Result<T, AiError> {
        let mut last_error = None;
        for attempt in 0..3 {
            match operation() {
                Ok(value) => return Ok(value),
                Err(AiError::Connect(message)) => {
                    last_error = Some(AiError::Connect(message));
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(last_error.expect("connect error recorded"))
    }

    fn harness(tag: &str, content: &str, fail_first: usize) -> Harness {
        let dir = unique_service_dir(tag);
        let server = MockServer::spawn(MockServerConfig {
            content: content.to_string(),
            fail_first,
            ..MockServerConfig::default()
        })
        .expect("mock server");
        // server 必须活到整个测试结束；绑到泄漏的 Arc 里最简单（Drop 时停线程）。
        let server = Box::leak(Box::new(server));
        let provider_store = AiProviderStore::new(dir.join("ai").join("provider.json"));
        provider_store
            .save_settings(&crate::ai::provider::SaveAiProviderSettingsRequest {
                enabled: true,
                provider_id: "deepseek".to_string(),
                base_url: format!("{}/v1", server.base_url()),
                model: "deepseek-v4-flash".to_string(),
                api_key: Some("sk-mock-123456".to_string()),
                ..crate::ai::provider::SaveAiProviderSettingsRequest::default()
            })
            .expect("save provider");
        let config = AiServiceConfig {
            provider_store,
            report_store: ReportStore::new(dir.join("reports")),
            run_store: AiRunStore::default_in(&dir),
            cost_store: AiCostStore::default_in(&dir),
            timeout: Duration::from_secs(10),
            utc_offset_minutes: 8 * 60,
        };
        Harness {
            service: AiAnalysisService::new(UreqTransport, config),
            dir,
        }
    }

    fn coach_request() -> CoachSummaryAnalysisRequest {
        CoachSummaryAnalysisRequest {
            input_hash: "hash-1".to_string(),
            snapshot_schema_version: "coach_summary_input_snapshot.v1".to_string(),
            prompt_version: "coach_summary.prompt.v4".to_string(),
            data_quality_confidence: "high".to_string(),
            system_prompt: "You are a coach summarizer.".to_string(),
            user_prompt: "Analyze snapshot.".to_string(),
        }
    }

    fn postgame_snapshot() -> Value {
        serde_json::json!({
            "analysisBrief": {
                "matchFacts": ["对局：排位 420", "结果：胜利"],
                "playerFacts": ["【你｜我方打野｜凯隐】KDA 9/2/11"]
            }
        })
    }

    #[test]
    fn coach_summary_generates_persists_and_costs() {
        let _serial = test_lock();
        let coach_json = "{\"title\":\"近20局稳定上分\",\"summary\":\"整体稳定\",\"verdict\":{\"label\":\"稳健\",\"score\":72,\"confidence\":\"high\",\"summary\":\"保持下去\"},\"keyFindings\":[{\"claim\":\"RP 稳定\",\"evidence\":\"均值 6.4\"}],\"trainingPlan\":[\"继续观察 RP\"],\"championAdvice\":[],\"chartBlocks\":[],\"warnings\":[]}";
        let harness = harness("coach", coach_json, 0);
        let outcome =
            with_connect_retry(|| harness.service.generate_coach_summary(&coach_request()))
                .expect("coach summary");
        assert_eq!(outcome.report.kind, ReportKind::CoachSummary);
        // 标题优先用模型输出的报告标题（旧版历史卡/详情头口径），而不是“电子教练 · 日期”。
        assert_eq!(outcome.report.title, "近20局稳定上分");
        assert_eq!(outcome.report.provider.as_deref(), Some("deepseek"));
        assert!(!outcome.report.content.is_empty());
        assert!(outcome.report.structured.is_some());
        let path = outcome.report_path.clone().expect("report path");
        assert!(path.is_file());
        let loaded = harness
            .service
            .config()
            .report_store
            .load(&outcome.report.id)
            .expect("reload report");
        assert_eq!(loaded.id, outcome.report.id);
        assert_eq!(outcome.run.status, "succeeded");
        assert_eq!(outcome.run.endpoint, "coach-summary");
        assert!(outcome.cost.total_cny.unwrap_or_default() > 0.0);
        let summary = harness.service.cost_summary();
        assert_eq!(summary.coach_count, 1);
        assert!(summary.today_total_cny > 0.0);
        std::fs::remove_dir_all(&harness.dir).ok();
    }

    #[test]
    fn postgame_review_and_praise_generate_expected_kinds() {
        let _serial = test_lock();
        let review_json = "{\"schemaVersion\":\"postgame_review_result.v1\",\"levels\":[{\"label\":\"夯\",\"players\":[{\"playerRef\":\"你｜我方打野｜凯隐\",\"championName\":\"凯隐\",\"phrase\":\"节奏发动机\"}]},{\"label\":\"顶级\",\"players\":[]},{\"label\":\"人上人\",\"players\":[]},{\"label\":\"NPC\",\"players\":[]},{\"label\":\"拉完了\",\"players\":[]}],\"summary\":\"全队节奏领先。\"}";
        let review_harness = harness("postgame", review_json, 0);
        let outcome = with_connect_retry(|| {
            review_harness
                .service
                .analyze_postgame(&PostgameAnalysisRequest {
                    mode: "review".to_string(),
                    snapshot_schema_version: "postgame_snapshot.v1".to_string(),
                    snapshot: Some(postgame_snapshot()),
                    match_context: None,
                })
        })
        .expect("postgame");
        assert_eq!(outcome.report.kind, ReportKind::Postgame);
        assert!(outcome.report.content.contains("全队节奏领先"));
        assert_eq!(
            outcome.report.structured.as_ref().unwrap()["schemaVersion"],
            "postgame_review_result.v1"
        );
        std::fs::remove_dir_all(&review_harness.dir).ok();

        let praise_json =
            "{\"schemaVersion\":\"postgame_praise_result.v1\",\"headline\":\"这把你就是主角\",\"paragraphs\":[\"你的凯隐从一级就开始带节奏。\",\"这局赢得漂亮。\"]}";
        let harness = harness("praise", praise_json, 0);
        let outcome = harness
            .service
            .analyze_postgame(&PostgameAnalysisRequest {
                mode: "praise".to_string(),
                snapshot_schema_version: "postgame_snapshot.v1".to_string(),
                snapshot: Some(postgame_snapshot()),
                match_context: None,
            })
            .expect("praise");
        // 夸夸机沿用 ReportKind::Other（UI 文案为夸夸机），schemaVersion 区分
        assert_eq!(outcome.report.kind, ReportKind::Other);
        assert_eq!(outcome.report.title, "这把你就是主角");
        assert!(outcome.report.content.contains("这把你就是主角"));
        assert_eq!(outcome.run.endpoint, "postgame");
        std::fs::remove_dir_all(&harness.dir).ok();
    }

    #[test]
    fn pregame_ndjson_persists_structured_players() {
        let _serial = test_lock();
        let ndjson = "{\"playerKey\":\"ally-1\",\"label\":\"上等马\",\"tone\":\"carry\",\"text\":\"状态很好。\"}\n{\"playerKey\":\"ally-2\",\"label\":\"中等马\",\"tone\":\"stable\",\"text\":\"稳定发挥。\"}";
        let harness = harness("pregame", ndjson, 0);
        let outcome = harness
            .service
            .analyze_pregame(&PregameAnalysisRequest {
                mode: "teammate".to_string(),
                champion_id: Some(141),
                ally_team_tags: vec!["我方: 凯隐 打野".to_string()],
                enemy_team_tags: vec![],
                snapshot_schema_version: "pregame_snapshot.v1".to_string(),
                snapshot: Some(serde_json::json!({
                    "selectedPlayers": [{"playerKey": "ally-1"}, {"playerKey": "ally-2"}]
                })),
                ..PregameAnalysisRequest::default()
            })
            .expect("pregame");
        assert_eq!(outcome.report.kind, ReportKind::Pregame);
        assert_eq!(outcome.report.champion_id, Some(141));
        let structured = outcome.report.structured.as_ref().expect("structured");
        assert_eq!(structured.as_array().unwrap().len(), 2);
        assert_eq!(outcome.run.endpoint, "pregame");
        std::fs::remove_dir_all(&harness.dir).ok();
    }

    #[test]
    fn not_configured_and_failures_are_recorded() {
        let _serial = test_lock();
        // 未配置：不发请求、不建 run
        let dir = unique_service_dir("noconf");
        let config = AiServiceConfig {
            provider_store: AiProviderStore::new(dir.join("provider.json")),
            report_store: ReportStore::new(dir.join("reports")),
            run_store: AiRunStore::default_in(&dir),
            cost_store: AiCostStore::default_in(&dir),
            timeout: Duration::from_secs(5),
            utc_offset_minutes: 0,
        };
        let service = AiAnalysisService::new(UreqTransport, config);
        let error = service
            .generate_coach_summary(&coach_request())
            .expect_err("must fail");
        assert!(matches!(error, AiError::NotConfigured));
        assert_eq!(service.list_runs(None, None, 20, 0).total, 0);
        std::fs::remove_dir_all(&dir).ok();

        // 前 N 次失败：run 记录 failed + error code
        let harness = harness("fail", "unused", 1);
        let error = harness
            .service
            .generate_coach_summary(&coach_request())
            .expect_err("must fail");
        assert!(matches!(error, AiError::Http { .. }));
        let runs = harness.service.list_runs(None, None, 20, 0);
        assert_eq!(runs.total, 1);
        assert_eq!(runs.runs[0].status, "failed");
        assert_eq!(runs.runs[0].error_code, "AI_PROVIDER_HTTP_ERROR");
        std::fs::remove_dir_all(&harness.dir).ok();
    }
}
