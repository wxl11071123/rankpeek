//! GBDT 推荐模型包（RPPK v1）的解析、树遍历、136 特征与批量打分。
//!
//! 对应旧版 `rankpeek-frontend/src/main/hextech/model/`（TS，零依赖纯计算）。
//! 字节布局权威：旧工程 `tmp/modelpack/pack/pack.meta.json:runtime_contract`。

pub mod batch;
pub mod features;
pub mod format;
pub mod golden;
pub mod meta;
pub mod tree;

pub use batch::{
    score_batch, ScoreBatchRequest, ScoreBatchResponse, ScoreSource, ScoreWarningCode,
};
pub use features::{
    augment_subsets, build_feature_matrix, build_shared_base, write_feature_row, FeatureContext,
    FeatureTables, SharedFeatureBase, FEATURE_COLUMNS, ITEM_DIM, PRIOR_DIM,
};
pub use format::{parse_pack, PackHeader, PackMeta, PackSection, PackViews};
pub use meta::{Catalog, ItemMap, ModelPack, PackMetaFile, Rarity, Tables};
pub use tree::{
    evaluate_row, evaluate_rows, sigmoid, walk_row, walk_row_f64, walk_tree, Diagnostics,
};
