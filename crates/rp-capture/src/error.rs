//! rp-capture 统一错误类型。

use thiserror::Error;

/// 抓屏层错误。
#[derive(Debug, Error)]
pub enum CaptureError {
    /// 按查询条件没有找到目标窗口。
    #[error("未找到匹配窗口：{0}")]
    WindowNotFound(String),
    /// 窗口存在但当前不可抓取（最小化、已关闭等）。
    #[error("窗口无效或不可抓取：{0}")]
    InvalidWindow(String),
    /// 枚举窗口失败。
    #[error("枚举窗口失败：{0}")]
    Enumeration(String),
    /// 直接调用 Win32 API 失败。
    #[error("Win32 调用失败：{0}")]
    Win32(String),
    /// 启动 WGC 捕获失败。
    #[error("启动 WGC 捕获失败：{0}")]
    StartFailed(String),
    /// 停止捕获失败。
    #[error("停止 WGC 捕获失败：{0}")]
    StopFailed(String),
    /// 帧回读或像素格式转换失败。
    #[error("帧处理失败：{0}")]
    Frame(String),
    /// 等待首帧超时。
    #[error("等待首帧超时（{0} ms）")]
    FirstFrameTimeout(u64),
    /// 会话已停止，或目标窗口已关闭。
    #[error("抓屏会话已停止")]
    Closed,
}

impl CaptureError {
    /// 把 Win32 错误包装成统一错误。
    pub(crate) fn win32(context: &str, err: &windows::core::Error) -> Self {
        Self::Win32(format!("{context}: {err}"))
    }
}
