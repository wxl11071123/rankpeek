//! 本地存储与旧数据迁移（工位3）：用户数据、SQLite 兼容、升级/回滚。
//!
//! 模块：
//! - user_store：旧版 user-store JSON 结构化解析与多副本合并（serde，未知字段原样保留）
//! - legacy_sqlite：旧版 better-sqlite3 用户库只读读取、盘点、逐行复制（rusqlite）
//! - legacy_match_detail：旧库对局详情只读 API（行内详情/双方队伍表，详情缺失时摘要兜底）
//! - h2_cache：旧版 H2 缓存文件识别 + 用户数据表提示 + 官方导出命令
//! - migrate：migrate / verify / rollback 迁移框架（幂等、中断恢复、备份回滚）
//! - checksum：sha256 与十六进制工具
//! - error：统一错误类型
//!
//! 数据分类与证据见 docs/research/storage-inventory.md。

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod checksum;
pub mod error;
pub mod h2_cache;
pub mod legacy_match_detail;
pub mod legacy_sqlite;
pub mod leveldb_settings;
pub mod match_cache;
pub mod migrate;
pub mod timeline_cache;
pub mod user_store;

pub use error::{Result, StoreError};
pub use h2_cache::{
    build_export_command, export_h2_sql, inspect_h2_dir, H2ExportResult, H2FileKind, H2Inventory,
};
pub use legacy_match_detail::{
    parse_match_detail_json, read_match_detail, MatchDetail, MatchDetailInventory,
    MatchDetailSource, MatchDetailStore, ParticipantChallenges, ParticipantDetail, StatPerks,
    TeamDetail, TeamObjectives,
};
pub use legacy_sqlite::{
    create_schema, AccountRow, LegacySqlite, MatchRecordRow, SqliteInventory, TableDigest,
    USER_TABLES,
};
pub use leveldb_settings::{
    build_settings as build_local_storage_settings, migrate_local_storage, read_local_storage,
    read_local_storage_copy, LocalStorageEntry, LocalStorageInventory, LocalStorageMigrationReport,
    LocalStorageSettings,
};
pub use migrate::{
    migrate, rollback, verify, ExportedSqlInfo, H2UserDataReport, MigrateOptions, MigrationReport,
    RollbackReport, StepStatus, VerifyOptions, VerifyReport,
};
pub use user_store::{merge_variants, MergeReport, TagConfig, UserStore, UserStoreVariant};
