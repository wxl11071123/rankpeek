//! 抽个签：旧 JS 选择逻辑逐值对拍 + 新确定性种子/持久化测试（全部离线）。
//!
//! golden：旧 `homeInsights.ts` 经 esbuild 打包后由 Node 注入 RNG 生成
//! （`fixtures/ui-parity/fortune_golden.json`，生成脚本同目录）。

use std::fs;
use std::path::PathBuf;

use rp_business::legacy_frontend::fortune::{
    draw_daily_fortune, draw_daily_fortune_with_rng, get_current_fortune, get_today_key,
    FortuneHistoryEntry, FortuneRecord, FortuneStore, FortuneTone, FORTUNE_POOL,
};

fn fixture(name: &str) -> serde_json::Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("ui-parity")
        .join(name);
    let raw = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&raw).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn temp_dir(tag: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("rp-biz-fortune-{tag}-{unique}"));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn fortune_pool_matches_old_js() {
    let golden = fixture("fortune_golden.json");
    let pool = golden["pool"].as_array().expect("pool");
    assert_eq!(pool.len(), FORTUNE_POOL.len());
    for (expected, actual) in pool.iter().zip(FORTUNE_POOL.iter()) {
        assert_eq!(expected["id"].as_str(), Some(actual.id));
        assert_eq!(expected["label"].as_str(), Some(actual.label));
        assert_eq!(expected["text"].as_str(), Some(actual.text));
        let tone = expected["tone"].as_str().expect("tone");
        assert!(matches!(tone, "neutral" | "good" | "bad"));
        assert_eq!(actual.tone, FortuneTone::Neutral);
    }
    assert_eq!(FORTUNE_POOL.len(), 50);
}

#[test]
fn draw_selection_matches_old_js_with_injected_rng() {
    let golden = fixture("fortune_golden.json");
    let cases = golden["cases"].as_array().expect("cases");
    assert_eq!(cases.len(), 8);
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let history: Vec<FortuneHistoryEntry> = case["history"]
            .as_array()
            .expect("history")
            .iter()
            .map(|entry| FortuneHistoryEntry {
                date: entry["date"].as_str().expect("date").to_string(),
                fortune_id: entry["fortuneId"].as_str().expect("fortuneId").to_string(),
            })
            .collect();
        let record = FortuneRecord {
            history: history.clone(),
        };
        let today_key = case["todayKey"].as_str().expect("todayKey");
        let rng_values: Vec<f64> = case["rngValues"]
            .as_array()
            .expect("rngValues")
            .iter()
            .map(|value| value.as_f64().expect("rng number"))
            .collect();
        let mut cursor = 0_usize;
        let draw = draw_daily_fortune_with_rng(&record, today_key, || {
            let value = *rng_values
                .get(cursor.min(rng_values.len().saturating_sub(1)))
                .unwrap_or(&0.0);
            cursor += 1;
            value
        });
        assert_eq!(
            draw.fortune.id,
            case["result"]["fortuneId"].as_str().expect("expected id"),
            "case {name}: fortune id"
        );
        assert_eq!(
            draw.already_drawn,
            case["result"]["alreadyDrawn"]
                .as_bool()
                .expect("alreadyDrawn"),
            "case {name}: alreadyDrawn"
        );
        let expected_history = case["result"]["history"]
            .as_array()
            .expect("expected history");
        assert_eq!(
            draw.record.history.len(),
            expected_history.len(),
            "case {name}: history len"
        );
        for (actual, expected) in draw.record.history.iter().zip(expected_history.iter()) {
            assert_eq!(actual.date, expected["date"].as_str().expect("date"));
            assert_eq!(
                actual.fortune_id,
                expected["fortuneId"].as_str().expect("fortuneId"),
                "case {name}: history id"
            );
        }
        // 输入记录不能被原地修改（旧 JS 返回新 record）
        assert_eq!(record.history, history, "case {name}: input record mutated");
    }
}

#[test]
fn deterministic_draw_is_stable_per_account_and_date() {
    let record = FortuneRecord::default();
    let first = draw_daily_fortune(&record, "2026-05-06", "account-a");
    let second = draw_daily_fortune(&record, "2026-05-06", "account-a");
    assert_eq!(first.fortune.id, second.fortune.id);
    assert!(!first.already_drawn);

    // 同一天、同一账号，已有记录 → 缓存命中且不再变化
    let cached = draw_daily_fortune(&first.record, "2026-05-06", "account-a");
    assert!(cached.already_drawn);
    assert_eq!(cached.fortune.id, first.fortune.id);
    assert_eq!(
        get_current_fortune(&cached.record, "2026-05-06").map(|fortune| fortune.id),
        Some(first.fortune.id)
    );

    // 换账号通常不同（种子不同；即使偶合也不会崩溃，这里只断言 8 个账号里至少 2 个不同）
    let mut ids = std::collections::BTreeSet::new();
    for account in ["a", "b", "c", "d", "e", "f", "g", "h"] {
        ids.insert(
            draw_daily_fortune(&record, "2026-05-06", account)
                .fortune
                .id,
        );
    }
    assert!(ids.len() >= 2, "不同账号结果应有多样性");
}

#[test]
fn seven_day_history_is_unique_and_capped_at_14() {
    let mut record = FortuneRecord::default();
    let mut seen = Vec::new();
    for day in 1..=7 {
        let today = format!("2026-05-{day:02}");
        let draw = draw_daily_fortune(&record, &today, "account-x");
        assert!(!draw.already_drawn);
        assert!(
            !seen.iter().any(|id| id == &draw.fortune.id),
            "近 7 日不应重复（day {day}）"
        );
        seen.push(draw.fortune.id);
        record = draw.record;
    }
    assert_eq!(record.history.len(), 7);

    for day in 8..=15 {
        let today = format!("2026-05-{day:02}");
        record = draw_daily_fortune(&record, &today, "account-x").record;
    }
    assert_eq!(record.history.len(), 14, "历史只保留最近 14 条");
    assert!(record
        .history
        .iter()
        .all(|entry| entry.date.starts_with("2026-05-")));
}

#[test]
fn store_persists_daily_draw_and_never_stores_raw_account_key() {
    let dir = temp_dir("store");
    let store = FortuneStore::new(dir.join("fortune"));
    let first = store.draw("puuid-1234-secret", "2026-05-06").expect("draw");
    assert!(!first.already_drawn);
    // 当天再抽：缓存命中、id 不变
    let second = store
        .draw("puuid-1234-secret", "2026-05-06")
        .expect("draw again");
    assert!(second.already_drawn);
    assert_eq!(second.fortune.id, first.fortune.id);
    // 重新打开 store 能读回
    let reopened = FortuneStore::new(dir.join("fortune"));
    let record = reopened.load("puuid-1234-secret");
    assert_eq!(record.history.len(), 1);
    assert_eq!(record.history[0].fortune_id, first.fortune.id);

    // 账号 key 不落文件名/文件内容
    let path = store.record_path("puuid-1234-secret");
    let file_name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert!(!file_name.contains("puuid-1234-secret"));
    assert!(file_name.ends_with(".json"));
    let file_text = fs::read_to_string(&path).expect("read stored fortune");
    assert!(!file_text.contains("puuid-1234-secret"));
    assert_eq!(store.load("another-account").history.len(), 0);
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn today_key_uses_local_offset_like_old_js() {
    // 2026-05-05T16:30:00Z：UTC 仍是 5 号，+08:00 已是 6 号（旧版 new Date() 本地日期）
    let epoch_ms = 1_777_998_600_000;
    assert_eq!(get_today_key(epoch_ms, 0), "2026-05-05");
    assert_eq!(get_today_key(epoch_ms, 8 * 60), "2026-05-06");
}
