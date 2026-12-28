//! 战绩查询（他人）：按 Riot ID 查账号 / 资料 / 段位 / 最近对局。
//!
//! 全部走本机 LCU（2026-12-01 实机验证：CN 客户端支持查询任意 puuid 的资料、段位与
//! 最近对局；SGP 官方 API riot/account/v1/accounts/by-riot-id 在国服返回 403，不可用）。
//!
//! 失败语义用 QueryError 区分查无此人（404）/ 无权限（401/403）/ 网络 / 其他 HTTP / 解析。

use rp_core::client::RankedInfo;

use crate::parse;

/// 按 Riot ID 查到的账号引用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRef {
    pub puuid: String,
    pub game_name: String,
    pub tag_line: String,
}

/// 他人基础资料（来自 /lol-summoner/v2/summoners/puuid/{puuid}）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub puuid: String,
    pub game_name: String,
    pub tag_line: String,
    pub level: u32,
    pub profile_icon_id: u32,
    pub summoner_id: u64,
}

/// 一局对局摘要（LCU match-history product；只含目标玩家自己的 participant）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchSummary {
    /// Normalized batch scoreboard. Taken by the lookup worker before publishing UI data.
    pub scoreboard: Option<std::sync::Arc<str>>,
    pub sea_game: Option<std::sync::Arc<crate::bp_strength::SeaGame>>,
    pub game_id: i64,
    pub champion_id: i32,
    pub win: bool,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    /// 对局经济（LCU match-history product 的 stats.goldEarned；缺值 None）。
    pub gold_earned: Option<u32>,
    pub team_kills: Option<i64>,
    /// 对英雄伤害（stats.totalDamageDealtToChampions；缺值 None）。
    pub total_damage_dealt_to_champions: Option<u32>,
    pub queue_id: i32,
    /// 对局时长（秒）。
    pub duration_seconds: u32,
    /// 开局时间（Unix 毫秒）。
    pub game_creation_ms: i64,
    pub items: [i32; 7],
    pub spells: [i32; 2],
    /// 主符文 perk id；国服客户端目前不下发（恒为 0）→ None。
    pub perk_id: Option<i32>,
    pub perk_primary_style: Option<i32>,
    pub perk_sub_style: Option<i32>,
    pub team_id: i32,
    pub champ_level: u32,
}

/// 查询失败原因（便于 UI 分别提示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    #[error("客户端未连接")]
    NotConnected,
    #[error("查无此人（404）")]
    NotFound,
    #[error("无权限（401/403）")]
    Unauthorized,
    #[error("网络错误/超时")]
    Network,
    #[error("LCU 返回状态码 {0}")]
    Http(u16),
    #[error("响应解析失败")]
    Parse,
}

/// HTTP 状态到 QueryError 的映射；200 返回 Ok。
pub(crate) fn map_http_status(status: u16) -> Result<(), QueryError> {
    match status {
        200 => Ok(()),
        404 => Err(QueryError::NotFound),
        401 | 403 => Err(QueryError::Unauthorized),
        other => Err(QueryError::Http(other)),
    }
}

/// Riot ID 作为 name 查询参数时的百分号编码（保留 ASCII 字母数字与 -_.~）。
pub(crate) fn url_encode_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len() * 3);
    for byte in value.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~') {
            encoded.push(ch);
        } else {
            encoded.push('%');
            encoded.push(hex_digit(byte >> 4));
            encoded.push(hex_digit(byte & 0x0f));
        }
    }
    encoded
}

fn hex_digit(value: u8) -> char {
    match value {
        0..=9 => (b'0' + value) as char,
        10..=15 => (b'A' + (value - 10)) as char,
        _ => '0',
    }
}

fn as_str<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}

fn as_u64(value: &serde_json::Value, key: &str) -> Option<u64> {
    value.get(key).and_then(serde_json::Value::as_u64)
}

fn as_i64(value: &serde_json::Value, key: &str) -> Option<i64> {
    value.get(key).and_then(serde_json::Value::as_i64)
}

/// 解析 /lol-summoner/v1/summoners/?name= 的响应。
pub fn parse_account_ref(body: &str) -> Result<AccountRef, QueryError> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|_| QueryError::Parse)?;
    if !value.is_object() {
        return Err(QueryError::Parse);
    }
    let puuid = as_str(&value, "puuid").unwrap_or("").trim().to_owned();
    if puuid.is_empty() {
        return Err(QueryError::Parse);
    }
    let game_name = as_str(&value, "gameName")
        .filter(|name| !name.is_empty())
        .or_else(|| as_str(&value, "displayName"))
        .unwrap_or("")
        .to_owned();
    Ok(AccountRef {
        puuid,
        game_name,
        tag_line: as_str(&value, "tagLine").unwrap_or("").to_owned(),
    })
}

/// 解析 /lol-summoner/v2/summoners/puuid/{puuid} 的响应。
pub fn parse_profile(body: &str) -> Result<Profile, QueryError> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|_| QueryError::Parse)?;
    if !value.is_object() {
        return Err(QueryError::Parse);
    }
    let puuid = as_str(&value, "puuid").unwrap_or("").trim().to_owned();
    if puuid.is_empty() {
        return Err(QueryError::Parse);
    }
    let game_name = as_str(&value, "gameName")
        .filter(|name| !name.is_empty())
        .or_else(|| as_str(&value, "displayName"))
        .unwrap_or("")
        .to_owned();
    Ok(Profile {
        puuid,
        game_name,
        tag_line: as_str(&value, "tagLine").unwrap_or("").to_owned(),
        level: as_u64(&value, "summonerLevel").unwrap_or(0) as u32,
        profile_icon_id: as_u64(&value, "profileIconId").unwrap_or(0) as u32,
        summoner_id: as_u64(&value, "summonerId")
            .or_else(|| as_u64(&value, "accountId"))
            .unwrap_or(0),
    })
}

/// 解析 /lol-ranked/v1/ranked-stats/{puuid} 的响应（复用段位解析，只保留单双/灵活）。
pub fn parse_ranked(body: &str) -> Result<Vec<RankedInfo>, QueryError> {
    let value: serde_json::Value = serde_json::from_str(body).map_err(|_| QueryError::Parse)?;
    if !value.is_object() {
        return Err(QueryError::Parse);
    }
    Ok(parse::ranked_from_value(&value))
}

/// 解析 /lol-match-history/v1/products/lol/{puuid}/matches 的响应。
///
/// LCU 只返回目标玩家自己的 participant（participants[0]），因此逐局取第一个 participant。
pub fn parse_match_history(body: &str, limit: usize) -> Result<Vec<MatchSummary>, QueryError> {
    parse_match_history_page(body, limit).map(|(matches, _)| matches)
}

/// Returns parsed matches and the server's row count for advancing a history cursor.
pub(crate) fn parse_match_history_page(
    body: &str,
    limit: usize,
) -> Result<(Vec<MatchSummary>, usize), QueryError> {
    let games = parse_history_games(body)?;
    let matches = games
        .iter()
        .filter_map(match_summary_from_game)
        .take(limit)
        .collect();
    Ok((matches, games.len().min(limit)))
}

pub(crate) fn recent_history_path(puuid: &str, count: usize) -> String {
    match_history_page_path(puuid, 0, count)
}

pub(crate) fn match_history_page_path(puuid: &str, start: usize, count: usize) -> String {
    let puuid = url_encode_component(puuid.trim());
    let end_index = start + count.clamp(1, 20) - 1;
    format!(
        "/lol-match-history/v1/products/lol/{puuid}/matches?begIndex={start}&endIndex={end_index}"
    )
}

pub(crate) fn parse_history_games(body: &str) -> Result<Vec<serde_json::Value>, QueryError> {
    let mut value: serde_json::Value = serde_json::from_str(body).map_err(|_| QueryError::Parse)?;
    let games = value.get_mut("games").ok_or(QueryError::Parse)?;
    let games = if games.is_array() {
        games
    } else {
        games.get_mut("games").ok_or(QueryError::Parse)?
    };
    games
        .as_array_mut()
        .map(std::mem::take)
        .ok_or(QueryError::Parse)
}

fn match_summary_from_game(game: &serde_json::Value) -> Option<MatchSummary> {
    let participant = game
        .get("participants")
        .and_then(serde_json::Value::as_array)
        .and_then(|participants| participants.first())?;
    summary_from_participant(game, participant)
}

pub(crate) fn summary_from_participant(
    game: &serde_json::Value,
    participant: &serde_json::Value,
) -> Option<MatchSummary> {
    let game_id = as_i64(game, "gameId")
        .or_else(|| as_i64(game, "id"))
        .filter(|id| *id > 0)?;
    let stats = participant
        .get("stats")
        .or_else(|| participant.get("playerStats"))
        .or_else(|| participant.get("participantStats"))
        .or_else(|| participant.get("kills").map(|_| participant))?;
    let item = |index: usize| -> i32 {
        stats
            .get(format!("item{index}"))
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32
    };
    let positive = |value: Option<i64>| -> Option<i32> {
        value.filter(|value| *value > 0).map(|value| value as i32)
    };
    // SGP can include all ten players. A one-player LCU summary cannot supply a denominator.
    let team_kills = (|| {
        let team = as_i64(participant, "teamId").filter(|id| *id > 0)?;
        let players = game.get("participants")?.as_array()?;
        let mut allies = players.iter().filter(|p| as_i64(p, "teamId") == Some(team));
        if allies.clone().count() != 5 {
            return None;
        }
        allies.try_fold(0_i64, |total, p| {
            let stats = p
                .get("stats")
                .or_else(|| p.get("playerStats"))
                .or_else(|| p.get("participantStats"))
                .unwrap_or(p);
            total.checked_add(as_i64(stats, "kills").filter(|v| *v >= 0)?)
        })
    })();
    Some(MatchSummary {
        scoreboard: None,
        sea_game: crate::bp_strength::SeaGame::from_game(game),
        team_kills,
        game_id,
        champion_id: as_i64(participant, "championId")
            .or_else(|| as_i64(participant, "champion"))
            .unwrap_or(0) as i32,
        win: stats
            .get("win")
            .or_else(|| stats.get("winner"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        kills: stats
            .get("kills")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        deaths: stats
            .get("deaths")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        assists: stats
            .get("assists")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        gold_earned: stats
            .get("goldEarned")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32),
        total_damage_dealt_to_champions: stats
            .get("totalDamageDealtToChampions")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value as u32),
        queue_id: as_i64(game, "queueId")
            .or_else(|| as_i64(game, "queue"))
            .unwrap_or(0) as i32,
        duration_seconds: as_i64(game, "gameDuration")
            .or_else(|| as_i64(game, "duration"))
            .unwrap_or(0)
            .max(0) as u32,
        game_creation_ms: as_i64(game, "gameCreation")
            .or_else(|| as_i64(game, "gameCreationDate"))
            .or_else(|| as_i64(game, "createdAt"))
            .unwrap_or(0),
        items: [
            item(0),
            item(1),
            item(2),
            item(3),
            item(4),
            item(5),
            item(6),
        ],
        spells: [
            as_i64(participant, "spell1Id")
                .or_else(|| as_i64(participant, "summonerSpell1Id"))
                .unwrap_or(0) as i32,
            as_i64(participant, "spell2Id")
                .or_else(|| as_i64(participant, "summonerSpell2Id"))
                .unwrap_or(0) as i32,
        ],
        perk_id: positive(as_i64(stats, "perk0")),
        perk_primary_style: positive(as_i64(stats, "perkPrimaryStyle")),
        perk_sub_style: positive(as_i64(stats, "perkSubStyle")),
        team_id: as_i64(participant, "teamId").unwrap_or(0) as i32,
        champ_level: stats
            .get("champLevel")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = include_str!("../fixtures/summoner_search.json");
    const PROFILE: &str = include_str!("../fixtures/profile.json");
    const RANKED: &str = include_str!("../fixtures/ranked.json");
    const HISTORY: &str = include_str!("../fixtures/match_history.json");

    #[test]
    fn paging_uses_inclusive_offsets_and_counts_unparseable_games() {
        assert_eq!(
            match_history_page_path("player", 20, 20),
            "/lol-match-history/v1/products/lol/player/matches?begIndex=20&endIndex=39"
        );
        let (matches, count) = parse_match_history_page(
            r#"{"games":[{}, {"gameId":22,"participants":[{"stats":{}}]}]}"#,
            20,
        )
        .unwrap();
        assert_eq!(count, 2);
        assert_eq!(matches[0].game_id, 22);
    }

    #[test]
    fn parses_account_ref() {
        let account = parse_account_ref(SEARCH).expect("account");
        assert_eq!(account.game_name, "测试玩家");
        assert_eq!(account.tag_line, "12345");
        assert_eq!(account.puuid, "00000000-0000-0000-0000-00000000aaaa");
    }

    #[test]
    fn parses_profile() {
        let profile = parse_profile(PROFILE).expect("profile");
        assert_eq!(profile.game_name, "测试玩家");
        assert_eq!(profile.tag_line, "12345");
        assert_eq!(profile.level, 110);
        assert_eq!(profile.profile_icon_id, 3546);
        assert!(profile.summoner_id > 0);
    }

    #[test]
    fn parses_ranked_dual_queue_and_unranked_noise() {
        let ranked = parse_ranked(RANKED).expect("ranked");
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].queue, "RANKED_SOLO_5x5");
        assert_eq!(ranked[0].tier, "EMERALD");
        assert_eq!(ranked[0].division, "IV");
        assert_eq!(ranked[0].wins, 149);
        assert_eq!(ranked[0].losses, 143);
        assert_eq!(ranked[1].queue, "RANKED_FLEX_SR");
        assert_eq!(ranked[1].tier, "PLATINUM");
        assert_eq!(ranked[1].league_points, 11);
    }

    #[test]
    fn parses_match_history_summaries() {
        let matches = parse_match_history(HISTORY, 5).expect("matches");
        assert_eq!(matches.len(), 2);
        let first = &matches[0];
        assert_eq!(first.game_id, 9000000201);
        assert_eq!(first.queue_id, 2400);
        assert_eq!(first.champion_id, 12);
        assert!(!first.win);
        assert_eq!((first.kills, first.deaths, first.assists), (12, 21, 27));
        assert_eq!(first.duration_seconds, 1165);
        assert_eq!(first.game_creation_ms, 1796042531177);
        assert_eq!(first.items, [3118, 4645, 3089, 3135, 4646, 1052, 220013]);
        assert_eq!(first.spells, [4, 32]);
        assert_eq!(first.team_id, 100);
        assert!(first.champ_level > 0);
        assert_eq!(first.perk_id, None);
    }

    #[test]
    fn team_kills_require_complete_allied_stats() {
        let mut players: Vec<_> = (1..=5)
            .map(|i| serde_json::json!({"teamId":100,"stats":{"kills":i}}))
            .collect();
        players.push(serde_json::json!({"teamId":200,"stats":{"kills":50}}));
        let mut game = serde_json::json!({"gameId":1,"participants":players});
        assert_eq!(match_summary_from_game(&game).unwrap().team_kills, Some(15));
        game["participants"][4]["stats"] = serde_json::json!({});
        assert_eq!(match_summary_from_game(&game).unwrap().team_kills, None);
        game["participants"] = serde_json::json!([players[0]]);
        assert_eq!(match_summary_from_game(&game).unwrap().team_kills, None);
    }
    #[test]
    fn match_history_respects_limit() {
        let matches = parse_match_history(HISTORY, 1).expect("matches");
        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn rejects_bad_payloads() {
        assert_eq!(parse_account_ref("not-json"), Err(QueryError::Parse));
        assert_eq!(parse_account_ref("{}"), Err(QueryError::Parse));
        assert_eq!(parse_profile("[]"), Err(QueryError::Parse));
        assert_eq!(parse_ranked("not-json"), Err(QueryError::Parse));
        assert_eq!(parse_match_history("{}", 5), Err(QueryError::Parse));
    }

    #[test]
    fn status_mapping_distinguishes_errors() {
        assert_eq!(map_http_status(200), Ok(()));
        assert_eq!(map_http_status(404), Err(QueryError::NotFound));
        assert_eq!(map_http_status(401), Err(QueryError::Unauthorized));
        assert_eq!(map_http_status(403), Err(QueryError::Unauthorized));
        assert_eq!(map_http_status(500), Err(QueryError::Http(500)));
        assert_eq!(map_http_status(422), Err(QueryError::Http(422)));
    }

    #[test]
    fn url_encoding_for_riot_id() {
        assert_eq!(url_encode_component("abc-123_."), "abc-123_.");
        assert_eq!(
            url_encode_component("测试玩家#12345"),
            "%E6%B5%8B%E8%AF%95%E7%8E%A9%E5%AE%B6%2312345"
        );
        assert_eq!(url_encode_component("a b"), "a%20b");
    }
}
