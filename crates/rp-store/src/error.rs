//! 错误类型与 IO 上下文辅助。

use std::path::PathBuf;

/// rp-store 的统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// 文件系统错误（带路径上下文）。
    #[error("io error at {path}: {source}")]
    Io {
        /// 出错路径。
        path: PathBuf,
        /// 底层错误。
        #[source]
        source: std::io::Error,
    },

    /// SQLite 错误。
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// JSON 解析/序列化错误（带路径上下文）。
    #[error("json error at {path}: {source}")]
    Json {
        /// 出错路径。
        path: PathBuf,
        /// 底层错误。
        #[source]
        source: serde_json::Error,
    },

    /// 旧数据不满足预期结构。
    #[error("invalid legacy data: {0}")]
    InvalidData(String),

    /// 迁移步骤失败。
    #[error("migration step '{step}' failed: {message}")]
    StepFailed {
        /// 步骤名。
        step: String,
        /// 失败原因。
        message: String,
    },

    /// 测试用故障注入：在指定步骤后主动中断。
    #[error("injected failure after step #{0} (test hook)")]
    InjectedFailure(usize),

    /// 检测到旧版进程仍在运行。
    #[error("legacy RankPeek appears to be running (found {0}); close it before migrating")]
    LegacyRunning(String),

    /// 找不到备份目录。
    #[error("migration backup not found under {0}")]
    BackupNotFound(PathBuf),

    /// 当前不支持的场景。
    #[error("unsupported: {0}")]
    Unsupported(String),
}

/// 便捷 Result 别名。
pub type Result<T> = std::result::Result<T, StoreError>;

/// 给 std::io::Result 附加路径上下文。
pub trait IoContext<T> {
    /// 失败时把路径写入错误。
    fn ctx(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn ctx(self, path: impl Into<PathBuf>) -> Result<T> {
        let path = path.into();
        self.map_err(|source| StoreError::Io { path, source })
    }
}

/// 给 serde_json::Result 附加路径上下文。
pub trait JsonContext<T> {
    /// 失败时把路径写入错误。
    fn ctx(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> JsonContext<T> for serde_json::Result<T> {
    fn ctx(self, path: impl Into<PathBuf>) -> Result<T> {
        let path = path.into();
        self.map_err(|source| StoreError::Json { path, source })
    }
}
