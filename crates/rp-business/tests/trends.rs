//! 战绩趋势聚合的离线集成测试：真实排位数据（3 场，取自旧后端 SGP 只读接口）+ 10 场海斗噪声。
//!
//! 夹具 `fixtures/ui-parity/trends_real_ranked.json` 由真实 200 场数据裁剪：
//! 只保留 gameId/gameCreation/queueId/win/lane/rpIndex（来自 RP 指数 golden）/统计字段，无 puuid/召唤师名。

use std::fs;
use std::path::PathBuf;

use rp_business::legacy_frontend::trends::{
    aggregate_trend, TrendEntry, TrendLane, TrendMetric, TrendOptions, TrendQueue,
};

fn load_fixture() -> Vec<TrendEntry> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("ui-parity")
        .join("trends_real_ranked.json");
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() <= 1e-9,
        "actual={actual} expected={expected}"
    );
}

#[test]
fn real_ranked_rp_index_series_is_chronological() {
    let entries = load_fixture();
    assert_eq!(entries.len(), 13);
    let ranked: Vec<&TrendEntry> = entries
        .iter()
        .filter(|entry| matches!(entry.queue_id, 420 | 440))
        .collect();
    assert_eq!(ranked.len(), 3, "真实夹具应有 3 场排位");

    let series = aggregate_trend(&entries, &TrendOptions::default());
    assert_eq!(series.queue_id, 420);
    let ids: Vec<i64> = series.points.iter().map(|point| point.game_id).collect();
    assert_eq!(ids, vec![9000000099, 9000000100, 9000000101]);
    let values: Vec<f64> = series.points.iter().map(|point| point.value).collect();
    assert_close(values[0], 4.8);
    assert_close(values[1], 7.7);
    assert_close(values[2], 6.2);
    assert_eq!(series.summary.matches, 3);
    assert_eq!(series.summary.wins, 0);
    assert_eq!(series.summary.losses, 3);
    assert_close(series.summary.win_rate.expect("win rate"), 0.0);
    assert_close(
        series.summary.avg_rp_index.expect("avg rp"),
        (4.8 + 7.7 + 6.2) / 3.0,
    );

    // 灵活组排没有真实样本 → 空序列
    let flex = aggregate_trend(
        &entries,
        &TrendOptions {
            queue: TrendQueue::Flex,
            ..TrendOptions::default()
        },
    );
    assert!(flex.points.is_empty());
    assert_eq!(flex.summary.matches, 0);
}

#[test]
fn lane_filters_use_real_ranked_lanes() {
    let entries = load_fixture();
    let jungle = aggregate_trend(
        &entries,
        &TrendOptions {
            lane: TrendLane::Jungle,
            ..TrendOptions::default()
        },
    );
    let ids: Vec<i64> = jungle.points.iter().map(|point| point.game_id).collect();
    assert_eq!(ids, vec![9000000100, 9000000101]);
    let bottom = aggregate_trend(
        &entries,
        &TrendOptions {
            lane: TrendLane::Bottom,
            ..TrendOptions::default()
        },
    );
    assert_eq!(bottom.points.len(), 1);
    assert_close(bottom.points[0].value, 4.8);
    let top = aggregate_trend(
        &entries,
        &TrendOptions {
            lane: TrendLane::Top,
            ..TrendOptions::default()
        },
    );
    assert!(top.points.is_empty());
}

#[test]
fn win_rate_metric_and_non_ranked_entries_are_filtered() {
    let entries = load_fixture();
    let series = aggregate_trend(
        &entries,
        &TrendOptions {
            metric: TrendMetric::WinRate,
            win_rate_window: 2,
            ..TrendOptions::default()
        },
    );
    // 三场全负 → 滚动胜率始终 0
    assert_eq!(series.points.len(), 3);
    assert!(series.points.iter().all(|point| point.value.abs() < 1e-12));
    assert_eq!(series.summary.matches, 3);
    assert_eq!(series.summary.win_rate, Some(0.0));
    // 10 场海斗（queueId=2400）被队列过滤掉，不参与任何指标
    assert!(
        entries
            .iter()
            .filter(|entry| entry.queue_id == 2400)
            .count()
            == 10
    );
    let all = aggregate_trend(
        &entries,
        &TrendOptions {
            metric: TrendMetric::Kills,
            display_limit: 50,
            ..TrendOptions::default()
        },
    );
    assert_eq!(all.points.len(), 3);
}

#[test]
fn fixture_serializes_lane_like_old_chart_keys() {
    let entries = load_fixture();
    let json = serde_json::to_value(&entries).expect("serialize entries");
    let first = json[0].as_object().expect("object");
    assert_eq!(
        first.get("queueId").and_then(|value| value.as_i64()),
        Some(420)
    );
    let lane = first
        .get("lane")
        .and_then(|value| value.as_str())
        .expect("lane");
    assert!(["top", "jungle", "mid", "bottom", "support", "all", "unknown"].contains(&lane));
}
