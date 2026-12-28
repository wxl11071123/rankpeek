//! 海斗（海克斯大乱斗）自采数据包。
//!
//! 数据来源只有一个：旧版"自采数据包"（`rankpeek-self`），从项目自己的服务器整包下发。
//! 旧 Java 实现见 `rankpeek-backend/.../hextech/aramgg/AramggBundleService.java` 与
//! `AramggParser.java`；本模块复刻其**本地布局、解析格式、缓存/过期/退避/离线降级**。
//!
//! 本地布局（与旧版一致，可被旧版继续读取）：
//!
//! ```text
//! <dataRoot>/hextech/aramgg/
//!   data-version.txt          版本号，如 16.21.6
//!   definitions.json          强化定义 map
//!   global-stats.json         全局强化榜（行数组）
//!   champions.json            英雄榜（{meta,data,stats}）
//!   matrix/{championId}.json  单英雄 × 强化矩阵（行数组）
//!   bundle-state.json         下载状态机（版本/下次检查/失败计数/条数）
//! ```
//!
//! 关键口径：胜率/选取率是**字符串小数**，样本不足为 `null`，不得当 0
//! （`AramggAugmentStat.java` 注释）。

pub mod model;
pub mod parse;
pub mod query;
pub mod service;
pub mod store;

use thiserror::Error;

pub use model::{
    parse_fraction, parse_i64, parse_u64, AugmentDefinition, AugmentStat, Bundle, BundleCounts,
    BundleManifest, BundleState, BundleStatus, ChampionAugment, ChampionMatrix, ChampionStat,
    CheckState, DEFAULT_MIN_INTERVAL_MS,
};
pub use parse::{
    parse_bundle_value, parse_champion_matrix, parse_champions_value, parse_definitions_value,
    parse_global_stats_value,
};
pub use query::{
    augment_board, champion_board, champion_detail, AugmentBoardRow, ChampionBoardAugment,
    ChampionBoardRow, ChampionDetail, ChampionDetailAugment, HextechQuery, UNKNOWN_AUGMENT_NAME,
};
pub use service::{BundleConfig, BundleSnapshot, CheckResult, HextechService, SnapshotSource};
pub use store::{BundleStore, InstallReport, LoadedBundle, StoreError};

/// 解析错误。旧版解析器"解析失败一律降级为无数据"，Rust 版把失败显式返回给调用方，
/// 由 [`store`] 决定降级（记 warning、保留其余可用数据）。
#[derive(Debug, Error)]
pub enum ParseError {
    /// JSON 语法错误。
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// 根节点类型不符合预期。
    #[error("{what} must be a JSON object or array")]
    InvalidRoot {
        /// 期望的根类型描述。
        what: &'static str,
    },
    /// manifest 字段缺失/非法。
    #[error("invalid manifest: {0}")]
    InvalidManifest(String),
    /// 数据包文件名为空或含路径分隔符（防御 `..` 越界）。
    #[error("invalid bundle file name: {0}")]
    InvalidFileName(String),
    /// 解析后没有任何可用数据。
    #[error("bundle contains no usable data")]
    EmptyBundle,
}
