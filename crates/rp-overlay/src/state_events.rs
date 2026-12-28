//! 状态变更事件（overlay app → IPC/外部观察者）。
//!
//! app.rs 在 tick 末尾比较 state/effective/flags，有变化时调用注册的
//! StateCallback；rp-overlay 的 --ipc-stdio 子进程模式把它转成 ChildEvent::State
//! 写 stdout。状态计算仍以 OverlayController 为唯一来源。

use std::sync::Arc;

use crate::state::{OverlayFlags, OverlayState};

/// 一次状态变更快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateEvent {
    /// base 状态（命令设置的状态）。
    pub state: OverlayState,
    /// effective 状态（TAB/自动显示/常驻派生后的实际可见态）。
    pub effective: OverlayState,
    /// 开关快照。
    pub flags: OverlayFlags,
    /// overlay 启动后的毫秒数（事件时间，便于父进程日志对齐）。
    pub at_ms: u64,
}

/// 状态变更回调（可被多个线程共享；overlay app 每帧比对后触发）。
pub type StateCallback = Arc<dyn Fn(StateEvent) + Send + Sync + 'static>;
