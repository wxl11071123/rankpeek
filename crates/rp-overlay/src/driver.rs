//! overlay 外部驱动接口（线程安全命令通道）。
//!
//! 集成方式（rp-app / rp-client watcher 线程）：
//! 1. `rp_overlay::run(OverlayOptions { on_ready: Some(cb), .. })` 启动窗口；
//! 2. 窗口就绪后 `cb` 收到 [`OverlayHandle`]，watcher 线程可以：
//!    - `set_input(snapshot)` 推送 rp-client 快照 + 识别/推荐结果；
//!    - `set_state/show/hide` 控制显隐与布局；
//!    - `set_interactive` 切换可交互/点透。
//!
//! overlay 只读这些输入，不自己查 LCU。

use std::sync::mpsc::{self, Receiver, Sender};

use crate::input::OverlayInput;
use crate::state::OverlayState;

/// 外部发给 overlay 的命令。
#[derive(Debug)]
pub enum OverlayCommand {
    /// 显示（不改状态，只清 Hidden 的临时隐藏）。
    Show,
    /// 隐藏。
    Hide,
    /// 切换显隐。
    ToggleVisible,
    /// 直接设置 base 状态。
    SetState(OverlayState),
    /// 推送只读输入快照（rp-client + rp-ocr + 推荐）。
    SetInput(Box<OverlayInput>),
    /// 切换可交互/点透。
    SetInteractive(bool),
    /// 设置常驻。
    SetPinned(bool),
    /// 设置 TAB 全局开关。
    SetTabEnabled(bool),
    /// 设置自动显示。
    SetAutoVisible(bool),
    AdminRestartFailed {
        denied: bool,
    },
    /// 退出 overlay。
    Shutdown,
}

/// overlay 驱动句柄：可克隆、可跨线程发送。
#[derive(Debug, Clone)]
pub struct OverlayHandle {
    sender: Sender<OverlayCommand>,
}

impl OverlayHandle {
    pub(crate) fn new(sender: Sender<OverlayCommand>) -> Self {
        Self { sender }
    }

    /// 发送命令；返回是否成功入队（overlay 已退出时返回 false）。
    pub fn send(&self, command: OverlayCommand) -> bool {
        self.sender.send(command).is_ok()
    }

    /// 显示。
    pub fn show(&self) -> bool {
        self.send(OverlayCommand::Show)
    }

    /// 隐藏。
    pub fn hide(&self) -> bool {
        self.send(OverlayCommand::Hide)
    }

    /// 切换显隐。
    pub fn toggle_visible(&self) -> bool {
        self.send(OverlayCommand::ToggleVisible)
    }

    /// 设置 base 状态。
    pub fn set_state(&self, state: OverlayState) -> bool {
        self.send(OverlayCommand::SetState(state))
    }

    /// 推送只读输入快照。
    pub fn set_input(&self, input: OverlayInput) -> bool {
        self.send(OverlayCommand::SetInput(Box::new(input)))
    }

    /// 切换可交互/点透。
    pub fn set_interactive(&self, interactive: bool) -> bool {
        self.send(OverlayCommand::SetInteractive(interactive))
    }

    /// 设置常驻。
    pub fn set_pinned(&self, pinned: bool) -> bool {
        self.send(OverlayCommand::SetPinned(pinned))
    }

    /// 设置 TAB 全局开关。
    pub fn set_tab_enabled(&self, enabled: bool) -> bool {
        self.send(OverlayCommand::SetTabEnabled(enabled))
    }

    /// 设置自动显示。
    pub fn set_auto_visible(&self, auto_visible: bool) -> bool {
        self.send(OverlayCommand::SetAutoVisible(auto_visible))
    }

    /// 请求退出。
    pub fn shutdown(&self) -> bool {
        self.send(OverlayCommand::Shutdown)
    }
}

/// 创建命令通道（overlay 内部用）。
pub(crate) fn channel() -> (OverlayHandle, Receiver<OverlayCommand>) {
    let (sender, receiver) = mpsc::channel();
    (OverlayHandle::new(sender), receiver)
}
