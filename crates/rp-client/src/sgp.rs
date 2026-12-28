//! SGP match history and scoreboards, using the regional routes from RankPeek 1.6.1.

use std::io::Read;
use std::time::Duration;

use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::query::{self, MatchSummary, QueryError};

const SERVERS: &str = include_str!("../fixtures/sgp-league-servers.json");
const MAX_GAME_BODY_BYTES: u64 = 2 * 1024 * 1024;
const MAX_HISTORY_BODY_BYTES: u64 = 16 * 1024 * 1024;
const USER_AGENT: &str = "LeagueOfLegendsClient/14.13.596.7996 (rcp-be-lol-match-history)";
const MAX_TIMELINE_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// SGP 请求错误分类（时间线/详情共用，UI 可据此提示重试、限流、过期或离线）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SgpError {
    /// HTTP 429，被限流。
    RateLimited,
    /// 请求超时。
    Timeout,
    /// 无法连接 SGP/客户端离线。
    Offline,
    /// 会话/授权过期（401/403 或缺少 token）。
    Expired,
    /// 响应解析/结构校验失败（含 gameId 不匹配、无帧）。
    Parse(String),
    /// 其它 HTTP 状态。
    Http(u16),
    /// 区服/凭据配置不可用。
    Unavailable(String),
}

impl SgpError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::RateLimited => "rate_limited",
            Self::Timeout => "timeout",
            Self::Offline => "offline",
            Self::Expired => "expired",
            Self::Parse(_) => "parse",
            Self::Http(_) => "http",
            Self::Unavailable(_) => "unavailable",
        }
    }

    pub fn retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimited | Self::Timeout | Self::Offline | Self::Http(_) | Self::Expired
        )
    }
}

impl std::fmt::Display for SgpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RateLimited => write!(f, "SGP 请求被限流（HTTP 429），请稍后重试"),
            Self::Timeout => write!(f, "SGP 请求超时，请重试"),
            Self::Offline => write!(f, "SGP 不可达：客户端离线或网络不可用"),
            Self::Expired => write!(f, "SGP 会话已过期，请刷新客户端连接后重试"),
            Self::Parse(message) => write!(f, "SGP 时间线解析失败：{message}"),
            Self::Http(status) => write!(f, "SGP HTTP {status}"),
            Self::Unavailable(message) => write!(f, "SGP 不可用：{message}"),
        }
    }
}

impl std::error::Error for SgpError {}

/// 原始时间线响应（含解析后的真实 SGP server id，供缓存 region 键使用）。
#[derive(Debug, Clone)]
pub(crate) struct TimelineResponse {
    pub server_id: String,
    pub body: Vec<u8>,
}

struct ResolvedRoute {
    server_id: String,
    base_url: String,
    session: String,
    entitlements: String,
}

#[derive(Deserialize)]
struct Config {
    servers: Vec<Server>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Server {
    platform_id: String,
    #[serde(default)]
    aliases: Vec<String>,
    sgp_server_id: Option<String>,
    match_history_base_url: Option<String>,
}

pub(crate) fn game_detail(
    game_id: i64,
    region: &str,
    lcu_get: impl Fn(&str) -> Result<String, QueryError>,
) -> Result<String, String> {
    let body = get_match_history(region, MAX_GAME_BODY_BYTES, lcu_get, |server| {
        format!("/match-history-query/v1/products/lol/{server}_{game_id}/SUMMARY")
    })?;
    normalize_game(&body).ok_or_else(|| "SGP 未返回完整的双方战绩".to_owned())
}

/// 拉取单场 DETAILS（时间线原始响应）；route/错误分类保留给上层。
pub(crate) fn game_timeline(
    game_id: i64,
    region: &str,
    lcu_get: impl Fn(&str) -> Result<String, QueryError>,
) -> Result<TimelineResponse, SgpError> {
    if game_id <= 0 {
        return Err(SgpError::Parse("无效的对局编号".to_owned()));
    }
    let route = resolve_route(region, &lcu_get)?;
    let path = format!(
        "/match-history-query/v1/products/lol/{}_{}/DETAILS",
        route.server_id, game_id
    );
    let body = execute_get(&route, &path, MAX_TIMELINE_BODY_BYTES)?;
    Ok(TimelineResponse {
        server_id: route.server_id.clone(),
        body,
    })
}

/// 仅解析真实 SGP server id（如 HN1），不发 SGP 业务请求。
pub(crate) fn resolve_region_id(
    region: &str,
    lcu_get: impl Fn(&str) -> Result<String, QueryError>,
) -> Result<String, SgpError> {
    resolve_route(region, &lcu_get).map(|route| route.server_id)
}

pub(crate) fn player_history(
    puuid: &str,
    start: usize,
    count: usize,
    lcu_get: impl Fn(&str) -> Result<String, QueryError>,
) -> Result<(Vec<MatchSummary>, usize), String> {
    let body = history_body(puuid, start, count, lcu_get)?;
    parse_player_history(&body, puuid, count)
}

pub(crate) fn history_body(
    puuid: &str,
    start: usize,
    count: usize,
    lcu_get: impl Fn(&str) -> Result<String, QueryError>,
) -> Result<Vec<u8>, String> {
    let player = query::url_encode_component(puuid);
    get_match_history("", MAX_HISTORY_BODY_BYTES, lcu_get, |_| {
        format!(
            "/match-history-query/v1/products/lol/player/{player}/SUMMARY?startIndex={start}&count={count}"
        )
    })
}

pub(crate) fn get_match_history(
    region: &str,
    max_body_bytes: u64,
    lcu_get: impl Fn(&str) -> Result<String, QueryError>,
    path: impl FnOnce(&str) -> String,
) -> Result<Vec<u8>, String> {
    let route = resolve_route(region, &lcu_get).map_err(|error| error.to_string())?;
    let target = path(&route.server_id);
    execute_get(&route, &target, max_body_bytes).map_err(|error| error.to_string())
}

fn resolve_route(
    region: &str,
    lcu_get: &impl Fn(&str) -> Result<String, QueryError>,
) -> Result<ResolvedRoute, SgpError> {
    let config: Config = serde_json::from_str(SERVERS)
        .map_err(|_| SgpError::Unavailable("SGP 区服表无效".to_owned()))?;
    let session = lcu_token(
        lcu_get("/lol-rso-auth/v1/authorization/access-token"),
        &["token", "accessToken"],
        "会话凭据",
    )?;
    let route = find_server(&config, region)
        .or_else(|| {
            lcu_get("/riotclient/region-locale")
                .ok()
                .and_then(|body| serde_json::from_str(&body).ok())
                .and_then(|locale| server_from_claims(&config, &locale))
        })
        .or_else(|| token_claims(&session).and_then(|claims| server_from_claims(&config, &claims)))
        .ok_or_else(|| SgpError::Unavailable("SGP 无法识别该对局区服".to_owned()))?;
    let entitlements = lcu_token(
        lcu_get("/entitlements/v1/token"),
        &["entitlements", "entitlementsToken", "token", "accessToken"],
        "访问授权",
    )?;
    let server_id = route
        .sgp_server_id
        .as_deref()
        .ok_or_else(|| SgpError::Unavailable("SGP 缺少区服 ID".to_owned()))?
        .trim()
        .to_ascii_uppercase();
    let base_url = route
        .match_history_base_url
        .as_deref()
        .filter(|url| url.starts_with("https://"))
        .ok_or_else(|| SgpError::Unavailable("SGP 区服没有 HTTPS 战绩地址".to_owned()))?
        .trim_end_matches('/')
        .to_owned();
    Ok(ResolvedRoute {
        server_id,
        base_url,
        session,
        entitlements,
    })
}

fn execute_get(
    route: &ResolvedRoute,
    path: &str,
    max_body_bytes: u64,
) -> Result<Vec<u8>, SgpError> {
    let url = format!("{}{}", route.base_url, path);
    let tls = native_tls::TlsConnector::new()
        .map_err(|_| SgpError::Unavailable("SGP TLS 初始化失败".to_owned()))?;
    let response = ureq::AgentBuilder::new()
        .tls_connector(std::sync::Arc::new(tls))
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build()
        .get(&url)
        .set("User-Agent", USER_AGENT)
        .set("Authorization", &format!("Bearer {}", route.session))
        .set("Entitlements-JWT", &route.entitlements)
        .call()
        .map_err(classify_ureq_error)?;
    if response.status() != 200 {
        return Err(SgpError::Http(response.status()));
    }
    let mut body = Vec::new();
    response
        .into_reader()
        .take(max_body_bytes + 1)
        .read_to_end(&mut body)
        .map_err(|_| SgpError::Timeout)?;
    if body.len() as u64 > max_body_bytes {
        return Err(SgpError::Parse("SGP 响应超过大小上限".to_owned()));
    }
    Ok(body)
}

/// 纯函数：HTTP 状态分类（测试 429/401/403/5xx）。
fn classify_http_status(status: u16) -> SgpError {
    match status {
        429 => SgpError::RateLimited,
        401 | 403 => SgpError::Expired,
        other => SgpError::Http(other),
    }
}

fn classify_ureq_error(error: ureq::Error) -> SgpError {
    match error {
        ureq::Error::Status(status, _) => classify_http_status(status),
        ureq::Error::Transport(transport) => {
            let timed_out = std::error::Error::source(&transport)
                .and_then(|source| source.downcast_ref::<std::io::Error>())
                .is_some_and(|error| {
                    matches!(
                        error.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    )
                });
            if timed_out {
                SgpError::Timeout
            } else {
                SgpError::Offline
            }
        }
    }
}

// Share response unwrapping between the lookup page and the local history cache.
fn map_history<T>(
    body: &[u8],
    count: usize,
    mut parse: impl FnMut(&Value) -> Option<T>,
) -> Result<(Vec<T>, usize), String> {
    let response: Value = serde_json::from_slice(body).map_err(|_| "SGP 战绩列表格式无效")?;
    let games = response
        .as_array()
        .or_else(|| {
            ["/games/games", "/data/games/games", "/data/games", "/games"]
                .iter()
                .find_map(|path| response.pointer(path).and_then(Value::as_array))
        })
        .ok_or("SGP 未返回战绩列表")?;
    let matches: Vec<_> = games
        .iter()
        .take(count)
        .filter_map(|entry| {
            let parsed;
            let game = if let Some(raw) = entry["json"].as_str() {
                parsed = serde_json::from_str(raw).ok()?;
                game_object(&parsed, 4)?
            } else {
                game_object(entry, 4)?
            };
            parse(game)
        })
        .collect();
    if matches.is_empty() && !games.is_empty() {
        return Err("SGP 返回的战绩无法解析".to_owned());
    }
    Ok((matches, games.len().min(count)))
}

pub(crate) fn history_scoreboards(body: &[u8], count: usize) -> Result<Vec<String>, String> {
    let (rows, expected) = map_history(body, count, normalize_scoreboard)?;
    if rows.len() != expected {
        return Err("SGP 战绩批次不完整".to_owned());
    }
    Ok(rows)
}

fn parse_player_history(
    body: &[u8],
    puuid: &str,
    count: usize,
) -> Result<(Vec<MatchSummary>, usize), String> {
    let (mut matches, received) = map_history(body, count, |game| {
        let participants = game.get("participants")?.as_array()?;
        let identity = game
            .get("participantIdentities")
            .or_else(|| game.get("identities"))
            .and_then(Value::as_array)
            .and_then(|identities| {
                identities.iter().find(|identity| {
                    identity.pointer("/player/puuid").and_then(Value::as_str) == Some(puuid)
                })
            })
            .and_then(|identity| identity.get("participantId"));
        let player = participants
            .iter()
            .find(|player| {
                player
                    .get("puuid")
                    .or_else(|| player.pointer("/player/puuid"))
                    .and_then(Value::as_str)
                    == Some(puuid)
                    || identity.is_some_and(|id| player.get("participantId") == Some(id))
            })
            .or_else(|| (participants.len() == 1).then(|| &participants[0]))?;
        let mut row = query::summary_from_participant(game, player)?;
        if participants.len() > 1 {
            row.scoreboard = normalize_scoreboard(game).map(Into::into);
        }
        Some(row)
    })?;
    matches.sort_by_key(|row| std::cmp::Reverse(row.game_creation_ms));
    Ok((matches, received))
}

fn find_server<'a>(config: &'a Config, value: &str) -> Option<&'a Server> {
    let value = value.trim();
    config.servers.iter().find(|entry| {
        entry.match_history_base_url.is_some()
            && entry.sgp_server_id.is_some()
            && (entry.platform_id.eq_ignore_ascii_case(value)
                || entry
                    .sgp_server_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(value))
                || entry
                    .aliases
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(value)))
    })
}

fn server_from_claims<'a>(config: &'a Config, value: &Value) -> Option<&'a Server> {
    [
        "/platformId",
        "/cpid",
        "/dat/r",
        "/dat/region",
        "/dat/platformId",
        "/dat/cpid",
        "/lol/cpid",
        "/lol/platformId",
        "/lol/region",
        "/reg",
        "/region",
        "/webRegion",
    ]
    .iter()
    .filter_map(|path| value.pointer(path).and_then(Value::as_str))
    .find_map(|value| find_server(config, value))
}

fn token_claims(token: &str) -> Option<Value> {
    let payload = token.split('.').nth(1)?;
    let decoded = URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| URL_SAFE.decode(payload))
        .ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn lcu_token(
    response: Result<String, QueryError>,
    keys: &[&str],
    label: &str,
) -> Result<String, SgpError> {
    let body = match response {
        Ok(body) => body,
        Err(QueryError::Unauthorized) => return Err(SgpError::Expired),
        Err(QueryError::NotConnected | QueryError::Network | QueryError::Http(_)) => {
            return Err(SgpError::Offline);
        }
        Err(error) => {
            return Err(SgpError::Unavailable(format!(
                "SGP {label}获取失败：{error}"
            )));
        }
    };
    let value: Value =
        serde_json::from_str(&body).map_err(|_| SgpError::Parse(format!("SGP {label}格式无效")))?;
    value
        .as_str()
        .or_else(|| {
            keys.iter()
                .find_map(|key| value.get(key).and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|token| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()))
        .map(str::to_owned)
        .ok_or(SgpError::Expired)
}

pub(crate) fn game_object(value: &Value, depth: u8) -> Option<&Value> {
    if value
        .get("participants")
        .and_then(Value::as_array)
        .is_some()
    {
        return Some(value);
    }
    if depth == 0 {
        return None;
    }
    ["game", "json", "data", "summary", "details", "info"]
        .iter()
        .filter_map(|key| value.get(key))
        .find_map(|nested| game_object(nested, depth - 1))
}

fn add_alias(object: &mut Value, name: &str, aliases: &[&str]) {
    if object.get(name).is_none_or(Value::is_null) {
        if let Some(value) = aliases.iter().find_map(|alias| object.get(alias)).cloned() {
            object[name] = value;
        }
    }
}

fn normalize_game(body: &[u8]) -> Option<String> {
    let response = serde_json::from_slice(body).ok()?;
    normalize_scoreboard(game_object(&response, 4)?)
}

fn normalize_scoreboard(value: &Value) -> Option<String> {
    let mut game = value.clone();
    add_alias(&mut game, "gameId", &["id", "game_id"]);
    add_alias(&mut game, "queueId", &["queue"]);
    add_alias(
        &mut game,
        "gameCreation",
        &["gameCreationDate", "createdAt"],
    );
    add_alias(&mut game, "gameDuration", &["duration"]);
    add_alias(&mut game, "gameMode", &["mode"]);
    add_alias(&mut game, "participantIdentities", &["identities"]);
    let mut fallback_identities = Vec::new();
    for player in game.get_mut("participants")?.as_array_mut()? {
        if !player.is_object() {
            return None;
        }
        add_alias(player, "participantId", &["participant_id", "id"]);
        add_alias(player, "teamId", &["team", "team_id"]);
        add_alias(player, "championId", &["champion"]);
        add_alias(player, "spell1Id", &["summonerSpell1Id", "summoner1Id"]);
        add_alias(player, "spell2Id", &["summonerSpell2Id", "summoner2Id"]);
        add_alias(player, "stats", &["playerStats", "participantStats"]);
        let participant_id = player.get("participantId")?.as_i64()?;
        // Timeline responses may contain roster stubs. A scoreboard needs actual statistics.
        if !["kills", "deaths", "assists"].iter().all(|key| {
            player
                .get("stats")
                .and_then(|stats| stats.get(key))
                .or_else(|| player.get(key))
                .and_then(Value::as_i64)
                .is_some()
        }) {
            return None;
        }

        let info = player
            .get("player")
            .or_else(|| player.pointer("/identity/player"))
            .or_else(|| player.get("summoner"))
            .unwrap_or(player);
        let identity = json!({
            "puuid": info.get("puuid").or_else(|| player.get("puuid")),
            "gameName": info.get("gameName").or_else(|| info.get("riotIdGameName"))
                .or_else(|| info.get("summonerName")),
            "tagLine": info.get("tagLine").or_else(|| info.get("riotIdTagline")),
        });
        if identity.as_object()?.values().any(|value| !value.is_null()) {
            fallback_identities
                .push(json!({ "participantId": participant_id, "player": identity }));
        }
    }
    if game
        .get("participantIdentities")
        .and_then(Value::as_array)
        .is_none()
    {
        game["participantIdentities"] = json!([]);
    }
    let identities = game.get_mut("participantIdentities")?.as_array_mut()?;
    for fallback in fallback_identities {
        let id = fallback.get("participantId");
        if let Some(existing) = identities
            .iter_mut()
            .find(|existing| existing.get("participantId") == id)
        {
            if !existing.get("player").is_some_and(Value::is_object) {
                existing["player"] = json!({});
            }
            let fields = existing.get_mut("player")?.as_object_mut()?;
            for (key, value) in fallback.get("player")?.as_object()? {
                if fields.get(key).is_none_or(Value::is_null) && !value.is_null() {
                    fields.insert(key.clone(), value.clone());
                }
            }
        } else {
            identities.push(fallback);
        }
    }
    serde_json::to_string(&game).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_query_player_from_wrapped_history_page() {
        let (matches, count) = parse_player_history(
            br#"{"data":{"games":[{"json":{"gameId":42,"participants":[
                {"participantId":1,"championId":11,"stats":{"kills":3}},
                {"participantId":2,"championId":22,"playerStats":{"kills":9}}
            ],"participantIdentities":[{"participantId":2,"player":{"puuid":"target"}}]}}]}}"#,
            "target",
            20,
        )
        .unwrap();
        assert_eq!(count, 1);
        assert_eq!(matches[0].game_id, 42);
        assert_eq!(matches[0].champion_id, 22);
        assert_eq!(matches[0].kills, 9);
    }

    #[test]
    fn solo_custom_summary_does_not_hide_the_next_scoreboard() {
        let body = json!([
            {"gameId":1, "queueId":3270, "participants":[
                {"participantId":1,"puuid":"a","teamId":100,"kills":0,"deaths":0,"assists":0}
            ]},
            {"gameId":2, "queueId":3270, "participants":[
                {"participantId":1,"puuid":"a","teamId":100,"kills":0,"deaths":0,"assists":0},
                {"participantId":2,"puuid":"b","teamId":200,"kills":0,"deaths":0,"assists":0}
            ]}
        ]);
        let (rows, count) =
            parse_player_history(&serde_json::to_vec(&body).unwrap(), "a", 20).unwrap();
        assert_eq!((count, rows.len()), (2, 2));
        let batch = history_scoreboards(&serde_json::to_vec(&body).unwrap(), 20).unwrap();
        assert_eq!(batch.len(), 2);
        assert!(
            history_scoreboards(&serde_json::to_vec(&json!([body[1], {}])).unwrap(), 20).is_err()
        );
        let solo = rows.iter().find(|r| r.game_id == 1).unwrap();
        assert!(solo.scoreboard.is_none() && solo.team_kills.is_none());
        assert!(rows
            .iter()
            .find(|r| r.game_id == 2)
            .unwrap()
            .scoreboard
            .is_some());
    }

    #[test]
    fn batch_includes_normalized_scoreboard_for_collapsed_rows() {
        let body = serde_json::json!([{"json": {"gameId": 42, "participants": [
            {"participantId":1,"puuid":"a","kills":1,"deaths":2,"assists":3},
            {"participantId":2,"puuid":"b","championId":22,"kills":16,"deaths":14,
             "assists":30,"summoner1Id":4,"item0":3031,"playerAugment1":13}
        ]}}]);
        for entry in [body.clone(), json!([{"json":body[0]["json"].to_string()}])] {
            let (rows, _) =
                parse_player_history(&serde_json::to_vec(&entry).unwrap(), "b", 20).unwrap();
            let g: Value = serde_json::from_str(rows[0].scoreboard.as_deref().unwrap()).unwrap();
            assert_eq!(g["participantIdentities"][1]["player"]["puuid"], "b");
            assert_eq!(g["participants"][1]["spell1Id"], 4);
            assert_eq!(g["participants"][1]["item0"], 3031);
        }
    }

    #[test]
    fn finds_tencent_shard_and_rejects_coarse_region() {
        let config = serde_json::from_str(SERVERS).unwrap();
        assert_eq!(
            find_server(&config, "tencent_hn1").unwrap().platform_id,
            "HN1"
        );
        assert!(find_server(&config, "CN").is_none());
    }

    #[test]
    fn unwraps_scoreboard_and_fills_missing_player_identities() {
        let raw = br#"{"json":{"id":12,"queue":2400,"participants":[
            {"participantId":1,"teamId":100,"championId":3,"puuid":"p1","summonerSpell1Id":4,
            "riotIdGameName":"Player","riotIdTagline":"CN1","kills":3,"deaths":1,"assists":2},
            {"participantId":2,"teamId":200,"championId":4,"puuid":"p2",
            "stats":{"kills":1,"deaths":3,"assists":0}}]}}"#;
        let value: Value = serde_json::from_str(&normalize_game(raw).unwrap()).unwrap();
        assert_eq!(value["gameId"], 12);
        assert_eq!(value["participants"][0]["spell1Id"], 4);
        assert_eq!(
            value["participantIdentities"][0]["player"]["gameName"],
            "Player"
        );
        assert_eq!(value["participantIdentities"][1]["player"]["puuid"], "p2");
    }

    #[test]
    fn classifies_timeline_error_kinds() {
        assert_eq!(classify_http_status(429), SgpError::RateLimited);
        assert_eq!(classify_http_status(401), SgpError::Expired);
        assert_eq!(classify_http_status(403), SgpError::Expired);
        assert_eq!(classify_http_status(500), SgpError::Http(500));
        let errors = [
            (SgpError::RateLimited, "rate_limited", true),
            (SgpError::Timeout, "timeout", true),
            (SgpError::Offline, "offline", true),
            (SgpError::Expired, "expired", true),
            (SgpError::Parse("bad".to_owned()), "parse", false),
            (SgpError::Http(500), "http", true),
            (
                SgpError::Unavailable("config".to_owned()),
                "unavailable",
                false,
            ),
        ];
        for (error, kind, retryable) in errors {
            assert_eq!(error.kind(), kind);
            assert_eq!(error.retryable(), retryable);
            assert!(!error.to_string().is_empty());
        }
        assert!(SgpError::RateLimited.to_string().contains("429"));
        assert!(SgpError::Expired.to_string().contains("过期"));
    }

    #[test]
    fn rejects_timeline_roster_stubs() {
        let raw = br#"{"json":{"gameId":12,"participants":[{"participantId":1,"puuid":"p1"}]}}"#;
        assert!(normalize_game(raw).is_none());
    }
}
