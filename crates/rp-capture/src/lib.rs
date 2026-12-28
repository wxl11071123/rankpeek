//! Windows Graphics Capture（WGC）抓屏层（工位4）。
//!
//! 职责：按标题/进程名找到本机窗口（只读枚举，不注入目标进程）→ 用 WGC 抓单帧 →
//! 转成紧密排列的 RGBA8 → 按 [`rp_core::capture::ScreenRegion`] 裁剪 → 按可配置 FPS 节流
//! （丢弃过期帧）→ 停止时释放 D3D11 设备与 FramePool。
//!
//! 对识别方（工位5）的固定输入契约是 [`CapturedFrame`]：
//!
//! - `width` / `height`：物理像素；
//! - `stride`：行字节数，紧密排列时等于 `width * 4`；
//! - `data`：RGBA8，行优先、自上而下，R 在最低地址，alpha 恒为 255；
//! - `region`：该帧在原始抓屏画面中的位置（帧内坐标，物理像素）；
//! - `captured_unix_ms` / `qpc_100ns`：到达时间与 WGC 帧时间戳；
//! - `frame_index`：会话内交付序号。
//!
//! 坐标约定：`WindowInfo::bounds` 是窗口在屏幕上的物理像素矩形（DWM 扩展帧边界）；
//! WGC 抓到的画面左上角对应 `WindowInfo::capture_origin(frame_w, frame_h)`。
//!
//! 平台：Windows 10 1903+ / Windows 11，x86_64。仅捕获本地窗口，不读写目标进程内部。
//!
//! 识别方接入示例见 `examples/grab_to_ocr.rs`（契约校验 + 裁剪 + PNG + 屏幕坐标映射）。
#![forbid(unsafe_op_in_unsafe_fn)]

pub mod control;
pub mod error;
pub mod frame;
pub mod session;
pub mod throttle;
pub mod window;

pub use control::{
    CaptureControl, CapturePipeline, NoopHooks, PipelineCommand, PipelineEvent, PipelineHooks,
    PipelineState, PipelineStatus,
};
pub use error::CaptureError;
pub use frame::{CapturedFrame, PixelFormat};
pub use session::{
    CaptureConfig, CaptureInfo, CaptureSession, CaptureStats, HandlerError, RecvTimeoutError,
};
pub use throttle::{FrameThrottle, ThrottleConfig};
pub use window::{
    enumerate_windows, find_window, window_geometry, window_info_by_hwnd, WindowGeometry,
    WindowInfo, WindowQuery,
};
