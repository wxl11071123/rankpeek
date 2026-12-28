//! 海斗榜单只读查询 API 的离线集成测试（供 UI 海斗页消费的接口契约）。
//!
//! 用旧数据副本夹具，不联网：
//! 1. 强化榜：定义合并 + 自算名次 + 内部名显示"未知强化"；
//! 2. 英雄榜 + 单英雄详情：top3 强化、自算 tier/rank、原始字段保留；
//! 3. 最佳强化 + 空数据降级。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rp_business::hextech::{BundleConfig, BundleStore, HextechService, UNKNOWN_AUGMENT_NAME};
use rp_business::http::mock::MockTransport;
use rp_business::paths::BusinessPaths;
use rp_business::time::ManualClock;

const NOW: i64 = 1_793_109_247_445;

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn temp_root(tag: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!("rp-biz-query-{tag}-{unique}"));
    fs::create_dir_all(&root).expect("create temp root");
    root
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("create dir");
    for entry in fs::read_dir(from).expect("read dir").flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy file");
        }
    }
}

struct QueryFixture {
    root: PathBuf,
    service: HextechService<MockTransport>,
}

impl QueryFixture {
    fn new(tag: &str) -> Self {
        let root = temp_root(tag);
        let paths = BusinessPaths::new(&root);
        paths.init().expect("init layout");
        copy_dir(&fixture_dir().join("legacy"), &paths.hextech_bundle_dir());
        let service = HextechService::new(
            BundleStore::new(paths.hextech_bundle_dir()),
            MockTransport::default(),
            Arc::new(ManualClock::new(NOW)),
            BundleConfig::new("https://bundle.invalid/aramgg"),
        );
        Self { root, service }
    }
}

impl Drop for QueryFixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

#[test]
fn augment_board_contract_from_legacy_fixture() {
    let fixture = QueryFixture::new("augments");
    let query = fixture.service.query();
    assert!(query.is_available());
    assert!(query.warnings().is_empty());
    let board = query.augment_board();
    assert_eq!(board.len(), 8);
    // 胜率最高的强化排第一（3078 = 0.5465）
    assert_eq!(board[0].augment_id, 3078);
    assert_eq!(board[0].win_rate, 0.5465);
    assert_eq!(board[0].win_rank, 1);
    assert_eq!(board[0].name, UNKNOWN_AUGMENT_NAME);
    // 定义合并：1238 有中文名与稀有度
    let prismatic = board
        .iter()
        .find(|row| row.augment_id == 1238)
        .expect("1238");
    assert_eq!(prismatic.name, "质变：棱彩阶");
    assert_eq!(prismatic.rarity, Some(1));
    // 数据包定义里 description/tooltip 为空 → 归一化为 None（不是空串）
    assert!(prismatic.description.is_none());
    // 内部名（3176）显示"未知强化"但不跳过
    let pentakill = board
        .iter()
        .find(|row| row.augment_id == 3176)
        .expect("3176");
    assert_eq!(pentakill.name, UNKNOWN_AUGMENT_NAME);
    // 名次 1..8 唯一且递增
    let ranks: Vec<usize> = board.iter().map(|row| row.win_rank).collect();
    assert_eq!(ranks, (1..=8).collect::<Vec<_>>());
    // 最适配英雄来自数据包
    assert_eq!(board[0].best_champion_ids, vec![120, 102, 157, 24, 83, 904]);
    assert!(board[0]
        .icon_path
        .starts_with("/lol-game-data/assets/v1/augments/"));
}

#[test]
fn champion_board_and_detail_contract_from_legacy_fixture() {
    let fixture = QueryFixture::new("champions");
    let query = fixture.service.query();
    let board = query.champion_board();
    assert_eq!(board.len(), 8);
    assert_eq!(board[0].champion_id, 157);
    assert_eq!(board[0].win_rank, 1);
    assert_eq!(board[0].win_rate, 0.5869);
    assert_eq!(board[0].top_augments.len(), 3);
    // 英雄榜 top 强化按数据包 raw rank 升序
    assert_eq!(board[0].top_augments[0].augment_id, 3078);
    assert_eq!(board[0].top_augments[0].rank.as_deref(), Some("1"));
    // 名次按 1..8 排序
    let ranks: Vec<i64> = board.iter().map(|row| row.win_rank).collect();
    assert_eq!(ranks, (1..=8).collect::<Vec<_>>());

    let detail = query.champion_detail(157).expect("detail 157");
    assert_eq!(detail.champion_id, 157);
    assert_eq!(detail.win_rank, Some(1));
    assert_eq!(detail.win_rate, Some(0.5869));
    assert_eq!(detail.matrix_source.as_deref(), Some("rankpeek-self"));
    assert_eq!(detail.matrix_region.as_deref(), Some("CN"));
    assert_eq!(detail.augments.len(), 131);
    // 自算名次 1..131 连续，tier 合法
    for (index, row) in detail.augments.iter().enumerate() {
        assert_eq!(row.rank.as_deref(), Some((index + 1).to_string().as_str()));
        assert!(matches!(row.tier.as_deref(), Some("1" | "2" | "3" | "4")));
    }
    // 3078 同时是英雄 157 的最佳强化之一，且保留原始字段
    let best = detail
        .augments
        .iter()
        .find(|row| row.augment_id == 3078)
        .expect("3078 in matrix");
    assert_eq!(best.raw_rank.as_deref(), Some("1"));
    assert_eq!(best.win_rate.as_deref(), Some("0.6851"));
    assert_eq!(best.num_games.as_deref(), Some("27494"));
    assert_eq!(best.win_rate_region.as_deref(), Some("CN"));
    assert!(best.name == UNKNOWN_AUGMENT_NAME || !best.name.is_empty());
    // 未知英雄
    assert!(query.champion_detail(9999).is_none());
}

#[test]
fn best_augments_and_empty_degradation() {
    let fixture = QueryFixture::new("best");
    let query = fixture.service.query();
    let best = query.best_augments(157, 5);
    assert_eq!(best.len(), 5);
    let ranks: Vec<&str> = best.iter().filter_map(|row| row.rank.as_deref()).collect();
    assert_eq!(ranks, vec!["1", "2", "3", "4", "5"]);
    // 定义全集（OCR 候选）
    let definitions = query.augment_definitions();
    assert_eq!(definitions.len(), 8);
    assert!(definitions.iter().any(|definition| definition.id == 1001));

    // 空数据包：所有只读视图返回空，不 panic
    let root = temp_root("empty");
    let paths = BusinessPaths::new(&root);
    paths.init().expect("init");
    let empty_service = HextechService::new(
        BundleStore::new(paths.hextech_bundle_dir()),
        MockTransport::default(),
        Arc::new(ManualClock::new(NOW)),
        BundleConfig::default(),
    );
    let empty = empty_service.query();
    assert!(!empty.is_available());
    assert!(empty.augment_board().is_empty());
    assert!(empty.champion_board().is_empty());
    assert!(empty.champion_detail(157).is_none());
    assert!(empty.best_augments(157, 3).is_empty());
    assert!(empty.augment_definitions().is_empty());
    fs::remove_dir_all(&root).ok();
}
