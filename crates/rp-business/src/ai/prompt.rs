//! 四类 AI 报告的提示词与解析（旧 LocalAiAnalysisService 的 prompt 部分移植）。
//!
//! 四类报告：
//! - 电子教练 / 教练总结（coach-summary）：前端生成 system/user prompt（旧 coachSummaryPrompt.ts
//!   coach_summary.prompt.v4），后端只调用 + 规范化 JSON（coach_summary_report.v1）；
//! - 赛前分析（pregame）：后端按 snapshot 组装 teammate/opponent 两套规则，要求输出
//!   player_insight_result.v1 NDJSON；
//! - 赛后复盘（postgame review）：输出 postgame_review_result.v1 JSON（夯/顶级/人上人/NPC/拉完了 五档）；
//! - 夸夸机（postgame praise）：输出 postgame_praise_result.v1 JSON（headline + paragraphs）。
//!
//! 提示词长文本放在同目录 prompts/*.txt（include_str! 编进二进制），与旧 Java 文本逐句一致；
//! 这里只做组装/转义/快照展开（analysisBrief 的事实列表），不做任何推断。

use serde_json::{json, Map, Value};

use super::AiError;

/// 赛前系统提示词。
pub const PREGAME_SYSTEM_PROMPT: &str = include_str!("prompts/pregame_system.txt");
/// 队友模式规则。
pub const PREGAME_TEAMMATE_RULES: &str = include_str!("prompts/pregame_teammate_rules.txt");
/// 对手模式规则。
pub const PREGAME_OPPONENT_RULES: &str = include_str!("prompts/pregame_opponent_rules.txt");
/// 赛后复盘任务描述。
pub const POSTGAME_REVIEW_TASK: &str = include_str!("prompts/postgame_review_task.txt");
/// 夸夸机任务描述。
pub const POSTGAME_PRAISE_TASK: &str = include_str!("prompts/postgame_praise_task.txt");

/// 赛后系统提示词（旧 buildPostgameSystemPrompt）。
pub fn postgame_system_prompt(mode: &str) -> String {
    let schema = if mode.eq_ignore_ascii_case("praise") {
        "postgame_praise_result.v1"
    } else {
        "postgame_review_result.v1"
    };
    format!(
        "你是 RankPeek 的英雄联盟赛后复盘助手。只根据用户提供的 postgame snapshot 分析，不臆造不存在的数据。\n必须输出可被 JSON.parse 解析的 {schema}。\nRP指数是 RankPeek 根据 timeline 计算的单局表现曲线，范围 0-10，5.0 为中性，计算依据包括经济、等级、CS、击杀参与、死亡、关键资源和视野；当前 postgame snapshot 只提供每名玩家的终局 RP，不提供完整曲线或采样序列。"
    )
}

/// 构造赛前 messages（旧 buildPregameMessages）。
pub fn build_pregame_messages(
    mode: &str,
    snapshot_schema_version: &str,
    selected_player_keys: &[String],
    snapshot_text: &str,
) -> Vec<super::AiChatMessage> {
    let mode = mode.trim();
    let rules = if mode.eq_ignore_ascii_case("opponent") {
        PREGAME_OPPONENT_RULES
    } else {
        PREGAME_TEAMMATE_RULES
    };
    let allowed_keys = selected_player_keys.join("\n");
    let user_prompt = format!(
        "请做赛前结构化分析。\nschema: player_insight_result.v1\nmode: {mode}\nsnapshotSchemaVersion: {snapshot_schema_version}\nallowedPlayerKeys:\n{allowed_keys}\n共同输出规则：\n- 只输出 NDJSON，每行一个 JSON 对象。\n- 必须为 allowedPlayerKeys 里的每个 playerKey 输出一行，不能输出其他 playerKey。\n- label 必须使用当前模式允许的固定标签，不准自创。\n- text 必须是 1 到 2 句话，不能有小标题、列表、编号或换行。\n- text 不要出现召唤师名、用户ID、playerKey、puuid、#tag 或其他身份信息，只使用“你/我方N/敌方N”这类匿名称呼。\n{rules}\nsnapshotText:\n{snapshot_text}"
    );
    vec![
        super::AiChatMessage::system(PREGAME_SYSTEM_PROMPT),
        super::AiChatMessage::user(user_prompt),
    ]
}

/// 构造赛后 messages（旧 buildPostgameMessages；mode 非 praise 时按 review）。
pub fn build_postgame_messages(
    mode: &str,
    snapshot_schema_version: &str,
    snapshot_text: &str,
) -> Vec<super::AiChatMessage> {
    let mode = if mode.eq_ignore_ascii_case("praise") {
        "praise"
    } else {
        "review"
    };
    let task = if mode == "praise" {
        POSTGAME_PRAISE_TASK
    } else {
        POSTGAME_REVIEW_TASK
    };
    let user_prompt = format!(
        "{task}\nmode: {mode}\nsnapshotSchemaVersion: {snapshot_schema_version}\nsnapshotText:\n{snapshot_text}"
    );
    vec![
        super::AiChatMessage::system(postgame_system_prompt(mode)),
        super::AiChatMessage::user(user_prompt),
    ]
}

/// 构造教练总结 messages（旧 generateCoachSummary；前端已生成 prompt）。
pub fn build_coach_messages(system_prompt: &str, user_prompt: &str) -> Vec<super::AiChatMessage> {
    let system_prompt = if system_prompt.trim().is_empty() {
        "Return JSON."
    } else {
        system_prompt
    };
    let user_prompt = if user_prompt.trim().is_empty() {
        "Analyze this RankPeek snapshot."
    } else {
        user_prompt
    };
    vec![
        super::AiChatMessage::system(system_prompt),
        super::AiChatMessage::user(user_prompt),
    ]
}

/// 赛后快照转文本（旧 formatPostgameSnapshotText）。
pub fn format_postgame_snapshot_text(snapshot: Option<&Value>) -> String {
    let Some(snapshot) = snapshot else {
        return "数据不足：postgame snapshot 缺失。".to_string();
    };
    let Some(brief) = snapshot.get("analysisBrief").and_then(Value::as_object) else {
        return "数据不足：analysisBrief 缺失。".to_string();
    };
    let mut sections = Vec::new();
    append_snapshot_section(&mut sections, "对局信息", brief, "matchFacts");
    append_snapshot_section(&mut sections, "队伍信息", brief, "teamFacts");
    append_snapshot_section(&mut sections, "玩家信息", brief, "playerFacts");
    append_snapshot_section(&mut sections, "时间轴与 RP", brief, "timelineFacts");
    append_snapshot_section(&mut sections, "数据质量", brief, "dataQualityFacts");
    if sections.is_empty() {
        "数据不足：analysisBrief 没有可读事实。".to_string()
    } else {
        sections.join("\n")
    }
}

fn append_snapshot_section(
    sections: &mut Vec<String>,
    title: &str,
    brief: &Map<String, Value>,
    key: &str,
) {
    let facts = read_string_list(brief.get(key));
    if facts.is_empty() {
        return;
    }
    let mut section = format!("{title}：");
    for fact in facts {
        section.push_str("\n- ");
        section.push_str(&fact);
    }
    sections.push(section);
}

fn read_string_list(value: Option<&Value>) -> Vec<String> {
    let Some(values) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    values
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

/// 赛前快照文本（旧 formatPregameSnapshotText：主阵营 tag 为空时回退另一侧）。
pub fn format_pregame_snapshot_text(primary: &[String], fallback: &[String]) -> String {
    let chosen = if primary.iter().any(|line| !line.trim().is_empty()) {
        primary
    } else {
        fallback
    };
    chosen
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .collect::<Vec<&str>>()
        .join("\n")
}

/// 从模型输出里提取 JSON 对象（旧 extractJsonObject：去代码围栏 + 首个左括号到末个右括号）。
pub fn extract_json_object(raw: &str) -> Result<String, AiError> {
    let mut trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AiError::InvalidResponse(
            "Local AI response is empty".to_string(),
        ));
    }
    if trimmed.starts_with("\u{60}\u{60}\u{60}") {
        if let Some(first_line_end) = trimmed.find('\n') {
            if let Some(last_fence) = trimmed.rfind("\u{60}\u{60}\u{60}") {
                if last_fence > first_line_end {
                    trimmed = trimmed[first_line_end + 1..last_fence].trim();
                }
            }
        }
    }
    let Some(start) = trimmed.find('{') else {
        return Err(AiError::InvalidResponse(
            "Local AI response does not contain JSON".to_string(),
        ));
    };
    let Some(end) = trimmed.rfind('}') else {
        return Err(AiError::InvalidResponse(
            "Local AI response does not contain JSON".to_string(),
        ));
    };
    if end <= start {
        return Err(AiError::InvalidResponse(
            "Local AI response does not contain JSON".to_string(),
        ));
    }
    Ok(trimmed[start..=end].to_string())
}

/// 规范化教练总结报告的元数据。
pub struct CoachReportMeta<'a> {
    /// 输入 hash。
    pub input_hash: &'a str,
    /// 快照 schema 版本。
    pub snapshot_schema_version: &'a str,
    /// prompt 版本。
    pub prompt_version: &'a str,
    /// 数据质量置信度。
    pub data_quality_confidence: &'a str,
    /// 模型名。
    pub model_name: &'a str,
    /// 生成时间（ISO 字符串）。
    pub generated_at: &'a str,
}

/// 规范化教练总结 JSON（旧 normalizeCoachSummaryReport 的可见字段子集）。
pub fn normalize_coach_report(raw: &str, meta: &CoachReportMeta<'_>) -> Result<Value, AiError> {
    let json_text = extract_json_object(raw)?;
    let parsed: Value = serde_json::from_str(&json_text).map_err(|error| {
        AiError::InvalidResponse(format!("coach summary JSON is invalid: {error}"))
    })?;
    if !parsed.is_object() {
        return Err(AiError::InvalidResponse(
            "coach summary report is not a JSON object".to_string(),
        ));
    }
    let mut root = unwrap_coach_envelope(parsed);
    let Some(object) = root.as_object_mut() else {
        return Err(AiError::InvalidResponse(
            "coach summary report is not a JSON object".to_string(),
        ));
    };
    object.insert(
        "schemaVersion".to_string(),
        Value::String("coach_summary_report.v1".to_string()),
    );
    object.insert(
        "analysisType".to_string(),
        Value::String("coach_summary".to_string()),
    );
    object.insert(
        "inputHash".to_string(),
        Value::String(meta.input_hash.trim().to_string()),
    );

    fill_text_if_missing(
        object,
        "title",
        &first_text_in(object, &["headline", "reportTitle", "name", "topic"]),
    );
    if text_of(object, "title").is_empty() {
        let verdict_label = object
            .get("verdict")
            .map(|verdict| first_text_in_value(verdict, &["label", "title"]))
            .unwrap_or_default();
        fill_text_if_missing(object, "title", &verdict_label);
    }
    fill_text_if_missing(
        object,
        "summary",
        &first_text_in(object, &["overview", "abstract", "finalSummary"]),
    );
    if text_of(object, "summary").is_empty() {
        let verdict_summary = object
            .get("verdict")
            .map(|verdict| first_text_in_value(verdict, &["summary", "label"]))
            .unwrap_or_default();
        fill_text_if_missing(object, "summary", &verdict_summary);
    }
    if text_of(object, "title").is_empty() {
        return Err(AiError::InvalidResponse(
            "coach summary report missing title".to_string(),
        ));
    }
    if text_of(object, "summary").is_empty() {
        return Err(AiError::InvalidResponse(
            "coach summary report missing summary".to_string(),
        ));
    }

    if !object.get("verdict").map(Value::is_object).unwrap_or(false) {
        let title = text_of(object, "title");
        object.insert("verdict".to_string(), json!({ "label": title }));
    }
    let summary = text_of(object, "summary");
    let title = text_of(object, "title");
    if let Some(verdict) = object.get_mut("verdict").and_then(Value::as_object_mut) {
        fill_text_if_missing(verdict, "label", &title);
        if !verdict.get("score").map(Value::is_number).unwrap_or(false) {
            verdict.insert("score".to_string(), json!(50));
        }
        let confidence = normalize_confidence(Some(&text_of(verdict, "confidence")));
        verdict.insert(
            "confidence".to_string(),
            Value::String(confidence.to_string()),
        );
        fill_text_if_missing(verdict, "summary", &summary);
    }

    for array_field in [
        "keyFindings",
        "trainingPlan",
        "championAdvice",
        "chartBlocks",
        "warnings",
    ] {
        if !object
            .get(array_field)
            .map(Value::is_array)
            .unwrap_or(false)
        {
            object.insert(array_field.to_string(), Value::Array(Vec::new()));
        }
    }

    if !object
        .get("metadata")
        .map(Value::is_object)
        .unwrap_or(false)
    {
        object.insert("metadata".to_string(), json!({}));
    }
    if let Some(metadata) = object.get_mut("metadata").and_then(Value::as_object_mut) {
        metadata.insert(
            "modelName".to_string(),
            Value::String(meta.model_name.to_string()),
        );
        metadata.insert(
            "promptVersion".to_string(),
            Value::String(if meta.prompt_version.trim().is_empty() {
                "coach_summary_prompt.v1".to_string()
            } else {
                meta.prompt_version.trim().to_string()
            }),
        );
        metadata.insert(
            "generatedAt".to_string(),
            Value::String(meta.generated_at.to_string()),
        );
        metadata.insert(
            "snapshotSchemaVersion".to_string(),
            Value::String(if meta.snapshot_schema_version.trim().is_empty() {
                "coach_summary_input_snapshot.v1".to_string()
            } else {
                meta.snapshot_schema_version.trim().to_string()
            }),
        );
        metadata.insert(
            "dataQualityConfidence".to_string(),
            Value::String(normalize_confidence(Some(meta.data_quality_confidence)).to_string()),
        );
    }
    Ok(root)
}

fn unwrap_coach_envelope(node: Value) -> Value {
    if !node.is_object() || has_coach_shape(&node) {
        return node;
    }
    for field in ["report", "result", "data"] {
        if let Some(child) = node.get(field) {
            if child.is_object() && has_coach_shape(child) {
                return child.clone();
            }
        }
    }
    node
}

fn has_coach_shape(node: &Value) -> bool {
    !first_text_in_value(node, &["title", "headline", "reportTitle", "summary"]).is_empty()
        || node.get("verdict").map(Value::is_object).unwrap_or(false)
}

fn first_text_in(object: &Map<String, Value>, keys: &[&str]) -> String {
    for key in keys {
        let text = text_of(object, key);
        if !text.is_empty() {
            return text;
        }
    }
    String::new()
}

fn first_text_in_value(node: &Value, keys: &[&str]) -> String {
    let Some(object) = node.as_object() else {
        return String::new();
    };
    first_text_in(object, keys)
}

fn text_of(object: &Map<String, Value>, key: &str) -> String {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

fn fill_text_if_missing(object: &mut Map<String, Value>, key: &str, value: &str) {
    if !text_of(object, key).is_empty() || value.trim().is_empty() {
        return;
    }
    object.insert(key.to_string(), Value::String(value.trim().to_string()));
}

/// 置信度只允许 high/medium/low（旧 normalizeConfidence：未知/空回退 medium）。
pub fn normalize_confidence(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or_default().trim().to_ascii_lowercase().as_str() {
        "high" => "high",
        "low" => "low",
        "medium" => "medium",
        _ => "medium",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgame_snapshot_text_expands_analysis_brief() {
        let snapshot = json!({
            "analysisBrief": {
                "matchFacts": ["对局：排位 420", "时长：31:24"],
                "teamFacts": ["我方：蓝方"],
                "playerFacts": ["【你｜我方打野｜凯隐】KDA 9/2/11"],
                "timelineFacts": ["RP：7.7"],
                "dataQualityFacts": ["数据完整"]
            }
        });
        let text = format_postgame_snapshot_text(Some(&snapshot));
        assert!(text.starts_with("对局信息："), "{text}");
        assert!(text.contains("\n- 对局：排位 420"));
        assert!(text.contains("队伍信息："));
        assert!(text.contains("玩家信息："));
        assert!(text.contains("时间轴与 RP："));
        assert!(text.contains("数据质量："));
        assert_eq!(
            format_postgame_snapshot_text(None),
            "数据不足：postgame snapshot 缺失。"
        );
        assert_eq!(
            format_postgame_snapshot_text(Some(&json!({}))),
            "数据不足：analysisBrief 缺失。"
        );
        assert_eq!(
            format_postgame_snapshot_text(Some(&json!({ "analysisBrief": {} }))),
            "数据不足：analysisBrief 没有可读事实。"
        );
    }

    #[test]
    fn pregame_messages_follow_old_mode_rules() {
        let keys = vec!["ally-1".to_string(), "ally-2".to_string()];
        let teammate =
            build_pregame_messages("teammate", "pregame_snapshot.v1", &keys, "snapshot body");
        assert_eq!(teammate.len(), 2);
        assert!(teammate[1].content.contains("上等马"));
        assert!(teammate[1].content.contains("ally-1"));
        assert!(!teammate[1].content.contains("代中代"));
        let opponent =
            build_pregame_messages("opponent", "pregame_snapshot.v1", &keys, "snapshot body");
        assert!(opponent[1].content.contains("代中代"));
        assert!(!opponent[1].content.contains("上等马"));
        let primary = vec!["line a".to_string(), " ".to_string()];
        let fallback = vec!["line b".to_string()];
        assert_eq!(format_pregame_snapshot_text(&primary, &fallback), "line a");
        assert_eq!(
            format_pregame_snapshot_text(&["".to_string()], &fallback),
            "line b"
        );
    }

    #[test]
    fn extract_json_object_strips_fences() {
        let fence = "\u{60}\u{60}\u{60}";
        let fenced = format!("{fence}json\n{{\"a\":1}}\n{fence}");
        assert_eq!(extract_json_object(&fenced).expect("json"), "{\"a\":1}");
        let noisy = "前缀 {\"a\":{\"b\":2}} 后缀";
        assert_eq!(
            extract_json_object(noisy).expect("json"),
            "{\"a\":{\"b\":2}}"
        );
        assert!(extract_json_object("no json").is_err());
        assert!(extract_json_object("").is_err());
    }

    #[test]
    fn coach_report_normalization_matches_old_shape() {
        let fence = "\u{60}\u{60}\u{60}";
        let raw = format!(
            "{fence}json\n{{\"report\":{{\"headline\":\"近20局复盘\",\"overview\":\"整体稳定\",\"verdict\":{{\"label\":\"稳健\",\"confidence\":\"HIGH\",\"summary\":\"保持\"}},\"keyFindings\":[{{\"claim\":\"x\"}}],\"metadata\":{{\"promptVersion\":\"ignored\"}}}}}}\n{fence}"
        );
        let meta = CoachReportMeta {
            input_hash: "hash-1",
            snapshot_schema_version: "coach_summary_input_snapshot.v1",
            prompt_version: "coach_summary.prompt.v4",
            data_quality_confidence: "high",
            model_name: "mock-model",
            generated_at: "2026-12-01T12:00:00Z",
        };
        let report = normalize_coach_report(&raw, &meta).expect("normalize");
        assert_eq!(report["schemaVersion"], "coach_summary_report.v1");
        assert_eq!(report["analysisType"], "coach_summary");
        assert_eq!(report["inputHash"], "hash-1");
        assert_eq!(report["title"], "近20局复盘");
        assert_eq!(report["summary"], "整体稳定");
        assert_eq!(report["verdict"]["label"], "稳健");
        assert_eq!(report["verdict"]["confidence"], "high");
        assert_eq!(report["verdict"]["score"], 50);
        assert!(report["trainingPlan"].is_array());
        assert_eq!(report["metadata"]["modelName"], "mock-model");
        assert_eq!(
            report["metadata"]["promptVersion"],
            "coach_summary.prompt.v4"
        );
        assert_eq!(report["metadata"]["generatedAt"], "2026-12-01T12:00:00Z");
    }

    #[test]
    fn coach_report_requires_title_and_summary() {
        let raw = "{\"foo\":1}";
        let meta = CoachReportMeta {
            input_hash: "",
            snapshot_schema_version: "",
            prompt_version: "",
            data_quality_confidence: "",
            model_name: "",
            generated_at: "",
        };
        assert!(normalize_coach_report(raw, &meta).is_err());
        assert_eq!(normalize_confidence(Some("weird")), "medium");
        assert_eq!(normalize_confidence(Some("LOW")), "low");
    }
}
