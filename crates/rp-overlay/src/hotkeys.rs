//! 全局热键轮询（TAB 按住 + 调试快捷键）。
//!
//! 实现方式：后台线程每 25ms 调 GetAsyncKeyState 轮询虚拟键，做上升沿检测。
//! 与旧版一致（legacy hextechOverlay.ts 的 TAB 只读轮询）；不需要安装低级键盘钩子，
//! 也不需要管理员权限——但**当游戏以管理员权限运行时，非管理员进程读不到键盘状态**，
//! 此时 TAB 需要提权（见 docs/research/overlay-notes.md「管理员限制」）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::win32;

/// overlay 轮询的全局按键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hotkey {
    /// 按住显示、松开隐藏。
    Tab,
    /// 三卡/四卡布局切换（对应旧版 F6）。
    F6,
    /// 循环模拟状态（隐藏→选人→三卡→四卡→隐藏）。
    F7,
    /// 可交互/点透切换。
    F8,
    /// 常驻开关。
    F9,
    /// TAB 功能全局开关。
    F10,
    /// 自动显示开关。
    F11,
    /// 立即隐藏。
    F12,
}

impl Hotkey {
    /// 需要轮询的全部按键。
    pub const POLLED: [Self; 8] = [
        Self::Tab,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::F10,
        Self::F11,
        Self::F12,
    ];

    /// 对应虚拟键码。
    pub fn vk(self) -> i32 {
        match self {
            Self::Tab => win32::VK_TAB,
            Self::F6 => win32::VK_F6,
            Self::F7 => win32::VK_F7,
            Self::F8 => win32::VK_F8,
            Self::F9 => win32::VK_F9,
            Self::F10 => win32::VK_F10,
            Self::F11 => win32::VK_F11,
            Self::F12 => win32::VK_F12,
        }
    }

    /// 中文名（日志/提示）。
    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Tab => "TAB",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
        }
    }
}

#[derive(Debug, Default)]
struct Shared {
    tab_held: AtomicBool,
    edges: Mutex<Vec<Hotkey>>,
    stop: AtomicBool,
}

/// 热键轮询器：Drop 时停止线程。
pub struct HotkeyPoller {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl HotkeyPoller {
    /// 启动轮询线程。`wake` 在按键状态变化或心跳时调用（通常是 egui 的 request_repaint）。
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("rp-overlay-hotkeys".to_string())
            .spawn(move || {
                let keys = Hotkey::POLLED;
                let mut previous = [false; Hotkey::POLLED.len()];
                let mut heartbeat = 0u32;
                while !worker.stop.load(Ordering::Relaxed) {
                    let mut changed = false;
                    for (index, key) in keys.iter().enumerate() {
                        let down = win32::is_key_down(key.vk());
                        if down != previous[index] {
                            previous[index] = down;
                            changed = true;
                            if *key == Hotkey::Tab {
                                worker.tab_held.store(down, Ordering::Relaxed);
                            }
                            if down {
                                if let Ok(mut edges) = worker.edges.lock() {
                                    edges.push(*key);
                                }
                            }
                        }
                    }
                    heartbeat += 1;
                    // 心跳：保证 overlay 隐藏时 app 的状态机/定时器仍在推进。
                    if changed || heartbeat.is_multiple_of(8) {
                        wake();
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            })
            .ok();
        Self { shared, thread }
    }

    /// 取走自上次调用以来的上升沿事件。
    pub fn drain_edges(&self) -> Vec<Hotkey> {
        self.shared
            .edges
            .lock()
            .map(|mut edges| std::mem::take(&mut *edges))
            .unwrap_or_default()
    }

    /// TAB 当前是否按住。
    pub fn tab_held(&self) -> bool {
        self.shared.tab_held.load(Ordering::Relaxed)
    }

    /// 停止轮询线程。
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for HotkeyPoller {
    fn drop(&mut self) {
        self.stop();
    }
}
