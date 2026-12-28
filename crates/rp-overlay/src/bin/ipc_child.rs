//! IPC 测试子进程（开发/验收专用，不进入产品）。
//!
//! 模拟真实 overlay 子进程的协议行为，供 src/bin/ipc_probe.rs 做
//! spawn/ready/状态消息/退出清理/超时/崩溃回收 的端到端验证。
//!
//! 模式：
//! - 默认：ready → 逐行应用命令并回 ack（set_state 额外回 state）→ Shutdown/EOF 退出 0；
//! - --no-ready：不写 ready（父进程超时用例）；
//! - --crash-after-ready：ready 后立即 exit(7)（崩溃回收用例）；
//! - --hang：ready 后忽略所有输入不退出（父进程 shutdown 超时 kill 用例）。

use std::io::{BufRead, Write};
use std::process::ExitCode;

use rp_overlay::ipc::{self, ChildEvent, ParentCommand, WireFlags, WireState};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let no_ready = args.iter().any(|a| a == "--no-ready");
    let crash_after_ready = args.iter().any(|a| a == "--crash-after-ready");
    let hang = args.iter().any(|a| a == "--hang");

    let stdout = std::io::stdout();
    let mut writer = stdout.lock();
    if !no_ready {
        wake(
            &mut writer,
            ChildEvent::Ready {
                pid: std::process::id(),
            },
        );
        if crash_after_ready {
            // 给父进程一个可观测的 ready 后立即崩溃。
            let _ = std::io::stderr().write_all(b"ipc-child: deliberate crash after ready\n");
            std::process::exit(7);
        }
        if hang {
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
    }

    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match ipc::decode_command(line) {
            Ok(command) => {
                let ack = ChildEvent::Ack {
                    cmd: command.name().to_string(),
                };
                wake(&mut writer, ack);
                match command {
                    ParentCommand::SetState { state } => {
                        let flags = WireFlags {
                            pinned: false,
                            tab_enabled: true,
                            interactive: false,
                            auto_visible: true,
                        };
                        wake(
                            &mut writer,
                            ChildEvent::State {
                                state,
                                effective: effective_of(state),
                                flags,
                            },
                        );
                    }
                    ParentCommand::SetFlags {
                        pinned,
                        tab_enabled,
                        interactive,
                        auto_visible,
                    } => {
                        let flags = WireFlags {
                            pinned,
                            tab_enabled,
                            interactive,
                            auto_visible,
                        };
                        wake(
                            &mut writer,
                            ChildEvent::State {
                                state: WireState::InGameThree,
                                effective: WireState::InGameThree,
                                flags,
                            },
                        );
                    }
                    ParentCommand::SetInput { .. }
                    | ParentCommand::AdminRestartFailed { .. }
                    | ParentCommand::Show
                    | ParentCommand::Hide
                    | ParentCommand::ToggleVisible => {}
                    ParentCommand::Shutdown => {
                        wake(&mut writer, ChildEvent::Exit { code: 0 });
                        return ExitCode::SUCCESS;
                    }
                }
            }
            Err(error) => {
                wake(
                    &mut writer,
                    ChildEvent::Error {
                        message: error.to_string(),
                    },
                );
            }
        }
    }
    // stdin EOF：按正常退出处理。
    wake(&mut writer, ChildEvent::Exit { code: 0 });
    ExitCode::SUCCESS
}

fn effective_of(state: WireState) -> WireState {
    state
}

fn wake(writer: &mut impl Write, event: ChildEvent) {
    if let Ok(line) = ipc::encode(event) {
        let _ = writer.write_all(line.as_bytes());
        let _ = writer.flush();
    }
}
