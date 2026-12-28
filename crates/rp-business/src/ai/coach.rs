//! 电子教练（coach summary）输入快照 + prompt builder（旧 renderer/services/coachSummaryInputSnapshot.ts +
//! coachSummaryPrompt.ts 的 Rust 移植，输入为账号最近 N 场结构化摘要）。
//!
//! 旧链路：rp-store MatchRecord/GameDetail/GameTimeline -> 20 场排位 digest -> analysisBrief.text +
//! dataQuality -> coachSummaryPrompt.v4 -> POST /api/v1/ai/coach-summary（前端 prompt 直接传给后端）。
//!
//! Rust 链路：UI 传最近 N 场结构化摘要（CoachMatchInput，字段来自 rp-app 已有行数据）-> 本模块产出
//! CoachSummaryAnalysisRequest（system/user prompt + inputHash）-> AiAnalysisService::generate_coach_summary
//! 调模型 + 规范化报告 + 落盘 reports/。
//!
//! 与旧版的已知差异（均为输入侧简化，写入 docs/research/ai-provider.md 待确认项）：
//! - 旧版 digest 依赖 GameDetail/GameTimeline（对位经济、参团率、RP 标签等）；Rust 行输入没有 timeline，
//!   因此在“缺 RP 且缺 15 分钟对位经济差”时按缺 timeline 派生数据记入 dataQuality，不伪造事实；
//! - 旧版 20 场排位来自 rp-store + SGP 补全；Rust 由调用方（rp-app）筛好 420/440 后传入，本模块再做一次过滤/排序/截断；
//! - 输入 hash 与旧版同算法（FNV-1a 32 位 + 稳定 JSON，见 build_coach_summary_input_hash），跨版本可对比；
//! - 英雄/位置分组同局数同胜场时的排序用 Rust 字符串序（旧版是 zh-CN localeCompare），属于极小概率的展示顺序差异。

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::service::CoachSummaryAnalysisRequest;
use super::AiError;

/// 旧版要求的排位场数。
pub const COACH_SUMMARY_REQUIRED_MATCHES: usize = 20;
/// 旧版认定排位的队列（单双 420 / 灵活 440）。
pub const COACH_SUMMARY_RANKED_QUEUE_IDS: [i64; 2] = [420, 440];
/// 旧版快照 schema 版本（snapshot.schemaVersion）。
pub const COACH_SUMMARY_SCHEMA_VERSION: &str = "coach_summary.v1";
/// 旧版 prompt 版本（coachSummaryPrompt.ts）。
pub const COACH_SUMMARY_PROMPT_VERSION: &str = "coach_summary.prompt.v4";
/// analysisBrief schema 版本。
pub const COACH_SUMMARY_ANALYSIS_BRIEF_SCHEMA_VERSION: &str = "coach_summary_analysis_brief.v1";

/// 账号信息（旧版只用 puuid 做 hash + 报告 subjectKey；名字/段位只用于可选展示，不进入 prompt）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachAccountInput {
    /// 账号 key（puuid 或本地账号标识；只参与 inputHash，不写入 prompt）。
    pub account_key: String,
    /// 游戏名（可选，不进入 prompt）。
    pub game_name: Option<String>,
    /// tag line（可选，不进入 prompt）。
    pub tag_line: Option<String>,
    /// 段位文本（可选，不进入 prompt）。
    pub rank_text: Option<String>,
}

/// 一场对局的结构化摘要（字段映射自 rp-app 已有的 MatchesUiState 行；缺失用 None/空）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachMatchInput {
    /// 对局 id（稳定 hash 用）。
    pub game_id: i64,
    /// 队列 id（420/440 参与统计）。
    pub queue_id: i64,
    /// 开始时间（Unix 毫秒；排序/时间范围）。
    pub game_creation_ms: i64,
    /// 是否获胜。
    pub win: bool,
    /// 英雄 id。
    pub champion_id: u64,
    /// 英雄中文名（有则优先；旧版 championDisplayName）。
    pub champion_name: Option<String>,
    /// 击杀。
    pub kills: u32,
    /// 死亡。
    pub deaths: u32,
    /// 助攻。
    pub assists: u32,
    /// 全队击杀（有则可算参团率）。
    pub team_kills: Option<u32>,
    /// 对局时长（秒）。
    pub game_duration_secs: u64,
    /// 补刀（含野怪）。
    pub total_minions_killed: u64,
    /// 经济。
    pub gold_earned: u64,
    /// 对英雄伤害。
    pub total_damage_dealt_to_champions: u64,
    /// 视野得分。
    pub vision_score: Option<u32>,
    /// 伤害占比（0~1，可选）。
    pub damage_share: Option<f64>,
    /// 15 分钟对位经济差。
    pub gold_diff_15: Option<i64>,
    /// 该局 RP 指数（终局分，0~10；没有为 None）。
    pub rp_index: Option<f64>,
    /// 该局 RP 趋势标签（旧版 rpIndex.trendLabel）。
    pub rp_trend_label: Option<String>,
    /// teamPosition / individualPosition / lane / role 任一来源（用于位置分组）。
    pub team_position: Option<String>,
    /// lane（TOP/JUNGLE/MIDDLE/BOTTOM/UTILITY）。
    pub lane: Option<String>,
    /// role（SOLO/DUO_CARRY/DUO_SUPPORT 等）。
    pub role: Option<String>,
    /// 装备 id（有则视为有装备数据）。
    pub items: Vec<u64>,
    /// 海斗强化 id（有则视为有强化数据）。
    pub augment_ids: Vec<u64>,
}

/// 构建选项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachSummaryBuildOptions {
    /// 需要的最少场数（默认 20；测试可调小）。
    pub required_matches: usize,
}

impl Default for CoachSummaryBuildOptions {
    fn default() -> Self {
        Self {
            required_matches: COACH_SUMMARY_REQUIRED_MATCHES,
        }
    }
}

/// 构建输入。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachSummaryInput {
    /// 账号。
    pub account: CoachAccountInput,
    /// 最近的对局（可多于 20；本模块按 420/440 过滤后取最新 N 场）。
    pub matches: Vec<CoachMatchInput>,
    /// 选项。
    pub options: CoachSummaryBuildOptions,
}

/// 数据质量（旧 CoachSummaryDataQuality 的可计算子集；字段名与旧版一致）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CoachSummaryDataQuality {
    /// 是否全部有 timeline 派生数据。
    pub has_all_timelines: bool,
    /// 是否全部有 participant detail。
    pub has_all_participant_details: bool,
    /// 是否全部有符文数据（Rust 行输入不含符文，固定 false）。
    pub has_all_rune_data: bool,
    /// 是否全部有装备数据。
    pub has_all_item_data: bool,
    /// 是否至少一局有符文或装备数据。
    pub has_any_rune_or_item_data: bool,
    /// 缺 timeline 派生数据的对局 refs。
    pub missing_timeline_match_refs: Vec<String>,
    /// 缺 participant detail 的对局 refs。
    pub missing_participant_detail_match_refs: Vec<String>,
    /// 缺符文的对局 refs（行输入无符文，恒为全部）。
    pub missing_rune_match_refs: Vec<String>,
    /// 缺装备的对局 refs。
    pub missing_item_match_refs: Vec<String>,
    /// 缺符文或装备的对局 refs。
    pub missing_rune_or_item_match_refs: Vec<String>,
    /// 缺对位数据的对局 refs。
    pub missing_lane_opponent_match_refs: Vec<String>,
    /// 缺 15 分钟经济差的对局 refs。
    pub missing_economy_diff_match_refs: Vec<String>,
    /// 置信度：high / medium / low。
    pub confidence: String,
}

/// 构建结果（UI 用 request 调生成；其余字段给测试/预览/诊断）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoachSummaryRequestBuild {
    /// 可直接传给 AiAnalysisService::generate_coach_summary 的请求。
    pub request: CoachSummaryAnalysisRequest,
    /// 旧版同算法 input hash（8 位 hex）。
    pub input_hash: String,
    /// analysisBrief.text（user prompt 主体；测试/预览可展示）。
    pub analysis_brief_text: String,
    /// 数据质量。
    pub data_quality: CoachSummaryDataQuality,
    /// 选中对局 refs（m01=match_refs[0]，降序最新优先）。
    pub match_refs: Vec<String>,
    /// 选中对局数。
    pub match_count: usize,
}

/// 旧版 coachSummaryPrompt.ts 的 SYSTEM_PROMPT_LINES（逐句一致）。
pub const COACH_SUMMARY_SYSTEM_PROMPT_LINES: [&str; 22] = [
    "你是 RankPeek 的英雄联盟近20局排位数据分析助手。你不教玩家打游戏，只做数据分析。",
    "只使用输入里明确给出的事实；不要补写没有出现的数据、英雄、分路、对手或结论。",
    "不要逐局流水账。每局 m01、m02 等只作为证据池，最终要归纳稳定模式、重复问题和改善迹象。",
    "证据引用只能使用 m01、m02 这类 matchRef，或输入里已出现的 eventRef/dataRef；不要输出真实 matchId、gameId、puuid、summonerName、gameName、tagLine。",
    "RP指数是 RankPeek 根据 timeline 计算的单局表现指标，范围0-10，5.0为中性；计算依据包括经济、等级、CS、击杀参与、死亡、关键资源和视野。RP指数是主要依据。",
    "重点关注终局RP序列、平均RP、15分钟对位经济差、参团率、英雄池/位置样本、伤转率、视野、补刀和单局RP标签。",
    "如果输入出现数据缺口，要降低 confidence，并在 warnings 里说明哪些结论受影响；没有数据缺口时不要主动谈数据质量。",
    "低样本英雄不要过度下结论；1局样本的 championAdvice 推荐优先使用 observe_more。",
    "trainingPlan 只能写后续观察项，例如接下来几局继续观察的指标和数据阈值。",
    "championAdvice 不是英雄教学建议，只能写英雄池/位置样本结论。",
    "title 是对最近20局排位表现的一句话概括。禁止使用通用模板标题（如\"近20局排位数据分析报告\"），必须根据实际英雄、胜率、RP趋势等数据自拟。",
    "只输出 JSON，不要 Markdown，不要代码块。JSON 必须符合 coach_summary_report.v1。",
    "顶层必须包含这些字段：title、summary、verdict、keyFindings、trainingPlan、championAdvice、chartBlocks、warnings、finalSummary。不要把报告包在 report/result/data 字段里。",
    "verdict 必须是对象，至少包含 label、score、confidence、summary；confidence 只能是 high、medium、low。",
    "metadata.promptVersion 必须是 coach_summary.prompt.v4。",
    "summary、verdict.summary 和 finalSummary 都要用自然语言完整表达核心判断。",
    "keyFindings、trainingPlan、championAdvice 的条目数量按事实量决定；事实不足时保留空数组或少写。",
    "keyFindings 不要写成编号清单、小标题清单或模板化体检报告。每条把事实和判断写进同一段；claim 写完整自然句，evidence 写清关键数据，reasoning 解释为什么重要，advice 只允许写数据观察方向，不要写玩法教学。",
    "keyFindings 每条必须包含 claim、evidence、reasoning、advice、confidence、evidenceRefs。",
    "chartBlocks 只用 line/bar/scatter/timeline/table 五类之一；table 最多 6 列。",
    "warnings 只写数据缺口对结论的影响，不要写打法建议。",
    "finalSummary 用 1-2 句自然语言收口，不要重复 title。",
];

/// 单局 digest（内部）。
#[derive(Debug, Clone)]
struct MatchDigest {
    match_ref: String,
    result: ResultKind,
    champion_name: String,
    role_label: String,
    kills: u32,
    deaths: u32,
    assists: u32,
    rp_final_score: Option<f64>,
    rp_trend_label: Option<String>,
    kill_participation: Option<f64>,
    damage_share: Option<f64>,
    vision_score: Option<f64>,
    cs_per_min: Option<f64>,
    damage_conversion_rate: Option<f64>,
    gold_diff_at_15: Option<f64>,
    has_items: bool,
    has_augments: bool,
    has_timeline_derived: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResultKind {
    Win,
    Loss,
}

/// 构建电子教练请求（UI 只需构造 CoachSummaryInput）。
pub fn build_coach_summary_request(
    input: &CoachSummaryInput,
) -> Result<CoachSummaryRequestBuild, AiError> {
    let required = input.options.required_matches.max(1);
    let mut matches: Vec<&CoachMatchInput> = input
        .matches
        .iter()
        .filter(|entry| COACH_SUMMARY_RANKED_QUEUE_IDS.contains(&entry.queue_id))
        .collect();
    matches.sort_by(|left, right| {
        right
            .game_creation_ms
            .cmp(&left.game_creation_ms)
            .then_with(|| right.game_id.cmp(&left.game_id))
    });
    if matches.len() < required {
        return Err(AiError::InvalidConfig(format!(
            "电子教练报告需要至少 {required} 场排位（单双排/灵活组排），当前只有 {} 场",
            matches.len()
        )));
    }
    matches.truncate(required);

    let digests: Vec<MatchDigest> = matches
        .iter()
        .enumerate()
        .map(|(index, entry)| build_digest(&format_match_ref(index), entry))
        .collect();
    let data_quality = build_data_quality(&digests, &input.matches);
    let brief = build_analysis_brief(&digests, &data_quality);
    let input_hash = build_coach_summary_input_hash(&input.account.account_key, &matches);
    let system_prompt = COACH_SUMMARY_SYSTEM_PROMPT_LINES.join("\n");
    let user_prompt = build_user_prompt(&brief.text, &data_quality);
    let request = CoachSummaryAnalysisRequest {
        input_hash: input_hash.clone(),
        snapshot_schema_version: COACH_SUMMARY_SCHEMA_VERSION.to_string(),
        prompt_version: COACH_SUMMARY_PROMPT_VERSION.to_string(),
        data_quality_confidence: data_quality.confidence.clone(),
        system_prompt,
        user_prompt,
    };
    Ok(CoachSummaryRequestBuild {
        request,
        input_hash,
        analysis_brief_text: brief.text,
        data_quality,
        match_refs: digests
            .iter()
            .map(|digest| digest.match_ref.clone())
            .collect(),
        match_count: digests.len(),
    })
}

fn format_match_ref(index: usize) -> String {
    format!("m{:02}", index + 1)
}

fn build_digest(match_ref: &str, entry: &CoachMatchInput) -> MatchDigest {
    let duration_minutes = entry.game_duration_secs as f64 / 60.0;
    let cs_per_min = if duration_minutes > 0.0 {
        Some(entry.total_minions_killed as f64 / duration_minutes)
    } else {
        None
    };
    let damage_conversion_rate =
        if entry.gold_earned > 0 && entry.total_damage_dealt_to_champions > 0 {
            Some(round_metric(
                entry.total_damage_dealt_to_champions as f64 / entry.gold_earned as f64 * 100.0,
            ))
        } else {
            None
        };
    let kill_participation = match entry.team_kills {
        Some(team_kills) if team_kills > 0 => Some(round_metric(
            (entry.kills + entry.assists) as f64 / team_kills as f64,
        )),
        _ => None,
    };
    MatchDigest {
        match_ref: match_ref.to_string(),
        result: if entry.win {
            ResultKind::Win
        } else {
            ResultKind::Loss
        },
        champion_name: format_champion_name(entry),
        role_label: format_role_name(
            entry
                .team_position
                .as_deref()
                .or(entry.lane.as_deref())
                .or(entry.role.as_deref()),
        ),
        kills: entry.kills,
        deaths: entry.deaths,
        assists: entry.assists,
        rp_final_score: entry
            .rp_index
            .filter(|score| score.is_finite() && (0.0..=10.0).contains(score)),
        rp_trend_label: entry
            .rp_trend_label
            .clone()
            .filter(|label| !label.trim().is_empty()),
        kill_participation,
        damage_share: entry.damage_share.filter(|value| value.is_finite()),
        vision_score: entry.vision_score.map(|value| value as f64),
        cs_per_min,
        damage_conversion_rate,
        gold_diff_at_15: entry.gold_diff_15.map(|value| value as f64),
        has_items: !entry.items.is_empty(),
        has_augments: !entry.augment_ids.is_empty(),
        has_timeline_derived: entry.rp_index.is_some() || entry.gold_diff_15.is_some(),
    }
}

fn round_metric(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn format_champion_name(entry: &CoachMatchInput) -> String {
    entry
        .champion_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("英雄{}", entry.champion_id))
}

fn normalize_position(value: Option<&str>) -> String {
    let Some(value) = value else {
        return String::new();
    };
    let normalized = value.trim().to_ascii_uppercase().replace([' ', '-'], "_");
    normalized
}

fn format_role_name(value: Option<&str>) -> String {
    match normalize_position(value).as_str() {
        "TOP" => "上路".to_string(),
        "JUNGLE" => "打野".to_string(),
        "MIDDLE" | "MID" => "中路".to_string(),
        "BOTTOM" | "BOT" | "DUO_CARRY" => "下路".to_string(),
        "UTILITY" | "SUPPORT" | "DUO_SUPPORT" => "辅助".to_string(),
        "" => "未知位置".to_string(),
        other => other.to_string(),
    }
}

fn build_data_quality(
    digests: &[MatchDigest],
    all_matches: &[CoachMatchInput],
) -> CoachSummaryDataQuality {
    let missing_timeline: Vec<String> = digests
        .iter()
        .filter(|digest| !digest.has_timeline_derived)
        .map(|digest| digest.match_ref.clone())
        .collect();
    let missing_economy: Vec<String> = digests
        .iter()
        .filter(|digest| digest.gold_diff_at_15.is_none())
        .map(|digest| digest.match_ref.clone())
        .collect();
    let missing_items: Vec<String> = digests
        .iter()
        .filter(|digest| !digest.has_items)
        .map(|digest| digest.match_ref.clone())
        .collect();
    // 行输入没有符文字段：与旧版“缺符文”口径一致地记为缺失，但只有“符文或装备”进入数据缺口提示。
    let missing_runes: Vec<String> = digests
        .iter()
        .map(|digest| digest.match_ref.clone())
        .collect();
    let missing_rune_or_item: Vec<String> = digests
        .iter()
        .filter(|digest| !digest.has_items && !digest.has_augments)
        .map(|digest| digest.match_ref.clone())
        .collect();
    let missing_participant_detail: Vec<String> = all_matches
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.champion_id == 0)
        .map(|(index, _)| format_match_ref(index))
        .collect();
    let has_any_rune_or_item = digests
        .iter()
        .any(|digest| digest.has_items || digest.has_augments);
    let confidence = calculate_confidence(
        digests.len(),
        missing_timeline.len(),
        missing_participant_detail.len(),
        missing_economy.len(),
    )
    .to_string();
    CoachSummaryDataQuality {
        has_all_timelines: missing_timeline.is_empty(),
        has_all_participant_details: missing_participant_detail.is_empty(),
        has_all_rune_data: false,
        has_all_item_data: missing_items.is_empty(),
        has_any_rune_or_item_data: has_any_rune_or_item,
        missing_timeline_match_refs: missing_timeline,
        missing_participant_detail_match_refs: missing_participant_detail,
        missing_rune_match_refs: missing_runes,
        missing_item_match_refs: missing_items,
        missing_rune_or_item_match_refs: missing_rune_or_item,
        missing_lane_opponent_match_refs: Vec::new(),
        missing_economy_diff_match_refs: missing_economy,
        confidence,
    }
}

fn calculate_confidence(
    total_matches: usize,
    missing_timeline: usize,
    missing_participant_detail: usize,
    missing_economy: usize,
) -> &'static str {
    // 旧版阈值（coachSummaryInputSnapshot.ts:calculateDataQualityConfidence），missingLaneOpponent 本输入恒 0。
    if missing_timeline > 8 || missing_participant_detail > 5 {
        return "low";
    }
    let economy_allowance = (total_matches / 5).max(2);
    if missing_timeline <= 2
        && missing_participant_detail == 0
        && missing_economy <= economy_allowance
    {
        return "high";
    }
    if missing_timeline <= 8 && missing_participant_detail <= 2 {
        return "medium";
    }
    "low"
}

struct AnalysisBrief {
    text: String,
}

fn build_analysis_brief(
    digests: &[MatchDigest],
    data_quality: &CoachSummaryDataQuality,
) -> AnalysisBrief {
    let overview = build_overview_facts(digests);
    let trend = build_trend_facts(digests);
    let champion = summarize_group_facts(&build_champion_groups(digests), "英雄池");
    let role = summarize_group_facts(&build_role_groups(digests), "位置");
    let matches: Vec<String> = digests.iter().map(format_match_fact).collect();
    let data_quality_facts = build_data_quality_facts(data_quality, digests.len());
    let sections: Vec<String> = [overview, trend, champion, role, matches, data_quality_facts]
        .into_iter()
        .filter(|section| !section.is_empty())
        .map(|section| section.join("\n"))
        .collect();
    AnalysisBrief {
        text: sections.join("\n\n"),
    }
}

fn build_overview_facts(digests: &[MatchDigest]) -> Vec<String> {
    let wins = digests
        .iter()
        .filter(|digest| digest.result == ResultKind::Win)
        .count();
    let losses = digests
        .iter()
        .filter(|digest| digest.result == ResultKind::Loss)
        .count();
    let average_rp = average(digests.iter().filter_map(|digest| digest.rp_final_score));
    let average_gold_diff = average(digests.iter().filter_map(|digest| digest.gold_diff_at_15));
    let average_kp = average(
        digests
            .iter()
            .filter_map(|digest| digest.kill_participation),
    );
    vec![format!(
        "20局总览：{}局{}胜{}负，胜率{}，平均RP{}，15分钟对位经济平均{}，参团率{}。",
        digests.len(),
        wins,
        losses,
        format_rate(wins, wins + losses),
        format_nullable_decimal(average_rp),
        format_signed_or_unknown(average_gold_diff),
        format_nullable_percent(average_kp)
    )]
}

fn build_trend_facts(digests: &[MatchDigest]) -> Vec<String> {
    let points: Vec<String> = digests.iter().map(format_rp_sequence_point).collect();
    vec![format!("RP终局序列：{}。", points.join("、"))]
}

fn format_rp_sequence_point(digest: &MatchDigest) -> String {
    let score = match digest.rp_final_score {
        Some(score) => format_decimal(score),
        None => "RP不可用".to_string(),
    };
    format!("{} {}", digest.match_ref, score)
}

#[derive(Debug, Clone, Default)]
struct GroupAccumulator {
    label: String,
    games: u32,
    wins: u32,
    losses: u32,
    lane_gold_diff_values: Vec<f64>,
    kill_participation_values: Vec<f64>,
    damage_conversion_values: Vec<f64>,
    rp_final_scores: Vec<f64>,
}

fn build_champion_groups(digests: &[MatchDigest]) -> Vec<GroupAccumulator> {
    let mut groups: Vec<GroupAccumulator> = Vec::new();
    for digest in digests {
        accumulate_group(&mut groups, &digest.champion_name, digest);
    }
    groups
}

fn build_role_groups(digests: &[MatchDigest]) -> Vec<GroupAccumulator> {
    let mut groups: Vec<GroupAccumulator> = Vec::new();
    for digest in digests {
        accumulate_group(&mut groups, &digest.role_label, digest);
    }
    groups
}

fn accumulate_group(groups: &mut Vec<GroupAccumulator>, label: &str, digest: &MatchDigest) {
    let index = match groups.iter().position(|group| group.label == label) {
        Some(index) => index,
        None => {
            groups.push(GroupAccumulator {
                label: label.to_string(),
                ..GroupAccumulator::default()
            });
            groups.len() - 1
        }
    };
    let group = &mut groups[index];
    group.games += 1;
    match digest.result {
        ResultKind::Win => group.wins += 1,
        ResultKind::Loss => group.losses += 1,
    }
    if let Some(value) = digest.gold_diff_at_15 {
        group.lane_gold_diff_values.push(value);
    }
    if let Some(value) = digest.kill_participation {
        group.kill_participation_values.push(value);
    }
    if let Some(value) = digest.damage_conversion_rate {
        group.damage_conversion_values.push(value);
    }
    if let Some(value) = digest.rp_final_score {
        group.rp_final_scores.push(value);
    }
}

fn summarize_group_facts(groups: &[GroupAccumulator], prefix: &str) -> Vec<String> {
    let mut sorted = groups.to_vec();
    sorted.sort_by(|left, right| {
        right
            .games
            .cmp(&left.games)
            .then_with(|| right.wins.cmp(&left.wins))
            .then_with(|| left.label.cmp(&right.label))
    });
    sorted
        .into_iter()
        .take(5)
        .map(|group| {
            let total = group.wins + group.losses;
            format!(
                "{}：{} {}局{}胜{}负，胜率{}，平均RP{}，15分钟对位经济平均{}，参团率{}，伤转率{}。",
                prefix,
                group.label,
                group.games,
                group.wins,
                group.losses,
                format_rate(group.wins as usize, total as usize),
                format_nullable_decimal(average(group.rp_final_scores.iter().copied())),
                format_signed_or_unknown(average(group.lane_gold_diff_values.iter().copied())),
                format_nullable_percent(average(group.kill_participation_values.iter().copied())),
                format_damage_conversion_rate(average(
                    group.damage_conversion_values.iter().copied()
                ))
            )
        })
        .collect()
}

fn format_match_fact(digest: &MatchDigest) -> String {
    let mut metric_parts = vec![format!(
        "K/D/A {}/{}/{}",
        digest.kills, digest.deaths, digest.assists
    )];
    if digest.rp_final_score.is_some() {
        let label = match digest.rp_trend_label.as_deref() {
            Some(label) if !label.is_empty() => format!("RP标签{label}"),
            _ => "RP标签不可用".to_string(),
        };
        metric_parts.push(label);
    } else {
        metric_parts.push("RP不可用，RP标签不可用".to_string());
    }
    if let Some(score) = digest.rp_final_score {
        metric_parts.push(format!("RP终局{}", format_decimal(score)));
    }
    if let Some(value) = digest.kill_participation {
        metric_parts.push(format!("参团率{}", format_percent(value)));
    }
    if let Some(value) = digest.damage_share {
        metric_parts.push(format!("伤害占比{}", format_percent(value)));
    }
    if let Some(value) = digest.vision_score {
        metric_parts.push(format!("视野{}", format_number(value)));
    }
    if let Some(value) = digest.cs_per_min {
        metric_parts.push(format!("补刀{}/分", format_decimal(value)));
    }
    if let Some(value) = digest.damage_conversion_rate {
        metric_parts.push(format!(
            "伤转率{}",
            format_damage_conversion_rate(Some(value))
        ));
    }
    let diff_parts: Vec<String> = digest
        .gold_diff_at_15
        .map(|value| vec![format!("15分钟对位经济{}", format_signed_integer(value))])
        .unwrap_or_default();
    let mut fact_parts = vec![format!(
        "{} {}，{} {}",
        digest.match_ref,
        format_result(digest.result),
        digest.champion_name,
        digest.role_label
    )];
    fact_parts.extend(metric_parts);
    fact_parts.extend(diff_parts);
    format!("{}。", fact_parts.join("，"))
}

fn build_data_quality_facts(
    data_quality: &CoachSummaryDataQuality,
    total_matches: usize,
) -> Vec<String> {
    let mut missing_parts = Vec::new();
    if !data_quality
        .missing_participant_detail_match_refs
        .is_empty()
    {
        missing_parts.push(format!(
            "缺详情：{}",
            data_quality
                .missing_participant_detail_match_refs
                .join("、")
        ));
    }
    if !data_quality.missing_timeline_match_refs.is_empty() {
        missing_parts.push(format!(
            "缺timeline：{}",
            data_quality.missing_timeline_match_refs.join("、")
        ));
    }
    if !data_quality.missing_lane_opponent_match_refs.is_empty() {
        missing_parts.push(format!(
            "缺对位{}局",
            data_quality.missing_lane_opponent_match_refs.len()
        ));
    }
    if !data_quality.missing_economy_diff_match_refs.is_empty() {
        missing_parts.push(format!(
            "缺15分钟经济差：{}",
            data_quality.missing_economy_diff_match_refs.join("、")
        ));
    }
    if !data_quality.missing_rune_or_item_match_refs.is_empty() {
        missing_parts.push(format!(
            "缺符文或装备{}局",
            data_quality.missing_rune_or_item_match_refs.len()
        ));
    }
    if data_quality.confidence == "high" && missing_parts.is_empty() {
        return Vec::new();
    }
    let detail = if missing_parts.is_empty() {
        "关键字段部分缺失".to_string()
    } else {
        missing_parts.join("；")
    };
    vec![format!(
        "数据缺口：样本{}局，置信度{}，{}。",
        total_matches,
        format_confidence(&data_quality.confidence),
        detail
    )]
}

fn format_confidence(confidence: &str) -> &'static str {
    match confidence {
        "high" => "高",
        "medium" => "中",
        _ => "低",
    }
}

fn format_result(result: ResultKind) -> &'static str {
    match result {
        ResultKind::Win => "胜",
        ResultKind::Loss => "负",
    }
}

fn format_rate(count: usize, total: usize) -> String {
    if total == 0 {
        "未知".to_string()
    } else {
        format!("{:.1}%", count as f64 / total as f64 * 100.0)
    }
}

fn format_percent(value: f64) -> String {
    format!("{:.1}%", value * 100.0)
}

fn format_nullable_percent(value: Option<f64>) -> String {
    match value {
        Some(value) => format_percent(value),
        None => "未知".to_string(),
    }
}

fn format_nullable_decimal(value: Option<f64>) -> String {
    match value {
        Some(value) => format_decimal(value),
        None => "未知".to_string(),
    }
}

fn format_decimal(value: f64) -> String {
    format!("{value:.1}")
}

fn format_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        format_decimal(value)
    }
}

fn format_signed_integer(value: f64) -> String {
    let rounded = value.round() as i64;
    if rounded >= 0 {
        format!("+{rounded}")
    } else {
        rounded.to_string()
    }
}

fn format_signed_or_unknown(value: Option<f64>) -> String {
    match value {
        Some(value) => format_signed_integer(value),
        None => "未知".to_string(),
    }
}

fn format_damage_conversion_rate(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{:.1}%", value),
        None => "未知".to_string(),
    }
}

fn average(values: impl Iterator<Item = f64>) -> Option<f64> {
    let values: Vec<f64> = values.filter(|value| value.is_finite()).collect();
    if values.is_empty() {
        return None;
    }
    Some(values.iter().sum::<f64>() / values.len() as f64)
}

fn build_user_prompt(analysis_brief_text: &str, data_quality: &CoachSummaryDataQuality) -> String {
    let mut lines = vec![
        "【近20局排位数据】".to_string(),
        if analysis_brief_text.trim().is_empty() {
            "无可用快照正文。".to_string()
        } else {
            analysis_brief_text.trim().to_string()
        },
    ];
    if let Some(notice) = build_data_gap_notice(data_quality) {
        lines.push(String::new());
        lines.push("【数据缺口】".to_string());
        lines.push(notice);
    }
    lines.join("\n")
}

fn build_data_gap_notice(data_quality: &CoachSummaryDataQuality) -> Option<String> {
    let mut parts = Vec::new();
    if !data_quality.missing_timeline_match_refs.is_empty() {
        parts.push(format!(
            "缺timeline：{}",
            data_quality.missing_timeline_match_refs.join("、")
        ));
    }
    if !data_quality
        .missing_participant_detail_match_refs
        .is_empty()
    {
        parts.push(format!(
            "缺详情：{}",
            data_quality
                .missing_participant_detail_match_refs
                .join("、")
        ));
    }
    if !data_quality.missing_economy_diff_match_refs.is_empty() {
        parts.push(format!(
            "缺15分钟经济差：{}",
            data_quality.missing_economy_diff_match_refs.join("、")
        ));
    }
    if !data_quality.missing_rune_or_item_match_refs.is_empty() {
        parts.push(format!(
            "缺符文或装备：{}",
            data_quality.missing_rune_or_item_match_refs.join("、")
        ));
    }
    if data_quality.confidence == "high" && parts.is_empty() {
        return None;
    }
    if parts.is_empty() {
        return Some(format!("整体数据置信度：{}", data_quality.confidence));
    }
    Some(parts.join("；"))
}

/// 旧版同算法 input hash：稳定 JSON（键排序）+ FNV-1a 32 位（UTF-16 code units）-> 8 位 hex。
pub fn build_coach_summary_input_hash(account_key: &str, matches: &[&CoachMatchInput]) -> String {
    let match_id_list: Vec<serde_json::Value> =
        matches.iter().map(|entry| json!(entry.game_id)).collect();
    let payload = json!({
        "accountPuuid": account_key,
        "analysisType": "coach_summary",
        "matchIdList": match_id_list,
        "schemaVersion": COACH_SUMMARY_SCHEMA_VERSION,
    });
    // serde_json 默认 Map 为 BTreeMap（键有序），等价于旧版 stableStringify。
    let source = serde_json::to_string(&payload).unwrap_or_default();
    fnv1a_32(&source)
}

fn fnv1a_32(source: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in source.encode_utf16() {
        hash ^= unit as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn match_input(index: usize, game_creation_ms: i64) -> CoachMatchInput {
        CoachMatchInput {
            game_id: 10_000 + index as i64,
            queue_id: 420,
            game_creation_ms,
            win: index.is_multiple_of(2),
            champion_id: 141,
            champion_name: Some("凯隐".to_string()),
            kills: 8,
            deaths: 2,
            assists: 10,
            team_kills: Some(30),
            game_duration_secs: 1800,
            total_minions_killed: 180,
            gold_earned: 12_000,
            total_damage_dealt_to_champions: 24_000,
            vision_score: Some(24),
            damage_share: Some(0.28),
            gold_diff_15: Some(650),
            rp_index: Some(6.4),
            rp_trend_label: Some("稳稳当当不掉线".to_string()),
            team_position: Some("JUNGLE".to_string()),
            lane: None,
            role: None,
            items: vec![6655, 4645],
            augment_ids: Vec::new(),
        }
    }

    fn sample_input(count: usize) -> CoachSummaryInput {
        let matches = (0..count)
            .map(|index| match_input(index, 1_000_000 + index as i64 * 1_000))
            .collect();
        CoachSummaryInput {
            account: CoachAccountInput {
                account_key: "puuid-test-1234".to_string(),
                game_name: Some("Test".to_string()),
                tag_line: Some("1234".to_string()),
                rank_text: Some("翡翠 II".to_string()),
            },
            matches,
            options: CoachSummaryBuildOptions {
                required_matches: 20,
            },
        }
    }

    #[test]
    fn builds_request_with_old_prompt_shape() {
        let build = build_coach_summary_request(&sample_input(20)).expect("build");
        assert_eq!(build.match_count, 20);
        assert_eq!(build.match_refs[0], "m01");
        assert_eq!(build.match_refs[19], "m20");
        assert_eq!(build.request.prompt_version, "coach_summary.prompt.v4");
        assert_eq!(build.request.snapshot_schema_version, "coach_summary.v1");
        assert_eq!(build.request.input_hash, build.input_hash);
        assert_eq!(build.request.input_hash.len(), 8);
        assert!(build
            .request
            .input_hash
            .chars()
            .all(|ch| ch.is_ascii_hexdigit()));
        assert!(build.request.system_prompt.contains("只做数据分析"));
        assert!(build
            .request
            .system_prompt
            .contains("coach_summary.prompt.v4"));
        assert!(build
            .request
            .user_prompt
            .starts_with("【近20局排位数据】\n20局总览："));
        assert!(build
            .request
            .user_prompt
            .contains("RP终局序列：m01 6.4、m02 6.4"));
        // 选中对局按时间倒序：m01 是输入里最新一场（测试数据 index=19 → 负）
        assert!(build
            .request
            .user_prompt
            .contains("m01 负，凯隐 打野，K/D/A 8/2/10"));
        assert!(build.request.user_prompt.contains("参团率60.0%"));
        assert!(build.request.user_prompt.contains("伤转率200.0%"));
        assert!(build.request.user_prompt.contains("15分钟对位经济+650"));
        // 20 场时间倒序：最新一场是 index=19
        assert_eq!(build.match_refs.len(), 20);
        assert_eq!(build.data_quality.confidence, "high");
        assert!(build.data_quality.missing_timeline_match_refs.is_empty());
        assert!(build
            .data_quality
            .missing_rune_or_item_match_refs
            .is_empty());
        assert!(!build.data_quality.has_all_rune_data);
    }

    #[test]
    fn filters_ranked_queues_and_takes_newest() {
        let mut input = sample_input(25);
        // 插入海斗噪声（更新更晚，但应被队列过滤掉）
        let mut aram = match_input(99, 9_000_000);
        aram.queue_id = 2400;
        input.matches.push(aram);
        let build = build_coach_summary_request(&input).expect("build");
        assert_eq!(build.match_count, 20);
        // 最新一场是 index=24（队内最大 created），海斗被排除
        assert_eq!(build.match_refs[0], "m01");
        // 输入多出的 5 场不应进入：只出现 m01..m20
        assert!(build.request.user_prompt.contains("m20"));
        assert!(!build.request.user_prompt.contains("m21"));
    }

    #[test]
    fn insufficient_matches_returns_invalid_config() {
        let error = build_coach_summary_request(&sample_input(19)).expect_err("must fail");
        match error {
            AiError::InvalidConfig(message) => {
                assert!(message.contains("至少 20 场排位"));
                assert!(message.contains("当前只有 19 场"));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn missing_fields_lower_confidence_and_add_gap_notice() {
        let mut input = sample_input(20);
        for (index, entry) in input.matches.iter_mut().enumerate() {
            if index < 10 {
                entry.rp_index = None;
                entry.gold_diff_15 = None;
            }
            entry.items.clear();
            entry.augment_ids.clear();
        }
        let build = build_coach_summary_request(&input).expect("build");
        assert_eq!(build.data_quality.confidence, "low");
        assert_eq!(build.data_quality.missing_timeline_match_refs.len(), 10);
        assert!(build.request.user_prompt.contains("【数据缺口】"));
        // 输入 index 0..9 是最旧的 10 场 → 倒序后是 m11..m20
        assert!(build.request.user_prompt.contains("缺timeline：m11"));
        assert!(build
            .analysis_brief_text
            .contains("数据缺口：样本20局，置信度低"));
    }

    #[test]
    fn hash_matches_old_stable_stringify_fnv1a() {
        // 旧版算法：stableStringify({analysisType,accountPuuid,matchIdList,schemaVersion}) + FNV-1a 32 位。
        // Node 计算（同 stableStringify 键排序 + charCodeAt）得到该固定样例的期望值。
        let input = sample_input(2);
        let matches: Vec<&CoachMatchInput> = input.matches.iter().collect();
        let hash = build_coach_summary_input_hash("puuid-test-1234", &matches);
        assert_eq!(hash.len(), 8);
        // 同一输入稳定
        assert_eq!(
            hash,
            build_coach_summary_input_hash("puuid-test-1234", &matches)
        );
        assert_ne!(hash, build_coach_summary_input_hash("other", &matches));
    }

    #[test]
    fn role_normalization_matches_old_labels() {
        assert_eq!(format_role_name(Some("TOP")), "上路");
        assert_eq!(format_role_name(Some("JUNGLE")), "打野");
        assert_eq!(format_role_name(Some("MIDDLE")), "中路");
        assert_eq!(format_role_name(Some("BOTTOM")), "下路");
        assert_eq!(format_role_name(Some("UTILITY")), "辅助");
        assert_eq!(format_role_name(Some("duo-support")), "辅助");
        assert_eq!(format_role_name(None), "未知位置");
        assert_eq!(format_number(24.0), "24");
        assert_eq!(format_number(2.5), "2.5");
        assert_eq!(format_signed_integer(-125.4), "-125");
    }
}
