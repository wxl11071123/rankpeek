//! 真实 overlay app 的 IPC 子进程入口（产品同 crate，仅入口不同）。
//!
//! 与 src/main.rs 的独立验收入口区分：本入口不注册托盘/不解析验收参数，
//! 只按 IPC 子进程角色启动真实 overlay app（ui/window/state 全部走正式代码），
//! on_ready 启动 stdio 服务，on_state 把真实状态变化写成 JSONL 事件。
//!
//! 用法：overlay-ipc-child.exe [--state ingame3] [--log <path>]
//! stdout 只写 IPC JSONL；事件日志走文件（log_echo=false）；stderr 保留诊断。

use std::sync::Arc;

use rp_overlay::ipc::{self, ChildEvent, IpcEmitter, WireFlags, WireState};
use rp_overlay::state::{OverlayFlags, OverlayState};
use rp_overlay::state_events::StateEvent;
use rp_overlay::OverlayOptions;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let state = args
        .iter()
        .position(|a| a == "--state")
        .and_then(|index| args.get(index + 1))
        .and_then(|value| OverlayState::parse(value))
        .unwrap_or(OverlayState::InGameThree);
    let log_path = args
        .iter()
        .position(|a| a == "--log")
        .and_then(|index| args.get(index + 1))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("rankpeek-overlay-ipc-{}.log", std::process::id()))
        });

    // 父进程的匿名管道是当前 stdout；stdout 只允许 IPC JSONL。
    let emitter = IpcEmitter::stdout();
    let ready_emitter = emitter.clone();
    let state_emitter = emitter.clone();

    let options = OverlayOptions {
        state,
        flags: OverlayFlags {
            pinned: false,
            tab_enabled: true,
            interactive: false,
            // 探针/无真局：不自动显示，避免屏幕上出现贴片（状态事件仍照常发）。
            auto_visible: false,
        },
        input: None,
        use_mock: false,
        hotkeys: false,
        demo: false,
        phase_demo: false,
        force_tab: false,
        rect: None,
        log_path: Some(log_path),
        title: "RankPeekOverlayIPC".to_string(),
        exit_after: None,
        on_ready: Some(Box::new(move |handle| {
            if let Err(error) = ipc::spawn_stdio_server_with_emitter(handle, ready_emitter.clone())
            {
                eprintln!("overlay IPC server 启动失败：{error}");
            }
        })),
        on_state: Some(Arc::new(move |event: StateEvent| {
            state_emitter.emit(ChildEvent::State {
                state: WireState::from(event.state),
                effective: WireState::from(event.effective),
                flags: WireFlags::from_flags(event.flags),
            });
        })),
        log_echo: false,
        stress_show_hide: None,
        hold_after: None,
    };
    match rp_overlay::run(options) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("overlay IPC 子进程失败：{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
