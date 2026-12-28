//! Background worker for account-scoped match history and on-demand details.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use rp_client::{LcuSidecar, QueryError};
use rp_core::client::SummonerInfo;
use rp_store::match_cache::{CachedMatches, MatchCache};
use rp_store::{
    parse_match_detail_json, AccountRow, MatchDetail, MatchDetailSource, MatchRecordRow,
};

use crate::legacy_matches::{self, MatchesData, MatchesErrorKind, MatchesLoad, RECENT_LIMIT};

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum LoadReason {
    Local,
    FirstSync,
    ManualLocal,
    Manual,
    Postgame,
}

pub struct SyncedHistory {
    pub count: usize,
    pub finished_match: Option<DetailKey>,
    /// 本局结算会话的 gameId（即使刚结束的对局尚未进入最新 20 场也保留，供 App 延迟重试/诊断）。
    pub postgame_id: Option<i64>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DetailKey {
    pub puuid: String,
    pub match_id: String,
}

impl From<&MatchRecordRow> for DetailKey {
    fn from(row: &MatchRecordRow) -> Self {
        Self {
            puuid: row.account_puuid.clone(),
            match_id: row.match_id.clone(),
        }
    }
}

pub enum Request {
    Load {
        ticket: u64,
        summoner: Option<SummonerInfo>,
        reason: LoadReason,
    },
    Detail {
        key: DetailKey,
        region: String,
        connected_puuid: String,
    },
}

pub enum Event {
    Loaded {
        ticket: u64,
        data: MatchesLoad,
        reason: LoadReason,
        refresh: Option<Result<SyncedHistory, String>>,
    },
    Detail {
        key: DetailKey,
        result: Result<Box<MatchDetail>, String>,
    },
}

pub const OVERVIEW_LOOKBACK: usize = 50;
/// 资料卡排位样本上限（RANKED_OVERVIEW_SAMPLE_LIMIT，旧版 20 场排位口径）。
pub const RANKED_OVERVIEW_SAMPLE_LIMIT: usize = 20;
/// 旧版把 0 < 时长 < 300 秒的对局视为 remake 并排除（REMAKE_DURATION_THRESHOLD_SECONDS）。
pub const REMAKE_DURATION_THRESHOLD_SECONDS: i64 = 300;
const RANKED_QUEUE_IDS: [i64; 2] = [420, 440];

/// 两页资料卡共享的单局样本输入；未知字段用 None，不按 0 臆造。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PerformanceSample {
    pub queue_id: Option<i64>,
    pub game_creation: Option<i64>,
    pub game_duration: Option<i64>,
    pub win: Option<bool>,
    pub kills: Option<i64>,
    pub deaths: Option<i64>,
    pub assists: Option<i64>,
    pub gold_earned: Option<i64>,
    pub damage_to_champions: Option<i64>,
    /// 同队 participant 的 kills 合计；查询页 LCU product 只有本人时保持 None。
    pub team_kills: Option<i64>,
}

impl PerformanceSample {
    fn has_complete_basics(&self) -> bool {
        self.win.is_some()
            && self.kills.is_some()
            && self.deaths.is_some()
            && self.assists.is_some()
    }

    fn is_remake(&self) -> bool {
        self.game_duration
            .is_some_and(|duration| duration > 0 && duration < REMAKE_DURATION_THRESHOLD_SECONDS)
    }
}

/// 旧版 RecentPerformanceStats 的原样字段；None 表示缺值，由 UI 显示 --。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RecentPerformanceStats {
    pub sample_count: usize,
    pub kda: Option<f64>,
    pub win_rate: Option<f64>,
    pub average_damage: Option<f64>,
    pub average_gold: Option<f64>,
    pub average_participation: Option<f64>,
}

/// 按旧版 calculateVisibleMatchStats + selectRecentRankedSample 口径计算：
/// 按时间取最近 50 场，再筛选最多 20 场有效排位。
/// KDA=(Σ击杀+Σ助攻)/Σ死亡（0 死时=Σ击杀+Σ助攻）；胜率=胜场/样本；
/// 伤害/金币=样本内已知值总和/样本（任一缺值则整体 None，不把缺失当 0）；
/// 参团=Σ((k+a)/teamKills，teamKills<=0 记 0)/样本×100（任一缺 teamKills 则整体 None）。
pub fn recent_performance_stats(samples: &[PerformanceSample]) -> RecentPerformanceStats {
    performance_for_queues(samples, &RANKED_QUEUE_IDS)
}

pub(crate) fn performance_for_queues(
    samples: &[PerformanceSample],
    queues: &[i64],
) -> RecentPerformanceStats {
    let mut eligible: Vec<PerformanceSample> = samples.to_vec();
    eligible.sort_by(|left, right| {
        right
            .game_creation
            .unwrap_or(0)
            .cmp(&left.game_creation.unwrap_or(0))
    });
    let selected: Vec<PerformanceSample> = eligible
        .into_iter()
        .take(OVERVIEW_LOOKBACK)
        .filter(PerformanceSample::has_complete_basics)
        .filter(|sample| sample.queue_id.is_some_and(|queue| queues.contains(&queue)))
        .filter(|sample| !sample.is_remake())
        .take(RANKED_OVERVIEW_SAMPLE_LIMIT)
        .collect();
    let sample_count = selected.len();
    if sample_count == 0 {
        return RecentPerformanceStats::default();
    }

    let mut wins = 0usize;
    let mut kills = 0i64;
    let mut deaths = 0i64;
    let mut assists = 0i64;
    for sample in &selected {
        wins += usize::from(sample.win.unwrap_or(false));
        kills += sample.kills.unwrap_or(0);
        deaths += sample.deaths.unwrap_or(0);
        assists += sample.assists.unwrap_or(0);
    }
    let n = sample_count as f64;
    let kda = Some(if deaths > 0 {
        (kills + assists) as f64 / deaths as f64
    } else {
        (kills + assists) as f64
    });
    let average_damage = known_average(&selected, |sample| sample.damage_to_champions);
    let average_gold = known_average(&selected, |sample| sample.gold_earned);
    let average_participation = if selected.iter().all(|sample| sample.team_kills.is_some()) {
        let mut valid = true;
        let total: f64 = selected
            .iter()
            .map(|sample| {
                let team_kills = sample.team_kills.unwrap_or(0);
                if team_kills <= 0 {
                    return 0.0;
                }
                let involvement = sample.kills.unwrap_or(0) + sample.assists.unwrap_or(0);
                // 参团分子不可能大于全队击杀；超过说明 teamKills 来源不完整（如只有本人摘要），
                // 不把它当真实数据展示（旧版详情同样拒绝 > teamKills 的值）。
                if involvement > team_kills {
                    valid = false;
                }
                involvement as f64 / team_kills as f64
            })
            .sum();
        valid.then_some(total / n * 100.0)
    } else {
        None
    };
    RecentPerformanceStats {
        sample_count,
        kda,
        win_rate: Some(wins as f64 / n * 100.0),
        average_damage,
        average_gold,
        average_participation,
    }
}

fn known_average(
    samples: &[PerformanceSample],
    read: impl Fn(&PerformanceSample) -> Option<i64>,
) -> Option<f64> {
    let mut total = 0i64;
    for sample in samples {
        total = total.checked_add(read(sample)?)?;
    }
    Some(total as f64 / samples.len() as f64)
}

fn js_round(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn trim_decimal(value: f64) -> String {
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

fn compact_number(value: f64) -> String {
    if value >= 1_000_000.0 {
        format!("{}m", trim_decimal(value / 1_000_000.0))
    } else if value >= 1000.0 {
        format!("{}k", trim_decimal(value / 1000.0))
    } else {
        js_round(value).to_string()
    }
}

/// 旧版 formatOptionalDecimal / formatOptionalCompactNumber / formatOptionalPercent。
pub fn performance_stat_values(stats: &RecentPerformanceStats) -> [(&'static str, String); 5] {
    [
        (
            "KDA",
            stats
                .kda
                .map(|value| format!("{value:.1}"))
                .unwrap_or_else(|| "--".to_owned()),
        ),
        (
            "胜率",
            stats
                .win_rate
                .map(|value| format!("{}%", js_round(value)))
                .unwrap_or_else(|| "--".to_owned()),
        ),
        (
            "伤害",
            stats
                .average_damage
                .map(compact_number)
                .unwrap_or_else(|| "--".to_owned()),
        ),
        (
            "金币",
            stats
                .average_gold
                .map(compact_number)
                .unwrap_or_else(|| "--".to_owned()),
        ),
        (
            "参团",
            stats
                .average_participation
                .map(|value| format!("{}%", js_round(value)))
                .unwrap_or_else(|| "--".to_owned()),
        ),
    ]
}

pub fn cache_path() -> PathBuf {
    crate::settings_store::ui_data_root().join("match-history.sqlite3")
}

pub fn spawn(ctx: egui::Context) -> (Sender<Request>, Receiver<Event>) {
    let (requests, incoming) = mpsc::channel();
    let (outgoing, events) = mpsc::channel();
    let cache = cache_path();
    std::thread::Builder::new()
        .name("rp-match-history".to_owned())
        .spawn(move || {
            for request in incoming {
                let event = match request {
                    Request::Load {
                        ticket,
                        summoner,
                        reason,
                    } => {
                        let refresh = match (reason, summoner.as_ref()) {
                            (
                                LoadReason::FirstSync | LoadReason::Manual | LoadReason::Postgame,
                                Some(account),
                            ) => Some(sync_recent(&cache, &account.puuid, reason)),
                            _ => None,
                        };
                        let data = load_history(&cache, summoner);
                        Event::Loaded {
                            ticket,
                            data,
                            reason,
                            refresh,
                        }
                    }
                    Request::Detail {
                        key,
                        region,
                        connected_puuid,
                    } => {
                        let result =
                            fetch_detail(&cache, &connected_puuid, &key, &region).map(Box::new);
                        Event::Detail { key, result }
                    }
                };
                if outgoing.send(event).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        })
        .expect("启动战绩工作线程失败");
    (requests, events)
}

fn verified_client(expected_puuid: &str) -> Result<(LcuSidecar, rp_client::SummonerBrief), String> {
    let client = LcuSidecar::connect().ok_or_else(|| QueryError::NotConnected.to_string())?;
    let account = client
        .current_summoner()
        .map_err(|error| error.to_string())?;
    if account.puuid != expected_puuid {
        return Err("游戏账号已切换，请刷新后重试".to_owned());
    }
    Ok((client, account))
}

pub fn needs_first_sync(load: &MatchesLoad, connected: &str) -> bool {
    matches!(load, MatchesLoad::Ready(data) if data.matches.is_empty()
        && !connected.is_empty()
        && data.account.as_ref().is_some_and(|a| a.puuid == connected))
}

fn batch_rows(
    games: Vec<String>,
    puuid: &str,
    finished: Option<i64>,
) -> Option<Vec<(MatchRecordRow, String)>> {
    if games.is_empty() {
        return None;
    }
    let rows: Vec<_> = games
        .into_iter()
        .map(|raw| {
            let row = history_row(&raw, puuid)?;
            Some((row, raw))
        })
        .collect::<Option<_>>()?;
    if finished.is_some() && finished_match(finished, &rows).is_none() {
        return None;
    }
    Some(rows)
}

fn sync_recent(
    path: &std::path::Path,
    puuid: &str,
    reason: LoadReason,
) -> Result<SyncedHistory, String> {
    let (client, profile) = verified_client(puuid)?;
    let finished_id = if reason == LoadReason::Postgame {
        client.postgame_id().ok().flatten()
    } else {
        None
    };
    let account = account_row(
        profile.puuid,
        profile.game_name,
        profile.tag_line,
        profile.level,
        profile.profile_icon_id,
    );
    // Keep single-player customs. Fall back as a whole if the batch is
    // incomplete, belongs to another player or lags the postgame session.
    let rows = if let Some(rows) = client
        .recent_scoreboards(puuid, OVERVIEW_LOOKBACK)
        .ok()
        .and_then(|games| batch_rows(games, puuid, finished_id))
    {
        rows
    } else {
        let games = client
            .recent_history(puuid, OVERVIEW_LOOKBACK)
            .map_err(|error| error.to_string())?;
        let rows = games
            .iter()
            .filter_map(|game| {
                let raw = game.to_string();
                let row = history_row(&raw, puuid)?;
                Some((row, raw))
            })
            .collect::<Vec<_>>();
        if rows.is_empty() && !games.is_empty() {
            return Err("游戏客户端返回的战绩无法解析".to_owned());
        }
        rows
    };
    MatchCache::open(path)
        .and_then(|mut cache| cache.save_recent(&account, &rows, RECENT_LIMIT))
        .map_err(|error| format!("保存新版战绩缓存失败：{error}"))?;
    Ok(SyncedHistory {
        count: rows.len(),
        finished_match: finished_match(finished_id, &rows),
        postgame_id: finished_id,
    })
}

fn finished_match(id: Option<i64>, rows: &[(MatchRecordRow, String)]) -> Option<DetailKey> {
    let id = id?.to_string();
    rows.iter()
        .find(|(row, _)| row.match_id == id)
        .map(|(row, _)| DetailKey::from(row))
}

fn fetch_detail(
    path: &std::path::Path,
    connected: &str,
    key: &DetailKey,
    region: &str,
) -> Result<MatchDetail, String> {
    let game_id = key
        .match_id
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(|| "该场对局缺少游戏客户端可用的编号".to_owned())?;
    let (client, _) = verified_client(connected)?;
    let cache = MatchCache::open(path).map_err(|error| error.to_string())?;
    let save = |raw: String| {
        cache
            .save_detail(&key.puuid, &key.match_id, &raw)
            .map_err(|error| error.to_string())
    };
    let sgp_error = match client.sgp_game_detail(game_id, region).and_then(save) {
        Ok(detail) => {
            crate::logs::log(format!(
                "完整对局读取成功：SGP，对局 {game_id}，{} 名玩家",
                detail.participants.len()
            ));
            return Ok(detail);
        }
        Err(error) => error,
    };
    client
        .game_detail(game_id)
        .map_err(|error| match error {
            QueryError::NotFound => "游戏客户端没有这场对局的完整详情".to_owned(),
            error => error.to_string(),
        })
        .and_then(save)
        .map_err(|lcu_error| format!("SGP：{sgp_error}；LCU：{lcu_error}"))
}

fn load_history(path: &std::path::Path, summoner: Option<SummonerInfo>) -> MatchesLoad {
    let cached = MatchCache::open_readonly(path).ok().and_then(|cache| {
        cache
            .recent(summoner.as_ref().map(|s| s.puuid.as_str()), RECENT_LIMIT)
            .ok()
            .flatten()
    });
    let puuid = summoner
        .as_ref()
        .map(|s| s.puuid.as_str())
        .or_else(|| cached.as_ref().map(|cached| cached.account.puuid.as_str()));
    let local = legacy_matches::load_for_account(puuid);
    merge_history(local, cached, summoner)
}

fn merge_history(
    local: MatchesLoad,
    cached: Option<CachedMatches>,
    summoner: Option<SummonerInfo>,
) -> MatchesLoad {
    if cached.is_none() && summoner.is_none() {
        return local;
    }
    let mut data = match local {
        MatchesLoad::Ready(data) => data,
        MatchesLoad::Failed(error)
            if cached.is_none() && error.kind != MatchesErrorKind::MissingDatabase =>
        {
            return MatchesLoad::Failed(error);
        }
        _ => Box::new(MatchesData {
            source_path: PathBuf::new(),
            copy_path: PathBuf::new(),
            accounts: Vec::new(),
            account: None,
            matches: Vec::new(),
            total_rows: 0,
            db_bytes: 0,
            wal_bytes: 0,
            loaded_at_unix_ms: rp_core::now_unix_ms(),
            warnings: Vec::new(),
        }),
    };
    if let Some(cached) = cached {
        if data.account.is_none() {
            data.account = Some(cached.account);
        }
        let mut known: HashSet<String> = data
            .matches
            .iter()
            .map(|row| row.match_id.clone())
            .collect();
        let queue_names: HashMap<_, _> = data
            .matches
            .iter()
            .filter_map(|row| Some((row.queue_id?, row.queue_name.as_ref()?.clone())))
            .collect();
        data.matches
            .extend(cached.rows.into_iter().filter_map(|mut row| {
                if !known.insert(row.match_id.clone()) {
                    return None;
                }
                if let Some(id) = row.queue_id {
                    if row
                        .queue_name
                        .as_deref()
                        .is_none_or(|name| name.trim().is_empty())
                    {
                        row.queue_name = Some(
                            queue_names
                                .get(&id)
                                .filter(|name| !name.trim().is_empty())
                                .cloned()
                                .unwrap_or_else(|| legacy_matches::queue_label(&row)),
                        );
                    }
                }
                Some(row)
            }));
        data.matches.sort_by(|a, b| {
            b.game_creation
                .cmp(&a.game_creation)
                .then_with(|| b.id.cmp(&a.id))
        });
        data.total_rows = data.total_rows.max(data.matches.len() as u64);
        data.matches.truncate(RECENT_LIMIT);
    }
    if let Some(account) = summoner {
        if data.account.is_none() {
            data.account = Some(account_row(
                account.puuid,
                account.game_name,
                account.tag_line,
                account.level,
                account.profile_icon_id,
            ));
        }
    }
    MatchesLoad::Ready(data)
}

fn account_row(
    puuid: String,
    game_name: String,
    tag_line: String,
    level: u32,
    profile_icon: u32,
) -> AccountRow {
    let display_name = if tag_line.is_empty() {
        game_name.clone()
    } else {
        format!("{game_name}#{tag_line}")
    };
    AccountRow {
        id: 0,
        region: String::new(),
        puuid,
        game_name: Some(game_name),
        tag_line: Some(tag_line),
        summoner_name: None,
        display_name: Some(display_name),
        profile_icon_id: Some(i64::from(profile_icon)),
        summoner_level: Some(i64::from(level)),
        last_selected: 1,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn history_row(raw: &str, puuid: &str) -> Option<MatchRecordRow> {
    let game = parse_match_detail_json(raw, None, MatchDetailSource::MatchSummary)?;
    let id = game.game_id.filter(|id| *id > 0)?;
    let player = game
        .participants
        .iter()
        .find(|player| player.puuid.as_deref() == Some(puuid))
        .or_else(|| match game.participants.as_slice() {
            [player] if player.puuid.is_none() => Some(player),
            _ => None,
        })?;
    // 只有摘要里带同队多名 participant 时，teams[].kills 才是全队击杀；
    // 只有本人 participant 的 LCU product 不能拿本人击杀充当 teamKills。
    let team_kills = game
        .teams
        .iter()
        .find(|team| team.team_id == player.team_id)
        .filter(|team| team.participant_ids.len() > 1)
        .and_then(|team| team.kills);
    Some(MatchRecordRow {
        id,
        region: String::new(),
        match_id: game.match_id,
        account_puuid: puuid.to_owned(),
        queue_id: game.queue_id,
        queue_name: game.queue_name,
        game_mode: game.game_mode,
        game_version: game.game_version,
        game_creation: game.game_creation_ms,
        game_duration: game.duration_secs,
        champion_id: player.champion_id,
        win: player.win.map(i64::from),
        kills: player.kills,
        deaths: player.deaths,
        assists: player.assists,
        lane: player.lane.clone(),
        role: player.role.clone(),
        fetched_at: String::new(),
        updated_at: String::new(),
        gold_earned: player.gold_earned,
        total_damage_dealt_to_champions: player.damage_to_champions,
        team_kills,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_matches::MatchesError;

    #[test]
    #[ignore = "requires a connected League client and multiplayer history"]
    fn live_initial_history_uses_isolated_cache() {
        let client = LcuSidecar::connect().unwrap();
        let user = client.current_summoner().unwrap().puuid;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let synced = sync_recent(&path, &user, LoadReason::FirstSync).unwrap();
        let cache = MatchCache::open_readonly(&path).unwrap();
        let rows = cache
            .recent(Some(&user), OVERVIEW_LOOKBACK)
            .unwrap()
            .unwrap()
            .rows;
        assert_eq!(rows.len(), synced.count);
        let mut full = 0;
        for row in &rows {
            assert_eq!(row.account_puuid, user);
            let detail = cache.detail(&user, &row.match_id).unwrap().unwrap();
            if crate::data::complete_scoreboard(&detail, &user) {
                full += 1;
            }
        }
        println!("first sync rows={}, complete={full}", rows.len());
        assert!(full > 0);
    }

    #[test]
    fn unreadable_legacy_history_is_distinct_from_a_first_run() {
        let account = SummonerInfo {
            puuid: "p1".to_owned(),
            ..Default::default()
        };
        let legacy_error = |kind| {
            MatchesLoad::Failed(MatchesError {
                kind,
                message: "legacy database unavailable".to_owned(),
                source_path: PathBuf::from("legacy.db"),
            })
        };

        let unreadable = merge_history(
            legacy_error(MatchesErrorKind::OpenFailed),
            None,
            Some(account.clone()),
        );
        assert!(
            matches!(unreadable, MatchesLoad::Failed(error) if error.kind == MatchesErrorKind::OpenFailed)
        );

        let first_run = merge_history(
            legacy_error(MatchesErrorKind::MissingDatabase),
            None,
            Some(account),
        );
        assert!(needs_first_sync(&first_run, "p1"));
        assert!(!needs_first_sync(&first_run, "p2"));
        assert!(!needs_first_sync(&MatchesLoad::Loading, "p1"));
        let MatchesLoad::Ready(data) = first_run else {
            panic!("expected empty history for a newly connected account");
        };
        assert!(data.matches.is_empty());
        assert_eq!(data.account.unwrap().puuid, "p1");
    }

    #[test]
    fn reads_client_history_for_the_requested_player() {
        let history: serde_json::Value =
            serde_json::from_str(include_str!("../../rp-client/fixtures/match_history.json"))
                .unwrap();
        let raw = history["games"]["games"][0].to_string();
        let row = history_row(&raw, "00000000-0000-0000-0000-00000000aaaa").unwrap();
        assert_eq!(row.match_id, "9000000201");
        assert_eq!(row.game_creation, Some(1_796_042_531_177));
        assert_eq!(row.champion_id, Some(12));
        assert_eq!(row.kills, Some(12));
        assert_eq!(row.deaths, Some(21));
        assert_eq!(row.assists, Some(27));
        assert!(history_row(&raw, "different-account").is_none());
        let user = "00000000-0000-0000-0000-00000000aaaa";
        assert!(batch_rows(vec![], user, None).is_none());
        assert!(batch_rows(vec![raw.clone()], "different-account", None).is_none());
        assert!(batch_rows(vec![raw.clone()], user, Some(9)).is_none());
        assert!(batch_rows(vec![raw.clone(), "{}".into()], user, None).is_none());
        assert_eq!(
            batch_rows(vec![raw], user, Some(9000000201)).unwrap().len(),
            1
        );
    }

    #[test]
    fn postgame_waits_until_the_finished_game_is_in_fresh_history() {
        let raw = r#"{"gameId":1,"participants":[{"championId":103}]}"#;
        let rows = [(history_row(raw, "p1").unwrap(), raw.to_owned())];
        assert_eq!(finished_match(None, &rows), None);
        assert_eq!(finished_match(Some(2), &rows), None);
        assert_eq!(
            finished_match(Some(1), &rows),
            Some(DetailKey::from(&rows[0].0))
        );
    }

    #[test]
    fn merge_keeps_legacy_metadata_and_filters_live_rows_under_the_same_queue() {
        let account = account_row("p1".to_owned(), "player".to_owned(), String::new(), 1, 0);
        let mut old = history_row(r#"{"gameId":1,"queueId":420,"gameCreation":1795879724000,"participants":[{"championId":103}]}"#, "p1").unwrap();
        old.queue_name = Some("单排/双排".to_owned());
        let local = merge_history(
            MatchesLoad::Loading,
            Some(CachedMatches {
                account: account.clone(),
                rows: vec![old.clone()],
            }),
            None,
        );
        let live = history_row(r#"{"gameId":2,"queueId":420,"gameCreation":1795879724284,"participants":[{"championId":1}]}"#, "p1").unwrap();
        let mut duplicate = old.clone();
        duplicate.champion_id = Some(999);
        let merged = merge_history(
            local,
            Some(CachedMatches {
                account,
                rows: vec![duplicate, live],
            }),
            None,
        );
        assert!(!needs_first_sync(&merged, "p1"));
        let MatchesLoad::Ready(data) = merged else {
            panic!("expected merged history")
        };
        assert_eq!(data.matches.len(), 2);
        assert_eq!(data.matches[0].match_id, "2");
        assert_eq!(data.matches[0].queue_name, old.queue_name);
        assert_eq!(data.matches[1], old);
    }

    fn sample(
        game_id: i64,
        queue_id: i64,
        game_creation: i64,
        duration: i64,
        kills: i64,
        deaths: i64,
        assists: i64,
        win: bool,
    ) -> PerformanceSample {
        PerformanceSample {
            queue_id: Some(queue_id),
            game_creation: Some(game_creation),
            game_duration: Some(duration),
            win: Some(win),
            kills: Some(kills),
            deaths: Some(deaths),
            assists: Some(assists),
            gold_earned: Some(1000 + game_id * 100),
            damage_to_champions: Some(2000 + game_id * 100),
            team_kills: Some(20),
        }
    }

    #[test]
    fn overview_limits_history_before_filtering_queue_and_incomplete_rows() {
        let mut rows: Vec<_> = (1..=51)
            .map(|id| sample(id, if id == 1 { 420 } else { 450 }, id, 1200, 2, 1, 3, true))
            .collect();
        rows[50].kills = None;
        assert_eq!(recent_performance_stats(&rows).sample_count, 0);
        rows.pop();
        assert_eq!(recent_performance_stats(&rows).sample_count, 1);
    }

    #[test]
    fn profile_stats_use_only_recent_ranked_non_remake_matches() {
        let mut matches = Vec::new();
        for id in 1..=60 {
            // 最近 50 场里：41..60 是排位；37..38 是 remake；其余为海斗。
            let (queue, duration) = if (41..=60).contains(&id) {
                (if id % 2 == 0 { 420 } else { 440 }, 1200)
            } else if (37..=38).contains(&id) {
                (420, 180)
            } else {
                (2400, 1200)
            };
            matches.push(sample(id, queue, id, duration, 1, 1, 1, true));
        }
        // 更早的排位不进入最近 20 场样本（用夸张值确保不会混入）。
        for id in -4..=0 {
            matches.push(sample(id, 420, id, 1200, 99, 0, 99, true));
        }
        let stats = recent_performance_stats(&matches);
        assert_eq!(stats.sample_count, 20);
        assert_eq!(stats.kda, Some(2.0));
        assert_eq!(stats.win_rate, Some(100.0));
        // 样本是 41..60：金币=1000+100*id，伤害=2000+100*id 的均值。
        assert_eq!(stats.average_gold, Some(6050.0));
        assert_eq!(stats.average_damage, Some(7050.0));
        assert!((stats.average_participation.unwrap() - 10.0).abs() < 1e-9);
    }

    #[test]
    fn profile_stats_use_total_kda_participation_and_zero_kill_edges() {
        let mut matches = vec![
            sample(3, 420, 3, 1200, 0, 0, 10, true),
            sample(2, 440, 2, 1200, 5, 0, 5, false),
            sample(1, 420, 1, 1200, 2, 7, 3, true),
        ];
        matches[1].team_kills = Some(10);
        matches[2].team_kills = Some(0);
        let stats = recent_performance_stats(&matches);
        assert_eq!(stats.sample_count, 3);
        assert_eq!(stats.kda, Some(25.0 / 7.0));
        assert!((stats.win_rate.unwrap() - 200.0 / 3.0).abs() < 1e-9);
        assert_eq!(stats.average_gold, Some(1200.0));
        assert_eq!(stats.average_damage, Some(2200.0));
        // 参团率逐场 (k+a)/teamKills：0.5 + 1.0 + 0（teamKills=0 记 0）→ 50%。
        assert_eq!(stats.average_participation, Some(50.0));
        let values = performance_stat_values(&stats);
        assert_eq!(values[0], ("KDA", "3.6".to_owned()));
        assert_eq!(values[1], ("胜率", "67%".to_owned()));
        assert_eq!(values[2], ("伤害", "2.2k".to_owned()));
        assert_eq!(values[3], ("金币", "1.2k".to_owned()));
        assert_eq!(values[4], ("参团", "50%".to_owned()));

        // 全零击杀不是缺值：KDA=0.0、胜率=0%、参团=0%，都按真实 0 展示而不是 --。
        let zero_kills = vec![
            sample(2, 420, 2, 1200, 0, 0, 0, false),
            sample(1, 420, 1, 1200, 0, 2, 0, false),
        ];
        let stats = recent_performance_stats(&zero_kills);
        assert_eq!(stats.kda, Some(0.0));
        assert_eq!(stats.win_rate, Some(0.0));
        assert_eq!(stats.average_participation, Some(0.0));
        let values = performance_stat_values(&stats);
        assert_eq!(values[0], ("KDA", "0.0".to_owned()));
        assert_eq!(values[1], ("胜率", "0%".to_owned()));
        assert_eq!(values[4], ("参团", "0%".to_owned()));
    }

    #[test]
    fn profile_stats_keep_missing_metrics_as_none_instead_of_zero() {
        let mut matches = vec![
            sample(3, 420, 3, 1200, 4, 2, 6, true),
            sample(2, 420, 2, 1200, 1, 3, 5, false),
        ];
        // 任一伤害缺值：伤害整体 --，不把缺项按 0 摊薄；其余指标仍按现有值计算。
        matches[0].damage_to_champions = None;
        matches[1].win = None; // 基础字段不完整的对局先被剔除。
        let stats = recent_performance_stats(&matches);
        assert_eq!(stats.sample_count, 1);
        assert_eq!(stats.kda, Some(5.0));
        assert_eq!(stats.win_rate, Some(100.0));
        assert_eq!(stats.average_damage, None);
        assert_eq!(stats.average_gold, Some(1300.0));
        assert_eq!(stats.average_participation, Some(50.0));
        let values = performance_stat_values(&stats);
        assert_eq!(values[2], ("伤害", "--".to_owned()));

        // 查询摘要没有 teamKills：参团 --，但不能连带伤害/金币。
        for match_sample in &mut matches {
            match_sample.team_kills = None;
        }
        let stats = recent_performance_stats(&matches);
        assert_eq!(stats.sample_count, 1);
        assert_eq!(stats.average_participation, None);
        assert_eq!(
            performance_stat_values(&stats)[4],
            ("参团", "--".to_owned())
        );

        // 异常的 teamKills（小于本人击杀+助攻）同样按不可信处理，不显示 >100%。
        let mut broken = vec![sample(2, 420, 2, 1200, 20, 3, 10, true)];
        broken[0].team_kills = Some(20);
        let stats = recent_performance_stats(&broken);
        assert_eq!(stats.average_participation, None);
        assert_eq!(
            performance_stat_values(&stats)[4],
            ("参团", "--".to_owned())
        );
    }

    #[test]
    fn profile_stats_compact_formatting_matches_legacy_helpers() {
        let values = performance_stat_values(&RecentPerformanceStats {
            sample_count: 20,
            kda: Some(4.0),
            win_rate: Some(12.5),
            average_damage: Some(1_250_000.21),
            average_gold: Some(1234.0),
            average_participation: Some(33.5),
        });
        assert_eq!(values[0], ("KDA", "4.0".to_owned()));
        assert_eq!(values[1], ("胜率", "13%".to_owned()));
        assert_eq!(values[2], ("伤害", "1.3m".to_owned()));
        assert_eq!(values[3], ("金币", "1.2k".to_owned()));
        assert_eq!(values[4], ("参团", "34%".to_owned()));

        let round = performance_stat_values(&RecentPerformanceStats {
            sample_count: 1,
            kda: Some(0.0),
            win_rate: Some(0.0),
            average_damage: Some(999.6),
            average_gold: Some(1_000_000.0),
            average_participation: Some(99.5),
        });
        assert_eq!(round[0], ("KDA", "0.0".to_owned()));
        assert_eq!(round[1], ("胜率", "0%".to_owned()));
        assert_eq!(round[2], ("伤害", "1000".to_owned()));
        assert_eq!(round[3], ("金币", "1m".to_owned()));
        assert_eq!(round[4], ("参团", "100%".to_owned()));

        let empty = performance_stat_values(&RecentPerformanceStats::default());
        assert!(empty.iter().all(|(_, value)| value == "--"));
    }

    #[test]
    fn profile_stats_are_empty_without_samples() {
        assert_eq!(
            recent_performance_stats(&[]),
            RecentPerformanceStats::default()
        );
        let only_aram = vec![sample(1, 2400, 1, 1200, 3, 2, 4, true)];
        assert_eq!(
            recent_performance_stats(&only_aram),
            RecentPerformanceStats::default()
        );
    }
}
