//! LCU JSON 解析（纯函数，可单测）：阶段 / 账号。
//!
//! 选人 session 与 gameflow session 的解析在后续小节加入，保持这里只做"JSON -> rp-core 类型"。

use rp_core::champ_select::{
    ChampSelectAction, ChampSelectBans, ChampSelectPlayer, ChampSelectSnapshot,
};
use rp_core::client::{RankedInfo, SummonerInfo};
use rp_core::game::GameflowPhase;

/// /lol-gameflow/v1/gameflow-phase 返回 JSON 字符串，例如 "Lobby"。
pub(crate) fn parse_phase_body(body: &str) -> GameflowPhase {
    let raw = serde_json::from_str::<String>(body.trim())
        .unwrap_or_else(|_| body.trim().trim_matches('"').to_owned());
    GameflowPhase::from_lcu(&raw)
}

/// /lol-summoner/v1/current-summoner 的 body。
pub(crate) fn parse_summoner_body(body: &str) -> Option<SummonerInfo> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    summoner_from_value(&value)
}

/// 国服 displayName 为空，优先 gameName；puuid/summonerId 用于对拍。
pub(crate) fn summoner_from_value(value: &serde_json::Value) -> Option<SummonerInfo> {
    let game_name = value
        .get("gameName")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let display_name = value
        .get("displayName")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let name = if game_name.is_empty() {
        display_name
    } else {
        game_name
    };
    let puuid = value
        .get("puuid")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let summoner_id = value
        .get("summonerId")
        .and_then(serde_json::Value::as_u64)
        .or_else(|| value.get("accountId").and_then(serde_json::Value::as_u64))
        .unwrap_or(0);
    if name.is_empty() && puuid.is_empty() {
        return None;
    }
    Some(SummonerInfo {
        display_name: name.to_owned(),
        level: value
            .get("summonerLevel")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        puuid: puuid.to_owned(),
        summoner_id,
        game_name: game_name.to_owned(),
        tag_line: value
            .get("tagLine")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned(),
        profile_icon_id: value
            .get("profileIconId")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

/// /lol-champ-select/v1/session：选人会话（字段转成 rp-core 的 snake_case 快照）。
pub(crate) fn parse_champ_select_body(body: &str) -> Option<ChampSelectSnapshot> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    champ_select_from_value(&value)
}

pub(crate) fn champ_select_from_value(value: &serde_json::Value) -> Option<ChampSelectSnapshot> {
    if !value.is_object() {
        return None;
    }
    let local_player_cell_id = value
        .get("localPlayerCellId")
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0) as i32;
    let my_team = players_from_value(value.get("myTeam"));
    let their_team = players_from_value(value.get("theirTeam"));
    let bans = bans_from_value(value.get("bans"));
    let mut actions = Vec::new();
    if let Some(groups) = value.get("actions").and_then(serde_json::Value::as_array) {
        for group in groups {
            if let Some(list) = group.as_array() {
                for action in list {
                    if let Some(action) = action_from_value(action) {
                        actions.push(action);
                    }
                }
            }
        }
    }
    let timer = value.get("timer");
    let timer_phase = timer
        .and_then(|timer| timer.get("phase"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned();
    let adjusted_time_left_ms = timer
        .and_then(|timer| timer.get("adjustedTimeLeftInPhase"))
        .and_then(serde_json::Value::as_i64)
        .unwrap_or(0);
    let is_pick_in_progress = actions.iter().any(|action| {
        action.is_ally_action && action.is_in_progress && action.action_type == "pick"
    });
    let mut bench = Vec::new();
    for value in value
        .get("benchChampions")
        .or_else(|| value.get("benchChampionIds"))
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        if let Some(id) = value
            .get("championId")
            .unwrap_or(value)
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v > 0)
        {
            if !bench.contains(&id) {
                bench.push(id);
            }
        }
    }
    Some(ChampSelectSnapshot {
        bench,
        local_player_cell_id,
        my_team,
        their_team,
        bans,
        actions,
        timer_phase,
        adjusted_time_left_ms,
        is_pick_in_progress,
    })
}

fn players_from_value(value: Option<&serde_json::Value>) -> Vec<ChampSelectPlayer> {
    let Some(list) = value.and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .map(|player| ChampSelectPlayer {
            cell_id: player
                .get("cellId")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0) as i32,
            champion_id: player
                .get("championId")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0) as i32,
            champion_pick_intent: player
                .get("championPickIntent")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0) as i32,
            assigned_position: player
                .get("assignedPosition")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_owned(),
            team: player
                .get("team")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0) as i32,
            summoner_id: player
                .get("summonerId")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0),
        })
        .collect()
}

fn action_from_value(value: &serde_json::Value) -> Option<ChampSelectAction> {
    if !value.is_object() {
        return None;
    }
    Some(ChampSelectAction {
        id: value
            .get("id")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32,
        actor_cell_id: value
            .get("actorCellId")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32,
        champion_id: value
            .get("championId")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32,
        action_type: value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned(),
        completed: value
            .get("completed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        is_in_progress: value
            .get("isInProgress")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        is_ally_action: value
            .get("isAllyAction")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        pick_turn: value
            .get("pickTurn")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32,
    })
}

fn bans_from_value(value: Option<&serde_json::Value>) -> ChampSelectBans {
    fn ids(value: Option<&serde_json::Value>) -> Vec<i64> {
        value
            .and_then(serde_json::Value::as_array)
            .map(|list| list.iter().filter_map(serde_json::Value::as_i64).collect())
            .unwrap_or_default()
    }
    let Some(bans) = value else {
        return ChampSelectBans::default();
    };
    ChampSelectBans {
        my_team: ids(bans.get("myTeamBans")),
        their_team: ids(bans.get("theirTeamBans")),
        num_bans: bans
            .get("numBans")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0) as i32,
    }
}

/// /lol-ranked/v1/ranked-stats/{puuid}：只取单双排与灵活组排；未定级（tier 空/NA）不入列表。
pub(crate) fn parse_ranked_body(body: &str) -> Vec<RankedInfo> {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    ranked_from_value(&value)
}

pub(crate) fn ranked_from_value(value: &serde_json::Value) -> Vec<RankedInfo> {
    const QUEUES: [&str; 2] = ["RANKED_SOLO_5x5", "RANKED_FLEX_SR"];
    let Some(queue_map) = value.get("queueMap").and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    let mut ranked = Vec::new();
    for queue in QUEUES {
        let Some(entry) = queue_map.get(queue) else {
            continue;
        };
        let tier = entry
            .get("tier")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        if tier.is_empty()
            || tier.eq_ignore_ascii_case("NA")
            || tier.eq_ignore_ascii_case("UNRANKED")
        {
            continue;
        }
        let division = entry
            .get("division")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let division = if division.eq_ignore_ascii_case("NA") {
            String::new()
        } else {
            division
        };
        let wins = entry
            .get("wins")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32;
        let losses = entry
            .get("losses")
            .and_then(serde_json::Value::as_u64)
            .map(|losses| losses as u32)
            .or_else(|| {
                entry
                    .get("games")
                    .and_then(serde_json::Value::as_u64)
                    .map(|games| (games as u32).saturating_sub(wins))
            })
            .unwrap_or(0);
        ranked.push(RankedInfo {
            queue: queue.to_owned(),
            tier,
            division,
            league_points: entry
                .get("leaguePoints")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or(0) as i32,
            wins,
            losses,
        });
    }
    ranked
}

/// Read identity together so a changed queue cannot inherit the old mode.
pub(crate) fn session_identity(value: &serde_json::Value) -> (Option<i32>, Option<String>) {
    let data = &value["gameData"];
    let id = [&data["queue"]["id"], &data["queueId"], &value["queueId"]]
        .into_iter()
        .find_map(|v| {
            v.as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .or_else(|| v.as_str()?.parse().ok())
        });
    let mode = [
        &data["gameMode"],
        &data["queue"]["gameMode"],
        &value["gameMode"],
    ]
    .into_iter()
    .filter_map(|v| v.as_str())
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(str::to_owned);
    (id, mode)
}
pub(crate) fn parse_session_identity(body: &str) -> (Option<i32>, Option<String>) {
    serde_json::from_str(body)
        .map(|v| session_identity(&v))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phase_body_with_quotes() {
        assert_eq!(parse_phase_body("\"Lobby\""), GameflowPhase::Lobby);
        assert_eq!(
            parse_phase_body("\"ChampSelect\""),
            GameflowPhase::ChampSelect
        );
        assert_eq!(parse_phase_body("None"), GameflowPhase::None);
        assert_eq!(
            parse_phase_body("\"SomeNewPhase\""),
            GameflowPhase::Unknown("SomeNewPhase".to_owned())
        );
    }

    #[test]
    fn summoner_prefers_game_name() {
        let body = r#"{"gameName":"tester","displayName":"","summonerLevel":419,"puuid":"p1","summonerId":123456789}"#;
        let summoner = parse_summoner_body(body).expect("summoner");
        assert_eq!(summoner.display_name, "tester");
        assert_eq!(summoner.level, 419);
        assert_eq!(summoner.puuid, "p1");
        assert_eq!(summoner.summoner_id, 123456789);
        assert_eq!(summoner.game_name, "tester");
        assert_eq!(summoner.tag_line, "");
        assert_eq!(summoner.profile_icon_id, 0);
    }

    #[test]
    fn summoner_falls_back_to_display_name() {
        let body = r#"{"gameName":"","displayName":"旧显示名","summonerLevel":1,"puuid":"p2"}"#;
        let summoner = parse_summoner_body(body).expect("summoner");
        assert_eq!(summoner.display_name, "旧显示名");
    }

    #[test]
    fn summoner_rejects_empty_payload() {
        assert!(parse_summoner_body("{}").is_none());
        assert!(parse_summoner_body("not-json").is_none());
    }

    fn champ_select_sample() -> &'static str {
        r#"{"localPlayerCellId":2,
            "myTeam":[{"cellId":2,"championId":157,"championPickIntent":0,"assignedPosition":"top","team":1,"summonerId":111},
                      {"cellId":3,"championId":0,"championPickIntent":64,"assignedPosition":"jungle","team":1,"summonerId":222}],
            "theirTeam":[{"cellId":5,"championId":0,"championPickIntent":0,"assignedPosition":"mid","team":2,"summonerId":333}],
            "bans":{"myTeamBans":[1,2],"theirTeamBans":[3],"numBans":10},
            "actions":[[{"id":1,"actorCellId":2,"championId":157,"type":"pick","completed":false,"isInProgress":true,"isAllyAction":true,"pickTurn":1}],
                       [{"id":2,"actorCellId":5,"championId":0,"type":"ban","completed":true,"isInProgress":false,"isAllyAction":false,"pickTurn":2}]],
            "timer":{"phase":"BAN_PICK","adjustedTimeLeftInPhase":21000,"totalTimeInPhase":30000,"isInfinite":false}}"#
    }

    #[test]
    fn champ_select_bench_preserves_order() {
        let body = r#"{"myTeam":[],"benchChampions":[{"championId":22},{"championId":0},{"championId":12},{"championId":22}]}"#;
        assert_eq!(parse_champ_select_body(body).unwrap().bench, vec![22, 12]);
    }

    #[test]
    fn champ_select_parsing() {
        let session = parse_champ_select_body(champ_select_sample()).expect("champ select");
        assert_eq!(session.local_player_cell_id, 2);
        assert_eq!(session.my_team.len(), 2);
        assert_eq!(session.their_team.len(), 1);
        assert_eq!(session.my_team[0].champion_id, 157);
        assert_eq!(session.my_team[1].assigned_position, "jungle");
        assert_eq!(session.bans.my_team, vec![1, 2]);
        assert_eq!(session.bans.their_team, vec![3]);
        assert_eq!(session.actions.len(), 2);
        assert_eq!(session.timer_phase, "BAN_PICK");
        assert_eq!(session.adjusted_time_left_ms, 21000);
        assert!(session.is_pick_in_progress);
    }

    #[test]
    fn champ_select_rejects_non_object() {
        assert!(parse_champ_select_body("null").is_none());
        assert!(parse_champ_select_body("[]").is_none());
        assert!(parse_champ_select_body("not-json").is_none());
    }

    #[test]
    fn summoner_parses_riot_id_and_icon() {
        let body = r#"{"gameName":"测试玩家甲","tagLine":"12345","summonerLevel":419,"profileIconId":7244,"puuid":"p1","summonerId":123456789}"#;
        let summoner = parse_summoner_body(body).expect("summoner");
        assert_eq!(summoner.game_name, "测试玩家甲");
        assert_eq!(summoner.tag_line, "12345");
        assert_eq!(summoner.profile_icon_id, 7244);
    }

    fn ranked_sample() -> &'static str {
        r#"{"queueMap":{
            "RANKED_SOLO_5x5":{"queueType":"RANKED_SOLO_5x5","tier":"EMERALD","division":"IV","leaguePoints":0,"wins":149,"losses":143,"isProvisional":false},
            "RANKED_FLEX_SR":{"queueType":"RANKED_FLEX_SR","tier":"PLATINUM","division":"I","leaguePoints":11,"wins":2,"losses":1,"isProvisional":true},
            "JADE_RANKED_SOLO_5x5":{"queueType":"JADE_RANKED_SOLO_5x5","tier":"","division":"NA","leaguePoints":0,"wins":0,"losses":0},
            "RANKED_TFT":{"queueType":"RANKED_TFT","tier":"","division":"NA","leaguePoints":0,"wins":0,"losses":0}}}"#
    }

    #[test]
    fn ranked_dual_queue_parsing() {
        let ranked = parse_ranked_body(ranked_sample());
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].queue, "RANKED_SOLO_5x5");
        assert_eq!(ranked[0].tier, "EMERALD");
        assert_eq!(ranked[0].division, "IV");
        assert_eq!(ranked[0].wins, 149);
        assert_eq!(ranked[0].losses, 143);
        assert_eq!(ranked[1].queue, "RANKED_FLEX_SR");
        assert_eq!(ranked[1].tier, "PLATINUM");
        assert_eq!(ranked[1].division, "I");
        assert_eq!(ranked[1].league_points, 11);
        assert_eq!(ranked[1].wins, 2);
        assert_eq!(ranked[1].losses, 1);
    }

    #[test]
    fn ranked_unranked_is_empty() {
        let body = r#"{"queueMap":{"RANKED_SOLO_5x5":{"tier":"","division":"NA","leaguePoints":0,"wins":0,"losses":0},"RANKED_FLEX_SR":{"tier":"UNRANKED","division":"NA"}}}"#;
        assert!(parse_ranked_body(body).is_empty());
        assert!(parse_ranked_body(r#"{}"#).is_empty());
        assert!(parse_ranked_body("not-json").is_empty());
    }

    #[test]
    fn ranked_losses_derived_from_games() {
        let body = r#"{"queueMap":{"RANKED_SOLO_5x5":{"tier":"GOLD","division":"II","leaguePoints":42,"wins":30,"games":70}}}"#;
        let ranked = parse_ranked_body(body);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].wins, 30);
        assert_eq!(ranked[0].losses, 40);
    }

    #[test]
    fn queue_id_parsing() {
        let body = r#"{"gameData":{"queue":{"id":2400,"name":"ARAM Mayhem"}}}"#;
        assert_eq!(parse_session_identity(body), (Some(2400), None));
        assert_eq!(
            parse_session_identity(r#"{"gameData":{"gameMode":null,"queue":{"id":3270}}}"#),
            (Some(3270), None)
        );
        assert_eq!(
            parse_session_identity(r#"{"gameData":{"gameMode":"KIWI","queueId":"0"}}"#),
            (Some(0), Some("KIWI".into()))
        );
        assert_eq!(parse_session_identity(r#"{"gameData":{}}"#), (None, None));
        assert_eq!(parse_session_identity("{}"), (None, None));
        assert_eq!(parse_session_identity("not-json"), (None, None));
    }
}
