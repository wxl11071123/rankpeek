//! LCU WSS 事件模型与解析。
//!
//! LCU 事件帧是 JSON 数组：[8,"OnJsonApiEvent",{"data":...,"eventType":"Update","uri":"/lol-..."}]
//! 只解析连接层关心的事件；其它事件（chat 等）直接忽略，避免无谓分配。

use rp_core::champ_select::ChampSelectSnapshot;
use rp_core::client::SummonerInfo;
use rp_core::game::GameflowPhase;

use crate::parse;

/// 连接层关心的 LCU 事件。
#[derive(Debug, Clone, PartialEq)]
pub enum LcuEvent {
    /// /lol-gameflow/v1/gameflow-phase 变更（data 是阶段字符串）。
    Phase(GameflowPhase),
    /// /lol-summoner/v1/current-summoner 变更（换号/改名/升级）。
    Summoner(SummonerInfo),
    /// /lol-champ-select/v1/session 变更；None = 选人结束/被取消。
    ChampSelect(Option<ChampSelectSnapshot>),
    /// /lol-gameflow/v1/session 变更后的 queue id（None = 无会话）。
    Session(Option<i32>, Option<String>),
}

/// 解析一帧 LCU WSS 文本消息；不认识的事件返回 None。
pub(crate) fn parse_event(payload: &[u8]) -> Option<LcuEvent> {
    let value: serde_json::Value = serde_json::from_slice(payload).ok()?;
    let array = value.as_array()?;
    if array.len() < 3 || array[0].as_i64()? != 8 || array[1].as_str()? != "OnJsonApiEvent" {
        return None;
    }
    let body = array[2].as_object()?;
    let uri = body.get("uri")?.as_str()?;
    let data = body.get("data")?;
    match uri {
        "/lol-gameflow/v1/gameflow-phase" => {
            let raw = data.as_str()?;
            Some(LcuEvent::Phase(GameflowPhase::from_lcu(raw)))
        }
        "/lol-summoner/v1/current-summoner" => {
            parse::summoner_from_value(data).map(LcuEvent::Summoner)
        }
        "/lol-champ-select/v1/session" => {
            let event_type = body
                .get("eventType")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if data.is_null() || event_type == "Delete" {
                Some(LcuEvent::ChampSelect(None))
            } else {
                parse::champ_select_from_value(data)
                    .map(|session| LcuEvent::ChampSelect(Some(session)))
            }
        }
        "/lol-gameflow/v1/session" => {
            let (id, mode) = parse::session_identity(data);
            Some(LcuEvent::Session(id, mode))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_phase_event() {
        let payload = br#"[8,"OnJsonApiEvent",{"data":"ChampSelect","eventType":"Update","uri":"/lol-gameflow/v1/gameflow-phase"}]"#;
        assert_eq!(
            parse_event(payload),
            Some(LcuEvent::Phase(GameflowPhase::ChampSelect))
        );
    }

    #[test]
    fn parses_summoner_event() {
        let payload = br#"[8,"OnJsonApiEvent",{"data":{"gameName":"tester","displayName":"","summonerLevel":420,"puuid":"p1","summonerId":123},"eventType":"Update","uri":"/lol-summoner/v1/current-summoner"}]"#;
        match parse_event(payload) {
            Some(LcuEvent::Summoner(summoner)) => {
                assert_eq!(summoner.display_name, "tester");
                assert_eq!(summoner.level, 420);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn parses_champ_select_event_and_delete() {
        let update = br#"[8,"OnJsonApiEvent",{"data":{"localPlayerCellId":0,"myTeam":[{"cellId":0,"championId":157,"team":1,"summonerId":1}],"theirTeam":[],"bans":{"myTeamBans":[],"theirTeamBans":[],"numBans":10},"actions":[],"timer":{"phase":"BAN_PICK","adjustedTimeLeftInPhase":1000}},"eventType":"Update","uri":"/lol-champ-select/v1/session"}]"#;
        match parse_event(update) {
            Some(LcuEvent::ChampSelect(Some(session))) => {
                assert_eq!(session.my_team[0].champion_id, 157);
                assert_eq!(session.timer_phase, "BAN_PICK");
            }
            other => panic!("unexpected {other:?}"),
        }
        let deleted = br#"[8,"OnJsonApiEvent",{"data":null,"eventType":"Delete","uri":"/lol-champ-select/v1/session"}]"#;
        assert_eq!(parse_event(deleted), Some(LcuEvent::ChampSelect(None)));
    }

    #[test]
    fn parses_gameflow_session_queue_id_event() {
        let payload = br#"[8,"OnJsonApiEvent",{"data":{"gameData":{"queue":{"id":2400}}},"eventType":"Update","uri":"/lol-gameflow/v1/session"}]"#;
        assert_eq!(
            parse_event(payload),
            Some(LcuEvent::Session(Some(2400), None))
        );
        let deleted = br#"[8,"OnJsonApiEvent",{"data":null,"eventType":"Delete","uri":"/lol-gameflow/v1/session"}]"#;
        assert_eq!(parse_event(deleted), Some(LcuEvent::Session(None, None)));
    }

    #[test]
    fn ignores_unknown_and_malformed_events() {
        assert!(
            parse_event(br#"[8,"OnJsonApiEvent",{"data":{},"uri":"/lol-chat/v1/me"}]"#).is_none()
        );
        assert!(parse_event(br#"[5,"OnJsonApiEvent"]"#).is_none());
        assert!(parse_event(b"not-json").is_none());
        assert!(parse_event(
            br#"[8,"OnJsonApiEvent",{"data":null,"uri":"/lol-gameflow/v1/gameflow-phase"}]"#
        )
        .is_none());
    }
}
