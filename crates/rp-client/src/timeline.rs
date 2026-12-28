//! 排位时间线（SGP DETAILS）取数、结构校验与规范化。
//!
//! 旧版链路：SGP /match-history-query/v1/products/lol/{server}_{gameId}/DETAILS
//! → SgpTimelineMapper（帧/参与者帧/事件，事件含 rawEventJson）→ 旧前端 RP 指数与线图。
//! 本模块只做时间线；完整计分板仍由 SUMMARY/LCU 详情提供。

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

use crate::sgp;
pub use crate::sgp::SgpError;
use crate::sidecar::LcuSidecar;

pub use crate::sgp::SgpError as TimelineError;

/// 时间线缓存来源标记（写 rp-store timeline_cache.source）。
pub const TIMELINE_CACHE_SOURCE: &str = "sgp";

/// 归一化后的时间线取数结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineFetch {
    /// 真实 SGP server id（大写，如 HN1/KR）；缓存键的 region 部分。
    pub region: String,
    pub game_id: i64,
    pub payload_json: String,
    pub fetched_at_unix_ms: i64,
}

/// 校验通过后的时间线摘要（用于 UI/证据核对）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TimelineSummary {
    pub region: Option<String>,
    pub game_id: i64,
    pub frames: usize,
    pub events: usize,
    pub last_timestamp_ms: Option<i64>,
    /// 末帧按 SGP participantId 1..=5 蓝 / 6..=10 红求和的总经济差（蓝-红）。
    pub end_gold_diff: Option<f64>,
    /// 末帧总经验差（蓝-红）。
    pub end_xp_diff: Option<f64>,
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

/// 规范化 region：trim + ASCII 大写；缓存与日志统一用该值。
pub fn normalize_region(value: &str) -> String {
    value.trim().to_ascii_uppercase()
}

/// 解析当前登录区服对应的真实 SGP server id（如 HN1）。
/// 有非空 hint 且客户端离线时退化为 hint 大写，便于离线读缓存；hint 为空且离线返回 Offline。
pub fn resolve_region(region_hint: &str) -> Result<String, SgpError> {
    let hint = normalize_region(region_hint);
    let Some(sidecar) = LcuSidecar::connect() else {
        return if hint.is_empty() {
            Err(SgpError::Offline)
        } else {
            Ok(hint)
        };
    };
    match sgp::resolve_region_id(&hint, |path| sidecar.asset_json(path)) {
        Ok(server) => Ok(server),
        Err(_error) if !hint.is_empty() => Ok(hint),
        Err(error) => Err(error),
    }
}

/// 按需取单场 SGP DETAILS，归一化为紧凑时间线 JSON；错误分类见 SgpError。
pub fn fetch_game_timeline(game_id: i64, region_hint: &str) -> Result<TimelineFetch, SgpError> {
    if game_id <= 0 {
        return Err(SgpError::Parse("无效的对局编号".to_owned()));
    }
    let sidecar = LcuSidecar::connect().ok_or(SgpError::Offline)?;
    let raw = sgp::game_timeline(game_id, region_hint.trim(), |path| sidecar.asset_json(path))?;
    let payload_json = normalize_sgp_timeline(game_id, &raw.server_id, &raw.body)?;
    let region = normalize_region(&raw.server_id);
    Ok(TimelineFetch {
        region,
        game_id,
        payload_json,
        fetched_at_unix_ms: now_unix_ms(),
    })
}

/// 把 SGP DETAILS 原始响应（含 json 字符串 envelope）规范化为旧版语义的时间线 JSON：
/// 根字段 gameId/sgpServerId/participants/frames/events；根 events 为各帧事件按帧时间顺序摊平
/// （旧 SgpTimelineMapper 行为），事件保留 rawEventJson 供旧算法读取 monsterSubType 等。
pub fn normalize_sgp_timeline(
    expected_game_id: i64,
    server_id: &str,
    body: &[u8],
) -> Result<String, SgpError> {
    let response: Value = serde_json::from_slice(body)
        .map_err(|_| SgpError::Parse("DETAILS 响应不是有效 JSON".to_owned()))?;
    let game = extract_game(&response, 6)
        .ok_or_else(|| SgpError::Parse("DETAILS 响应未找到时间线对象".to_owned()))?;
    let game_object = game
        .as_object()
        .ok_or_else(|| SgpError::Parse("DETAILS 时间线对象无效".to_owned()))?;

    let game_id = read_i64(game_object, &["gameId", "game_id", "id"])
        .filter(|value| *value > 0)
        .unwrap_or(expected_game_id);
    if game_id != expected_game_id {
        return Err(SgpError::Parse(format!(
            "gameId 不匹配（期望 {expected_game_id}，实际 {game_id}）"
        )));
    }
    let raw_frames = game_object
        .get("frames")
        .and_then(Value::as_array)
        .filter(|frames| !frames.is_empty())
        .ok_or_else(|| SgpError::Parse("时间线缺少 frames".to_owned()))?;

    let mut frames: Vec<Value> = Vec::with_capacity(raw_frames.len());
    for raw_frame in raw_frames {
        let Some(frame) = raw_frame.as_object() else {
            return Err(SgpError::Parse("时间线帧不是对象".to_owned()));
        };
        let timestamp = frame
            .get("timestamp")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .ok_or_else(|| SgpError::Parse("时间线帧缺少有效 timestamp".to_owned()))?;
        let participant_frames = frame
            .get("participantFrames")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let events: Vec<Value> = frame
            .get("events")
            .and_then(Value::as_array)
            .map(|events| events.iter().filter_map(normalize_event).collect())
            .unwrap_or_default();
        frames.push(json!({
            "timestamp": json_number(timestamp),
            "participantFrames": participant_frames,
            "events": events,
        }));
    }
    frames.sort_by(|left, right| {
        left.get("timestamp")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .total_cmp(
                &right
                    .get("timestamp")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
            )
    });
    let events: Vec<Value> = frames
        .iter()
        .filter_map(|frame| frame.get("events").and_then(Value::as_array))
        .flatten()
        .cloned()
        .collect();
    let participants: Vec<Value> = game_object
        .get("participants")
        .and_then(Value::as_array)
        .map(|players| {
            players
                .iter()
                .filter_map(|player| {
                    let object = player.as_object()?;
                    let participant_id = read_i64(object, &["participantId", "participant_id"])?;
                    let mut entry = Map::new();
                    entry.insert("participantId".to_owned(), json!(participant_id));
                    if let Some(puuid) = object
                        .get("puuid")
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                    {
                        entry.insert("puuid".to_owned(), json!(puuid));
                    }
                    Some(Value::Object(entry))
                })
                .collect()
        })
        .unwrap_or_default();

    let payload = json!({
        "gameId": game_id,
        "sgpServerId": normalize_region(server_id),
        "participants": participants,
        "frames": frames,
        "events": events,
    });
    serde_json::to_string(&payload)
        .map_err(|_| SgpError::Parse("时间线 JSON 序列化失败".to_owned()))
}

/// 校验已缓存/取回的时间线 payload，并提取末点经济/经验差等摘要。
pub fn validate_payload(
    expected_game_id: i64,
    payload_json: &str,
) -> Result<TimelineSummary, SgpError> {
    let root: Value = serde_json::from_str(payload_json)
        .map_err(|_| SgpError::Parse("时间线缓存不是有效 JSON".to_owned()))?;
    let object = root
        .as_object()
        .ok_or_else(|| SgpError::Parse("时间线缓存根节点无效".to_owned()))?;
    let game_id = read_i64(object, &["gameId", "game_id"])
        .filter(|value| *value > 0)
        .ok_or_else(|| SgpError::Parse("时间线缺少 gameId".to_owned()))?;
    if game_id != expected_game_id {
        return Err(SgpError::Parse(format!(
            "时间线缓存 gameId 不匹配（期望 {expected_game_id}，实际 {game_id}）"
        )));
    }
    let frames = object
        .get("frames")
        .and_then(Value::as_array)
        .filter(|frames| !frames.is_empty())
        .ok_or_else(|| SgpError::Parse("时间线缓存缺少 frames".to_owned()))?;
    let mut last_frame: Option<&Map<String, Value>> = None;
    let mut last_timestamp: Option<f64> = None;
    for frame in frames {
        let Some(frame_object) = frame.as_object() else {
            return Err(SgpError::Parse("时间线缓存帧无效".to_owned()));
        };
        let timestamp = frame_object
            .get("timestamp")
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .ok_or_else(|| SgpError::Parse("时间线缓存帧缺少有效 timestamp".to_owned()))?;
        if frame_object
            .get("participantFrames")
            .is_some_and(|value| !value.is_object())
        {
            return Err(SgpError::Parse(
                "时间线缓存 participantFrames 无效".to_owned(),
            ));
        }
        if last_timestamp.is_none_or(|previous| timestamp >= previous) {
            last_timestamp = Some(timestamp);
            last_frame = Some(frame_object);
        }
    }
    let events = object
        .get("events")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let (end_gold_diff, end_xp_diff) = last_frame
        .map(|frame| {
            (
                team_stat_diff(frame, "totalGold"),
                team_stat_diff(frame, "xp"),
            )
        })
        .unwrap_or((None, None));
    Ok(TimelineSummary {
        region: object
            .get("sgpServerId")
            .and_then(Value::as_str)
            .map(normalize_region),
        game_id,
        frames: frames.len(),
        events,
        last_timestamp_ms: last_timestamp.map(|value| value as i64),
        end_gold_diff,
        end_xp_diff,
    })
}

fn extract_game(value: &Value, depth: u8) -> Option<Value> {
    let object = value.as_object()?;
    if object.get("frames").is_some_and(Value::is_array)
        || (object.contains_key("gameId") && object.contains_key("participants"))
    {
        return Some(value.clone());
    }
    if depth == 0 {
        return None;
    }
    for key in ["game", "json", "data", "summary", "details"] {
        let Some(nested) = object.get(key) else {
            continue;
        };
        if let Some(text) = nested.as_str() {
            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                if let Some(game) = extract_game(&parsed, depth - 1) {
                    return Some(game);
                }
            }
        } else if let Some(game) = extract_game(nested, depth - 1) {
            return Some(game);
        }
    }
    None
}

fn normalize_event(raw: &Value) -> Option<Value> {
    let object = raw.as_object()?;
    let timestamp = object
        .get("timestamp")
        .and_then(Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)?;
    let event_type = object
        .get("type")
        .or_else(|| object.get("eventType"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let mut event = Map::new();
    event.insert("eventType".to_owned(), json!(event_type));
    event.insert("timestamp".to_owned(), json_number(timestamp));
    copy_i64(
        object,
        &mut event,
        "participantId",
        &["participantId", "creatorId"],
    );
    copy_i64(object, &mut event, "killerId", &["killerId"]);
    copy_i64(object, &mut event, "victimId", &["victimId"]);
    copy_i64(object, &mut event, "itemId", &["itemId"]);
    copy_i64(object, &mut event, "teamId", &["teamId"]);
    for key in ["monsterType", "buildingType", "towerType", "laneType"] {
        if let Some(value) = object
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            event.insert(key.to_owned(), json!(value));
        }
    }
    if let Some(assists) = object
        .get("assistingParticipantIds")
        .and_then(Value::as_array)
    {
        let ids: Vec<i64> = assists.iter().filter_map(Value::as_i64).collect();
        if !ids.is_empty() {
            event.insert("assistingParticipantIds".to_owned(), json!(ids));
        }
    }
    if let Some(position) = object.get("position").and_then(Value::as_object) {
        if let (Some(x), Some(y)) = (
            position.get("x").and_then(Value::as_i64),
            position.get("y").and_then(Value::as_i64),
        ) {
            event.insert("position".to_owned(), json!({"x": x, "y": y}));
        }
    }
    event.insert("rawEventJson".to_owned(), json!(raw.to_string()));
    Some(Value::Object(event))
}

fn copy_i64(
    object: &Map<String, Value>,
    target: &mut Map<String, Value>,
    name: &str,
    keys: &[&str],
) {
    if let Some(value) = keys
        .iter()
        .find_map(|key| read_i64(object, &[*key]))
        .filter(|value| *value > 0)
    {
        target.insert(name.to_owned(), json!(value));
    }
}

fn read_i64(object: &Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| {
        let value = object.get(*key)?;
        value.as_i64().or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<i64>().ok())
        })
    })
}

fn json_number(value: f64) -> Value {
    if value.fract() == 0.0 && value >= 0.0 && value <= i64::MAX as f64 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn team_stat_diff(frame: &Map<String, Value>, stat: &str) -> Option<f64> {
    let frames = frame.get("participantFrames")?.as_object()?;
    let mut blue = 0.0;
    let mut red = 0.0;
    let mut blue_seen = false;
    let mut red_seen = false;
    for (key, entry) in frames {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let participant_id = entry
            .get("participantId")
            .and_then(Value::as_i64)
            .or_else(|| key.parse::<i64>().ok())?;
        let Some(value) = entry
            .get(stat)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
        else {
            continue;
        };
        if (1..=5).contains(&participant_id) {
            blue += value;
            blue_seen = true;
        } else if (6..=10).contains(&participant_id) {
            red += value;
            red_seen = true;
        }
    }
    (blue_seen && red_seen).then_some(blue - red)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_body() -> Vec<u8> {
        let details = json!({
            "gameId": 9001,
            "participants": [
                {"participantId": 1, "puuid": "p1"},
                {"participantId": 6, "puuid": "p6"}
            ],
            "frames": [
                {"timestamp": 60000,
                 "participantFrames": {
                     "1": {"participantId": 1, "totalGold": 3000, "xp": 1200},
                     "6": {"participantId": 6, "totalGold": 2500, "xp": 1000}
                 },
                 "events": [
                     {"type": "CHAMPION_KILL", "timestamp": 61000, "killerId": 1, "victimId": 6,
                      "assistingParticipantIds": [2], "position": {"x": 100, "y": 200},
                      "bounty": 300}
                 ]},
                {"timestamp": 0,
                 "participantFrames": {
                     "1": {"participantId": 1, "totalGold": 500, "xp": 0},
                     "6": {"participantId": 6, "totalGold": 500, "xp": 0}
                 },
                 "events": [
                     {"type": "ELITE_MONSTER_KILL", "timestamp": 5000, "killerId": 1, "teamId": 100,
                      "monsterType": "DRAGON", "monsterSubType": "FIRE_DRAGON", "position": {"x": 1, "y": 2}}
                 ]}
            ]
        });
        serde_json::to_vec(&json!({"json": details.to_string(), "metadata": {"x": 1}})).unwrap()
    }

    #[test]
    fn normalizes_details_envelope_and_flattens_events() {
        let raw = normalize_sgp_timeline(9001, "hn1", &sample_body()).unwrap();
        let payload: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(payload["gameId"], 9001);
        assert_eq!(payload["sgpServerId"], "HN1");
        assert_eq!(payload["participants"].as_array().unwrap().len(), 2);
        let frames = payload["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0]["timestamp"], 0);
        assert_eq!(frames[1]["timestamp"], 60000);
        let events = payload["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["eventType"], "ELITE_MONSTER_KILL");
        assert_eq!(events[0]["timestamp"], 5000);
        assert_eq!(events[0]["teamId"], 100);
        assert_eq!(events[0]["monsterType"], "DRAGON");
        let raw_event: Value =
            serde_json::from_str(events[0]["rawEventJson"].as_str().unwrap()).unwrap();
        assert_eq!(raw_event["monsterSubType"], "FIRE_DRAGON");
        assert_eq!(events[1]["eventType"], "CHAMPION_KILL");
        assert_eq!(events[1]["killerId"], 1);
        assert_eq!(events[1]["assistingParticipantIds"], json!([2]));
        let summary = validate_payload(9001, &raw).unwrap();
        assert_eq!(summary.frames, 2);
        assert_eq!(summary.events, 2);
        assert_eq!(summary.region.as_deref(), Some("HN1"));
        assert_eq!(summary.last_timestamp_ms, Some(60000));
        assert_eq!(summary.end_gold_diff, Some(500.0));
        assert_eq!(summary.end_xp_diff, Some(200.0));
    }

    #[test]
    fn rejects_mismatched_game_id_and_missing_frames() {
        let wrong = json!({"gameId": 1, "frames": [{"timestamp": 0, "participantFrames": {}}]});
        assert!(matches!(
            normalize_sgp_timeline(2, "HN1", wrong.to_string().as_bytes()),
            Err(SgpError::Parse(_))
        ));
        let empty = json!({"gameId": 2, "frames": []});
        assert!(matches!(
            normalize_sgp_timeline(2, "HN1", empty.to_string().as_bytes()),
            Err(SgpError::Parse(_))
        ));
        let missing_ts = json!({"gameId": 2, "frames": [{"participantFrames": {}}]});
        assert!(matches!(
            normalize_sgp_timeline(2, "HN1", missing_ts.to_string().as_bytes()),
            Err(SgpError::Parse(_))
        ));
    }

    #[test]
    #[ignore = "真实 LCU/SGP 联网探针；需本机客户端在线（只读素材/时间线）"]
    fn live_sgp_timeline_fetch_probe() {
        let game_id = std::env::var("RANKPEEK_LIVE_TIMELINE_GAME_ID")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(9_000_000_003);
        let region = std::env::var("RANKPEEK_LIVE_TIMELINE_REGION").unwrap_or_default();
        let resolved = resolve_region(&region).expect("resolve region");
        println!("resolved_region={resolved}");
        let fetched = fetch_game_timeline(game_id, &region).expect("fetch timeline");
        assert_eq!(fetched.game_id, game_id);
        let summary = validate_payload(game_id, &fetched.payload_json).expect("validate timeline");
        println!(
            "region={} game_id={} frames={} events={} last_ms={:?} end_gold_diff={:?} end_xp_diff={:?} bytes={}",
            fetched.region,
            game_id,
            summary.frames,
            summary.events,
            summary.last_timestamp_ms,
            summary.end_gold_diff,
            summary.end_xp_diff,
            fetched.payload_json.len()
        );
        assert!(summary.frames > 0);
    }

    #[test]
    fn validates_cached_payload_and_rejects_tampering() {
        let raw = normalize_sgp_timeline(9001, "HN1", &sample_body()).unwrap();
        assert!(validate_payload(9002, &raw).is_err());
        assert!(validate_payload(9001, "not-json").is_err());
        let mut payload: Value = serde_json::from_str(&raw).unwrap();
        payload["frames"] = json!([]);
        assert!(validate_payload(9001, &payload.to_string()).is_err());
    }
}
