//! 旧前端业务逻辑逐值对拍：RP 指数（真实 200 场）+ 段位映射常量。
//!
//! golden 由 Node 跑旧打包 chunk `matchRpIndex-B9tsDtam.js` 生成：
//! - 输入：SGP 最近 200 场（真实数据，其中 3 场排位 420 可计算数值，197 场非排位走 not_ranked 守卫）；
//! - 输出：逐玩家逐分钟分数、终局分、趋势标签、不可用原因。
//!
//! 夹具（gz，进 git）：`fixtures/ui-parity/rp_index_inputs.json.gz` / `rp_index_golden.json.gz`；
//! 生成脚本 `fixtures/ui-parity/gen-golden.mjs`，说明见同目录 README。

use std::fs;
use std::io::Read;
use std::path::PathBuf;

use flate2::read::GzDecoder;

use rp_business::legacy_frontend::{
    create_match_rp_index_model, create_rp_trend_label, GameDetail, MatchRpIndexModel,
    MatchRpIndexOptions, MatchTimeline, ParticipantLane, RP_TREND_LABELS,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("ui-parity")
        .join(name)
}

fn read_gz_json(name: &str) -> serde_json::Value {
    let path = fixture_path(name);
    let bytes = fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let mut decoder = GzDecoder::new(&bytes[..]);
    let mut text = String::new();
    decoder
        .read_to_string(&mut text)
        .unwrap_or_else(|error| panic!("gunzip {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn assert_json_close(actual: &serde_json::Value, expected: &serde_json::Value, path: &str) {
    match (actual, expected) {
        (serde_json::Value::Number(actual), serde_json::Value::Number(expected)) => {
            let actual = actual.as_f64().expect("number");
            let expected = expected.as_f64().expect("number");
            assert!(
                (actual - expected).abs() <= 1e-9,
                "{path}: actual={actual} expected={expected}"
            );
        }
        (serde_json::Value::Object(actual), serde_json::Value::Object(expected)) => {
            let actual_keys: Vec<&String> = actual.keys().collect();
            let expected_keys: Vec<&String> = expected.keys().collect();
            assert_eq!(actual_keys, expected_keys, "{path}: object keys differ");
            for key in expected.keys() {
                assert_json_close(&actual[key], &expected[key], &format!("{path}.{key}"));
            }
        }
        (serde_json::Value::Array(actual), serde_json::Value::Array(expected)) => {
            assert_eq!(actual.len(), expected.len(), "{path}: array len");
            for (index, (actual, expected)) in actual.iter().zip(expected.iter()).enumerate() {
                assert_json_close(actual, expected, &format!("{path}[{index}]"));
            }
        }
        _ => assert_eq!(actual, expected, "{path}: value differs"),
    }
}

#[test]
fn rp_index_matches_old_bundled_js_on_real_200_matches() {
    let inputs = read_gz_json("rp_index_inputs.json.gz");
    let golden = read_gz_json("rp_index_golden.json.gz");

    // 旧前端常量表本身也参与对拍
    let labels: Vec<&str> = RP_TREND_LABELS.to_vec();
    let golden_labels: Vec<&str> = golden["trendLabels"]
        .as_array()
        .expect("trendLabels")
        .iter()
        .map(|value| value.as_str().expect("label"))
        .collect();
    assert_eq!(labels, golden_labels, "RP_TREND_LABELS 与旧前端不一致");

    let inputs = inputs.as_array().expect("inputs array");
    let golden_matches = golden["matches"].as_array().expect("golden matches");
    assert_eq!(inputs.len(), 200);
    assert_eq!(golden_matches.len(), 200);

    let mut ready = 0_usize;
    let mut unavailable = 0_usize;
    let mut per_minute_points = 0_usize;

    for (input, expected) in inputs.iter().zip(golden_matches.iter()) {
        let detail: GameDetail =
            serde_json::from_value(input["detail"].clone()).expect("detail deserialize");
        let timeline: Option<MatchTimeline> = if input["timeline"].is_null() {
            None
        } else {
            Some(serde_json::from_value(input["timeline"].clone()).expect("timeline deserialize"))
        };
        let options = MatchRpIndexOptions {
            trend_label_participant_id: input["trendLabelParticipantId"].as_u64(),
        };
        let model = create_match_rp_index_model(timeline.as_ref(), Some(&detail), options);
        let actual = serde_json::to_value(&model).expect("serialize model");

        assert_eq!(
            actual["status"], expected["status"],
            "game {} status",
            input["gameId"]
        );
        match &model {
            MatchRpIndexModel::Ready { .. } => {
                ready += 1;
                per_minute_points += model_player_points(&model);
            }
            MatchRpIndexModel::Unavailable { .. } => unavailable += 1,
        }

        // golden 里的 gameId/queueId 是输入元数据，模型输出不含；比较前剥掉
        let mut expected_core = expected.clone();
        if let Some(object) = expected_core.as_object_mut() {
            object.remove("gameId");
            object.remove("queueId");
        }
        assert_json_close(
            &actual,
            &expected_core,
            &format!("game {}", input["gameId"]),
        );
    }

    assert_eq!(ready, 3, "真实 200 场里应有 3 场可计算排位");
    assert_eq!(unavailable, 197);
    assert!(per_minute_points > 0);
    eprintln!(
        "RP index parity ok: ready={ready} unavailable={unavailable} points={per_minute_points}"
    );
}

fn model_player_points(model: &MatchRpIndexModel) -> usize {
    match model {
        MatchRpIndexModel::Ready { players, .. } => {
            players.iter().map(|player| player.points.len()).sum()
        }
        MatchRpIndexModel::Unavailable { .. } => 0,
    }
}

#[test]
fn trend_labels_for_all_real_players_match_old_js() {
    let inputs = read_gz_json("rp_index_inputs.json.gz");
    let golden = read_gz_json("rp_index_golden.json.gz");
    let labels_by_game = golden["trendLabelsByGame"]
        .as_object()
        .expect("trendLabelsByGame");

    let inputs = inputs.as_array().expect("inputs array");
    for input in inputs {
        let detail: GameDetail = serde_json::from_value(input["detail"].clone()).expect("detail");
        if !matches!(detail.queue_id, 420 | 440) {
            continue;
        }
        let timeline: MatchTimeline =
            serde_json::from_value(input["timeline"].clone()).expect("timeline");
        let expected_labels = labels_by_game
            .get(&input["gameId"].to_string())
            .and_then(|value| value.as_object())
            .expect("labels for game");
        // 只跑一次模型拿到逐分钟序列，再对每个玩家调用标签函数（旧 JS 的标签只依赖 points+win）
        let model = create_match_rp_index_model(
            Some(&timeline),
            Some(&detail),
            MatchRpIndexOptions::default(),
        );
        let MatchRpIndexModel::Ready { players, .. } = model else {
            panic!("ranked game should be ready");
        };
        let mut checked = 0_usize;
        for player in &players {
            let actual = create_rp_trend_label(&player.points, player.win);
            let expected = expected_labels
                .get(&player.participant_id.to_string())
                .and_then(|value| value.as_str())
                .unwrap_or_else(|| panic!("missing expected label for game {}", input["gameId"]));
            assert_eq!(
                actual, expected,
                "game {} participant {} trend label",
                input["gameId"], player.participant_id
            );
            checked += 1;
        }
        assert_eq!(checked, 10, "game {} 应有 10 名玩家", input["gameId"]);
    }
}

#[test]
fn lane_enum_serializes_like_old_js() {
    let lanes = [
        ParticipantLane::Top,
        ParticipantLane::Jungle,
        ParticipantLane::Middle,
        ParticipantLane::Bottom,
        ParticipantLane::Support,
    ];
    let names: Vec<String> = lanes
        .iter()
        .map(|lane| {
            serde_json::to_value(lane)
                .expect("lane")
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert_eq!(names, ["top", "jungle", "middle", "bottom", "support"]);
}
