//! overlay 错误类型。

use thiserror::Error;

/// overlay 初始化/运行错误。
#[derive(Debug, Error)]
pub enum OverlayError {
    /// 原生窗口不可用（例如 eframe 无窗口/headless 环境）。
    #[error("原生窗口不可用：{0}")]
    Window(String),
    /// Win32 调用失败。
    #[error("Win32 调用失败：{context}（GetLastError={code}）")]
    Win32 {
        /// 失败的操作描述。
        context: String,
        /// Win32 错误码。
        code: u32,
    },
    /// eframe 启动/运行失败。
    #[error("eframe 失败：{0}")]
    Eframe(String),
    /// IO 错误（日志文件等）。
    #[error("IO 错误：{0}")]
    Io(#[from] std::io::Error),
    /// 命令行参数错误。
    #[error("命令行参数错误：{0}")]
    Cli(String),
    /// IPC/子进程错误。
    #[error("IPC 错误：{0}")]
    Ipc(String),
    /// 状态机/输入数据错误。
    #[error("状态错误：{0}")]
    State(String),
}

/// overlay 结果别名。
pub type Result<T> = std::result::Result<T, OverlayError>;
