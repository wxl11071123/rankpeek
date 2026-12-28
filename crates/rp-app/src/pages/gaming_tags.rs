//! 对战信息页的非 AI 标签/指标/开黑标记（P1，仅本地数据，不触发任何 AI/Provider）。
//!
//! 对照旧版：
//! - 标签规则：旧版 tag-config.json 的 8 条默认规则（连胜/连败/高胜率/低迷/稳定C/高伤/娱乐/小火龙），
//!   本模块直接内嵌同一份 JSON 并做可移植的条件树解释（history/currentQueue/and/or/not，filters/refresh）；
//! - 侦察指标：KDA、伤转率（场均伤害/场均经济*100，同 PlayerCard.vue）、胜率、样本；有当前英雄样本时切到当前英雄口径；
//! - recordStatus：NORMAL/PRIVATE/EMPTY/ERROR；PRIVATE/EMPTY/ERROR 显示旧版横幅（战绩隐藏/暂无近期对局/加载失败），
//!   NORMAL 显示侦察指标 + 用户标签；缺失数据时保持空态，不伪造；
//! - 开黑标记：旧版 SessionAnalysisService.addPreGroupMarkers 规则（仅 420/440；同队场次 >= 3 且从未对立；
//!   420 为互斥双排组，440 为连通组；标记名 队伍 1..4）。LCU 产品战绩只含本人 participant，
//!   因此同队关系来自单局详情（game_team_map）；数据缺失/详情读取失败时不出标记。
//!
//! 战绩按 50 场回看，每种模式最多使用 20 场。
//! 标签溢出 popover（当前只显示放得下的标签 +N）、CN 段位基线配色、玩家点击跳转查询页、所有 AI 内容。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::Value;

/// LCU 产品战绩单页上限；旧版 SGP/LCU 采样会取 lookback 50 / 当前模式 20。
pub(crate) const SCOUT_LOOKBACK_LIMIT: usize = 50;
/// 旧版 PRE_GROUP 同队阈值。
pub(crate) const PRE_GROUP_THRESHOLD: usize = 3;
/// 开黑判定只为每名玩家最近 N 场排位取单局详情（旧版最多 20 场；控制后台请求量，待真机调优）。
pub(crate) const PRE_GROUP_LOOKBACK_CAP: usize = SCOUT_SAMPLE_LIMIT;
/// 旧版最多 4 个预组队标记（队伍 1..4）。
pub(crate) const PRE_GROUP_MARKERS: [(&str, &str); 4] = [
    ("队伍 1", "success"),
    ("队伍 2", "warning"),
    ("队伍 3", "error"),
    ("队伍 4", "info"),
];

/// 战绩/标签抓取状态（recordStatus 的本地来源）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ScoutStatus {
    /// 尚未抓取/没有资料（不显示横幅，也不伪造指标）。
    #[default]
    Unknown,
    Normal,
    Private,
    Empty,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RecordBanner {
    pub label: &'static str,
    pub hint: &'static str,
    pub kind: &'static str,
}

impl ScoutStatus {
    /// 旧版 PlayerCard recordStatusMeta 文案（NORMAL/UNKNOWN 无横幅）。
    pub(crate) fn banner(self) -> Option<RecordBanner> {
        match self {
            Self::Private => Some(RecordBanner {
                label: "战绩隐藏",
                hint: "LCU 能识别到这个玩家，但近期战绩处于隐藏状态。",
                kind: "private",
            }),
            Self::Empty => Some(RecordBanner {
                label: "暂无近期对局",
                hint: "近期样本不足，暂时还无法判断这个玩家。",
                kind: "empty",
            }),
            Self::Error => Some(RecordBanner {
                label: "加载失败",
                hint: "最近一次标签请求没有返回可用数据。",
                kind: "error",
            }),
            Self::Normal | Self::Unknown => None,
        }
    }
}

/// 从 LCU 历史读取失败时的状态映射：404/401/403 视为隐藏战绩，其它为读取失败。
pub(crate) fn scout_status_from_error(error: &rp_client::QueryError) -> ScoutStatus {
    match error {
        rp_client::QueryError::NotFound | rp_client::QueryError::Unauthorized => {
            ScoutStatus::Private
        }
        _ => ScoutStatus::Error,
    }
}

/// 单局本地样本（只取本人 participant）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ScoutGame {
    pub game_id: i64,
    pub queue_id: i32,
    pub champion_id: u64,
    pub win: bool,
    pub kills: i64,
    pub deaths: i64,
    pub assists: i64,
    pub damage: i64,
    pub gold: i64,
}

/// 每名玩家缓存的非 AI 侦察样本。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct ScoutData {
    pub status: ScoutStatus,
    pub games: Vec<ScoutGame>,
}

fn as_i64(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

/// 从 LCU 历史 games[] 解析本人样本（保留原顺序：最新在前）。
/// 返回 (样本, 是否有无法解析的局)；调用方据此给出 NORMAL/EMPTY/ERROR。
pub(crate) fn parse_scout_games(games: &[Value]) -> (Vec<ScoutGame>, bool) {
    let mut parsed = Vec::new();
    let mut failed = false;
    for game in games {
        let Some(participant) = game
            .get("participants")
            .and_then(Value::as_array)
            .and_then(|list| list.first())
        else {
            failed = true;
            continue;
        };
        let stats = participant.get("stats").unwrap_or(participant);
        let Some(game_id) = as_i64(game, "gameId").or_else(|| as_i64(game, "id")) else {
            failed = true;
            continue;
        };
        if game_id <= 0 {
            failed = true;
            continue;
        }
        let Some(win) = stats.get("win").and_then(Value::as_bool) else {
            failed = true;
            continue;
        };
        let champion_id = as_i64(participant, "championId")
            .or_else(|| as_i64(participant, "champion_id"))
            .unwrap_or(0)
            .max(0) as u64;
        parsed.push(ScoutGame {
            game_id,
            queue_id: as_i64(game, "queueId").unwrap_or(0) as i32,
            champion_id,
            win,
            kills: as_i64(stats, "kills").unwrap_or(0),
            deaths: as_i64(stats, "deaths").unwrap_or(0),
            assists: as_i64(stats, "assists").unwrap_or(0),
            damage: as_i64(stats, "totalDamageDealtToChampions").unwrap_or(0),
            gold: as_i64(stats, "goldEarned").unwrap_or(0),
        });
    }
    (parsed, failed)
}

/// 由一次 LCU 历史抓取（成功返回 games JSON 数组）得出状态 + 样本。
pub(crate) fn scout_from_history(games: &[Value]) -> ScoutData {
    if games.is_empty() {
        return ScoutData {
            status: ScoutStatus::Empty,
            games: Vec::new(),
        };
    }
    let (parsed, _failed) = parse_scout_games(games);
    if parsed.is_empty() {
        ScoutData {
            status: ScoutStatus::Error,
            games: Vec::new(),
        }
    } else {
        ScoutData {
            status: ScoutStatus::Normal,
            games: parsed,
        }
    }
}

/// 当前模式样本：与当前队列相同（queue 未知/0 时用全部），最多 20 场。
fn current_mode_matches(games: &[ScoutGame], queue_id: Option<i32>) -> Vec<ScoutGame> {
    let mut selected: Vec<ScoutGame> = games
        .iter()
        .filter(|game| match queue_id {
            Some(queue) if queue > 0 => game.queue_id == queue,
            _ => true,
        })
        .take(SCOUT_SAMPLE_LIMIT)
        .cloned()
        .collect();
    selected.truncate(SCOUT_SAMPLE_LIMIT);
    selected
}

const SCOUT_SAMPLE_LIMIT: usize = 20;

fn round1(value: f64) -> f32 {
    ((value * 10.0).round() / 10.0) as f32
}

/// 侦察指标（旧版 PlayerCard scout-metrics）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct ScoutMetrics {
    pub kda: Option<f32>,
    pub damage_rate: Option<f32>,
    pub win_rate: Option<f32>,
    pub sample: u32,
    pub champion_scope: bool,
}

/// 计算侦察指标：当前队列样本；有当前英雄样本时切到当前英雄（champion_scope=true）。
pub(crate) fn compute_scout_metrics(
    games: &[ScoutGame],
    queue_id: Option<i32>,
    champion_id: Option<u64>,
) -> ScoutMetrics {
    let mode = current_mode_matches(games, queue_id);
    let (selected, champion_scope) = match champion_id.filter(|id| *id > 0) {
        Some(champion) => {
            let champion_matches: Vec<ScoutGame> = mode
                .iter()
                .filter(|game| game.champion_id == champion)
                .cloned()
                .collect();
            if champion_matches.is_empty() {
                (mode, false)
            } else {
                (champion_matches, true)
            }
        }
        None => (mode, false),
    };
    let sample = selected.len();
    if sample == 0 {
        return ScoutMetrics::default();
    }
    let kills: f64 = selected.iter().map(|game| game.kills as f64).sum();
    let deaths: f64 = selected.iter().map(|game| game.deaths as f64).sum();
    let assists: f64 = selected.iter().map(|game| game.assists as f64).sum();
    let kda = if deaths > 0.0 {
        (kills + assists) / deaths
    } else {
        kills + assists
    };
    let mut damage_sum = 0.0;
    let mut gold_sum = 0.0;
    let mut conversion_count = 0usize;
    for game in &selected {
        if game.damage > 0 && game.gold > 0 {
            damage_sum += game.damage as f64;
            gold_sum += game.gold as f64;
            conversion_count += 1;
        }
    }
    let damage_rate = if conversion_count > 0 && gold_sum > 0.0 {
        let average_damage = damage_sum / conversion_count as f64;
        let average_gold = gold_sum / conversion_count as f64;
        Some(round1(average_damage / average_gold * 100.0))
    } else {
        None
    };
    let wins = selected.iter().filter(|game| game.win).count();
    ScoutMetrics {
        kda: Some(round1(kda)),
        damage_rate,
        win_rate: Some(round1(wins as f64 * 100.0 / sample as f64)),
        sample: sample as u32,
        champion_scope,
    }
}

/// 用户标签（旧版 RankTag；good=true 正向 / false 负向 / None 中性）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TagChip {
    pub name: String,
    pub good: Option<bool>,
    pub desc: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PreGroup {
    pub name: String,
    pub kind: &'static str,
}

fn default_rules() -> &'static Vec<Value> {
    static RULES: OnceLock<Vec<Value>> = OnceLock::new();
    RULES.get_or_init(|| {
        serde_json::from_str::<Vec<Value>>(include_str!("gaming_tag_config.json"))
            .unwrap_or_default()
    })
}

struct EvalCtx<'a> {
    lookback: &'a [ScoutGame],
    current_mode: &'a [ScoutGame],
    current_queue: Option<i32>,
}

fn compare(value: f64, op: &str, threshold: f64) -> bool {
    match op {
        "GTE" => value >= threshold,
        "GT" => value > threshold,
        "LTE" | "LTEQ" => value <= threshold,
        "LT" => value < threshold,
        "EQ" => (value - threshold).abs() < f64::EPSILON,
        _ => false,
    }
}

fn stat_metric(game: &ScoutGame, metric: &str) -> Option<f64> {
    match metric {
        "win" => Some(if game.win { 1.0 } else { 0.0 }),
        "kda" => Some((game.kills + game.assists) as f64 / (game.deaths.max(1)) as f64),
        "damage" => Some(game.damage as f64),
        "gold" => Some(game.gold as f64),
        "kills" => Some(game.kills as f64),
        "deaths" => Some(game.deaths as f64),
        "assists" => Some(game.assists as f64),
        _ => None,
    }
}

fn matches_filters(game: &ScoutGame, filters: &[&Value]) -> bool {
    filters
        .iter()
        .all(|filter| match filter.get("type").and_then(Value::as_str) {
            Some("queue") => filter
                .get("ids")
                .and_then(Value::as_array)
                .map(|ids| {
                    ids.iter()
                        .filter_map(Value::as_i64)
                        .any(|id| id == game.queue_id as i64)
                })
                .unwrap_or(false),
            Some("champion") => filter
                .get("ids")
                .and_then(Value::as_array)
                .map(|ids| {
                    ids.iter()
                        .filter_map(Value::as_i64)
                        .any(|id| id == game.champion_id as i64)
                })
                .unwrap_or(false),
            Some("stat") => {
                let metric = filter.get("metric").and_then(Value::as_str).unwrap_or("");
                let value = stat_metric(game, metric);
                let threshold = filter.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                let op = filter.get("op").and_then(Value::as_str).unwrap_or("");
                value.map(|v| compare(v, op, threshold)).unwrap_or(false)
            }
            _ => false,
        })
}

fn eval_refresh(refresh: &Value, filtered: &[ScoutGame]) -> Option<i64> {
    let kind = refresh.get("type").and_then(Value::as_str)?;
    match kind {
        "streak" => {
            let want_win = match refresh.get("kind").and_then(Value::as_str)? {
                "WIN" => true,
                "LOSS" => false,
                _ => return None,
            };
            let min = refresh.get("min").and_then(Value::as_i64).unwrap_or(1);
            let mut streak = 0i64;
            for game in filtered {
                if game.win == want_win {
                    streak += 1;
                } else {
                    break;
                }
            }
            (streak >= min).then_some(streak)
        }
        "average" => {
            if filtered.is_empty() {
                return None;
            }
            let metric = refresh.get("metric").and_then(Value::as_str)?;
            let mut total = 0.0;
            let mut count = 0usize;
            for game in filtered {
                if let Some(value) = stat_metric(game, metric) {
                    total += value;
                    count += 1;
                }
            }
            if count == 0 {
                return None;
            }
            let op = refresh.get("op").and_then(Value::as_str)?;
            let threshold = refresh.get("value").and_then(Value::as_f64)?;
            compare(total / count as f64, op, threshold).then_some(0)
        }
        "count" => {
            let op = refresh.get("op").and_then(Value::as_str)?;
            let threshold = refresh.get("value").and_then(Value::as_f64)?;
            compare(filtered.len() as f64, op, threshold).then_some(filtered.len() as i64)
        }
        _ => None,
    }
}

/// 条件树求值；Some(n) 表示命中（n 用于 {N} 名称替换），None 表示未命中/不支持的条件。
fn eval_condition(condition: &Value, ctx: &EvalCtx<'_>) -> Option<i64> {
    match condition.get("type").and_then(Value::as_str)? {
        "history" => {
            let filters: Vec<&Value> = condition
                .get("filters")
                .and_then(Value::as_array)
                .map(|filters| filters.iter().collect())
                .unwrap_or_default();
            let filtered: Vec<ScoutGame> = ctx
                .lookback
                .iter()
                .filter(|game| matches_filters(game, &filters))
                .cloned()
                .collect();
            let refresh = condition.get("refresh")?;
            eval_refresh(refresh, &filtered)
        }
        "currentQueue" => {
            let queue = ctx.current_queue.unwrap_or(0) as i64;
            let ids = condition.get("ids").and_then(Value::as_array)?;
            ids.iter()
                .filter_map(Value::as_i64)
                .any(|id| id == queue)
                .then_some(0)
        }
        "and" => {
            let conditions = condition.get("conditions").and_then(Value::as_array)?;
            let mut last = Some(0);
            for child in conditions {
                last = Some(eval_condition(child, ctx)?);
            }
            last
        }
        "or" => {
            let conditions = condition.get("conditions").and_then(Value::as_array)?;
            for child in conditions {
                if let Some(found) = eval_condition(child, ctx) {
                    return Some(found);
                }
            }
            None
        }
        "not" => {
            let child = condition.get("condition")?;
            eval_condition(child, ctx).is_none().then_some(0)
        }
        _ => None,
    }
}

/// 按内嵌 tag-config.json（旧版默认规则）评估用户标签；未识别条件按不命中处理（不伪造）。
pub(crate) fn evaluate_user_tags(lookback: &[ScoutGame], queue_id: Option<i32>) -> Vec<TagChip> {
    let mode = current_mode_matches(lookback, queue_id);
    let ctx = EvalCtx {
        lookback,
        current_mode: &mode,
        current_queue: queue_id,
    };
    let mut tags = Vec::new();
    for rule in default_rules() {
        if rule.get("enabled").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(condition) = rule.get("condition") else {
            continue;
        };
        let Some(number) = eval_condition(condition, &ctx) else {
            continue;
        };
        let template = rule.get("name").and_then(Value::as_str).unwrap_or("");
        let name = template.replace("{N}", &number.max(0).to_string());
        let name = name.trim();
        if name.is_empty() || name.contains('{') {
            continue;
        }
        tags.push(TagChip {
            name: name.to_owned(),
            good: rule.get("good").and_then(Value::as_bool),
            desc: rule
                .get("desc")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        });
    }
    tags
}

/// 计算当前一方的开黑标记（旧版 addPreGroupMarkers 规则）。
///
/// - 仅 420/440 启用；同队场次 >= 3 且对立场次 == 0 才确认一对；
/// - 420：按同队场次降序、成员顺序贪心匹配互斥双排组；440：连通分量；
/// - 每名玩家最多一个标记（队伍 1..4）；数据缺失（无单局详情/无样本）时不出标记。
pub(crate) fn pre_group_markers(
    side_puuids: &[String],
    games_by_puuid: &HashMap<String, Vec<ScoutGame>>,
    game_teams: &HashMap<i64, HashMap<String, i32>>,
    queue_id: Option<i32>,
) -> HashMap<String, PreGroup> {
    let Some(queue) = queue_id.filter(|queue| *queue == 420 || *queue == 440) else {
        return HashMap::new();
    };
    let mut members: Vec<String> = Vec::new();
    for puuid in side_puuids {
        let puuid = puuid.trim();
        if !puuid.is_empty() && !members.iter().any(|member| member == puuid) {
            members.push(puuid.to_owned());
        }
    }
    if members.len() < 2 {
        return HashMap::new();
    }
    let mut confirmed: Vec<(usize, usize, usize)> = Vec::new();
    for left in 0..members.len() {
        for right in (left + 1)..members.len() {
            let a = &members[left];
            let b = &members[right];
            let mut seen_games = HashSet::new();
            let mut same = 0usize;
            let mut opposite = 0usize;
            for source in [a, b] {
                let Some(games) = games_by_puuid.get(source) else {
                    continue;
                };
                for game in games
                    .iter()
                    .filter(|g| matches!(g.queue_id, 420 | 440))
                    .take(PRE_GROUP_LOOKBACK_CAP)
                {
                    if !seen_games.insert(game.game_id) {
                        continue;
                    }
                    let Some(teams) = game_teams.get(&game.game_id) else {
                        continue;
                    };
                    let (Some(team_a), Some(team_b)) = (teams.get(a), teams.get(b)) else {
                        continue;
                    };
                    if team_a == team_b {
                        same += 1;
                    } else {
                        opposite += 1;
                    }
                }
            }
            if same >= PRE_GROUP_THRESHOLD && opposite == 0 {
                confirmed.push((left, right, same));
            }
        }
    }
    if confirmed.is_empty() {
        return HashMap::new();
    }
    confirmed.sort_by(|x, y| y.2.cmp(&x.2).then(x.0.cmp(&y.0)).then(x.1.cmp(&y.1)));
    let mut groups: Vec<Vec<String>> = Vec::new();
    if queue == 420 {
        let mut used = vec![false; members.len()];
        for (left, right, _) in &confirmed {
            if used[*left] || used[*right] {
                continue;
            }
            used[*left] = true;
            used[*right] = true;
            groups.push(vec![members[*left].clone(), members[*right].clone()]);
        }
    } else {
        let mut adjacency: Vec<Vec<usize>> = vec![Vec::new(); members.len()];
        for (left, right, _) in &confirmed {
            adjacency[*left].push(*right);
            adjacency[*right].push(*left);
        }
        let mut seen = vec![false; members.len()];
        for start in 0..members.len() {
            if seen[start] || adjacency[start].is_empty() {
                continue;
            }
            let mut stack = vec![start];
            seen[start] = true;
            let mut component = Vec::new();
            while let Some(node) = stack.pop() {
                component.push(node);
                for &next in &adjacency[node] {
                    if !seen[next] {
                        seen[next] = true;
                        stack.push(next);
                    }
                }
            }
            component.sort_unstable();
            groups.push(
                component
                    .into_iter()
                    .map(|index| members[index].clone())
                    .collect(),
            );
        }
    }
    let mut markers = HashMap::new();
    for (index, group) in groups.iter().take(PRE_GROUP_MARKERS.len()).enumerate() {
        let (name, kind) = PRE_GROUP_MARKERS[index];
        for puuid in group {
            markers.insert(
                puuid.clone(),
                PreGroup {
                    name: name.to_owned(),
                    kind,
                },
            );
        }
    }
    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(
        game_id: i64,
        queue_id: i32,
        champion_id: u64,
        win: bool,
        kills: i64,
        deaths: i64,
        assists: i64,
        damage: i64,
        gold: i64,
    ) -> ScoutGame {
        ScoutGame {
            game_id,
            queue_id,
            champion_id,
            win,
            kills,
            deaths,
            assists,
            damage,
            gold,
        }
    }

    fn ranked(
        id: i64,
        win: bool,
        champion_id: u64,
        kda: (i64, i64, i64),
        damage: i64,
        gold: i64,
    ) -> ScoutGame {
        game(id, 420, champion_id, win, kda.0, kda.1, kda.2, damage, gold)
    }

    #[test]
    fn parses_own_participant_and_maps_status() {
        let raw = serde_json::json!([
            {
                "gameId": 11,
                "queueId": 420,
                "participants": [{
                    "championId": 103,
                    "stats": {"win": true, "kills": 8, "deaths": 2, "assists": 9, "totalDamageDealtToChampions": 28000, "goldEarned": 14000}
                }]
            },
            {
                "gameId": 12,
                "queueId": 440,
                "participants": [{
                    "championId": 86,
                    "stats": {"win": false, "kills": 1, "deaths": 5, "assists": 2, "totalDamageDealtToChampions": 9000, "goldEarned": 8000}
                }]
            }
        ]);
        let values = raw.as_array().cloned().unwrap_or_default();
        let data = scout_from_history(&values);
        assert_eq!(data.status, ScoutStatus::Normal);
        assert_eq!(data.games.len(), 2);
        assert_eq!(data.games[0].champion_id, 103);
        assert_eq!(data.games[0].damage, 28000);
        assert!(!data.games[1].win);
        // 空历史 → EMPTY；全部无法解析 → ERROR；坏数据部分解析 → NORMAL。
        assert_eq!(scout_from_history(&[]).status, ScoutStatus::Empty);
        assert_eq!(
            scout_from_history(&[serde_json::json!({"games": []})]).status,
            ScoutStatus::Error
        );
        let mixed = serde_json::json!([{"participants": []}, raw[0].clone()]);
        let data = scout_from_history(mixed.as_array().unwrap());
        assert_eq!(data.status, ScoutStatus::Normal);
        assert_eq!(data.games.len(), 1);
        // 403/404 → PRIVATE（隐藏战绩）；其它 → ERROR。
        assert_eq!(
            scout_status_from_error(&rp_client::QueryError::NotFound),
            ScoutStatus::Private
        );
        assert_eq!(
            scout_status_from_error(&rp_client::QueryError::Unauthorized),
            ScoutStatus::Private
        );
        assert_eq!(
            scout_status_from_error(&rp_client::QueryError::Network),
            ScoutStatus::Error
        );
        assert_eq!(
            ScoutStatus::Private.banner().map(|banner| banner.label),
            Some("战绩隐藏")
        );
        assert_eq!(
            ScoutStatus::Empty.banner().map(|banner| banner.label),
            Some("暂无近期对局")
        );
        assert_eq!(
            ScoutStatus::Error.banner().map(|banner| banner.label),
            Some("加载失败")
        );
        assert!(ScoutStatus::Normal.banner().is_none());
        assert!(ScoutStatus::Unknown.banner().is_none());
    }

    #[test]
    fn metrics_follow_current_queue_and_champion_scope() {
        let games = vec![
            ranked(1, true, 103, (10, 2, 8), 30000, 15000),
            ranked(2, true, 103, (6, 4, 6), 20000, 12000),
            ranked(3, false, 86, (2, 6, 4), 10000, 10000),
            game(4, 440, 103, false, 1, 9, 3, 5000, 9000),
        ];
        // 当前队列 420：样本 3 场，胜率 66.7%，KDA=(18+18)/12=3.0，
        // 伤转 = 场均伤害 60000/3 ÷ 场均经济 37000/3 × 100 ≈ 162.2%（同 PlayerCard.vue 的 averageDamageDealt/averageGold）
        let metrics = compute_scout_metrics(&games, Some(420), None);
        assert_eq!(metrics.sample, 3);
        assert!(!metrics.champion_scope);
        assert_eq!(metrics.kda, Some(3.0));
        assert_eq!(metrics.win_rate, Some(66.7));
        assert_eq!(metrics.damage_rate, Some(162.2));
        // 当前英雄 103：排除 86，胜率 100%，KDA=(16+14)/6=5.0，伤转=(50000/2)/(27000/2)*100≈185.2%
        let champion = compute_scout_metrics(&games, Some(420), Some(103));
        assert!(champion.champion_scope);
        assert_eq!(champion.sample, 2);
        assert_eq!(champion.win_rate, Some(100.0));
        assert_eq!(champion.kda, Some(5.0));
        assert_eq!(champion.damage_rate, Some(185.2));
        // 当前队列无样本/无当前英雄样本：回退为队列口径（champion_scope=false），无样本时全 None。
        let none = compute_scout_metrics(&games, Some(1700), Some(103));
        assert_eq!(none.sample, 0);
        assert_eq!(none.kda, None);
        assert_eq!(none.win_rate, None);
        assert_eq!(none.damage_rate, None);
        assert!(!none.champion_scope);
    }

    #[test]
    fn user_tags_cover_default_rules_without_fabricating_on_empty() {
        // 5 连胜且高胜率、高 KDA、高伤、小火龙：应命中对应正向标签。
        let streak: Vec<ScoutGame> = (0..5)
            .map(|index| ranked(100 + index, true, 901, (9, 2, 7), 30000, 14000))
            .collect();
        let tags = evaluate_user_tags(&streak, Some(420));
        let names: Vec<&str> = tags.iter().map(|tag| tag.name.as_str()).collect();
        assert!(names.contains(&"5连胜"), "tags={names:?}");
        assert!(names.contains(&"高胜率"), "tags={names:?}");
        assert!(names.contains(&"稳定C"), "tags={names:?}");
        assert!(names.contains(&"高伤"), "tags={names:?}");
        assert!(names.contains(&"小火龙"), "tags={names:?}");
        assert!(tags
            .iter()
            .all(|tag| tag.name != "低迷" && tag.name != "5连败"));
        // 连败 + 低胜率 + 低迷：负向标签。
        let slump: Vec<ScoutGame> = (0..4)
            .map(|index| ranked(200 + index, false, 86, (1, 6, 2), 9000, 9000))
            .collect();
        let tags = evaluate_user_tags(&slump, Some(420));
        let names: Vec<&str> = tags.iter().map(|tag| tag.name.as_str()).collect();
        assert!(names.contains(&"4连败"), "tags={names:?}");
        assert!(names.contains(&"低迷"), "tags={names:?}");
        assert!(!names.contains(&"高胜率"));
        let loss = tags.iter().find(|tag| tag.name == "4连败").unwrap();
        assert_eq!(loss.good, Some(false));
        // 当前队列是娱乐模式 → 娱乐标签不出现；当前队列是排位且 20 场里 11 场娱乐 → 出现。
        let mut casual_lookback: Vec<ScoutGame> = (0..11)
            .map(|index| game(300 + index, 450, 86, index % 2 == 0, 2, 5, 3, 9000, 9000))
            .collect();
        casual_lookback
            .extend((0..5).map(|index| ranked(400 + index, true, 103, (5, 2, 5), 15000, 10000)));
        let ranked_tags = evaluate_user_tags(&casual_lookback, Some(420));
        assert!(ranked_tags.iter().any(|tag| tag.name == "娱乐"));
        let casual_tags = evaluate_user_tags(&casual_lookback, Some(450));
        assert!(!casual_tags.iter().any(|tag| tag.name == "娱乐"));
        // 空样本：不产生任何标签。
        assert!(evaluate_user_tags(&[], Some(420)).is_empty());
        // 当前队列样本不足但历史足够：胜率规则按队列过滤（5 场排位 3 胜 2 负 → 60%，命中高胜率）。
        let mut mixed: Vec<ScoutGame> = (0..3)
            .map(|i| ranked(500 + i, true, 103, (4, 3, 6), 15000, 10000))
            .collect();
        mixed.extend((0..2).map(|i| ranked(510 + i, false, 103, (2, 4, 3), 12000, 10000)));
        let tags = evaluate_user_tags(&mixed, Some(420));
        assert!(tags.iter().any(|tag| tag.name == "高胜率"));
    }

    #[test]
    fn pre_group_marks_only_confirmed_same_team_pairs_in_ranked_queues() {
        let a = "p-a".to_owned();
        let b = "p-b".to_owned();
        let c = "p-c".to_owned();
        let mut games: HashMap<String, Vec<ScoutGame>> = HashMap::new();
        // a 与 b 最近同队 3 场（都在 420），c 只在其中 1 场与 a、b 同队。
        games.insert(
            a.clone(),
            vec![
                ranked(1, true, 103, (3, 2, 5), 10000, 8000),
                ranked(2, false, 103, (3, 2, 5), 10000, 8000),
                ranked(3, true, 103, (3, 2, 5), 10000, 8000),
            ],
        );
        games.insert(
            b.clone(),
            vec![
                ranked(1, true, 86, (3, 2, 5), 10000, 8000),
                ranked(2, false, 86, (3, 2, 5), 10000, 8000),
                ranked(3, true, 86, (3, 2, 5), 10000, 8000),
            ],
        );
        games.insert(c.clone(), vec![ranked(1, true, 111, (2, 3, 4), 9000, 8000)]);
        let mut teams: HashMap<i64, HashMap<String, i32>> = HashMap::new();
        for id in [1, 2, 3] {
            teams.insert(
                id,
                HashMap::from([(a.clone(), 100), (b.clone(), 100), (c.clone(), 100)]),
            );
        }
        let side = vec![a.clone(), b.clone(), c.clone()];
        let markers = pre_group_markers(&side, &games, &teams, Some(420));
        assert_eq!(markers.get(&a).map(|m| m.name.as_str()), Some("队伍 1"));
        assert_eq!(markers.get(&b).map(|m| m.name.as_str()), Some("队伍 1"));
        assert!(!markers.contains_key(&c), "只同队 1 场不构成开黑");
        assert_eq!(markers.get(&a).map(|m| m.kind), Some("success"));
        // 只要存在一场对立，同样本不构成确认（避免碰巧同队）。
        let mut opposing: HashMap<i64, HashMap<String, i32>> = HashMap::new();
        for id in [1, 2] {
            opposing.insert(id, HashMap::from([(a.clone(), 100), (b.clone(), 100)]));
        }
        opposing.insert(3, HashMap::from([(a.clone(), 100), (b.clone(), 200)]));
        assert!(pre_group_markers(&side, &games, &opposing, Some(420)).is_empty());
        // 非排位队列（420/440 之外）不出开黑标记。
        assert!(pre_group_markers(&side, &games, &teams, Some(2400)).is_empty());
        // 缺少单局详情（LCU 只给本人 participant 时）：不出标记。
        assert!(pre_group_markers(&side, &games, &HashMap::new(), Some(420)).is_empty());
        // 440 连通组：a-b、b-c 各 3 场 → a/b/c 同一组。
        let mut flex_games: HashMap<String, Vec<ScoutGame>> = HashMap::new();
        let mut flex_teams: HashMap<i64, HashMap<String, i32>> = HashMap::new();
        for id in 1..=6 {
            flex_games
                .entry(a.clone())
                .or_default()
                .push(game(id, 440, 103, true, 3, 2, 5, 10000, 8000));
            if id <= 3 {
                flex_games
                    .entry(b.clone())
                    .or_default()
                    .push(game(id, 440, 86, true, 3, 2, 5, 10000, 8000));
                flex_teams.insert(id, HashMap::from([(a.clone(), 100), (b.clone(), 100)]));
            } else {
                flex_games
                    .entry(c.clone())
                    .or_default()
                    .push(game(id, 440, 111, true, 3, 2, 5, 10000, 8000));
                flex_teams.insert(id, HashMap::from([(b.clone(), 200), (c.clone(), 200)]));
            }
        }
        // b 的任意 3 场与 a 同队；若与 c 同队场次出现在 b 名单中也可确认，直接补 b 的 c 组样本：
        flex_games
            .entry(b.clone())
            .or_default()
            .extend((4..=6).map(|id| game(id, 440, 86, true, 3, 2, 5, 10000, 8000)));
        flex_teams.insert(1, HashMap::from([(a.clone(), 100), (b.clone(), 100)]));
        flex_teams.insert(2, HashMap::from([(a.clone(), 100), (b.clone(), 100)]));
        flex_teams.insert(
            3,
            HashMap::from([(a.clone(), 100), (b.clone(), 100), (c.clone(), 100)]),
        );
        let markers = pre_group_markers(&side, &flex_games, &flex_teams, Some(440));
        assert_eq!(markers.get(&a).map(|m| m.name.as_str()), Some("队伍 1"));
        assert_eq!(markers.get(&b).map(|m| m.name.as_str()), Some("队伍 1"));
        assert_eq!(markers.get(&c).map(|m| m.name.as_str()), Some("队伍 1"));
    }
}
