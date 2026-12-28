//! Live Client Data API（127.0.0.1:2999）只读封装：局内英雄/等级/装备/游戏时间。
//!
//! 与 LCU 完全独立：2999 不可用（未进对局/国服未开放）只影响本模块数据，不影响连接状态。
//! 该 API 无认证，但同样是自签 HTTPS，需要忽略证书。

use crate::backend::LcuError;
use crate::win;

/// 2999 的 allgamedata 端点。
pub const ALL_GAME_DATA_PATH: &str = "/liveclientdata/allgamedata";
/// Live Client 固定端口。
pub const LIVE_CLIENT_PORT: u16 = 2999;
/// 默认超时（毫秒）：局内 2999 可能短暂无响应，不能拖住连接线程。
const DEFAULT_TIMEOUT_MS: u32 = 800;

/// 局内英雄/装备等只读数据（来自 /liveclientdata/allgamedata）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveGameData {
    pub game_mode: String,
    pub game_time: f64,
    pub map_name: String,
    pub active_player: LiveActivePlayer,
    pub players: Vec<LivePlayer>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveActivePlayer {
    pub level: u32,
    pub current_gold: f64,
    pub riot_id: String,
    pub summoner_name: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LivePlayer {
    pub champion_name: String,
    pub raw_champion_name: String,
    pub level: u32,
    pub team: String,
    pub position: String,
    pub riot_id: String,
    pub summoner_name: String,
    pub is_dead: bool,
    pub kills: u32,
    pub deaths: u32,
    pub assists: u32,
    pub items: Vec<LiveItem>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveItem {
    pub item_id: i32,
    pub display_name: String,
    pub price: i32,
    pub count: i32,
}

impl LiveGameData {
    /// 本地玩家（先按 riotId，再按 summonerName 匹配 activePlayer）。
    pub fn local_player(&self) -> Option<&LivePlayer> {
        let riot_id = self.active_player.riot_id.as_str();
        if !riot_id.is_empty() {
            if let Some(player) = self.players.iter().find(|player| player.riot_id == riot_id) {
                return Some(player);
            }
        }
        let summoner_name = self.active_player.summoner_name.as_str();
        if !summoner_name.is_empty() {
            return self
                .players
                .iter()
                .find(|player| player.summoner_name == summoner_name);
        }
        None
    }
}

/// 测试可注入的 2999 数据源。
pub trait LiveClientBackend: Send + Sync {
    fn fetch_all_game_data(&self) -> Result<LiveGameData, LcuError>;
}

/// 真实实现：WinHTTP GET https://127.0.0.1:2999/liveclientdata/allgamedata。
#[derive(Debug, Clone, Copy)]
pub struct WindowsLiveClient {
    pub timeout_ms: u32,
}

impl Default for WindowsLiveClient {
    fn default() -> Self {
        Self {
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }
}

impl LiveClientBackend for WindowsLiveClient {
    fn fetch_all_game_data(&self) -> Result<LiveGameData, LcuError> {
        let (status, body) =
            win::http_get(LIVE_CLIENT_PORT, None, ALL_GAME_DATA_PATH, self.timeout_ms)
                .ok_or(LcuError::Http)?;
        if status != 200 {
            return Err(LcuError::Status(status));
        }
        parse_all_game_data(&body).ok_or(LcuError::Http)
    }
}

/// 解析 allgamedata；缺字段按默认值容错，根节点不是对象则返回 None。
pub fn parse_all_game_data(body: &str) -> Option<LiveGameData> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    if !value.is_object() {
        return None;
    }
    let active = value.get("activePlayer");
    let active_player = LiveActivePlayer {
        level: active
            .and_then(|player| player.get("level"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        current_gold: active
            .and_then(|player| player.get("currentGold"))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0),
        riot_id: string_field(active, "riotId"),
        summoner_name: string_field(active, "summonerName"),
    };
    let players = value
        .get("allPlayers")
        .and_then(serde_json::Value::as_array)
        .map(|list| list.iter().filter_map(parse_player).collect())
        .unwrap_or_default();
    let game = value.get("gameData");
    Some(LiveGameData {
        game_mode: string_field(game, "gameMode"),
        game_time: game
            .and_then(|game| game.get("gameTime"))
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(0.0),
        map_name: string_field(game, "mapName"),
        active_player,
        players,
    })
}

fn string_field(value: Option<&serde_json::Value>, key: &str) -> String {
    value
        .and_then(|value| value.get(key))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn parse_player(value: &serde_json::Value) -> Option<LivePlayer> {
    if !value.is_object() {
        return None;
    }
    let scores = value.get("scores");
    let items = value
        .get("items")
        .and_then(serde_json::Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    if !item.is_object() {
                        return None;
                    }
                    Some(LiveItem {
                        item_id: item
                            .get("itemID")
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0) as i32,
                        display_name: string_field(Some(item), "displayName"),
                        price: item
                            .get("price")
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0) as i32,
                        count: item
                            .get("count")
                            .and_then(serde_json::Value::as_i64)
                            .unwrap_or(0) as i32,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(LivePlayer {
        champion_name: string_field(Some(value), "championName"),
        raw_champion_name: string_field(Some(value), "rawChampionName"),
        level: value
            .get("level")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        team: string_field(Some(value), "team"),
        position: string_field(Some(value), "position"),
        riot_id: string_field(Some(value), "riotId"),
        summoner_name: string_field(Some(value), "summonerName"),
        is_dead: value
            .get("isDead")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        kills: scores
            .and_then(|scores| scores.get("kills"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        deaths: scores
            .and_then(|scores| scores.get("deaths"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        assists: scores
            .and_then(|scores| scores.get("assists"))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0) as u32,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> &'static str {
        r#"{"activePlayer":{"level":11,"currentGold":1234.5,"riotId":"tester#1234","summonerName":"tester"},
            "allPlayers":[
              {"championName":"Kennen","rawChampionName":"game_character_displayname_Kennen","level":11,"team":"ORDER","position":"TOP","riotId":"tester#1234","summonerName":"tester","isDead":false,
               "items":[{"itemID":3157,"displayName":"Void Staff","price":3000,"count":1}],"scores":{"kills":3,"deaths":1,"assists":5}},
              {"championName":"Lux","rawChampionName":"game_character_displayname_Lux","level":9,"team":"CHAOS","position":"MIDDLE","riotId":"enemy#999","summonerName":"enemy","isDead":true,
               "items":[],"scores":{"kills":1,"deaths":2,"assists":0}}],
            "gameData":{"gameMode":"KIWI","gameTime":123.4,"mapName":"Map11","mapNumber":11}}"#
    }

    #[test]
    fn parses_all_game_data_and_local_player() {
        let data = parse_all_game_data(fixture()).expect("parse");
        assert_eq!(data.game_mode, "KIWI");
        assert_eq!(data.game_time, 123.4);
        assert_eq!(data.active_player.level, 11);
        assert_eq!(data.players.len(), 2);
        assert_eq!(data.players[0].champion_name, "Kennen");
        assert_eq!(data.players[0].items[0].item_id, 3157);
        assert_eq!(data.players[0].kills, 3);
        let local = data.local_player().expect("local player");
        assert_eq!(local.champion_name, "Kennen");
        assert_eq!(local.level, 11);
    }

    #[test]
    fn parses_missing_fields_tolerantly() {
        let data = parse_all_game_data(r#"{"activePlayer":{},"allPlayers":[],"gameData":{}}"#)
            .expect("parse");
        assert_eq!(data.game_mode, "");
        assert_eq!(data.players.len(), 0);
        assert!(data.local_player().is_none());
    }

    #[test]
    #[ignore = "需要本机在对局内：cargo test -p rp-client -- --ignored live_client_2999"]
    fn live_client_2999_real_machine() {
        let client = WindowsLiveClient::default();
        match client.fetch_all_game_data() {
            Ok(data) => {
                eprintln!(
                    "[live-2999] mode={} time={:.1} players={} local={:?}",
                    data.game_mode,
                    data.game_time,
                    data.players.len(),
                    data.local_player()
                        .map(|player| (player.champion_name.as_str(), player.level))
                );
                assert!(!data.players.is_empty());
            }
            Err(error) => {
                eprintln!("[live-2999] 当前不可用（未进对局/国服未开放），跳过：{error:?}");
            }
        }
    }

    #[test]
    fn rejects_non_object_payload() {
        assert!(parse_all_game_data("null").is_none());
        assert!(parse_all_game_data("[]").is_none());
        assert!(parse_all_game_data("not-json").is_none());
    }
}
