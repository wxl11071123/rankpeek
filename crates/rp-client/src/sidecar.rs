//! 独立 LCU 查询侧车（不依赖 crate::LcuWatcher，供 UI 后台线程使用）。
//!
//! 用途：对战信息页在选人阶段补全队友/对手的昵称、等级、头像、双段位与位置。
//! 每次调用重新发现 LCU 凭据（约十几毫秒），不共享 watcher 状态；超时 5s，
//! 失败返回 QueryError，不 panic、不阻塞 UI（调用方须放在工作线程）。

use rp_core::champ_select::ChampSelectSnapshot;
use rp_core::client::RankedInfo;

use crate::auth::LcuAuth;
use crate::backend::{LcuBackend, WindowsLcuBackend, SESSION_PATH, SUMMONER_PATH};
use crate::query::{self, map_http_status, parse_profile, parse_ranked, QueryError};
use crate::win;

/// 一次查询超时（毫秒）。
const QUERY_TIMEOUT_MS: u32 = 5_000;

/// 召唤师简要资料。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SummonerBrief {
    pub puuid: String,
    pub summoner_id: u64,
    pub game_name: String,
    pub tag_line: String,
    pub level: u32,
    pub profile_icon_id: u32,
}

/// 选人阶段单个玩家的补全信息。
#[derive(Debug, Clone, PartialEq)]
pub struct ChampSelectPlayerInfo {
    pub cell_id: i32,
    pub team: i32,
    /// 玩家 puuid（LCU 资料缺 puuid 时为空；隐私掩码优先按 puuid 哈希）。
    pub puuid: String,
    pub champion_id: i32,
    pub assigned_position: String,
    pub summoner_id: u64,
    pub game_name: String,
    pub tag_line: String,
    pub level: u32,
    pub profile_icon_id: u32,
    pub ranked: Vec<RankedInfo>,
    pub is_local: bool,
}

impl ChampSelectPlayerInfo {
    /// 显示名：gameName#tagLine；缺失时回退“召唤师 #id”。
    pub fn display_name(&self) -> String {
        if self.game_name.is_empty() {
            format!("召唤师 #{}", self.summoner_id)
        } else if self.tag_line.is_empty() {
            self.game_name.clone()
        } else {
            format!("{}#{}", self.game_name, self.tag_line)
        }
    }
}

/// 大厅成员（/lol-lobby/v2/lobby members[]）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LobbyMember {
    pub puuid: String,
    pub summoner_id: u64,
    pub summoner_name: String,
    pub position: String,
    pub is_leader: bool,
}

/// 大厅信息（只保留对战信息页需要的最小字段）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LobbyInfo {
    pub queue_id: Option<i32>,
    pub game_mode: Option<String>,
    pub members: Vec<LobbyMember>,
}

/// 对局会话玩家（/lol-gameflow/v1/session gameData.teamOne/teamTwo[]）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameSessionPlayer {
    pub puuid: String,
    pub champion_id: i32,
    pub selected_position: String,
    pub assigned_position: String,
    pub team_position: String,
    pub individual_position: String,
}

impl GameSessionPlayer {
    /// 旧版 currentPosition 取值顺序：teamPosition → selectedPosition → assignedPosition → individualPosition。
    pub fn position(&self) -> &str {
        [
            self.team_position.as_str(),
            self.selected_position.as_str(),
            self.assigned_position.as_str(),
            self.individual_position.as_str(),
        ]
        .into_iter()
        .map(str::trim)
        .find(|value| !value.is_empty())
        .unwrap_or("")
    }
}

/// /lol-gameflow/v1/session 的 playerChampionSelections[]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChampionSelection {
    pub puuid: String,
    pub champion_id: i32,
}

/// 对局会话（/lol-gameflow/v1/session）：阶段、gameId、队列与双方队伍。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameflowSession {
    pub phase: Option<String>,
    pub game_id: Option<i64>,
    pub queue_id: Option<i32>,
    pub game_mode: Option<String>,
    pub team_one: Vec<GameSessionPlayer>,
    pub team_two: Vec<GameSessionPlayer>,
    pub champion_selections: Vec<ChampionSelection>,
}

impl GameflowSession {
    /// 按 puuid 查 championId：优先 teamOne/teamTwo，其次 playerChampionSelections。
    pub fn champion_for(&self, puuid: &str) -> i32 {
        let from_team = self
            .team_one
            .iter()
            .chain(self.team_two.iter())
            .find(|player| player.puuid == puuid)
            .map(|player| player.champion_id)
            .unwrap_or(0);
        if from_team > 0 {
            return from_team;
        }
        self.champion_selections
            .iter()
            .find(|selection| selection.puuid == puuid)
            .map(|selection| selection.champion_id)
            .unwrap_or(0)
    }
}

/// 独立查询侧车（持有发现到的 LCU 凭据；token 不打印/不外泄）。
pub struct LcuSidecar {
    auth: LcuAuth,
    timeout_ms: u32,
}

impl LcuSidecar {
    pub fn port(&self) -> u16 {
        self.auth.port
    }

    /// 发现本机 LCU 凭据；未运行时返回 None（UI 显示“客户端未连接”）。
    pub fn connect() -> Option<Self> {
        let backend = WindowsLcuBackend::default();
        backend.discover().map(|auth| Self {
            auth,
            timeout_ms: QUERY_TIMEOUT_MS,
        })
    }

    fn get(&self, path: &str) -> Result<String, QueryError> {
        let (status, body) = win::http_get(
            self.auth.port,
            Some(&self.auth.token),
            path,
            self.timeout_ms,
        )
        .ok_or(QueryError::Network)?;
        map_http_status(status)?;
        Ok(body)
    }

    /// 按 summonerId 取资料（GET /lol-summoner/v1/summoners/{id}）。
    pub fn summoner_brief(&self, summoner_id: u64) -> Result<SummonerBrief, QueryError> {
        let body = self.get(&format!("/lol-summoner/v1/summoners/{summoner_id}"))?;
        brief_from_body(&body)
    }

    /// 读取 LCU 游戏资源 JSON（OP.GG 详情页图标路径映射用）。
    pub fn asset_json(&self, path: &str) -> Result<String, QueryError> {
        self.get(path)
    }

    /// 读取 LCU 游戏资源二进制（OP.GG 符文灰态纹理生成用，不打印 token）。
    pub fn asset_bytes(&self, path: &str) -> Result<Vec<u8>, QueryError> {
        let (status, body) = win::http_get_bytes(
            self.auth.port,
            Some(&self.auth.token),
            path,
            self.timeout_ms,
        )
        .ok_or(QueryError::Network)?;
        map_http_status(status)?;
        Ok(body)
    }

    /// 按 puuid 取召唤师简要资料（GET /lol-summoner/v2/summoners/puuid/{puuid}）。
    pub fn summoner_by_puuid(&self, puuid: &str) -> Result<SummonerBrief, QueryError> {
        let body = self.get(&format!("/lol-summoner/v2/summoners/puuid/{puuid}"))?;
        brief_from_body(&body)
    }

    /// 取对局会话（GET /lol-gameflow/v1/session）：阶段/gameId/队列/双方队伍。
    pub fn gameflow_session(&self) -> Result<GameflowSession, QueryError> {
        let body = self.get(SESSION_PATH)?;
        parse_gameflow_session(&body).ok_or(QueryError::Parse)
    }

    /// 取大厅（GET /lol-lobby/v2/lobby）：成员列表与队列。
    pub fn lobby(&self) -> Result<LobbyInfo, QueryError> {
        let body = self.get(LOBBY_PATH)?;
        parse_lobby(&body).ok_or(QueryError::Parse)
    }

    /// 取选人会话（GET /lol-champ-select/v1/session）；仅在有需要时补全队伍数据。
    pub fn champ_select_session(&self) -> Result<ChampSelectSnapshot, QueryError> {
        let body = self.get(crate::backend::CHAMP_SELECT_PATH)?;
        crate::parse::parse_champ_select_body(&body).ok_or(QueryError::Parse)
    }

    /// 按 puuid 取双段位（GET /lol-ranked/v1/ranked-stats/{puuid}）。
    pub fn ranked(&self, puuid: &str) -> Result<Vec<RankedInfo>, QueryError> {
        let body = self.get(&format!("/lol-ranked/v1/ranked-stats/{puuid}"))?;
        parse_ranked(&body)
    }

    /// Verify the account on this connection before writing its local history cache.
    pub fn current_summoner(&self) -> Result<SummonerBrief, QueryError> {
        brief_from_body(&self.get(SUMMONER_PATH)?)
    }

    /// Retain the original games so the history view can also use the summary's assets.
    pub fn recent_history(
        &self,
        puuid: &str,
        count: usize,
    ) -> Result<Vec<serde_json::Value>, QueryError> {
        collect_history(count, |start, size| {
            let path = if start == 0 {
                query::recent_history_path(puuid, size)
            } else {
                query::match_history_page_path(puuid, start, size)
            };
            query::parse_history_games(&self.get(&path)?)
        })
    }

    /// One SGP request for the same scoreboard batch as player lookup.
    pub fn recent_scoreboards(&self, puuid: &str, count: usize) -> Result<Vec<String>, String> {
        let count = count.clamp(1, 50);
        let body = crate::sgp::history_body(puuid, 0, count, |path| self.get(path))?;
        crate::sgp::history_scoreboards(&body, count)
    }

    /// Read the game ID from the session that is currently being finalized.
    pub fn postgame_id(&self) -> Result<Option<i64>, QueryError> {
        let body = self.get(SESSION_PATH)?;
        Ok(postgame_id_from_body(&body))
    }

    /// The client may only retain full data for a subset of games.
    pub fn game_detail(&self, game_id: i64) -> Result<String, QueryError> {
        self.get(&format!("/lol-match-history/v1/games/{game_id}"))
    }

    /// 读取单局详情并解析出 puuid -> teamId 映射（开黑标记用；缺数据返回 Ok(空)）。
    pub fn game_team_map(
        &self,
        game_id: i64,
    ) -> Result<std::collections::HashMap<String, i32>, QueryError> {
        let body = self.game_detail(game_id)?;
        Ok(parse_game_team_map(&body).unwrap_or_default())
    }

    /// Fetch the single-game SGP payload that supplies the full scoreboard.
    pub fn sgp_game_detail(&self, game_id: i64, region: &str) -> Result<String, String> {
        crate::sgp::game_detail(game_id, region, |path| self.get(path))
    }

    /// 选人快照补全：逐玩家取昵称/等级/头像 + 段位；单个玩家失败时保留召唤师 id 占位。
    pub fn enrich_champ_select(&self, session: &ChampSelectSnapshot) -> Vec<ChampSelectPlayerInfo> {
        let mut infos = Vec::with_capacity(session.my_team.len() + session.their_team.len());
        for player in session.my_team.iter().chain(session.their_team.iter()) {
            let mut info = ChampSelectPlayerInfo {
                cell_id: player.cell_id,
                team: player.team,
                puuid: String::new(),
                champion_id: if player.champion_id > 0 {
                    player.champion_id
                } else {
                    player.champion_pick_intent
                },
                assigned_position: player.assigned_position.clone(),
                summoner_id: player.summoner_id,
                game_name: String::new(),
                tag_line: String::new(),
                level: 0,
                profile_icon_id: 0,
                ranked: Vec::new(),
                is_local: player.cell_id == session.local_player_cell_id,
            };
            if let Ok(brief) = self.summoner_brief(player.summoner_id) {
                info.puuid = brief.puuid.clone();
                info.game_name = brief.game_name;
                info.tag_line = brief.tag_line;
                info.level = brief.level;
                info.profile_icon_id = brief.profile_icon_id;
                if let Ok(ranked) = self.ranked(&brief.puuid) {
                    info.ranked = ranked;
                }
            }
            infos.push(info);
        }
        infos
    }
}

/// 大厅路径（旧版 GameFlowService.getLobby）。
pub const LOBBY_PATH: &str = "/lol-lobby/v2/lobby";

fn as_string(value: Option<&serde_json::Value>) -> String {
    value
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

fn as_positive_i64(value: Option<&serde_json::Value>) -> Option<i64> {
    value
        .and_then(|raw| {
            raw.as_i64().or_else(|| {
                raw.as_str()
                    .and_then(|text| text.trim().parse::<i64>().ok())
            })
        })
        .filter(|id| *id > 0)
}

fn session_players_from_value(value: Option<&serde_json::Value>) -> Vec<GameSessionPlayer> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|players| {
            players
                .iter()
                .map(|raw| GameSessionPlayer {
                    puuid: as_string(raw.get("puuid")),
                    champion_id: as_positive_i64(raw.get("championId"))
                        .or_else(|| raw.get("championId").and_then(serde_json::Value::as_i64))
                        .unwrap_or(0) as i32,
                    selected_position: as_string(raw.get("selectedPosition")),
                    assigned_position: as_string(raw.get("assignedPosition")),
                    team_position: as_string(raw.get("teamPosition")),
                    individual_position: as_string(raw.get("individualPosition")),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 解析 /lol-gameflow/v1/session。
///
/// 仅校验是 JSON 对象；字段缺失按空处理（GameStart 可能瞬态无 gameData）。
pub fn parse_gameflow_session(body: &str) -> Option<GameflowSession> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if !value.is_object() {
        return None;
    }
    let game_data = value.get("gameData").filter(|data| data.is_object());
    let phase = value
        .get("phase")
        .and_then(serde_json::Value::as_str)
        .map(|phase| phase.trim().to_owned())
        .filter(|phase| !phase.is_empty());
    let game_id = game_data.and_then(|data| as_positive_i64(data.get("gameId")));
    let queue_id = game_data
        .and_then(|data| data.pointer("/queue/id"))
        .and_then(|id| id.as_i64())
        .or_else(|| {
            game_data
                .and_then(|data| data.get("queueId"))
                .and_then(|id| id.as_i64())
        })
        .filter(|id| *id > 0)
        .map(|id| id as i32);
    let game_mode = game_data
        .map(|data| as_string(data.get("gameMode")))
        .filter(|mode| !mode.is_empty());
    let team_one = session_players_from_value(game_data.and_then(|data| data.get("teamOne")));
    let team_two = session_players_from_value(game_data.and_then(|data| data.get("teamTwo")));
    let champion_selections = game_data
        .and_then(|data| data.get("playerChampionSelections"))
        .and_then(serde_json::Value::as_array)
        .map(|selections| {
            selections
                .iter()
                .map(|raw| ChampionSelection {
                    puuid: as_string(raw.get("puuid")),
                    champion_id: raw
                        .get("championId")
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(0) as i32,
                })
                .collect()
        })
        .unwrap_or_default();
    Some(GameflowSession {
        phase,
        game_id,
        queue_id,
        game_mode,
        team_one,
        team_two,
        champion_selections,
    })
}

/// 解析 /lol-lobby/v2/lobby。
///
/// 队列 id 兼容顶层 queueId 与 gameConfig.queueId（旧版 resolveLobbyQueueId 顺序）。
pub fn parse_lobby(body: &str) -> Option<LobbyInfo> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if !value.is_object() {
        return None;
    }
    let top_queue = value
        .get("queueId")
        .and_then(serde_json::Value::as_i64)
        .filter(|id| *id > 0);
    let config_queue = value
        .pointer("/gameConfig/queueId")
        .and_then(serde_json::Value::as_i64)
        .filter(|id| *id > 0);
    let queue_id = top_queue.or(config_queue).map(|id| id as i32);
    let game_mode = {
        let top = as_string(value.get("gameMode"));
        if top.is_empty() {
            as_string(value.pointer("/gameConfig/gameMode"))
        } else {
            top
        }
    };
    let members = value
        .get("members")
        .and_then(serde_json::Value::as_array)
        .map(|members| {
            members
                .iter()
                .map(|raw| LobbyMember {
                    puuid: as_string(raw.get("puuid")),
                    summoner_id: raw
                        .get("summonerId")
                        .and_then(|id| {
                            id.as_u64().or_else(|| {
                                id.as_str().and_then(|text| text.trim().parse::<u64>().ok())
                            })
                        })
                        .unwrap_or(0),
                    summoner_name: as_string(raw.get("summonerName")),
                    position: as_string(raw.get("position")),
                    is_leader: raw
                        .get("isLeader")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default();
    Some(LobbyInfo {
        queue_id,
        game_mode: (!game_mode.is_empty()).then_some(game_mode),
        members,
    })
}

fn postgame_id_from_body(body: &str) -> Option<i64> {
    let session: serde_json::Value = serde_json::from_str(body).ok()?;
    match session.get("phase")?.as_str()? {
        "WaitingForStats" | "PreEndOfGame" | "EndOfGame" => session
            .pointer("/gameData/gameId")?
            .as_i64()
            .filter(|id| *id > 0),
        _ => None,
    }
}

/// 从 LCU 单局详情解析 puuid -> teamId（participants 的 teamId + participantIdentities 的 puuid）。
/// 只在两者都完整时返回映射；缺失/不完整时返回 None（上游按“无开黑数据”处理，不臆造）。
pub fn parse_game_team_map(body: &str) -> Option<std::collections::HashMap<String, i32>> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let participants = value.get("participants")?.as_array()?;
    let identities = value.get("participantIdentities")?.as_array()?;
    let mut team_by_participant = std::collections::HashMap::new();
    for participant in participants {
        let id = participant.get("participantId")?.as_i64()?;
        let team = participant.get("teamId")?.as_i64()? as i32;
        team_by_participant.insert(id, team);
    }
    let mut map = std::collections::HashMap::new();
    for identity in identities {
        let Some(id) = identity
            .get("participantId")
            .and_then(serde_json::Value::as_i64)
        else {
            continue;
        };
        let Some(puuid) = identity
            .pointer("/player/puuid")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|puuid| !puuid.is_empty())
        else {
            continue;
        };
        if let Some(team) = team_by_participant.get(&id) {
            map.insert(puuid.to_owned(), *team);
        }
    }
    if map.len() < 2 {
        return None;
    }
    Some(map)
}

fn brief_from_body(body: &str) -> Result<SummonerBrief, QueryError> {
    let profile = parse_profile(body)?;
    Ok(SummonerBrief {
        puuid: profile.puuid,
        summoner_id: profile.summoner_id,
        game_name: profile.game_name,
        tag_line: profile.tag_line,
        level: profile.level,
        profile_icon_id: profile.profile_icon_id,
    })
}

fn collect_history(
    count: usize,
    mut fetch: impl FnMut(usize, usize) -> Result<Vec<serde_json::Value>, QueryError>,
) -> Result<Vec<serde_json::Value>, QueryError> {
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for start in (0..count).step_by(20) {
        let size = (count - start).min(20);
        let rows = match fetch(start, size) {
            Ok(rows) => rows,
            Err(_) if !result.is_empty() => break,
            Err(e) => return Err(e),
        };
        let n = rows.len();
        let before = result.len();
        result.extend(rows.into_iter().take(size).filter(|row| {
            row.get("gameId")
                .or_else(|| row.get("id"))
                .and_then(|v| v.as_i64())
                .is_none_or(|id| seen.insert(id))
        }));
        if n < size || before == result.len() {
            break;
        }
    }
    Ok(result)
}

#[test]
fn history_pages_are_bounded_and_keep_partial_results() {
    let page = |start: usize, size: usize| {
        Ok((start..start + size)
            .map(|i| serde_json::json!({"gameId":i+1}))
            .collect())
    };
    let mut calls = Vec::new();
    let rows = collect_history(50, |i, n| {
        calls.push((i, n));
        page(i, n)
    })
    .unwrap();
    assert_eq!(calls, [(0, 20), (20, 20), (40, 10)]);
    assert_eq!(rows.len(), 50);
    assert_eq!(collect_history(50, |_, n| page(0, n)).unwrap().len(), 20);
    assert_eq!(
        collect_history(50, |i, n| if i > 0 {
            Err(QueryError::Network)
        } else {
            page(i, n)
        })
        .unwrap()
        .len(),
        20
    );
    assert!(collect_history(50, |_, _| Err(QueryError::Network)).is_err());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reports_a_game_id_from_a_postgame_session() {
        for phase in ["WaitingForStats", "PreEndOfGame", "EndOfGame"] {
            let body = format!(r#"{{"phase":"{phase}","gameData":{{"gameId":9000000201}}}}"#);
            assert_eq!(postgame_id_from_body(&body), Some(9_000_000_201));
        }
        assert_eq!(
            postgame_id_from_body(r#"{"phase":"InProgress","gameData":{"gameId":9000000201}}"#),
            None
        );
        assert_eq!(
            postgame_id_from_body(r#"{"phase":"EndOfGame","gameData":{"gameId":0}}"#),
            None
        );
    }

    #[test]
    fn parses_summoner_brief_from_fixture() {
        let brief = brief_from_body(include_str!("../fixtures/profile.json")).expect("brief");
        assert_eq!(brief.game_name, "测试玩家");
        assert_eq!(brief.tag_line, "12345");
        assert_eq!(brief.level, 110);
        assert_eq!(brief.profile_icon_id, 3546);
        assert!(!brief.puuid.is_empty());
    }

    #[test]
    fn display_name_fallbacks() {
        let mut info = ChampSelectPlayerInfo {
            cell_id: 1,
            team: 100,
            puuid: String::new(),
            champion_id: 103,
            assigned_position: "mid".to_owned(),
            summoner_id: 42,
            game_name: String::new(),
            tag_line: String::new(),
            level: 0,
            profile_icon_id: 0,
            ranked: Vec::new(),
            is_local: true,
        };
        assert_eq!(info.display_name(), "召唤师 #42");
        info.game_name = "测试玩家".to_owned();
        assert_eq!(info.display_name(), "测试玩家");
        info.tag_line = "12345".to_owned();
        assert_eq!(info.display_name(), "测试玩家#12345");
    }

    #[test]
    fn parses_gameflow_session_teams_game_id_and_champions() {
        let session = parse_gameflow_session(include_str!("../fixtures/gameflow_session.json"))
            .expect("session");
        assert_eq!(session.phase.as_deref(), Some("InProgress"));
        assert_eq!(session.game_id, Some(9_000_000_201));
        assert_eq!(session.queue_id, Some(420));
        assert_eq!(session.game_mode.as_deref(), Some("CLASSIC"));
        assert_eq!(session.team_one.len(), 5);
        assert_eq!(session.team_two.len(), 5);
        assert_eq!(session.team_one[0].puuid, "p-ally-top");
        assert_eq!(session.team_one[0].champion_id, 266);
        assert_eq!(session.team_one[0].position(), "top");
        // teamPosition → selectedPosition → assignedPosition → individualPosition 的旧版顺序
        assert_eq!(session.team_one[1].position(), "jungle");
        assert_eq!(session.team_one[2].position(), "mid");
        assert_eq!(session.team_one[4].position(), "utility");
        assert_eq!(session.team_two[4].champion_id, 111);
        // 队伍缺 championId 时回退 playerChampionSelections
        assert_eq!(session.champion_for("p-ally-mid"), 103);
        assert_eq!(session.champion_for("p-enemy-top"), 86);
        assert_eq!(session.champion_for("nobody"), 0);
    }

    #[test]
    fn gameflow_session_tolerates_phase_only_and_rejects_garbage() {
        let transient = parse_gameflow_session(r#"{"phase":"GameStart"}"#).expect("transient");
        assert_eq!(transient.phase.as_deref(), Some("GameStart"));
        assert_eq!(transient.game_id, None);
        assert!(transient.team_one.is_empty() && transient.team_two.is_empty());
        assert!(parse_gameflow_session("not-json").is_none());
        assert!(parse_gameflow_session("[]").is_none());
        // gameId<=0 视为缺失，避免后置把 0 当成对局编号
        let zero =
            parse_gameflow_session(r#"{"phase":"EndOfGame","gameData":{"gameId":0}}"#).unwrap();
        assert_eq!(zero.game_id, None);
    }

    #[test]
    fn parses_lobby_members_and_queue_preference() {
        let lobby = parse_lobby(include_str!("../fixtures/lobby.json")).expect("lobby");
        assert_eq!(lobby.queue_id, Some(420));
        assert_eq!(lobby.game_mode.as_deref(), Some("CLASSIC"));
        assert_eq!(lobby.members.len(), 3);
        assert_eq!(lobby.members[0].puuid, "me-puuid-0001");
        assert_eq!(lobby.members[0].summoner_id, 1001);
        assert_eq!(lobby.members[0].summoner_name, "测试本人");
        assert_eq!(lobby.members[0].position, "mid");
        assert!(lobby.members[0].is_leader);
        assert!(!lobby.members[1].is_leader);
        // gameConfig.queueId 兜底 + 空 members + 非对象拒绝
        let fallback = parse_lobby(r#"{"gameConfig":{"queueId":2400,"gameMode":"KIWI"}}"#).unwrap();
        assert_eq!(fallback.queue_id, Some(2400));
        assert_eq!(fallback.game_mode.as_deref(), Some("KIWI"));
        assert!(fallback.members.is_empty());
        assert!(parse_lobby("oops").is_none());
        assert!(parse_lobby("[]").is_none());
    }

    #[test]
    fn postgame_session_parses_generated_game_id_for_delayed_stats() {
        let body = include_str!("../fixtures/gameflow_session.json");
        // InProgress 夹具即使带 gameId 也不应被当作赛后待打开
        assert_eq!(postgame_id_from_body(body), None);
    }

    #[test]
    fn brief_rejects_bad_payload() {
        assert_eq!(brief_from_body("not-json"), Err(QueryError::Parse));
    }

    #[test]
    fn sidecar_discovers_or_skips_without_panic() {
        // 本机无 LCU 时应返回 None，有 LCU 时应可连接；两种情况都不能 panic。
        let _ = LcuSidecar::connect().map(|sidecar| {
            let _ = sidecar.summoner_brief(1);
            let _ = sidecar.ranked("00000000-0000-0000-0000-000000000000");
        });
    }

    #[test]
    fn parses_game_team_map_from_detail_participants_and_identities() {
        let body = r#"{"participants":[{"participantId":1,"teamId":100},{"participantId":6,"teamId":200}],"participantIdentities":[{"participantId":1,"player":{"puuid":"p-a"}},{"participantId":6,"player":{"puuid":"p-b"}}]}"#;
        let map = parse_game_team_map(body).expect("team map");
        assert_eq!(map.get("p-a"), Some(&100));
        assert_eq!(map.get("p-b"), Some(&200));
        assert_eq!(map.len(), 2);
        // 不完整/无身份时不臆造映射。
        assert!(parse_game_team_map(r#"{"participants":[],"participantIdentities":[]}"#).is_none());
        assert!(parse_game_team_map(
            r#"{"participants":[{"participantId":1,"teamId":100}],"participantIdentities":[{"participantId":1,"player":{"puuid":"p-a"}}]}"#
        )
        .is_none());
        assert!(parse_game_team_map("not json").is_none());
    }
}
