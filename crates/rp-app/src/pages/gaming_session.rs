//! 对战信息页的非 AI 会话状态机（对照旧版 GamingView.vue + gamingSessionFlow.ts + 旧后端 SessionAnalysisService 的非 AI 部分）。
//!
//! 分工：
//! - 本模块只做「阶段 -> 队伍来源 -> 后台抓取 -> 队伍/空态」的状态机与纯数据装配，不直接画 UI；
//! - LCU 访问全部经 rp-client::sidecar（gameflow session / lobby / champ-select / 玩家资料/段位）；
//! - 选人阶段复用 watcher 已发布的 snapshot.champ_select，不再重复请求选人会话；
//! - 玩家资料按 puuid/summonerId 双键缓存并跨阶段复用；同一时刻最多一个在途请求（in-flight 去重）；
//! - 旧版阶段规则：刷新阶段 ChampSelect/GameStart/InProgress；大厅显示 Lobby/Matchmaking/ReadyCheck；
//!   清空阶段 Lobby/Matchmaking/ReadyCheck/None/EndOfGame/WaitingForStats；Reconnect 不保留队伍；
//! - 旧版重试/暂停：缺失敌方数据 3s 重试（最多 3 次）；会话连续失败 10 次暂停 15s 后自动恢复。

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use rp_client::sidecar::{GameflowSession, LcuSidecar, LobbyInfo, SummonerBrief};
use rp_core::champ_select::{ChampSelectPlayer, ChampSelectSnapshot};
use rp_core::client::{ClientSnapshot, RankedInfo};
use rp_core::game::GameflowPhase;

use super::tags::{
    compute_scout_metrics, evaluate_user_tags, pre_group_markers, scout_from_history,
    scout_status_from_error, PreGroup, ScoutData, ScoutGame, ScoutMetrics, ScoutStatus, TagChip,
    PRE_GROUP_LOOKBACK_CAP, SCOUT_LOOKBACK_LIMIT,
};

/// 旧版 15s 兜底轮询。
const SESSION_POLL_INTERVAL: Duration = Duration::from_secs(15);
/// 旧版 checkAndRetryFetch：缺敌方数据 3s 后重试，最多 3 次。
const ENEMY_RETRY_DELAY: Duration = Duration::from_secs(3);
const MAX_RETRIES: u32 = 3;
/// 旧版 maxFailCount=10，连续失败后暂停 15s 自动恢复。
const MAX_FAIL_COUNT: u32 = 10;
const PAUSE_DURATION: Duration = Duration::from_secs(15);
/// 旧版选人资料补全失败 20s 后重试。
const PROFILE_RETRY_DELAY: Duration = Duration::from_secs(20);

/// 队伍数据来源（与旧版阶段集合对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum TeamSource {
    #[default]
    None,
    ChampSelect,
    Lobby,
    Game,
}

pub(crate) fn team_source(phase: &GameflowPhase) -> TeamSource {
    match phase {
        GameflowPhase::ChampSelect => TeamSource::ChampSelect,
        GameflowPhase::Lobby | GameflowPhase::Matchmaking | GameflowPhase::ReadyCheck => {
            TeamSource::Lobby
        }
        GameflowPhase::GameStart | GameflowPhase::InProgress => TeamSource::Game,
        // Reconnect 旧版不保留队伍（轮询返回空会话）；结算/空闲/异常阶段同样清空。
        _ => TeamSource::None,
    }
}

/// 旧版刷新阶段：ChampSelect / GameStart / InProgress。
#[cfg(test)]
pub(crate) fn is_refresh_phase(phase: &GameflowPhase) -> bool {
    matches!(
        phase,
        GameflowPhase::ChampSelect | GameflowPhase::GameStart | GameflowPhase::InProgress
    )
}

/// 旧版清空阶段：Lobby / Matchmaking / ReadyCheck / None / EndOfGame / WaitingForStats。
#[cfg(test)]
pub(crate) fn is_session_clear_phase(phase: &GameflowPhase) -> bool {
    matches!(
        phase,
        GameflowPhase::Lobby
            | GameflowPhase::Matchmaking
            | GameflowPhase::ReadyCheck
            | GameflowPhase::None
            | GameflowPhase::EndOfGame
            | GameflowPhase::WaitingForStats
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Account {
    pub port: Option<u16>,
    pub puuid: String,
    pub summoner_id: u64,
}

impl Account {
    fn from_snapshot(snapshot: &ClientSnapshot) -> Option<Self> {
        if !snapshot.state.is_connected() {
            return None;
        }
        let summoner = snapshot.summoner.as_ref()?;
        let puuid = summoner.puuid.trim().to_owned();
        if puuid.is_empty() && summoner.summoner_id == 0 {
            return None;
        }
        Some(Self {
            port: snapshot.port,
            puuid,
            summoner_id: summoner.summoner_id,
        })
    }
}

fn account_changed(current: &Option<Account>, next: &Option<Account>) -> bool {
    match (current, next) {
        (Some(a), Some(b)) => {
            a.port != b.port || a.puuid != b.puuid || a.summoner_id != b.summoner_id
        }
        (None, None) => false,
        _ => true,
    }
}

/// 玩家资料缓存（非 AI：只来自 LCU 资料/段位接口）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct CachedProfile {
    pub puuid: String,
    pub summoner_id: u64,
    pub game_name: String,
    pub tag_line: String,
    pub level: u32,
    pub ranked: Vec<RankedInfo>,
    /// 非 AI 侦察样本（近期战绩指标/标签/开黑判定）。
    pub scout: ScoutData,
}

impl CachedProfile {
    fn from_brief(brief: SummonerBrief, ranked: Vec<RankedInfo>) -> Self {
        Self {
            puuid: brief.puuid,
            summoner_id: brief.summoner_id,
            game_name: brief.game_name,
            tag_line: brief.tag_line,
            level: brief.level,
            ranked,
            scout: ScoutData::default(),
        }
    }

    /// 与旧版 ChampSelectPlayerInfo::display_name 一致：gameName#tagLine；缺失回退。
    pub(crate) fn display_name(&self) -> String {
        if self.game_name.is_empty() {
            if self.summoner_id != 0 {
                format!("召唤师 #{}", self.summoner_id)
            } else {
                "未知玩家".to_owned()
            }
        } else if self.tag_line.is_empty() {
            self.game_name.clone()
        } else {
            format!("{}#{}", self.game_name, self.tag_line)
        }
    }
}

fn key_for_puuid(puuid: &str) -> Option<String> {
    let puuid = puuid.trim();
    (!puuid.is_empty()).then(|| format!("p:{puuid}"))
}

fn key_for_summoner(summoner_id: u64) -> Option<String> {
    (summoner_id != 0).then(|| format!("s:{summoner_id}"))
}

fn lookup_profile<'a>(
    profiles: &'a HashMap<String, CachedProfile>,
    puuid: &str,
    summoner_id: u64,
) -> Option<&'a CachedProfile> {
    key_for_puuid(puuid)
        .and_then(|key| profiles.get(&key))
        .or_else(|| key_for_summoner(summoner_id).and_then(|key| profiles.get(&key)))
}

fn insert_profile(profiles: &mut HashMap<String, CachedProfile>, profile: CachedProfile) {
    if let Some(key) = key_for_puuid(&profile.puuid) {
        profiles.insert(key, profile.clone());
    }
    if let Some(key) = key_for_summoner(profile.summoner_id) {
        profiles.insert(key, profile);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlayerRef {
    puuid: String,
    summoner_id: u64,
}

impl PlayerRef {
    fn new(puuid: &str, summoner_id: u64) -> Option<Self> {
        let puuid = puuid.trim().to_owned();
        if puuid.is_empty() && summoner_id == 0 {
            None
        } else {
            Some(Self { puuid, summoner_id })
        }
    }
}

fn ref_key(player: &PlayerRef) -> String {
    key_for_puuid(&player.puuid)
        .or_else(|| key_for_summoner(player.summoner_id))
        .unwrap_or_default()
}

fn missing_refs(refs: &[PlayerRef], profiles: &HashMap<String, CachedProfile>) -> Vec<PlayerRef> {
    let mut seen = HashSet::new();
    let mut missing = Vec::new();
    for player in refs {
        if lookup_profile(profiles, &player.puuid, player.summoner_id).is_some() {
            continue;
        }
        let key = ref_key(player);
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        missing.push(player.clone());
    }
    missing
}

/// 对局会话成员（gameData.teamOne/teamTwo；补全时 summonerId 可能来自选人会话）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct GameTeamMember {
    pub puuid: String,
    pub summoner_id: u64,
    pub champion_id: i32,
    pub position: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct GameFacts {
    pub game_id: Option<i64>,
    pub queue_id: Option<i32>,
    pub game_mode: Option<String>,
    pub team_one: Vec<GameTeamMember>,
    pub team_two: Vec<GameTeamMember>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RawFacts {
    Lobby(LobbyInfo),
    Game(GameFacts),
}

fn raw_complete(raw: &RawFacts) -> bool {
    match raw {
        RawFacts::Lobby(lobby) => !lobby.members.is_empty(),
        RawFacts::Game(facts) => !facts.team_one.is_empty() && !facts.team_two.is_empty(),
    }
}

fn game_member_from_champ_player(player: &ChampSelectPlayer) -> Option<GameTeamMember> {
    if player.summoner_id == 0 {
        return None;
    }
    Some(GameTeamMember {
        puuid: String::new(),
        summoner_id: player.summoner_id,
        champion_id: if player.champion_id > 0 {
            player.champion_id
        } else {
            player.champion_pick_intent
        },
        position: player.assigned_position.trim().to_owned(),
    })
}

/// 把 /lol-gameflow/v1/session 的双方队伍转成页面事实（保留 puuid/英雄/位置）。
pub(crate) fn game_facts_from_session(session: &GameflowSession) -> GameFacts {
    let convert = |players: &[rp_client::sidecar::GameSessionPlayer]| {
        players
            .iter()
            .map(|player| GameTeamMember {
                puuid: player.puuid.trim().to_owned(),
                summoner_id: 0,
                champion_id: if player.champion_id > 0 {
                    player.champion_id
                } else {
                    session.champion_for(&player.puuid)
                },
                position: player.position().to_owned(),
            })
            .collect()
    };
    GameFacts {
        game_id: session.game_id,
        queue_id: session.queue_id,
        game_mode: session.game_mode.clone(),
        team_one: convert(&session.team_one),
        team_two: convert(&session.team_two),
    }
}

/// 旧版 supplementFromChampSelect：对局会话缺整队时用选人会话补齐（只在缺队伍时调用）。
pub(crate) fn supplement_from_champ_select(session: &ChampSelectSnapshot, facts: &mut GameFacts) {
    if facts.team_one.is_empty() {
        facts.team_one = session
            .my_team
            .iter()
            .filter_map(game_member_from_champ_player)
            .collect();
    }
    if facts.team_two.is_empty() {
        facts.team_two = session
            .their_team
            .iter()
            .filter_map(game_member_from_champ_player)
            .collect();
    }
}

/// 旧版 ensureMyTeamIsTeamOne：自己在 teamTwo 时交换两队，保证左侧始终是我方。
pub(crate) fn ensure_my_team_first(facts: &mut GameFacts, account: &Account) {
    let mine = |member: &GameTeamMember| -> bool {
        (!account.puuid.is_empty() && member.puuid == account.puuid)
            || (account.summoner_id != 0 && member.summoner_id == account.summoner_id)
    };
    let in_one = facts.team_one.iter().any(mine);
    let in_two = facts.team_two.iter().any(mine);
    if !in_one && in_two {
        std::mem::swap(&mut facts.team_one, &mut facts.team_two);
    }
}

pub(crate) fn lobby_session_key(lobby: &LobbyInfo) -> String {
    let mut members: Vec<String> = lobby
        .members
        .iter()
        .map(|member| {
            key_for_puuid(&member.puuid)
                .or_else(|| key_for_summoner(member.summoner_id))
                .unwrap_or_default()
        })
        .collect();
    members.sort();
    format!(
        "lobby:{}:{}",
        lobby.queue_id.unwrap_or(0),
        members.join(",")
    )
}

pub(crate) fn game_session_key(facts: &GameFacts) -> String {
    let side = |team: &[GameTeamMember]| {
        let mut ids: Vec<String> = team
            .iter()
            .map(|member| {
                key_for_puuid(&member.puuid)
                    .or_else(|| key_for_summoner(member.summoner_id))
                    .unwrap_or_default()
            })
            .collect();
        ids.sort();
        ids.join(",")
    };
    format!(
        "game:{}:{}:{}:{}:{}",
        facts.game_id.unwrap_or(0),
        facts.queue_id.unwrap_or(0),
        facts.game_mode.as_deref().unwrap_or(""),
        side(&facts.team_one),
        side(&facts.team_two)
    )
}

/// 记录当前阶段需要补资料的玩家（选人快照 / 大厅成员 / 对局双方）。
fn refs_for_players(
    champion_select: Option<&ChampSelectSnapshot>,
    source: TeamSource,
    raw: Option<&RawFacts>,
) -> Vec<PlayerRef> {
    let mut refs = Vec::new();
    let mut push = |puuid: &str, summoner_id: u64| {
        if let Some(player) = PlayerRef::new(puuid, summoner_id) {
            refs.push(player);
        }
    };
    match source {
        TeamSource::ChampSelect => {
            if let Some(session) = champion_select {
                for player in session.my_team.iter().chain(session.their_team.iter()) {
                    push("", player.summoner_id);
                }
            }
        }
        TeamSource::Lobby => {
            if let Some(RawFacts::Lobby(lobby)) = raw {
                for member in &lobby.members {
                    push(&member.puuid, member.summoner_id);
                }
            }
        }
        TeamSource::Game => {
            if let Some(RawFacts::Game(facts)) = raw {
                for member in facts.team_one.iter().chain(facts.team_two.iter()) {
                    push(&member.puuid, member.summoner_id);
                }
            }
        }
        TeamSource::None => {}
    }
    refs
}

fn collect_profiles(
    sidecar: &LcuSidecar,
    refs: &[PlayerRef],
    known: &HashMap<String, CachedProfile>,
) -> (
    HashMap<String, CachedProfile>,
    HashMap<i64, HashMap<String, i32>>,
    bool,
) {
    let mut fetched = HashMap::new();
    let mut game_teams = HashMap::new();
    let mut attempted = false;
    for player in refs {
        if lookup_profile(known, &player.puuid, player.summoner_id).is_some() {
            continue;
        }
        attempted = true;
        let brief = if !player.puuid.is_empty() {
            sidecar.summoner_by_puuid(&player.puuid).ok()
        } else if player.summoner_id != 0 {
            sidecar.summoner_brief(player.summoner_id).ok()
        } else {
            None
        };
        let Some(brief) = brief else { continue };
        let ranked = sidecar.ranked(&brief.puuid).unwrap_or_default();
        let mut profile = CachedProfile::from_brief(brief, ranked);
        // 非 AI 本地样本：最多 50 场（LCU 分页）；失败映射为 PRIVATE/ERROR 空态。
        match sidecar.recent_history(&profile.puuid, SCOUT_LOOKBACK_LIMIT) {
            Ok(games) => {
                profile.scout = scout_from_history(&games);
            }
            Err(error) => {
                profile.scout = ScoutData {
                    status: scout_status_from_error(&error),
                    games: Vec::new(),
                };
            }
        }
        insert_profile(&mut fetched, profile);
    }
    // Index both cached and newly fetched profiles. Each profile is stored under
    // two keys, so count distinct PUUIDs, never map entries.
    if !fetched.is_empty() {
        let mut owners: HashMap<i64, HashSet<&str>> = HashMap::new();
        for profile in fetched
            .values()
            .chain(known.values())
            .filter(|p| !p.puuid.is_empty())
        {
            for game in profile
                .scout
                .games
                .iter()
                .filter(|g| matches!(g.queue_id, 420 | 440))
                .take(PRE_GROUP_LOOKBACK_CAP)
            {
                owners
                    .entry(game.game_id)
                    .or_default()
                    .insert(&profile.puuid);
            }
        }
        for (id, players) in owners {
            if players.len() < 2
                || !players
                    .iter()
                    .any(|p| lookup_profile(&fetched, p, 0).is_some())
            {
                continue;
            }
            if let Ok(teams) = sidecar.game_team_map(id) {
                if !teams.is_empty() {
                    game_teams.insert(id, teams);
                }
            }
        }
    }
    (fetched, game_teams, attempted)
}

fn run_lobby_job(
    sidecar: &LcuSidecar,
    known: &HashMap<String, CachedProfile>,
) -> Result<
    (
        RawFacts,
        HashMap<String, CachedProfile>,
        HashMap<i64, HashMap<String, i32>>,
        String,
        bool,
    ),
    String,
> {
    let lobby = sidecar
        .lobby()
        .map_err(|error| format!("大厅读取失败：{error}"))?;
    let refs: Vec<PlayerRef> = lobby
        .members
        .iter()
        .filter_map(|member| PlayerRef::new(&member.puuid, member.summoner_id))
        .collect();
    let (profiles, game_teams, _) = collect_profiles(sidecar, &refs, known);
    let complete = !lobby.members.is_empty();
    let key = lobby_session_key(&lobby);
    Ok((RawFacts::Lobby(lobby), profiles, game_teams, key, complete))
}

fn run_game_job(
    sidecar: &LcuSidecar,
    known: &HashMap<String, CachedProfile>,
    account: &Account,
) -> Result<
    (
        RawFacts,
        HashMap<String, CachedProfile>,
        HashMap<i64, HashMap<String, i32>>,
        String,
        bool,
    ),
    String,
> {
    let session = sidecar
        .gameflow_session()
        .map_err(|error| format!("对局会话读取失败：{error}"))?;
    let mut facts = game_facts_from_session(&session);
    if facts.team_one.is_empty() || facts.team_two.is_empty() {
        if let Ok(champ) = sidecar.champ_select_session() {
            supplement_from_champ_select(&champ, &mut facts);
        }
    }
    ensure_my_team_first(&mut facts, account);
    let complete = !facts.team_one.is_empty() && !facts.team_two.is_empty();
    let mut refs = Vec::new();
    for member in facts.team_one.iter().chain(facts.team_two.iter()) {
        if let Some(player) = PlayerRef::new(&member.puuid, member.summoner_id) {
            refs.push(player);
        }
    }
    let (profiles, game_teams, _) = collect_profiles(sidecar, &refs, known);
    let key = game_session_key(&facts);
    Ok((RawFacts::Game(facts), profiles, game_teams, key, complete))
}

fn run_profiles_job(
    sidecar: &LcuSidecar,
    refs: &[PlayerRef],
    known: &HashMap<String, CachedProfile>,
) -> (
    HashMap<String, CachedProfile>,
    HashMap<i64, HashMap<String, i32>>,
    Option<String>,
) {
    let (profiles, game_teams, attempted) = collect_profiles(sidecar, refs, known);
    let error = if attempted && profiles.is_empty() {
        Some("玩家资料读取失败".to_owned())
    } else {
        None
    };
    (profiles, game_teams, error)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JobKind {
    Profiles,
    Lobby,
    Game,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JobInput {
    Profiles(Vec<PlayerRef>),
    Lobby,
    Game,
}

#[derive(Debug, Clone)]
pub(crate) struct JobSpec {
    pub token: u64,
    pub epoch: u64,
    pub generation: u64,
    pub kind: JobKind,
    pub input: JobInput,
    pub known_profiles: HashMap<String, CachedProfile>,
    pub account: Account,
}

#[derive(Debug, Clone)]
pub(crate) struct JobOutcome {
    pub token: u64,
    pub epoch: u64,
    pub generation: u64,
    pub kind: JobKind,
    pub raw: Option<RawFacts>,
    pub profiles: HashMap<String, CachedProfile>,
    pub game_teams: HashMap<i64, HashMap<String, i32>>,
    pub session_key: String,
    pub complete: bool,
    pub error: Option<String>,
}

/// 后台线程执行一次抓取（唯一触碰 LCU 的地方；测试通过手动投递 JobOutcome 驱动同一状态机）。
pub(crate) fn run_job(job: &JobSpec) -> JobOutcome {
    let fail = |error: String| JobOutcome {
        token: job.token,
        epoch: job.epoch,
        generation: job.generation,
        kind: job.kind,
        raw: None,
        profiles: HashMap::new(),
        game_teams: HashMap::new(),
        session_key: String::new(),
        complete: false,
        error: Some(error),
    };
    let Some(sidecar) = LcuSidecar::connect() else {
        return fail("客户端未连接".to_owned());
    };
    match &job.input {
        JobInput::Profiles(refs) => {
            let (profiles, game_teams, error) =
                run_profiles_job(&sidecar, refs, &job.known_profiles);
            JobOutcome {
                token: job.token,
                epoch: job.epoch,
                generation: job.generation,
                kind: job.kind,
                raw: None,
                profiles,
                game_teams,
                session_key: String::new(),
                complete: false,
                error,
            }
        }
        JobInput::Lobby => match run_lobby_job(&sidecar, &job.known_profiles) {
            Ok((raw, profiles, game_teams, session_key, complete)) => JobOutcome {
                token: job.token,
                epoch: job.epoch,
                generation: job.generation,
                kind: job.kind,
                raw: Some(raw),
                profiles,
                game_teams,
                session_key,
                complete,
                error: None,
            },
            Err(error) => fail(error),
        },
        JobInput::Game => match run_game_job(&sidecar, &job.known_profiles, &job.account) {
            Ok((raw, profiles, game_teams, session_key, complete)) => JobOutcome {
                token: job.token,
                epoch: job.epoch,
                generation: job.generation,
                kind: job.kind,
                raw: Some(raw),
                profiles,
                game_teams,
                session_key,
                complete,
                error: None,
            },
            Err(error) => fail(error),
        },
    }
}

/// 一次对局页面上的玩家行（非 AI 字段）。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlayerRow {
    pub champion_id: Option<u64>,
    pub label: String,
    pub detail: String,
    pub pre_group: Option<PreGroup>,
    pub record_status: ScoutStatus,
    pub tags: Vec<TagChip>,
    pub metrics: Option<ScoutMetrics>,
}

struct RowSpec {
    puuid: String,
    summoner_id: u64,
    champion_id: i32,
    position: String,
    local_hint: bool,
    fallback_name: String,
}

fn non_empty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn build_row(
    spec: &RowSpec,
    profiles: &HashMap<String, CachedProfile>,
    account: &Account,
    queue_id: Option<i32>,
    markers: &HashMap<String, PreGroup>,
) -> Option<PlayerRow> {
    let profile = lookup_profile(profiles, &spec.puuid, spec.summoner_id);
    let local = spec.local_hint
        || (!account.puuid.is_empty() && !spec.puuid.is_empty() && spec.puuid == account.puuid)
        || (account.summoner_id != 0 && spec.summoner_id == account.summoner_id)
        || profile
            .map(|profile| {
                (!account.puuid.is_empty() && profile.puuid == account.puuid)
                    || (account.summoner_id != 0 && profile.summoner_id == account.summoner_id)
            })
            .unwrap_or(false);
    let champion_id = (spec.champion_id > 0).then_some(spec.champion_id as u64);
    let champion = champion_id
        .map(crate::champions::display_name)
        .unwrap_or_else(|| "未选择".to_owned());
    let position = position_zh(&spec.position);
    let record_status = profile
        .map(|profile| profile.scout.status)
        .unwrap_or(ScoutStatus::Unknown);
    let pre_group = profile.and_then(|profile| markers.get(&profile.puuid).cloned());
    let (tags, metrics) = match profile {
        Some(profile) if record_status == ScoutStatus::Normal => {
            let metrics = Some(compute_scout_metrics(
                &profile.scout.games,
                queue_id,
                champion_id,
            ));
            let tags = evaluate_user_tags(&profile.scout.games, queue_id);
            (tags, metrics)
        }
        _ => (Vec::new(), None),
    };
    let (label, detail) = match profile {
        Some(profile) => {
            let masked =
                crate::privacy::mask_display(&profile.display_name(), non_empty(&profile.puuid));
            let label = if local {
                format!("你 · {masked}")
            } else {
                masked
            };
            let detail = format!(
                "Lv{} · {} · {} · {}",
                profile.level,
                rank_summary(&profile.ranked),
                champion,
                position
            );
            (label, detail)
        }
        None => {
            let fallback = non_empty(&spec.fallback_name);
            let label = if let Some(name) = fallback {
                let masked = crate::privacy::mask_display(name, non_empty(&spec.puuid));
                if local {
                    format!("你 · {masked}")
                } else {
                    masked
                }
            } else if spec.summoner_id != 0 {
                let base = format!("召唤师 #{}", spec.summoner_id);
                if local {
                    format!("你 · {base}")
                } else {
                    base
                }
            } else if !spec.puuid.trim().is_empty() {
                // 有身份但资料不可见：保持匿名空态，不暴露 puuid。
                if local {
                    "你".to_owned()
                } else {
                    "未知玩家".to_owned()
                }
            } else {
                return None;
            };
            (label, format!("{champion} · {position}"))
        }
    };
    Some(PlayerRow {
        champion_id,
        label,
        detail,
        pre_group,
        record_status,
        tags,
        metrics,
    })
}

/// 装配一侧 5 槽：先按资料补齐开黑标记输入，再逐行构建（缺失资料保持空槽/回退）。
fn build_side(
    specs: Vec<RowSpec>,
    profiles: &HashMap<String, CachedProfile>,
    account: &Account,
    game_teams: &HashMap<i64, HashMap<String, i32>>,
    queue_id: Option<i32>,
) -> Vec<Option<PlayerRow>> {
    let mut puuids: Vec<String> = Vec::new();
    let mut games: HashMap<String, Vec<ScoutGame>> = HashMap::new();
    for spec in &specs {
        if let Some(profile) = lookup_profile(profiles, &spec.puuid, spec.summoner_id) {
            let puuid = profile.puuid.clone();
            if !puuid.is_empty() {
                if !puuids.contains(&puuid) {
                    puuids.push(puuid.clone());
                }
                if !profile.scout.games.is_empty() {
                    games.insert(puuid, profile.scout.games.clone());
                }
            }
        }
    }
    let markers = pre_group_markers(&puuids, &games, game_teams, queue_id);
    let rows = specs
        .iter()
        .map(|spec| build_row(spec, profiles, account, queue_id, &markers))
        .collect();
    pad_side(rows)
}

fn empty_side() -> Vec<Option<PlayerRow>> {
    vec![None; 5]
}

fn pad_side(mut rows: Vec<Option<PlayerRow>>) -> Vec<Option<PlayerRow>> {
    rows.truncate(5);
    while rows.len() < 5 {
        rows.push(None);
    }
    rows
}

#[derive(Debug)]
struct InFlight {
    token: u64,
    epoch: u64,
}

/// 对战信息页会话状态机（纯逻辑 + 后台任务句柄；不直接依赖 GUI 事件循环）。
pub(crate) struct GamingSession {
    tx: Sender<JobOutcome>,
    rx: Receiver<JobOutcome>,
    account: Option<Account>,
    phase: GameflowPhase,
    source: TeamSource,
    generation: u64,
    epoch: u64,
    raw: Option<RawFacts>,
    session_key: String,
    profiles: HashMap<String, CachedProfile>,
    /// 单局详情 puuid->teamId 缓存（开黑标记用；与资料缓存同生命周期）。
    game_teams: HashMap<i64, HashMap<String, i32>>,
    in_flight: Option<InFlight>,
    next_token: u64,
    force_refresh: bool,
    fail_count: u32,
    error: Option<String>,
    paused_until: Option<Instant>,
    retry_count: u32,
    next_retry_at: Option<Instant>,
    profile_attempted: HashSet<String>,
    profile_retry_at: Option<Instant>,
    last_session_at: Option<Instant>,
    loading: bool,
}

impl Default for GamingSession {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            account: None,
            phase: GameflowPhase::None,
            source: TeamSource::None,
            generation: 0,
            epoch: 0,
            raw: None,
            session_key: String::new(),
            profiles: HashMap::new(),
            game_teams: HashMap::new(),
            in_flight: None,
            next_token: 0,
            force_refresh: false,
            fail_count: 0,
            error: None,
            paused_until: None,
            retry_count: 0,
            next_retry_at: None,
            profile_attempted: HashSet::new(),
            profile_retry_at: None,
            last_session_at: None,
            loading: false,
        }
    }
}

impl GamingSession {
    /// 后台线程入口：执行抓取并把结果送回状态机；wake 负责唤醒界面重绘。
    pub(crate) fn spawn<F: FnOnce() + Send + 'static>(&self, job: JobSpec, wake: F) {
        let tx = self.tx.clone();
        let _ = std::thread::Builder::new()
            .name("rp-gaming-session".to_owned())
            .spawn(move || {
                let outcome = run_job(&job);
                let _ = tx.send(outcome);
                wake();
            });
    }

    pub(crate) fn request_refresh(&mut self) {
        self.force_refresh = true;
    }

    pub(crate) fn resume(&mut self) {
        self.paused_until = None;
        self.fail_count = 0;
        self.error = None;
        self.force_refresh = true;
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused_until.is_some()
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(crate) fn loading(&self) -> bool {
        self.loading
    }

    /// 下一次需要主动重绘的最短等待（暂停自动恢复/重试/资料重试）；没有则 None。
    pub(crate) fn next_repaint_at(&self, now: Instant) -> Option<Duration> {
        let mut soonest: Option<Instant> = None;
        // 轮询兜底（15s）也需要主动唤醒，否则界面无事件时不会重拉会话。
        let poll_at = matches!(self.source, TeamSource::Lobby | TeamSource::Game)
            .then(|| self.last_session_at.map(|at| at + SESSION_POLL_INTERVAL))
            .flatten();
        for at in [
            self.paused_until,
            self.next_retry_at,
            self.profile_retry_at,
            poll_at,
        ]
        .into_iter()
        .flatten()
        {
            if at > now && soonest.map(|current| at < current).unwrap_or(true) {
                soonest = Some(at);
            }
        }
        soonest.map(|at| at.saturating_duration_since(now))
    }

    fn reset_for_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.raw = None;
        self.session_key.clear();
        self.in_flight = None;
        self.retry_count = 0;
        self.next_retry_at = None;
        self.profile_attempted.clear();
        self.profile_retry_at = None;
        self.last_session_at = None;
    }

    /// 驱动一次状态机：回收结果、处理阶段/切号/刷新/暂停，并返回下一次需要的后台任务。
    pub(crate) fn tick(&mut self, snapshot: &ClientSnapshot, now: Instant) -> Option<JobSpec> {
        self.drain_outcomes(now);

        let account = Account::from_snapshot(snapshot);
        if account_changed(&self.account, &account) {
            self.account = account;
            self.generation = self.generation.wrapping_add(1);
            self.reset_for_epoch();
            self.source = TeamSource::None;
            self.phase = snapshot.phase.clone();
            self.profiles.clear();
            self.game_teams.clear();
            self.fail_count = 0;
            self.error = None;
            self.paused_until = None;
            self.force_refresh = false;
            self.loading = false;
        }
        let Some(account) = self.account.clone() else {
            self.source = TeamSource::None;
            self.phase = snapshot.phase.clone();
            self.raw = None;
            self.in_flight = None;
            self.error = None;
            self.paused_until = None;
            self.next_retry_at = None;
            self.loading = false;
            return None;
        };

        let source = team_source(&snapshot.phase);
        let source_changed = source != self.source;
        let phase_changed = snapshot.phase != self.phase;
        self.phase = snapshot.phase.clone();
        if source_changed {
            self.source = source;
            self.reset_for_epoch();
            self.fail_count = 0;
            self.error = None;
        }
        if source == TeamSource::None {
            // Reconnect/空闲/结算/异常：旧版不保留队伍，也不发会话请求。
            self.raw = None;
            self.in_flight = None;
            self.next_retry_at = None;
            self.paused_until = None;
            self.fail_count = 0;
            self.error = None;
            self.loading = false;
            return None;
        }
        if self.force_refresh {
            self.force_refresh = false;
            self.reset_for_epoch();
            self.profiles.clear();
            self.game_teams.clear();
            self.fail_count = 0;
            self.error = None;
            self.paused_until = None;
        }
        if let Some(until) = self.paused_until {
            if now < until {
                self.loading = self.in_flight.is_some();
                return None;
            }
            self.paused_until = None;
            self.fail_count = 0;
            self.error = None;
        }
        // GameStart -> InProgress：若上一阶段是瞬态空数据，立即进入重试，不等 3s/15s 退避。
        if phase_changed && source == TeamSource::Game && self.in_flight.is_none() {
            let complete = self.raw.as_ref().map(raw_complete).unwrap_or(false);
            if !complete {
                self.next_retry_at = Some(now);
            }
        }

        if self.in_flight.is_none() {
            let raw_ok = matches!(
                (source, self.raw.as_ref()),
                (TeamSource::Lobby, Some(RawFacts::Lobby(_)))
                    | (TeamSource::Game, Some(RawFacts::Game(_)))
            );
            let retry_due = self.next_retry_at.map(|at| now >= at).unwrap_or(false);
            let backoff_pending = self.next_retry_at.map(|at| at > now).unwrap_or(false);
            let poll_due = self
                .last_session_at
                .map(|at| now.saturating_duration_since(at) >= SESSION_POLL_INTERVAL)
                .unwrap_or(true);
            // 重试耗尽后失败请求按 15s 轮询再试（避免失败时忙等）；连续 10 次失败进入 15s 暂停。
            let waiting_poll = self.next_retry_at.is_none() && self.error.is_some() && !poll_due;
            let session_due = match source {
                TeamSource::Lobby | TeamSource::Game => {
                    if backoff_pending || waiting_poll {
                        false
                    } else if raw_ok {
                        poll_due || retry_due
                    } else {
                        self.last_session_at.is_none() || poll_due || retry_due
                    }
                }
                _ => false,
            };
            if session_due {
                let kind = if source == TeamSource::Lobby {
                    JobKind::Lobby
                } else {
                    JobKind::Game
                };
                let input = if kind == JobKind::Lobby {
                    JobInput::Lobby
                } else {
                    JobInput::Game
                };
                return Some(self.start_job(kind, input, now, account));
            }

            let refs = refs_for_players(snapshot.champ_select.as_ref(), source, self.raw.as_ref());
            let missing = missing_refs(&refs, &self.profiles);
            if !missing.is_empty() {
                let fresh: Vec<PlayerRef> = missing
                    .iter()
                    .filter(|player| !self.profile_attempted.contains(&ref_key(player)))
                    .cloned()
                    .collect();
                if !fresh.is_empty() {
                    self.profile_attempted.extend(fresh.iter().map(ref_key));
                    self.profile_retry_at = None;
                    return Some(self.start_job(
                        JobKind::Profiles,
                        JobInput::Profiles(fresh),
                        now,
                        account,
                    ));
                }
                if self.profile_retry_at.map(|at| now >= at).unwrap_or(false) {
                    self.profile_attempted.clear();
                    self.profile_attempted.extend(missing.iter().map(ref_key));
                    self.profile_retry_at = None;
                    return Some(self.start_job(
                        JobKind::Profiles,
                        JobInput::Profiles(missing),
                        now,
                        account,
                    ));
                }
            }
        }
        self.loading = self.in_flight.is_some();
        None
    }

    fn start_job(
        &mut self,
        kind: JobKind,
        input: JobInput,
        now: Instant,
        account: Account,
    ) -> JobSpec {
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.in_flight = Some(InFlight {
            token,
            epoch: self.epoch,
        });
        if kind == JobKind::Profiles {
            self.profile_retry_at = None;
        } else {
            self.last_session_at = Some(now);
        }
        self.loading = true;
        JobSpec {
            token,
            epoch: self.epoch,
            generation: self.generation,
            kind,
            input,
            known_profiles: self.profiles.clone(),
            account,
        }
    }

    fn drain_outcomes(&mut self, now: Instant) {
        while let Ok(outcome) = self.rx.try_recv() {
            let current = self
                .in_flight
                .as_ref()
                .map(|flight| {
                    flight.token == outcome.token
                        && flight.epoch == outcome.epoch
                        && outcome.epoch == self.epoch
                        && outcome.generation == self.generation
                })
                .unwrap_or(false);
            if !current {
                continue;
            }
            self.in_flight = None;
            self.apply_outcome(outcome, now);
        }
        self.loading = self.in_flight.is_some();
    }

    fn merge_profiles(&mut self, profiles: HashMap<String, CachedProfile>) {
        for (key, profile) in profiles {
            if key.starts_with("p:") || key.starts_with("s:") {
                self.profiles.insert(key, profile);
            }
        }
    }

    fn merge_game_teams(&mut self, game_teams: HashMap<i64, HashMap<String, i32>>) {
        for (game_id, teams) in game_teams {
            if teams.len() >= 2 {
                self.game_teams.insert(game_id, teams);
            }
        }
        // 控制内存：仅保留最近 256 局详情映射（开黑只看最近样本）。
        while self.game_teams.len() > 256 {
            let Some(oldest) = self.game_teams.keys().next().copied() else {
                break;
            };
            self.game_teams.remove(&oldest);
        }
    }

    fn apply_outcome(&mut self, outcome: JobOutcome, now: Instant) {
        if outcome.kind == JobKind::Profiles {
            self.merge_profiles(outcome.profiles);
            self.merge_game_teams(outcome.game_teams);
            // 缺失资料统一 20s 后重试；新出现的玩家（fresh）不受此延迟限制。
            self.profile_retry_at = Some(now + PROFILE_RETRY_DELAY);
            return;
        }
        if let Some(error) = outcome.error {
            self.fail_count = self.fail_count.saturating_add(1);
            self.error = Some(error);
            if self.fail_count >= MAX_FAIL_COUNT {
                self.paused_until = Some(now + PAUSE_DURATION);
            }
            if self.retry_count < MAX_RETRIES {
                self.retry_count += 1;
                self.next_retry_at = Some(now + ENEMY_RETRY_DELAY);
            } else {
                self.next_retry_at = None;
            }
            return;
        }
        self.merge_profiles(outcome.profiles);
        self.merge_game_teams(outcome.game_teams);
        self.fail_count = 0;
        self.error = None;
        let Some(raw) = outcome.raw else { return };
        let same = self.session_key == outcome.session_key && self.raw.as_ref() == Some(&raw);
        self.session_key = outcome.session_key;
        if outcome.complete {
            if !same {
                self.raw = Some(raw);
            }
            self.retry_count = 0;
            self.next_retry_at = None;
            return;
        }
        // 不完整数据：旧版在过渡阶段保留上一份可显示数据（active transition retain）。
        let keep_old = self.raw.as_ref().map(raw_complete).unwrap_or(false);
        if !keep_old {
            self.raw = Some(raw);
        }
        if self.retry_count < MAX_RETRIES {
            self.retry_count += 1;
            self.next_retry_at = Some(now + ENEMY_RETRY_DELAY);
        } else {
            self.next_retry_at = None;
        }
    }

    /// 按当前阶段与事实装配双方队伍（5 槽；缺失为 None=空闲骨架）。
    pub(crate) fn teams(
        &self,
        snapshot: &ClientSnapshot,
    ) -> (Vec<Option<PlayerRow>>, Vec<Option<PlayerRow>>) {
        let Some(account) = self.account.as_ref() else {
            return (empty_side(), empty_side());
        };
        let source = team_source(&snapshot.phase);
        if source != self.source {
            return (empty_side(), empty_side());
        }
        let queue_id = snapshot.queue_id.or_else(|| match self.raw.as_ref() {
            Some(RawFacts::Lobby(lobby)) => lobby.queue_id,
            Some(RawFacts::Game(facts)) => facts.queue_id,
            None => None,
        });
        match source {
            TeamSource::ChampSelect => {
                let Some(session) = snapshot
                    .champ_select
                    .as_ref()
                    .filter(|_| matches!(snapshot.phase, GameflowPhase::ChampSelect))
                else {
                    return (empty_side(), empty_side());
                };
                let specs = |players: &[ChampSelectPlayer]| -> Vec<RowSpec> {
                    players
                        .iter()
                        .take(5)
                        .map(|player| RowSpec {
                            puuid: String::new(),
                            summoner_id: player.summoner_id,
                            champion_id: if player.champion_id > 0 {
                                player.champion_id
                            } else {
                                player.champion_pick_intent
                            },
                            position: player.assigned_position.clone(),
                            local_hint: player.cell_id == session.local_player_cell_id,
                            fallback_name: String::new(),
                        })
                        .collect()
                };
                let blue = build_side(
                    specs(&session.my_team),
                    &self.profiles,
                    account,
                    &self.game_teams,
                    queue_id,
                );
                let red = build_side(
                    specs(&session.their_team),
                    &self.profiles,
                    account,
                    &self.game_teams,
                    queue_id,
                );
                (blue, red)
            }
            TeamSource::Lobby => match self.raw.as_ref() {
                Some(RawFacts::Lobby(lobby)) => {
                    let specs = lobby
                        .members
                        .iter()
                        .take(5)
                        .map(|member| RowSpec {
                            puuid: member.puuid.clone(),
                            summoner_id: member.summoner_id,
                            champion_id: 0,
                            position: member.position.clone(),
                            local_hint: false,
                            fallback_name: member.summoner_name.clone(),
                        })
                        .collect();
                    let blue =
                        build_side(specs, &self.profiles, account, &self.game_teams, queue_id);
                    (blue, empty_side())
                }
                _ => (empty_side(), empty_side()),
            },
            TeamSource::Game => match self.raw.as_ref() {
                Some(RawFacts::Game(facts)) => {
                    let (mut one, mut two) = (facts.team_one.clone(), facts.team_two.clone());
                    let mine = |member: &GameTeamMember| {
                        (!account.puuid.is_empty() && member.puuid == account.puuid)
                            || (account.summoner_id != 0
                                && member.summoner_id == account.summoner_id)
                    };
                    if !one.iter().any(mine) && two.iter().any(mine) {
                        std::mem::swap(&mut one, &mut two);
                    }
                    let specs = |team: &[GameTeamMember]| -> Vec<RowSpec> {
                        team.iter()
                            .take(5)
                            .map(|member| RowSpec {
                                puuid: member.puuid.clone(),
                                summoner_id: member.summoner_id,
                                champion_id: member.champion_id,
                                position: member.position.clone(),
                                local_hint: false,
                                fallback_name: String::new(),
                            })
                            .collect()
                    };
                    let blue = build_side(
                        specs(&one),
                        &self.profiles,
                        account,
                        &self.game_teams,
                        queue_id,
                    );
                    let red = build_side(
                        specs(&two),
                        &self.profiles,
                        account,
                        &self.game_teams,
                        queue_id,
                    );
                    (blue, red)
                }
                _ => (empty_side(), empty_side()),
            },
            TeamSource::None => (empty_side(), empty_side()),
        }
    }
}

pub(crate) fn position_zh(position: &str) -> String {
    match position.to_ascii_lowercase().as_str() {
        "top" => "上单".to_owned(),
        "jungle" => "打野".to_owned(),
        "mid" | "middle" => "中单".to_owned(),
        "adc" | "bottom" | "bot" => "ADC".to_owned(),
        "support" | "utility" => "辅助".to_owned(),
        "" => "—".to_owned(),
        other => other.to_owned(),
    }
}

pub(crate) fn rank_summary(ranked: &[RankedInfo]) -> String {
    let entry = ranked
        .iter()
        .find(|entry| entry.queue == "RANKED_SOLO_5x5")
        .or_else(|| ranked.first());
    match entry {
        Some(entry) => {
            let tier = tier_zh(&entry.tier);
            if entry.division.is_empty() {
                format!("{tier} {}LP", entry.league_points)
            } else {
                format!("{tier} {} {}LP", entry.division, entry.league_points)
            }
        }
        None => "未定级".to_owned(),
    }
}

pub(crate) fn tier_zh(tier: &str) -> &'static str {
    match tier.to_ascii_uppercase().as_str() {
        "IRON" => "黑铁",
        "BRONZE" => "青铜",
        "SILVER" => "白银",
        "GOLD" => "黄金",
        "PLATINUM" => "铂金",
        "EMERALD" => "翡翠",
        "DIAMOND" => "钻石",
        "MASTER" => "大师",
        "GRANDMASTER" => "宗师",
        "CHALLENGER" => "王者",
        _ => "未定级",
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use rp_client::sidecar::{ChampionSelection, GameSessionPlayer, LobbyMember};
    use rp_core::champ_select::ChampSelectPlayer;
    use rp_core::client::{ConnectionState, SummonerInfo};

    const ME_PUUID: &str = "p-me";
    const ME_ID: u64 = 1001;

    fn snapshot(phase: GameflowPhase, puuid: &str, summoner_id: u64) -> ClientSnapshot {
        ClientSnapshot {
            state: ConnectionState::Connected,
            phase,
            port: Some(5000),
            summoner: Some(SummonerInfo {
                display_name: "me".to_owned(),
                level: 100,
                puuid: puuid.to_owned(),
                summoner_id,
                ..SummonerInfo::default()
            }),
            ..ClientSnapshot::default()
        }
    }

    fn rank(queue: &str, tier: &str, division: &str, lp: i32) -> RankedInfo {
        RankedInfo {
            queue: queue.to_owned(),
            tier: tier.to_owned(),
            division: division.to_owned(),
            league_points: lp,
            wins: 10,
            losses: 5,
        }
    }

    fn profile(
        puuid: &str,
        summoner_id: u64,
        name: &str,
        tag: &str,
        level: u32,
        tier: &str,
        division: &str,
        lp: i32,
    ) -> CachedProfile {
        CachedProfile {
            puuid: puuid.to_owned(),
            summoner_id,
            game_name: name.to_owned(),
            tag_line: tag.to_owned(),
            level,
            ranked: vec![rank("RANKED_SOLO_5x5", tier, division, lp)],
            scout: ScoutData::default(),
        }
    }

    fn profile_map(profiles: Vec<CachedProfile>) -> HashMap<String, CachedProfile> {
        let mut map = HashMap::new();
        for item in profiles {
            insert_profile(&mut map, item);
        }
        map
    }

    fn outcome_with(
        job: &JobSpec,
        raw: Option<RawFacts>,
        profiles: Vec<CachedProfile>,
        complete: bool,
    ) -> JobOutcome {
        let session_key = match &raw {
            Some(RawFacts::Lobby(lobby)) => lobby_session_key(lobby),
            Some(RawFacts::Game(facts)) => game_session_key(facts),
            None => String::new(),
        };
        JobOutcome {
            token: job.token,
            epoch: job.epoch,
            generation: job.generation,
            kind: job.kind,
            raw,
            profiles: profile_map(profiles),
            game_teams: HashMap::new(),
            session_key,
            complete,
            error: None,
        }
    }

    fn error_outcome(job: &JobSpec, message: &str) -> JobOutcome {
        JobOutcome {
            token: job.token,
            epoch: job.epoch,
            generation: job.generation,
            kind: job.kind,
            raw: None,
            profiles: HashMap::new(),
            game_teams: HashMap::new(),
            session_key: String::new(),
            complete: false,
            error: Some(message.to_owned()),
        }
    }

    fn cs_player(
        cell_id: i32,
        champion_id: i32,
        pick_intent: i32,
        position: &str,
        team: i32,
        summoner_id: u64,
    ) -> ChampSelectPlayer {
        ChampSelectPlayer {
            cell_id,
            champion_id,
            champion_pick_intent: pick_intent,
            assigned_position: position.to_owned(),
            team,
            summoner_id,
        }
    }

    fn cs_session(
        my: Vec<ChampSelectPlayer>,
        their: Vec<ChampSelectPlayer>,
    ) -> ChampSelectSnapshot {
        ChampSelectSnapshot {
            local_player_cell_id: 1,
            my_team: my,
            their_team: their,
            ..ChampSelectSnapshot::default()
        }
    }

    fn game_member(
        puuid: &str,
        summoner_id: u64,
        champion_id: i32,
        position: &str,
    ) -> GameTeamMember {
        GameTeamMember {
            puuid: puuid.to_owned(),
            summoner_id,
            champion_id,
            position: position.to_owned(),
        }
    }

    fn lobby_with(members: Vec<LobbyMember>) -> LobbyInfo {
        LobbyInfo {
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            members,
        }
    }

    fn lobby_member(puuid: &str, id: u64, name: &str, position: &str) -> LobbyMember {
        LobbyMember {
            puuid: puuid.to_owned(),
            summoner_id: id,
            summoner_name: name.to_owned(),
            position: position.to_owned(),
            is_leader: false,
        }
    }

    fn scout_game(
        id: i64,
        queue_id: i32,
        champion_id: u64,
        win: bool,
        kda: (i64, i64, i64),
        damage: i64,
        gold: i64,
    ) -> ScoutGame {
        ScoutGame {
            game_id: id,
            queue_id,
            champion_id,
            win,
            kills: kda.0,
            deaths: kda.1,
            assists: kda.2,
            damage,
            gold,
        }
    }

    fn with_scout(
        mut profile: CachedProfile,
        status: ScoutStatus,
        games: Vec<ScoutGame>,
    ) -> CachedProfile {
        profile.scout = ScoutData { status, games };
        profile
    }

    fn deliver(state: &mut GamingSession, outcome: JobOutcome) {
        state.tx.send(outcome).expect("send outcome");
    }

    #[test]
    fn phase_policy_matches_old_state_machine() {
        for phase in [
            GameflowPhase::ChampSelect,
            GameflowPhase::GameStart,
            GameflowPhase::InProgress,
        ] {
            assert!(is_refresh_phase(&phase), "{phase:?} should refresh");
        }
        for phase in [
            GameflowPhase::Lobby,
            GameflowPhase::Matchmaking,
            GameflowPhase::ReadyCheck,
            GameflowPhase::None,
            GameflowPhase::EndOfGame,
            GameflowPhase::WaitingForStats,
        ] {
            assert!(is_session_clear_phase(&phase), "{phase:?} should clear");
        }
        assert_eq!(
            team_source(&GameflowPhase::ChampSelect),
            TeamSource::ChampSelect
        );
        assert_eq!(team_source(&GameflowPhase::Lobby), TeamSource::Lobby);
        assert_eq!(team_source(&GameflowPhase::Matchmaking), TeamSource::Lobby);
        assert_eq!(team_source(&GameflowPhase::ReadyCheck), TeamSource::Lobby);
        assert_eq!(team_source(&GameflowPhase::GameStart), TeamSource::Game);
        assert_eq!(team_source(&GameflowPhase::InProgress), TeamSource::Game);
        // Reconnect 旧版不保留队伍；结算/空闲同样清空。
        for phase in [
            GameflowPhase::Reconnect,
            GameflowPhase::None,
            GameflowPhase::WaitingForStats,
            GameflowPhase::PreEndOfGame,
            GameflowPhase::EndOfGame,
            GameflowPhase::TerminatedInError,
        ] {
            assert_eq!(team_source(&phase), TeamSource::None, "{phase:?}");
        }
    }

    #[test]
    fn idle_skips_fetch_and_shows_skeleton() {
        let mut state = GamingSession::default();
        let now = Instant::now();
        let snap = snapshot(GameflowPhase::None, ME_PUUID, ME_ID);
        assert!(state.tick(&snap, now).is_none());
        let (blue, red) = state.teams(&snap);
        assert_eq!(blue.len(), 5);
        assert!(blue.iter().chain(red.iter()).all(Option::is_none));
        // 未连接同样不发请求、保持空态。
        let offline = ClientSnapshot::default();
        assert!(state.tick(&offline, now).is_none());
        assert!(state.teams(&offline).0.iter().all(Option::is_none));
    }

    #[test]
    fn champ_select_fetches_missing_profiles_once_and_reuses_cache() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let mut snap = snapshot(GameflowPhase::ChampSelect, ME_PUUID, ME_ID);
        snap.champ_select = Some(cs_session(
            vec![
                cs_player(1, 103, 0, "mid", 100, ME_ID),
                cs_player(2, 0, 55, "jungle", 100, 1002),
            ],
            vec![cs_player(5, 86, 0, "top", 200, 2001)],
        ));
        let job1 = state.tick(&snap, t0).expect("profile job");
        assert_eq!(job1.kind, JobKind::Profiles);
        match &job1.input {
            JobInput::Profiles(refs) => assert_eq!(refs.len(), 3),
            other => panic!("unexpected input {other:?}"),
        }
        // 在途去重：重复 tick 不再发第二个请求。
        assert!(state.tick(&snap, t0 + Duration::from_millis(100)).is_none());
        // 只返回两名玩家资料：第三人 20s 后重试。
        deliver(
            &mut state,
            outcome_with(
                &job1,
                None,
                vec![
                    profile(ME_PUUID, ME_ID, "本人", "0001", 100, "EMERALD", "IV", 12),
                    profile("p-ally-2", 1002, "队友甲", "0002", 55, "GOLD", "II", 40),
                ],
                false,
            ),
        );
        assert!(state.tick(&snap, t0 + Duration::from_secs(1)).is_none());
        let job2 = state
            .tick(&snap, t0 + Duration::from_secs(21))
            .expect("retry missing profile");
        match &job2.input {
            JobInput::Profiles(refs) => {
                assert_eq!(refs.len(), 1);
                assert_eq!(refs[0].summoner_id, 2001);
            }
            other => panic!("unexpected input {other:?}"),
        }
        deliver(
            &mut state,
            outcome_with(
                &job2,
                None,
                vec![profile(
                    "p-enemy-1",
                    2001,
                    "对手甲",
                    "0009",
                    70,
                    "PLATINUM",
                    "I",
                    3,
                )],
                false,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(22));
        let (blue, red) = state.teams(&snap);
        let me = blue[0].as_ref().expect("me row");
        assert_eq!(me.label, "你 · 本人#0001");
        assert_eq!(me.champion_id, Some(103));
        assert!(me.detail.contains("Lv100"));
        assert!(me.detail.contains("翡翠 IV 12LP"));
        assert!(me.detail.contains("中单"));
        let ally = blue[1].as_ref().expect("ally row");
        assert_eq!(ally.label, "队友甲#0002");
        assert_eq!(ally.champion_id, Some(55));
        let enemy = red[0].as_ref().expect("enemy row");
        assert_eq!(enemy.label, "对手甲#0009");
        assert_eq!(enemy.champion_id, Some(86));
        assert_eq!(
            red[0].as_ref().map(|r| r.detail.contains("上单")),
            Some(true)
        );
        // 同一批玩家只是换英雄/换位置：不重新发资料请求（复用缓存）。
        snap.champ_select = Some(cs_session(
            vec![
                cs_player(1, 266, 0, "top", 100, ME_ID),
                cs_player(2, 64, 0, "jungle", 100, 1002),
            ],
            vec![
                cs_player(5, 86, 0, "top", 200, 2001),
                cs_player(6, 111, 0, "utility", 200, 2002),
            ],
        ));
        let job3 = state
            .tick(&snap, t0 + Duration::from_secs(23))
            .expect("new player only");
        match &job3.input {
            JobInput::Profiles(refs) => {
                assert_eq!(refs.len(), 1);
                assert_eq!(refs[0].summoner_id, 2002);
            }
            other => panic!("unexpected input {other:?}"),
        }
        // 玩家顺序/英雄变化后界面仍复用已缓存资料。
        let (blue, red) = state.teams(&snap);
        assert_eq!(
            blue[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 本人#0001")
        );
        assert_eq!(
            blue[1].as_ref().map(|r| r.label.as_str()),
            Some("队友甲#0002")
        );
        assert_eq!(red[1].as_ref().map(|r| r.champion_id), Some(Some(111)));
    }

    #[test]
    fn champ_select_without_profile_keeps_fallback_and_anonymous_empty_state() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let mut snap_no_cs = snapshot(GameflowPhase::ChampSelect, ME_PUUID, ME_ID);
        // 直接验证行装配：无资料的回退/匿名空态。
        let profiles = HashMap::new();
        let account = Account {
            port: Some(5000),
            puuid: ME_PUUID.to_owned(),
            summoner_id: ME_ID,
        };
        let fallback = build_row(
            &RowSpec {
                puuid: String::new(),
                summoner_id: 99,
                champion_id: 55,
                position: "jungle".to_owned(),
                local_hint: false,
                fallback_name: String::new(),
            },
            &profiles,
            &account,
            None,
            &HashMap::new(),
        )
        .expect("fallback row");
        assert_eq!(fallback.label, "召唤师 #99");
        assert!(fallback.detail.contains("打野"));
        assert_eq!(fallback.champion_id, Some(55));
        // 无身份/无资料/无英雄：保持空槽，不臆造玩家。
        assert!(build_row(
            &RowSpec {
                puuid: String::new(),
                summoner_id: 0,
                champion_id: 0,
                position: String::new(),
                local_hint: false,
                fallback_name: String::new(),
            },
            &profiles,
            &account,
            None,
            &HashMap::new(),
        )
        .is_none());
        // 有 puuid 但资料不可见：匿名空态（不暴露 puuid 明文）。
        let anonymous = build_row(
            &RowSpec {
                puuid: "p-secret-123".to_owned(),
                summoner_id: 0,
                champion_id: 0,
                position: String::new(),
                local_hint: false,
                fallback_name: String::new(),
            },
            &profiles,
            &account,
            None,
            &HashMap::new(),
        )
        .expect("anonymous row");
        assert_eq!(anonymous.label, "未知玩家");
        assert!(!anonymous.label.contains("p-secret"));
        // 未连接/无快照时 tick 不启动任何任务。
        snap_no_cs.champ_select = None;
        assert!(state.tick(&snap_no_cs, t0).is_none());
        let (blue, red) = state.teams(&snap_no_cs);
        assert!(blue.iter().chain(red.iter()).all(Option::is_none));
    }

    #[test]
    fn lobby_shows_own_team_only_and_reuses_members_across_lobby_phases() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let mut snap = snapshot(GameflowPhase::Lobby, ME_PUUID, ME_ID);
        let job1 = state.tick(&snap, t0).expect("lobby job");
        assert_eq!(job1.kind, JobKind::Lobby);
        let lobby = lobby_with(vec![
            lobby_member(ME_PUUID, ME_ID, "本人", "mid"),
            lobby_member("p-ally", 1002, "队友甲", "top"),
        ]);
        deliver(
            &mut state,
            outcome_with(
                &job1,
                Some(RawFacts::Lobby(lobby)),
                vec![
                    profile(ME_PUUID, ME_ID, "本人", "0001", 100, "EMERALD", "IV", 12),
                    profile("p-ally", 1002, "队友甲", "0002", 55, "GOLD", "II", 40),
                ],
                true,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(1));
        let (blue, red) = state.teams(&snap);
        assert_eq!(
            blue[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 本人#0001")
        );
        assert_eq!(
            blue[1].as_ref().map(|r| r.label.as_str()),
            Some("队友甲#0002")
        );
        assert!(blue[1]
            .as_ref()
            .map(|r| r.detail.contains("未选择"))
            .unwrap_or(false));
        assert!(red.iter().all(Option::is_none), "大厅阶段敌方为空");
        // Lobby -> Matchmaking -> ReadyCheck：同一来源，复用成员不重复请求。
        snap.phase = GameflowPhase::Matchmaking;
        assert!(state.tick(&snap, t0 + Duration::from_secs(2)).is_none());
        snap.phase = GameflowPhase::ReadyCheck;
        assert!(state.tick(&snap, t0 + Duration::from_secs(3)).is_none());
        assert_eq!(
            state.teams(&snap).0[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 本人#0001")
        );
        // 退房：ReadyCheck -> None 清空队伍且不请求。
        snap.phase = GameflowPhase::None;
        assert!(state.tick(&snap, t0 + Duration::from_secs(4)).is_none());
        let (blue, red) = state.teams(&snap);
        assert!(blue.iter().chain(red.iter()).all(Option::is_none));
        // 重新进入大厅：新 epoch 立即重拉（已缓存资料仍在 known 中复用）。
        snap.phase = GameflowPhase::Lobby;
        let job2 = state
            .tick(&snap, t0 + Duration::from_secs(5))
            .expect("lobby refetch");
        assert_eq!(job2.kind, JobKind::Lobby);
        assert!(job2.known_profiles.contains_key(&format!("p:{ME_PUUID}")));
    }

    #[test]
    fn lobby_poll_cadence_and_force_refresh() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let snap = snapshot(GameflowPhase::Lobby, ME_PUUID, ME_ID);
        let job1 = state.tick(&snap, t0).expect("lobby job");
        deliver(
            &mut state,
            outcome_with(
                &job1,
                Some(RawFacts::Lobby(lobby_with(vec![lobby_member(
                    ME_PUUID, ME_ID, "本人", "mid",
                )]))),
                vec![profile(
                    ME_PUUID, ME_ID, "本人", "0001", 100, "EMERALD", "IV", 12,
                )],
                true,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(1));
        // 15s 内不重复请求；到点后兜底轮询一次。
        assert!(state.tick(&snap, t0 + Duration::from_secs(10)).is_none());
        let poll = state
            .tick(&snap, t0 + Duration::from_secs(16))
            .expect("poll due");
        assert_eq!(poll.kind, JobKind::Lobby);
        deliver(&mut state, error_outcome(&poll, "大厅读取失败：timeout"));
        // 失败后 3s 重试；重试成功后 fail 计数清零。
        assert!(state.tick(&snap, t0 + Duration::from_secs(17)).is_none());
        let retry = state
            .tick(&snap, t0 + Duration::from_secs(20))
            .expect("retry due");
        deliver(
            &mut state,
            outcome_with(
                &retry,
                Some(RawFacts::Lobby(lobby_with(vec![lobby_member(
                    ME_PUUID, ME_ID, "本人", "mid",
                )]))),
                vec![profile(
                    ME_PUUID, ME_ID, "本人", "0001", 100, "EMERALD", "IV", 12,
                )],
                true,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(21));
        assert!(state.error().is_none());
        // 手动刷新：清空缓存（known_profiles 为空）并重新抓取。
        state.request_refresh();
        let forced = state
            .tick(&snap, t0 + Duration::from_secs(22))
            .expect("forced job");
        assert!(forced.known_profiles.is_empty());
        assert_eq!(forced.kind, JobKind::Lobby);
    }

    #[test]
    fn game_session_shows_both_teams_with_my_team_first_and_retains_on_incomplete() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let snap = snapshot(GameflowPhase::InProgress, ME_PUUID, ME_ID);
        let job1 = state.tick(&snap, t0).expect("game job");
        assert_eq!(job1.kind, JobKind::Game);
        // 我实际在 teamTwo：ensure_my_team_first 应交换到蓝色（我方）。
        let facts = GameFacts {
            game_id: Some(777),
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            team_one: vec![game_member("p-enemy", 0, 86, "top")],
            team_two: vec![
                game_member(ME_PUUID, 0, 103, "mid"),
                game_member("p-ally", 0, 64, "jungle"),
            ],
        };
        deliver(
            &mut state,
            outcome_with(
                &job1,
                Some(RawFacts::Game(facts)),
                vec![
                    profile(ME_PUUID, ME_ID, "本人", "0001", 100, "EMERALD", "IV", 12),
                    profile("p-ally", 1002, "队友甲", "0002", 55, "GOLD", "II", 40),
                    profile("p-enemy", 2001, "对手甲", "0009", 70, "PLATINUM", "I", 3),
                ],
                true,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(1));
        let (blue, red) = state.teams(&snap);
        assert_eq!(
            blue[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 本人#0001")
        );
        assert_eq!(
            blue[1].as_ref().map(|r| r.label.as_str()),
            Some("队友甲#0002")
        );
        assert_eq!(
            red[0].as_ref().map(|r| r.label.as_str()),
            Some("对手甲#0009")
        );
        assert_eq!(red[0].as_ref().map(|r| r.champion_id), Some(Some(86)));
        // 完整数据下不重复请求；15s 后兜底轮询。
        assert!(state.tick(&snap, t0 + Duration::from_secs(10)).is_none());
        let poll = state
            .tick(&snap, t0 + Duration::from_secs(16))
            .expect("poll");
        // 敌方缺失（不完整）：保留上一份可显示数据，并 3s 后重试。
        let incomplete = GameFacts {
            game_id: Some(777),
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            team_one: vec![game_member("p-enemy", 0, 86, "top")],
            team_two: vec![],
        };
        deliver(
            &mut state,
            outcome_with(&poll, Some(RawFacts::Game(incomplete)), vec![], false),
        );
        state.tick(&snap, t0 + Duration::from_secs(17));
        let (blue, red) = state.teams(&snap);
        assert_eq!(
            blue[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 本人#0001")
        );
        assert_eq!(
            red[0].as_ref().map(|r| r.label.as_str()),
            Some("对手甲#0009")
        );
        assert!(state.tick(&snap, t0 + Duration::from_secs(18)).is_none());
        let retry = state
            .tick(&snap, t0 + Duration::from_secs(20))
            .expect("enemy retry");
        // 重试取得完整数据并替换。
        let complete = GameFacts {
            game_id: Some(777),
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            team_one: vec![game_member("p-enemy", 0, 86, "top")],
            team_two: vec![
                game_member(ME_PUUID, 0, 103, "mid"),
                game_member("p-ally", 0, 64, "jungle"),
            ],
        };
        deliver(
            &mut state,
            outcome_with(
                &retry,
                Some(RawFacts::Game(complete)),
                vec![profile(
                    "p-enemy",
                    2001,
                    "对手甲",
                    "0009",
                    70,
                    "PLATINUM",
                    "I",
                    3,
                )],
                true,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(21));
        assert_eq!(
            state.teams(&snap).0[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 本人#0001")
        );
    }

    #[test]
    fn game_start_to_inprogress_reuses_complete_data_and_reconnect_clears() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let mut snap = snapshot(GameflowPhase::GameStart, ME_PUUID, ME_ID);
        let job1 = state.tick(&snap, t0).expect("game job");
        // GameStart 瞬态空数据：不完整 → 保留空并进入重试。
        deliver(
            &mut state,
            outcome_with(
                &job1,
                Some(RawFacts::Game(GameFacts::default())),
                vec![],
                false,
            ),
        );
        state.tick(&snap, t0 + Duration::from_secs(1));
        // 进入 InProgress 时立即重试（不等 15s 轮询）。
        snap.phase = GameflowPhase::InProgress;
        let job2 = state
            .tick(&snap, t0 + Duration::from_secs(1))
            .expect("retry on inprogress");
        let facts = GameFacts {
            game_id: Some(888),
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            team_one: vec![game_member(ME_PUUID, 0, 103, "mid")],
            team_two: vec![game_member("p-enemy", 0, 86, "top")],
        };
        deliver(
            &mut state,
            outcome_with(&job2, Some(RawFacts::Game(facts)), vec![], true),
        );
        state.tick(&snap, t0 + Duration::from_secs(2));
        assert_eq!(
            state.teams(&snap).0[0].as_ref().map(|r| r.champion_id),
            Some(Some(103))
        );
        // GameStart/InProgress 同来源且数据完整：切换阶段不重复请求。
        snap.phase = GameflowPhase::GameStart;
        assert!(state.tick(&snap, t0 + Duration::from_secs(3)).is_none());
        snap.phase = GameflowPhase::InProgress;
        assert!(state.tick(&snap, t0 + Duration::from_secs(4)).is_none());
        // 重连：旧版不保留队伍，立即清空且不发请求。
        snap.phase = GameflowPhase::Reconnect;
        assert!(state.tick(&snap, t0 + Duration::from_secs(5)).is_none());
        let (blue, red) = state.teams(&snap);
        assert!(blue.iter().chain(red.iter()).all(Option::is_none));
        // 结算/结束同样清空。
        snap.phase = GameflowPhase::WaitingForStats;
        assert!(state.tick(&snap, t0 + Duration::from_secs(6)).is_none());
        assert!(state.teams(&snap).0.iter().all(Option::is_none));
        snap.phase = GameflowPhase::EndOfGame;
        assert!(state.tick(&snap, t0 + Duration::from_secs(7)).is_none());
        assert!(state.teams(&snap).0.iter().all(Option::is_none));
    }

    #[test]
    fn account_switch_clears_state_and_drops_stale_outcome() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let snap_a = snapshot(GameflowPhase::InProgress, ME_PUUID, ME_ID);
        let job_a = state.tick(&snap_a, t0).expect("job for account A");
        // 切号：新账号进入同一阶段，旧任务结果必须被丢弃。
        let snap_b = snapshot(GameflowPhase::InProgress, "p-other", 2002);
        let job_b = state
            .tick(&snap_b, t0 + Duration::from_secs(1))
            .expect("job for account B");
        assert_ne!(job_a.generation, job_b.generation);
        assert_ne!(job_a.token, job_b.token);
        let stale = outcome_with(
            &job_a,
            Some(RawFacts::Game(GameFacts {
                game_id: Some(1),
                team_one: vec![game_member(ME_PUUID, 0, 103, "mid")],
                team_two: vec![game_member("p-enemy", 0, 86, "top")],
                ..GameFacts::default()
            })),
            vec![profile(
                ME_PUUID, ME_ID, "旧号", "0001", 100, "EMERALD", "IV", 12,
            )],
            true,
        );
        deliver(&mut state, stale);
        state.tick(&snap_b, t0 + Duration::from_secs(2));
        let (blue, _red) = state.teams(&snap_b);
        assert!(
            blue.iter().all(Option::is_none),
            "旧账号结果不得落入新账号页面"
        );
        let fresh = outcome_with(
            &job_b,
            Some(RawFacts::Game(GameFacts {
                game_id: Some(2),
                team_one: vec![game_member("p-other", 0, 64, "jungle")],
                team_two: vec![game_member("p-enemy-2", 0, 86, "top")],
                ..GameFacts::default()
            })),
            vec![profile(
                "p-other", 2002, "新号", "0002", 30, "SILVER", "I", 5,
            )],
            true,
        );
        deliver(&mut state, fresh);
        state.tick(&snap_b, t0 + Duration::from_secs(3));
        let (blue, red) = state.teams(&snap_b);
        assert_eq!(
            blue[0].as_ref().map(|r| r.label.as_str()),
            Some("你 · 新号#0002")
        );
        assert_eq!(red[0].as_ref().map(|r| r.champion_id), Some(Some(86)));
        // 旧账号资料缓存不得复用：新账号同 summonerId 的显示仍应是新号资料。
        assert!(!state.profiles.contains_key(&format!("p:{ME_PUUID}")));
    }

    #[test]
    fn repeated_failures_pause_then_auto_resume() {
        let mut state = GamingSession::default();
        let mut now = Instant::now();
        let snap = snapshot(GameflowPhase::InProgress, ME_PUUID, ME_ID);
        let mut jobs = 0;
        loop {
            if state.is_paused() {
                break;
            }
            if let Some(job) = state.tick(&snap, now) {
                jobs += 1;
                deliver(&mut state, error_outcome(&job, "对局会话读取失败：timeout"));
                // 回收错误结局（同一时刻不会立即再发任务，失败走 3s/15s 退避）。
                let _ = state.tick(&snap, now);
            } else if let Some(delay) = state.next_repaint_at(now) {
                now += delay;
            } else {
                panic!("stalled without next repaint at job {jobs}");
            }
            assert!(jobs < 30, "too many retries");
        }
        assert_eq!(jobs, MAX_FAIL_COUNT);
        assert!(state.is_paused());
        assert!(state.error().is_some());
        let paused_at = now;
        // 暂停期间不请求。
        assert!(state
            .tick(&snap, paused_at + Duration::from_secs(1))
            .is_none());
        // 15s 后自动恢复并发起新请求。
        let resume_at = paused_at + PAUSE_DURATION;
        let job = state.tick(&snap, resume_at).expect("auto resume job");
        deliver(
            &mut state,
            outcome_with(
                &job,
                Some(RawFacts::Game(GameFacts {
                    game_id: Some(9),
                    team_one: vec![game_member(ME_PUUID, 0, 103, "mid")],
                    team_two: vec![game_member("p-enemy", 0, 86, "top")],
                    ..GameFacts::default()
                })),
                vec![],
                true,
            ),
        );
        state.tick(&snap, resume_at + Duration::from_secs(1));
        assert!(!state.is_paused());
        assert!(state.error().is_none());
        assert_eq!(
            state.teams(&snap).0[0].as_ref().map(|r| r.champion_id),
            Some(Some(103))
        );
    }

    #[test]
    fn manual_resume_clears_pause_and_requests_refresh() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let snap = snapshot(GameflowPhase::Lobby, ME_PUUID, ME_ID);
        let job = state.tick(&snap, t0).expect("job");
        // 直接构造 10 次失败后的暂停态：连续错误结局 + 重试。
        let mut now = t0;
        deliver(&mut state, error_outcome(&job, "timeout"));
        let mut guard = 0;
        loop {
            if state.is_paused() {
                break;
            }
            guard += 1;
            assert!(guard < 40);
            if let Some(next) = state.tick(&snap, now) {
                deliver(&mut state, error_outcome(&next, "timeout"));
                let _ = state.tick(&snap, now);
            } else if let Some(delay) = state.next_repaint_at(now) {
                now += delay;
            } else {
                panic!("stalled");
            }
        }
        state.resume();
        assert!(!state.is_paused());
        assert!(state.error().is_none());
        let forced = state
            .tick(&snap, now + Duration::from_secs(1))
            .expect("resume fetch");
        assert_eq!(forced.kind, JobKind::Lobby);
        assert!(forced.known_profiles.is_empty());
    }

    #[test]
    fn pure_facts_helpers_cover_supplement_and_keys() {
        // /lol-gameflow/v1/session 解析 → 事实（缺 championId 时回退 selections）
        let session = GameflowSession {
            phase: Some("InProgress".to_owned()),
            game_id: Some(42),
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            team_one: vec![GameSessionPlayer {
                puuid: "p1".to_owned(),
                champion_id: 0,
                selected_position: String::new(),
                assigned_position: String::new(),
                team_position: "mid".to_owned(),
                individual_position: String::new(),
            }],
            team_two: vec![],
            champion_selections: vec![ChampionSelection {
                puuid: "p1".to_owned(),
                champion_id: 103,
            }],
        };
        let facts = game_facts_from_session(&session);
        assert_eq!(facts.team_one[0].champion_id, 103);
        assert_eq!(facts.team_one[0].position, "mid");
        assert!(facts.team_two.is_empty());
        // 缺整队 → 用选人会话补齐（summonerId 路径）：两侧都空时全部补齐
        let champ = cs_session(
            vec![cs_player(1, 266, 0, "top", 100, ME_ID)],
            vec![cs_player(5, 86, 0, "top", 200, 2001)],
        );
        let mut empty = GameFacts::default();
        supplement_from_champ_select(&champ, &mut empty);
        assert_eq!(empty.team_one[0].summoner_id, ME_ID);
        assert_eq!(empty.team_two[0].summoner_id, 2001);
        // 仅缺敌方时：保留已有 teamOne，只补 teamTwo
        let mut half = facts.clone();
        supplement_from_champ_select(&champ, &mut half);
        assert_eq!(half.team_one[0].puuid, "p1");
        assert_eq!(half.team_two[0].summoner_id, 2001);
        // 我在 teamTwo → 交换成 teamOne
        let account = Account {
            port: None,
            puuid: "p-me".to_owned(),
            summoner_id: ME_ID,
        };
        let mut swapped = GameFacts {
            team_one: vec![game_member("p-enemy", 0, 86, "top")],
            team_two: vec![game_member("p-me", 0, 103, "mid")],
            ..GameFacts::default()
        };
        ensure_my_team_first(&mut swapped, &account);
        assert_eq!(swapped.team_one[0].puuid, "p-me");
        // session key：成员顺序无关、换人/换 gameId 变化
        let lobby = lobby_with(vec![
            lobby_member("p-a", 1, "A", ""),
            lobby_member("p-b", 2, "B", ""),
        ]);
        let lobby_reordered = lobby_with(vec![
            lobby_member("p-b", 2, "B", ""),
            lobby_member("p-a", 1, "A", ""),
        ]);
        assert_eq!(
            lobby_session_key(&lobby),
            lobby_session_key(&lobby_reordered)
        );
        let mut k1 = facts.clone();
        k1.game_id = Some(100);
        let mut k2 = facts.clone();
        k2.game_id = Some(101);
        assert_ne!(game_session_key(&k1), game_session_key(&k2));
    }

    #[test]
    fn scout_tags_metrics_and_pre_group_flow_into_rows() {
        let mut state = GamingSession::default();
        let t0 = Instant::now();
        let mut snap = snapshot(GameflowPhase::InProgress, ME_PUUID, ME_ID);
        snap.queue_id = Some(420);
        let job = state.tick(&snap, t0).expect("game job");
        let facts = GameFacts {
            game_id: Some(777),
            queue_id: Some(420),
            game_mode: Some("CLASSIC".to_owned()),
            team_one: vec![
                game_member(ME_PUUID, 0, 103, "mid"),
                game_member("p-ally", 0, 64, "jungle"),
            ],
            team_two: vec![game_member("p-enemy", 0, 86, "top")],
        };
        let games: Vec<ScoutGame> = (0..4)
            .map(|index| scout_game(1000 + index, 420, 103, true, (9, 2, 7), 30000, 14000))
            .collect();
        let me = with_scout(
            profile(ME_PUUID, ME_ID, "本人", "0001", 100, "EMERALD", "IV", 12),
            ScoutStatus::Normal,
            games.clone(),
        );
        let ally = with_scout(
            profile("p-ally", 1002, "队友甲", "0002", 55, "GOLD", "II", 40),
            ScoutStatus::Normal,
            games
                .iter()
                .cloned()
                .map(|mut game| {
                    game.champion_id = 64;
                    game
                })
                .collect(),
        );
        let enemy = with_scout(
            profile("p-enemy", 2001, "对手甲", "0009", 70, "PLATINUM", "I", 3),
            ScoutStatus::Empty,
            Vec::new(),
        );
        let mut outcome = outcome_with(
            &job,
            Some(RawFacts::Game(facts)),
            vec![me, ally, enemy],
            true,
        );
        for index in 0..3 {
            outcome.game_teams.insert(
                1000 + index,
                HashMap::from([
                    (ME_PUUID.to_owned(), 100),
                    ("p-ally".to_owned(), 100),
                    ("p-enemy".to_owned(), 200),
                ]),
            );
        }
        deliver(&mut state, outcome);
        state.tick(&snap, t0 + Duration::from_secs(1));
        let (blue, red) = state.teams(&snap);
        let me_row = blue[0].as_ref().expect("me row");
        assert_eq!(me_row.record_status, ScoutStatus::Normal);
        assert_eq!(
            me_row.pre_group.as_ref().map(|pg| pg.name.as_str()),
            Some("队伍 1")
        );
        assert!(
            me_row.tags.iter().any(|tag| tag.name == "4连胜"),
            "tags={:?}",
            me_row.tags
        );
        assert!(me_row.tags.iter().any(|tag| tag.name == "高胜率"));
        assert!(me_row.tags.iter().any(|tag| tag.name == "高伤"));
        let metrics = me_row.metrics.expect("metrics");
        assert_eq!(metrics.sample, 4);
        assert_eq!(metrics.win_rate, Some(100.0));
        assert_eq!(metrics.kda, Some(8.0));
        // 4 场样本均为当前英雄 103 → 切到“当前英雄”口径。
        assert!(metrics.champion_scope);
        // 同队 3 场：队友也带 队伍 1；敌方为空样本 → 空态横幅且无指标/标签。
        assert_eq!(
            blue[1]
                .as_ref()
                .and_then(|row| row.pre_group.as_ref())
                .map(|pg| pg.name.as_str()),
            Some("队伍 1")
        );
        let enemy_row = red[0].as_ref().expect("enemy row");
        assert_eq!(enemy_row.record_status, ScoutStatus::Empty);
        assert_eq!(
            enemy_row.record_status.banner().map(|banner| banner.label),
            Some("暂无近期对局")
        );
        assert!(enemy_row.metrics.is_none());
        assert!(enemy_row.tags.is_empty());
        assert!(enemy_row.pre_group.is_none());
        assert_eq!(state.game_teams.len(), 3);
    }

    #[test]
    fn no_lcu_run_job_reports_error_without_panic() {
        // 无 LCU 环境：后台任务应返回可重试错误而非 panic（不依赖本机是否运行客户端）。
        let job = JobSpec {
            token: 1,
            epoch: 0,
            generation: 0,
            kind: JobKind::Lobby,
            input: JobInput::Lobby,
            known_profiles: HashMap::new(),
            account: Account {
                port: None,
                puuid: "p-test".to_owned(),
                summoner_id: 1,
            },
        };
        let outcome = run_job(&job);
        // 有 LCU 时可能读到真实大厅（成功）；无 LCU 时必须是 error 而不是 panic。
        if outcome.error.is_none() {
            assert!(outcome.raw.is_some());
        } else {
            assert!(
                outcome.error.as_deref().unwrap_or("").contains("大厅")
                    || outcome.error.as_deref().unwrap_or("").contains("客户端")
            );
        }
    }
}
