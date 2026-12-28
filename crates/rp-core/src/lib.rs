//! RankPeek Rust 版共享类型。
//!
//! 约束（见 MIGRATION.md）：
//! - 每个状态只有一个权威来源；界面只消费这里的快照类型，不自己维护第二份状态。
//! - 连接、存储、识别、推荐各自有清晰边界，这里只放跨模块契约，不放业务逻辑。
//! - 旧版数据格式（JSON/字段名）尽量原样保留，方便与 1.6.1 对拍。

pub mod capture;
pub mod champ_select;
pub mod client;
pub mod game;
pub mod recognize;
pub mod recommend;

/// 当前 Unix 毫秒时间戳（用于快照时间与对拍记录）。
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
