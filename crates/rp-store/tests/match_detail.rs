//! 旧库对局详情只读 API 测试：合成 JSON 映射 + 真实旧库 3~5 场校验 + 摘要兜底。

mod common;

use rp_store::legacy_match_detail::{
    parse_match_detail_json, MatchDetailInventory, MatchDetailSource, MatchDetailStore,
};
use rp_store::legacy_sqlite;
use rp_store::match_cache::MatchCache;
use rp_store::{AccountRow, MatchRecordRow};

const DETAIL_JSON: &str = r#"{
  "gameId": 123456,
  "gameCreation": 1795879724284,
  "gameDuration": 900,
  "gameMode": "KIWI",
  "gameType": "MATCHED_GAME",
  "queueId": 2400,
  "mapId": 12,
  "participantIdentities": [
    {"participantId": 1, "player": {"puuid": "p1", "gameName": "甲", "tagLine": "0001", "summonerId": 11}},
    {"participantId": 2, "player": {"puuid": "p2", "gameName": "乙", "tagLine": "0002", "summonerId": 22}}
  ],
  "participants": [
    {
      "participantId": 1, "teamId": 100, "championId": 901, "spell1Id": 4, "spell2Id": 32,
      "timeline": {"lane": "MIDDLE", "role": "SOLO"},
      "stats": {
        "win": true, "kills": 3, "deaths": 1, "assists": 2, "goldEarned": 1000, "champLevel": 18,
        "totalMinionsKilled": 10, "neutralMinionsKilled": 2,
        "totalDamageDealtToChampions": 5000, "totalDamageTaken": 3000, "totalHeal": 100,
        "visionScore": 5, "item0": 1001, "item6": 3340,
        "perk0": 8005, "perk1": 8112, "perkPrimaryStyle": 8000, "perkSubStyle": 8100,
        "perks": {"statPerks": {"offense": 5008, "flex": 5008, "defense": 5002}},
        "playerAugment1": 101, "playerAugment2": 0, "doubleKills": 1
      }
    },
    {
      "participantId": 2, "teamId": 200, "championId": 902, "spell1Id": 4, "spell2Id": 32,
      "stats": {
        "win": false, "kills": 1, "deaths": 3, "assists": 0, "goldEarned": 800,
        "totalMinionsKilled": 5, "neutralMinionsKilled": 0,
        "totalDamageDealtToChampions": 2000, "totalDamageTaken": 2500,
        "item0": 1002
      }
    }
  ],
  "teamObjectives": [
    {"teamId": 100, "turretKills": 2, "inhibitorKills": 1, "baronKills": 0, "dragonKills": 1, "heraldKills": 0, "voidGrubKills": 2},
    {"teamId": 200, "turretKills": 0, "inhibitorKills": 0, "baronKills": 0, "dragonKills": 2, "heraldKills": 1, "voidGrubKills": 0}
  ]
}"#;

#[test]
fn parses_lcu_team_win_and_fail_strings() {
    let mut raw: serde_json::Value = serde_json::from_str(DETAIL_JSON).unwrap();
    raw["teams"] = serde_json::json!([
        {"teamId": 100, "win": "Win"},
        {"teamId": 200, "win": "Fail"}
    ]);
    let detail =
        parse_match_detail_json(&raw.to_string(), None, MatchDetailSource::MatchDetails).unwrap();
    assert_eq!(detail.teams[0].win, Some(true));
    assert_eq!(detail.teams[1].win, Some(false));
    assert_eq!(detail.winning_team, Some(100));
}

#[test]
fn keeps_the_fifth_and_sixth_augment_at_their_real_slots() {
    let raw = r#"{
      "gameId":1,"queueId":2400,"participants":[{
        "participantId":1,"teamId":100,"championId":1,"playerAugment3":2132,
        "stats":{"playerAugment1":1243,"playerAugment2":0,"playerAugment5":"1150",
                 "extraFields":{"playerAugment6":3059}}
      }]
    }"#;
    let detail = parse_match_detail_json(raw, None, MatchDetailSource::MatchDetails).unwrap();
    let participant = &detail.participants[0];
    assert_eq!(
        participant.augments.as_deref(),
        Some(&[1243, 2132, 1150, 3059][..])
    );
    assert_eq!(
        participant.augment_slots,
        Some([Some(1243), None, Some(2132), None, Some(1150), Some(3059)])
    );
}

#[test]
fn keeps_all_six_augments_in_order_without_middle_gaps() {
    let raw = r#"{
      "gameId":2,"queueId":2400,"participants":[{
        "participantId":1,"teamId":100,
        "stats":{"playerAugment1":"1243","playerAugment2":0,"playerAugment3":2132,
                 "playerAugment4":1150,"playerAugment5":3059,"playerAugment6":1071}
      }]
    }"#;
    let detail = parse_match_detail_json(raw, None, MatchDetailSource::MatchDetails).unwrap();
    let participant = &detail.participants[0];
    assert_eq!(
        participant.augment_slots,
        Some([
            Some(1243),
            None,
            Some(2132),
            Some(1150),
            Some(3059),
            Some(1071)
        ])
    );
    assert_eq!(
        participant.augments.as_deref(),
        Some(&[1243, 2132, 1150, 3059, 1071][..])
    );
}

#[test]
fn ranked_timeline_is_kept_only_with_the_matching_full_detail() {
    let mut row = serde_json::json!({
        "gameId": 9001,
        "queueId": 420,
        "participants": [{"championId": 103, "teamId": 100}],
        "timeline": {"gameId": 9001,"frames": [{"timestamp": 60_000}]},
    });
    let raw = row.to_string();
    let full = parse_match_detail_json(&raw, None, MatchDetailSource::MatchDetails).unwrap();
    assert_eq!(full.ranked_source.as_deref(), Some(raw.as_str()));
    let summary = parse_match_detail_json(&raw, None, MatchDetailSource::MatchSummary).unwrap();
    assert!(summary.ranked_source.is_none());
    row["timeline"]["gameId"] = 9002.into();
    let wrong_game =
        parse_match_detail_json(&row.to_string(), None, MatchDetailSource::MatchDetails).unwrap();
    assert!(wrong_game.ranked_source.is_none());
}

#[test]
fn native_history_keeps_full_detail_after_refresh_and_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("match-history.sqlite3");
    let account: AccountRow = serde_json::from_value(serde_json::json!({
        "id": 0, "region": "HN1", "puuid": "p1", "last_selected": 1,
        "created_at": "", "updated_at": ""
    }))
    .unwrap();
    let row: MatchRecordRow = serde_json::from_value(serde_json::json!({
        "id": 123456, "region": "HN1", "match_id": "123456", "account_puuid": "p1",
        "game_creation": 1795879724284_i64, "fetched_at": "", "updated_at": ""
    }))
    .unwrap();
    let mut summary: serde_json::Value = serde_json::from_str(DETAIL_JSON).unwrap();
    summary["participants"].as_array_mut().unwrap().truncate(1);
    let rows = [(row.clone(), summary.to_string())];

    let mut cache = MatchCache::open(&path).unwrap();
    cache.save_recent(&account, &rows, 300).unwrap();
    assert_eq!(
        cache.detail("p1", "123456").unwrap().unwrap().source,
        MatchDetailSource::MatchSummary
    );
    assert!(cache.save_detail("p1", "123456", &rows[0].1).is_err());
    assert!(cache.save_detail("other", "123456", DETAIL_JSON).is_err());
    assert!(cache.save_detail("p1", "321", DETAIL_JSON).is_err());
    cache.save_detail("p1", "123456", DETAIL_JSON).unwrap();
    cache.save_recent(&account, &rows, 300).unwrap();
    drop(cache);

    let reopened = MatchCache::open_readonly(&path).unwrap();
    assert_eq!(reopened.recent(None, 300).unwrap().unwrap().rows, [row]);
    assert!(reopened.recent(Some("p2"), 300).unwrap().is_none());
    assert!(reopened.detail("p2", "123456").unwrap().is_none());
    let detail = reopened.detail("p1", "123456").unwrap().unwrap();
    assert_eq!(detail.source, MatchDetailSource::MatchDetails);
    assert_eq!(detail.teams.len(), 2);
    assert_eq!(detail.participants[0].champion_level, Some(18));
    assert_eq!(detail.participants[1].damage_taken, Some(2500));
}

fn build_synthetic_db(path: &std::path::Path) {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute_batch(legacy_sqlite::NEW_SCHEMA_SQL)
        .unwrap();
    connection
        .execute(
            "INSERT INTO match_details(region, match_id, raw_detail_json, source, schema_version, fetched_at, updated_at)
             VALUES ('HN1', '123456', ?1, 'rankpeek-backend', 1, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
            [DETAIL_JSON],
        )
        .unwrap();
    // 摘要兜底：match_records 有、match_details 没有；摘要没有 teamObjectives。
    let mut summary_value: serde_json::Value = serde_json::from_str(DETAIL_JSON).unwrap();
    summary_value["gameId"] = serde_json::json!(654321);
    summary_value["gameDuration"] = serde_json::json!(700);
    if let Some(object) = summary_value.as_object_mut() {
        object.remove("teamObjectives");
    }
    let summary = serde_json::to_string(&summary_value).unwrap();
    connection
        .execute(
            "INSERT INTO match_records(region, match_id, account_puuid, queue_id, queue_name, game_mode, game_creation, game_duration, champion_id, win, kills, deaths, assists, raw_summary_json, fetched_at, updated_at)
             VALUES ('HN1', '654321', 'p1', 2400, '海克斯大乱斗', 'KIWI', 1795879724284, 700, 901, 1, 3, 1, 2, ?1, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
            [summary],
        )
        .unwrap();
    // 坏 JSON 详情：解析失败应返回 None。
    connection
        .execute(
            "INSERT INTO match_details(region, match_id, raw_detail_json, source, schema_version, fetched_at, updated_at)
             VALUES ('HN1', '999', '{bad json', 'rankpeek-backend', 1, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
}

#[test]
fn parse_synthetic_detail_maps_all_fields() {
    let detail = parse_match_detail_json(DETAIL_JSON, Some("HN1"), MatchDetailSource::MatchDetails)
        .expect("parse detail");
    assert_eq!(detail.match_id, "123456");
    assert_eq!(detail.game_id, Some(123_456));
    assert_eq!(detail.region.as_deref(), Some("HN1"));
    assert_eq!(detail.queue_id, Some(2400));
    assert_eq!(detail.game_mode.as_deref(), Some("KIWI"));
    assert_eq!(detail.map_id, Some(12));
    assert_eq!(detail.duration_secs, Some(900));
    assert_eq!(detail.game_creation_ms, Some(1795879724284));
    assert_eq!(detail.winning_team, Some(100));
    assert_eq!(detail.source, MatchDetailSource::MatchDetails);
    assert_eq!(detail.participants.len(), 2);

    let p1 = &detail.participants[0];
    assert_eq!(p1.participant_id, 1);
    assert_eq!(p1.team_id, 100);
    assert_eq!(p1.champion_id, Some(901));
    assert_eq!(p1.champion_level, Some(18));
    assert_eq!(detail.participants[1].champion_level, None);
    assert_eq!(p1.puuid.as_deref(), Some("p1"));
    assert_eq!(p1.game_name.as_deref(), Some("甲"));
    assert_eq!(p1.tag_line.as_deref(), Some("0001"));
    assert_eq!(p1.full_name.as_deref(), Some("甲#0001"));
    assert_eq!(p1.position.as_deref(), Some("SOLO"));
    assert_eq!(p1.lane.as_deref(), Some("MIDDLE"));
    assert_eq!(p1.spell1_id, Some(4));
    assert_eq!(p1.spell2_id, Some(32));
    assert_eq!(p1.kills, Some(3));
    assert_eq!(p1.deaths, Some(1));
    assert_eq!(p1.assists, Some(2));
    assert_eq!(p1.win, Some(true));
    assert_eq!(p1.gold_earned, Some(1000));
    assert_eq!(p1.cs_minions, Some(10));
    assert_eq!(p1.cs_neutral, Some(2));
    assert_eq!(p1.cs_total, Some(12));
    assert_eq!(p1.damage_to_champions, Some(5000));
    assert_eq!(p1.items, Some([1001, 0, 0, 0, 0, 0, 3340]));
    assert_eq!(p1.perks, Some([8005, 8112, 0, 0, 0, 0]));
    assert_eq!(p1.perk_primary_style, Some(8000));
    assert_eq!(p1.perk_sub_style, Some(8100));
    assert_eq!(
        p1.stat_perks.expect("stat perks"),
        rp_store::legacy_match_detail::StatPerks {
            offense: Some(5008),
            flex: Some(5008),
            defense: Some(5002)
        }
    );
    assert_eq!(p1.augments, Some(vec![101]));

    assert_eq!(detail.teams.len(), 2);
    let blue = detail
        .teams
        .iter()
        .find(|team| team.team_id == 100)
        .unwrap();
    assert_eq!(blue.win, Some(true));
    assert_eq!(blue.kills, Some(3));
    assert_eq!(blue.deaths, Some(1));
    assert_eq!(blue.gold, Some(1000));
    assert_eq!(blue.participant_ids, vec![1]);
    let objectives = blue.objectives.expect("objectives");
    assert_eq!(objectives.turret_kills, Some(2));
    assert_eq!(objectives.inhibitor_kills, Some(1));
    assert_eq!(objectives.dragon_kills, Some(1));
    assert_eq!(objectives.void_grub_kills, Some(2));
}

#[test]
fn champion_level_accepts_history_aliases_without_using_the_account_level() {
    for (fields, expected) in [
        (serde_json::json!({"championLevel": 17}), Some(17)),
        (
            serde_json::json!({"stats": {"extraFields": {"level": "16"}}}),
            Some(16),
        ),
        (
            serde_json::json!({"stats": {"champLevel": 0}, "summonerLevel": 260}),
            None,
        ),
    ] {
        let mut player = serde_json::json!({"championId": 103, "teamId": 100});
        player
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let raw = serde_json::json!({"gameId": 123456, "participants": [player]});
        let detail =
            parse_match_detail_json(&raw.to_string(), None, MatchDetailSource::MatchDetails)
                .unwrap();
        assert_eq!(detail.participants[0].champion_level, expected);
    }
}

#[test]
fn parse_handles_sgp_style_teams_array() {
    let json = r#"{
      "gameId": "777",
      "gameDuration": 1200,
      "queueId": 420,
      "participants": [
        {"participantId": 1, "teamId": 100, "championId": 1, "stats": {"kills": 2, "win": true}},
        {"participantId": 2, "teamId": 200, "championId": 2, "stats": {"kills": 1, "win": false}}
      ],
      "teams": [
        {"teamId": 100, "win": true, "objectives": {"turret": {"kills": 5}, "baron": {"kills": 1}}},
        {"teamId": 200, "win": false, "objectives": {"dragon": {"kills": 3}}}
      ]
    }"#;
    let detail =
        parse_match_detail_json(json, None, MatchDetailSource::MatchDetails).expect("parse sgp");
    assert_eq!(detail.match_id, "777");
    assert_eq!(detail.winning_team, Some(100));
    let blue = detail
        .teams
        .iter()
        .find(|team| team.team_id == 100)
        .unwrap();
    assert_eq!(blue.objectives.unwrap().turret_kills, Some(5));
    assert_eq!(blue.objectives.unwrap().baron_kills, Some(1));
}

#[test]
fn synthetic_db_reads_detail_summary_fallback_and_failures() {
    let directory = tempfile::tempdir().expect("tempdir");
    let db = directory.path().join("rankpeek.db");
    build_synthetic_db(&db);
    let store = MatchDetailStore::open_readonly(&db).expect("open store");

    let detail = store.get_by_match_id("123456").expect("detail");
    assert_eq!(detail.source, MatchDetailSource::MatchDetails);
    assert_eq!(detail.duration_secs, Some(900));
    assert_eq!(detail.participants.len(), 2);

    let fallback = store.get_by_match_id("654321").expect("summary fallback");
    assert_eq!(fallback.source, MatchDetailSource::MatchSummary);
    assert_eq!(fallback.queue_name.as_deref(), Some("海克斯大乱斗"));
    assert_eq!(fallback.duration_secs, Some(700));
    assert_eq!(fallback.participants.len(), 2);
    assert_eq!(
        fallback.participants[0].items,
        Some([1001, 0, 0, 0, 0, 0, 3340])
    );
    assert!(fallback.teams.iter().all(|team| team.objectives.is_none()));
    assert_eq!(fallback.teams.len(), 2);

    assert!(store.get_by_match_id("999").is_none(), "坏 JSON 返回 None");
    assert!(store.get_by_game_id(123_456).is_some());
    assert!(store.get_by_match_id("does-not-exist").is_none());
}

#[test]
fn real_db_inventory_and_five_matches() {
    let Some(db) = common::match_detail_db() else {
        eprintln!("skip: real old database not present");
        return;
    };
    let store = MatchDetailStore::open_readonly(&db).expect("open real db");
    let inventory: MatchDetailInventory = store.inventory().expect("inventory");
    assert!(
        inventory.match_records >= 300,
        "records={}",
        inventory.match_records
    );
    assert!(
        inventory.match_details >= 100,
        "details={}",
        inventory.match_details
    );
    assert_eq!(inventory.detail_parse_ok, inventory.match_details);
    assert_eq!(inventory.summary_parse_ok, inventory.match_records);
    assert!(inventory.details_with_items > 0);
    assert!(inventory.participant_count_histogram.contains_key("10"));

    // 取 3 场完整详情 + 2 场只有摘要的对局做字段完整度校验。
    let mut detail_ids = Vec::new();
    let mut summary_ids = Vec::new();
    for match_id in &inventory.sample_match_ids {
        let Some(detail) = store.get_by_match_id(match_id) else {
            continue;
        };
        match detail.source {
            MatchDetailSource::MatchDetails if detail_ids.len() < 3 => {
                detail_ids.push(match_id.clone());
            }
            MatchDetailSource::MatchSummary if summary_ids.len() < 2 => {
                summary_ids.push(match_id.clone());
            }
            _ => {}
        }
        if detail_ids.len() >= 3 && summary_ids.len() >= 2 {
            break;
        }
    }
    assert_eq!(detail_ids.len(), 3, "应找到 3 场完整详情");
    assert_eq!(summary_ids.len(), 2, "应找到 2 场摘要兜底");

    for match_id in &detail_ids {
        let detail = store.get_by_match_id(match_id).expect("detail");
        assert_eq!(detail.source, MatchDetailSource::MatchDetails);
        assert!(!detail.participants.is_empty());
        assert!(detail.duration_secs.unwrap_or(0) > 0);
        assert!(!detail.teams.is_empty());
        assert!(detail.winning_team.is_some());
        for participant in &detail.participants {
            assert!(participant.champion_id.is_some(), "champion missing");
            assert!(participant.kills.is_some(), "kills missing");
            assert!(participant.cs_total.is_some(), "cs missing");
            assert!(participant.items.is_some(), "items missing");
        }
        if detail.participants.len() == 10 {
            assert_eq!(detail.teams.len(), 2);
            for team in &detail.teams {
                assert_eq!(team.participant_ids.len(), 5);
            }
        }
    }

    for match_id in &summary_ids {
        let detail = store.get_by_match_id(match_id).expect("summary");
        assert_eq!(detail.source, MatchDetailSource::MatchSummary);
        assert!(!detail.participants.is_empty());
        for participant in &detail.participants {
            assert!(participant.champion_id.is_some());
            assert!(participant.kills.is_some());
            assert!(participant.items.is_some());
        }
    }

    // 打印样例（--nocapture 可见），作为文档/验收证据。
    for match_id in detail_ids.iter().chain(summary_ids.iter()) {
        let detail = store.get_by_match_id(match_id).unwrap();
        println!(
            "sample match_id={} source={} queue={:?} duration={:?} participants={} teams={}",
            detail.match_id,
            detail.source.as_str(),
            detail.queue_id,
            detail.duration_secs,
            detail.participants.len(),
            detail.teams.len()
        );
    }
}
