//! 局内原生浮窗（工位6）：选人/局内贴片。
//!
//! # 选型
//! 窗口内容用 **eframe/egui 0.37**（工作区已有依赖，主程序 rp-app 同栈，中文由系统
//! 字体加载），窗口行为用**手写 Win32 FFI**（见 [`win32`]）。理由：
//! - egui 适合 overlay 这种高频刷新的自绘面板（三卡/四卡/BP），且能复用 rp-app 的
//!   主题/字体方案；
//! - 透明/点透/不抢焦点/置顶/DPI 这些行为必须精确控制扩展样式，而 winit 在应用样式
//!   差异时会整体重写 GWL_EXSTYLE，因此全部走 user32 原生调用；
//! - 手写 FFI 只需约 25 个函数，避免引入完整 windows crate。
//!
//! # 边界（重要）
//! overlay **只读**输入：选人/局内数据由 rp-client 快照、rp-ocr 识别结果、
//! 推荐结果通过 [`OverlayInput`] / [`OverlayHandle`] 推送，overlay 自己不查 LCU。
//! 集成方式见 [`OverlayOptions::on_ready`]。
//!
//! # 用法
//! - 独立运行/验收：`cargo run -p rp-overlay -- --state ingame3 --show --log out.log`
//! - 集成进 rp-app：`rp_overlay::run(OverlayOptions { on_ready: Some(cb), ..Default::default() })`
//!
//! # 管理员限制
//! TAB 按住检测用 GetAsyncKeyState 轮询（与旧版一致）。当游戏/前台窗口以管理员权限
//! 运行时，非管理员进程读不到键盘状态（UIPI），TAB 需要提权；详细说明见
//! `docs/research/overlay-notes.md`。

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod cli;
pub mod driver;
pub mod error;
pub mod hotkeys;
pub mod input;
pub mod ipc;
pub mod log;
pub mod mock;
pub mod state;
pub mod state_events;
pub mod supervisor;
pub mod ui;
pub mod win32;
pub mod window;

mod app;
mod cursor_guard;
pub use cursor_guard::GameCursorGuard;
mod hud;
mod strip;

pub use app::{OnReady, OverlayOptions, StressReport};
pub use cli::CliOptions;
pub use driver::{OverlayCommand, OverlayHandle};
pub use error::{OverlayError, Result};
pub use input::OverlayInput;
pub use ipc::{ChildEvent, ParentCommand, PROTOCOL_VERSION};
pub use state::{OverlayController, OverlayFlags, OverlayState};
pub use state_events::{StateCallback, StateEvent};
pub use supervisor::{ChildSpec, Supervisor, SupervisorConfig, SupervisorEvent};
pub use window::{OverlayWindow, PhysicalRect, StyleReport, WindowInfo};

/// 启动 overlay 窗口（阻塞直到窗口关闭）。
///
/// rp-app 集成时在窗口线程调用，并在 [`OverlayOptions::on_ready`] 回调里拿到
/// [`OverlayHandle`] 交给 rp-client watcher 线程推送数据。
pub fn run(options: OverlayOptions) -> Result<()> {
    app::run(options)
}

mod card_window;
