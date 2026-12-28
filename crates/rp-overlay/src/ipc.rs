//! overlay IPC 协议 v1（stdin/stdout JSON Lines）与子进程侧消息循环。
//!
//! 设计见 docs/plans/hextech-overlay-wiring.md §4.3、docs/plans/hextech-overlay-ipc-step1.md。
//!
//! - 父 → 子：每行一条 Frame<ParentCommand>（stdin），命令见 ParentCommand；
//! - 子 → 父：每行一条 Frame<ChildEvent>（stdout），事件见 ChildEvent；
//! - 握手：子进程启动后立即发 ready（带 protocol=1、pid）；父进程只按 1 发命令；
//! - 非法行忽略并记日志，不退出；stdin EOF → 子进程主动退出（防孤儿）；
//! - 本模块不依赖 eframe，可单测；真实 overlay 在 on_ready 回调里
//!   spawn_stdio_server(handle) 即可接入（见 docs patch）。

use std::io::{BufRead, Write};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};

use crate::driver::{self, OverlayHandle};
use crate::error::{OverlayError, Result};
use crate::input::OverlayInput;
use crate::state::{OverlayFlags, OverlayState};

/// 协议版本。父进程只发 1；子进程 ready 事件带 1。
pub const PROTOCOL_VERSION: u32 = 1;

/// 一行 JSON 帧：顶层必须带 protocol。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Frame<T> {
    /// 协议版本。
    pub protocol: u32,
    /// 命令/事件载荷（flatten）。
    #[serde(flatten)]
    pub message: T,
}

/// 状态线上表示（与 OverlayState::as_cli 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WireState {
    /// 隐藏。
    #[serde(rename = "hidden", alias = "hide")]
    Hidden,
    /// 选人。
    #[serde(rename = "champ-select", alias = "champselect")]
    ChampSelect,
    /// 局内三卡。
    #[serde(rename = "ingame3", alias = "in-game-3")]
    InGameThree,
    /// 局内四卡。
    #[serde(rename = "ingame4", alias = "in-game-4")]
    InGameFour,
    /// TAB 临时态（命令侧一般不用，事件可用于观测）。
    #[serde(rename = "tab")]
    TabPeek,
}

impl From<OverlayState> for WireState {
    fn from(value: OverlayState) -> Self {
        match value {
            OverlayState::Hidden => Self::Hidden,
            OverlayState::ChampSelect => Self::ChampSelect,
            OverlayState::InGameThree => Self::InGameThree,
            OverlayState::InGameFour => Self::InGameFour,
            OverlayState::TabPeek => Self::TabPeek,
        }
    }
}

impl From<WireState> for OverlayState {
    fn from(value: WireState) -> Self {
        match value {
            WireState::Hidden => Self::Hidden,
            WireState::ChampSelect => Self::ChampSelect,
            WireState::InGameThree => Self::InGameThree,
            WireState::InGameFour => Self::InGameFour,
            WireState::TabPeek => Self::TabPeek,
        }
    }
}

/// 父 → 子命令。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ParentCommand {
    /// 设置 base 状态（不含 TAB 临时态语义，由子进程状态机决定 effective）。
    SetState {
        /// 目标状态。
        state: WireState,
    },
    /// 更新渲染数据。空快照用于离开阶段后清除旧数据。
    SetInput {
        /// 当前要渲染的快照。
        input: Box<OverlayInput>,
    },
    /// 显示（不改状态，只清临时隐藏）。
    Show,
    /// 隐藏。
    Hide,
    /// 切换显隐。
    ToggleVisible,
    /// 一次性设置四个开关（in-game 阶段策略最小需要）。
    SetFlags {
        /// 常驻。
        pinned: bool,
        /// TAB 功能开关。
        tab_enabled: bool,
        /// 可交互（false=点透）。
        interactive: bool,
        /// 自动显示。
        auto_visible: bool,
    },
    AdminRestartFailed {
        denied: bool,
    },
    /// 请求退出（父进程关闭/阶段结束）。
    Shutdown,
}

impl ParentCommand {
    /// 命令名（ack/日志用）。
    pub fn name(&self) -> &'static str {
        match self {
            Self::SetState { .. } => "set_state",
            Self::SetInput { .. } => "set_input",
            Self::Show => "show",
            Self::Hide => "hide",
            Self::ToggleVisible => "toggle_visible",
            Self::SetFlags { .. } => "set_flags",
            Self::AdminRestartFailed { .. } => "admin_restart_failed",
            Self::Shutdown => "shutdown",
        }
    }
}

/// 子 → 父事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ChildEvent {
    RequestLookup {
        slot: u8,
    },
    RequestAdmin,
    /// 就绪握手：窗口/消息循环已可收命令。
    Ready {
        /// 进程 id（父进程可核对 PID）。
        pid: u32,
    },
    /// 命令已入队到 overlay 状态机。
    Ack {
        /// 命令名。
        cmd: String,
    },
    /// 状态已应用（子进程在状态机 after-apply 处发）。
    State {
        /// base 状态。
        state: WireState,
        /// effective 状态（TAB/自动显示派生后的实际可见态）。
        effective: WireState,
        /// 开关快照。
        flags: WireFlags,
    },
    /// 错误（非法命令已忽略时也可能发，供父进程记录）。
    Error {
        /// 错误描述。
        message: String,
    },
    /// 正常退出事件；进程随后退出。
    Exit {
        /// 退出码（0=正常）。
        code: i32,
    },
}

/// 开关的线上表示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFlags {
    /// 常驻。
    pub pinned: bool,
    /// TAB 开关。
    pub tab_enabled: bool,
    /// 可交互。
    pub interactive: bool,
    /// 自动显示。
    pub auto_visible: bool,
}

impl WireFlags {
    /// 从 OverlayFlags 转换。
    pub fn from_flags(flags: OverlayFlags) -> Self {
        Self {
            pinned: flags.pinned,
            tab_enabled: flags.tab_enabled,
            interactive: flags.interactive,
            auto_visible: flags.auto_visible,
        }
    }

    /// 转回 OverlayFlags（用于子进程把命令应用到状态机）。
    pub fn to_flags(self) -> OverlayFlags {
        OverlayFlags {
            pinned: self.pinned,
            tab_enabled: self.tab_enabled,
            interactive: self.interactive,
            auto_visible: self.auto_visible,
        }
    }
}

/// 编码一行帧（含换行）。
pub fn encode<T: Serialize>(message: T) -> Result<String> {
    let mut line = serde_json::to_string(&Frame {
        protocol: PROTOCOL_VERSION,
        message,
    })
    .map_err(|error| OverlayError::Ipc(format!("编码 IPC 帧失败：{error}")))?;
    line.push('\n');
    Ok(line)
}

/// 解码命令帧；协议不匹配/JSON 非法返回错误（调用方应忽略并记日志）。
pub fn decode_command(line: &str) -> Result<ParentCommand> {
    let frame: Frame<ParentCommand> = serde_json::from_str(line)
        .map_err(|error| OverlayError::Ipc(format!("解析父命令失败：{error}")))?;
    if frame.protocol != PROTOCOL_VERSION {
        return Err(OverlayError::Ipc(format!(
            "协议版本不匹配：收到 {}，期望 {}",
            frame.protocol, PROTOCOL_VERSION
        )));
    }
    Ok(frame.message)
}

/// 解码事件帧（父进程/测试用）。
pub fn decode_event(line: &str) -> Result<ChildEvent> {
    let frame: Frame<ChildEvent> = serde_json::from_str(line)
        .map_err(|error| OverlayError::Ipc(format!("解析子事件失败：{error}")))?;
    if frame.protocol != PROTOCOL_VERSION {
        return Err(OverlayError::Ipc(format!(
            "协议版本不匹配：收到 {}，期望 {}",
            frame.protocol, PROTOCOL_VERSION
        )));
    }
    Ok(frame.message)
}

/// 把命令应用到 overlay 句柄；返回是否入队成功（overlay 已退出=false）。
pub fn apply(handle: &OverlayHandle, command: &ParentCommand) -> bool {
    match command {
        ParentCommand::SetState { state } => handle.set_state((*state).into()),
        ParentCommand::SetInput { input } => handle.set_input(input.as_ref().clone()),
        ParentCommand::Show => handle.show(),
        ParentCommand::Hide => handle.hide(),
        ParentCommand::ToggleVisible => handle.toggle_visible(),
        ParentCommand::SetFlags {
            pinned,
            tab_enabled,
            interactive,
            auto_visible,
        } => {
            let flags = OverlayFlags {
                pinned: *pinned,
                tab_enabled: *tab_enabled,
                interactive: *interactive,
                auto_visible: *auto_visible,
            };
            handle.send(driver::OverlayCommand::SetPinned(flags.pinned))
                && handle.send(driver::OverlayCommand::SetTabEnabled(flags.tab_enabled))
                && handle.send(driver::OverlayCommand::SetInteractive(flags.interactive))
                && handle.send(driver::OverlayCommand::SetAutoVisible(flags.auto_visible))
        }
        ParentCommand::AdminRestartFailed { denied } => {
            handle.send(driver::OverlayCommand::AdminRestartFailed { denied: *denied })
        }
        ParentCommand::Shutdown => handle.shutdown(),
    }
}

/// 线程安全的事件写出器：把 ChildEvent 编码为 JSONL 写到 stdout（或测试 writer）。
///
/// 可克隆；overlay app 的 on_state 回调用同一个 emitter 发 state 事件，
/// 与 stdio 服务线程的 ready/ack 共用一个 stdout（互斥写，避免行交错）。
#[derive(Clone)]
pub struct IpcEmitter {
    inner: std::sync::Arc<std::sync::Mutex<Box<dyn Write + Send>>>,
}

impl IpcEmitter {
    /// 标准输出 emitter（产品子进程用）。
    pub fn stdout() -> Self {
        Self::from_writer(Box::new(std::io::stdout()))
    }

    /// 自定义 writer（测试用）。
    pub fn from_writer(writer: Box<dyn Write + Send>) -> Self {
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(writer)),
        }
    }

    /// 写一条事件；写失败丢弃（管道已断开）。
    pub fn emit(&self, event: ChildEvent) {
        if let Ok(line) = encode(event) {
            if let Ok(mut writer) = self.inner.lock() {
                let _ = writer.write_all(line.as_bytes());
                let _ = writer.flush();
            }
        }
    }
}

/// 子进程侧消息循环（泛型 writer 版，便于测试）：逐行读命令→应用到句柄→写 ack。
///
/// - 非法行：写 error 事件并继续；
/// - EOF：调用 Shutdown 后返回；
/// - 返回处理的命令数。
pub fn process_lines<R: BufRead, W: Write>(
    reader: R,
    writer: &mut W,
    handle: &OverlayHandle,
) -> Result<usize> {
    process_lines_with(
        reader,
        |event| {
            writer.write_all(encode(event)?.as_bytes())?;
            writer.flush()?;
            Ok(())
        },
        handle,
    )
}

/// 子进程侧消息循环（IpcEmitter 版）：与真实 overlay 子进程共用。
pub fn process_lines_emitter<R: BufRead>(
    reader: R,
    emitter: &IpcEmitter,
    handle: &OverlayHandle,
) -> Result<usize> {
    process_lines_with(
        reader,
        |event| {
            emitter.emit(event);
            Ok(())
        },
        handle,
    )
}

fn process_lines_with<R: BufRead, F: FnMut(ChildEvent) -> Result<()>>(
    reader: R,
    mut emit: F,
    handle: &OverlayHandle,
) -> Result<usize> {
    let mut count = 0usize;
    for line in reader.lines() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match decode_command(line) {
            Ok(command) => {
                count += 1;
                emit(ChildEvent::Ack {
                    cmd: command.name().to_string(),
                })?;
                if !apply(handle, &command) {
                    emit(ChildEvent::Error {
                        message: "overlay 命令通道已关闭".to_string(),
                    })?;
                    break;
                }
                if command == ParentCommand::Shutdown {
                    break;
                }
            }
            Err(error) => {
                emit(ChildEvent::Error {
                    message: error.to_string(),
                })?;
            }
        }
    }
    // stdin EOF / shutdown：确保 overlay 退出（防孤儿）。
    let _ = handle.shutdown();
    Ok(count)
}

/// 启动 stdio 服务线程：先写 ready，再阻塞读 stdin。由 overlay on_ready 回调调用。
///
/// 返回 JoinHandle；父进程关闭管道/发 shutdown 后线程结束。
pub fn spawn_stdio_server(handle: OverlayHandle) -> Result<JoinHandle<()>> {
    spawn_stdio_server_with_emitter(handle, IpcEmitter::stdout())
}

/// 带自定义 emitter 的 stdio 服务（真实 overlay 子进程用同一个 emitter 发 state）。
pub fn spawn_stdio_server_with_emitter(
    handle: OverlayHandle,
    emitter: IpcEmitter,
) -> Result<JoinHandle<()>> {
    // ready 必须在调用线程同步写出：app 在 on_ready 返回后会立即发初始 state 事件，
    // 若 ready 放到读线程里异步写，父进程可能先在管道里收到 state 而不是 ready。
    emitter.emit(ChildEvent::Ready {
        pid: std::process::id(),
    });
    let thread = std::thread::Builder::new()
        .name("rp-overlay-ipc-stdio".to_string())
        .spawn(move || {
            let stdin = std::io::stdin();
            let reader = stdin.lock();
            let _ = process_lines_emitter(reader, &emitter, &handle);
            emitter.emit(ChildEvent::Exit { code: 0 });
        })?;
    Ok(thread)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::mpsc;

    fn new_handle() -> (OverlayHandle, mpsc::Receiver<driver::OverlayCommand>) {
        driver::channel()
    }

    #[test]
    fn admin_failure_reaches_overlay() {
        let (handle, rx) = new_handle();
        for denied in [true, false] {
            let line = encode(ParentCommand::AdminRestartFailed { denied }).unwrap();
            assert!(apply(&handle, &decode_command(&line).unwrap()));
            assert!(
                matches!(rx.try_recv(), Ok(driver::OverlayCommand::AdminRestartFailed { denied: value }) if value == denied)
            );
        }
    }

    #[test]
    fn frame_roundtrip_set_state() {
        let line = encode(ParentCommand::SetState {
            state: WireState::InGameThree,
        })
        .unwrap();
        assert!(line.ends_with('\n'));
        let decoded = decode_command(&line).unwrap();
        assert_eq!(
            decoded,
            ParentCommand::SetState {
                state: WireState::InGameThree
            }
        );
        let request = encode(ChildEvent::RequestAdmin).unwrap();
        assert_eq!(decode_event(&request).unwrap(), ChildEvent::RequestAdmin);
        let event = encode(ChildEvent::Ready { pid: 42 }).unwrap();
        assert_eq!(decode_event(&event).unwrap(), ChildEvent::Ready { pid: 42 });
    }

    #[test]
    fn rejects_wrong_protocol_and_invalid_json() {
        let wrong = r#"{"protocol":2,"cmd":"show"}"#;
        assert!(decode_command(wrong).is_err());
        assert!(decode_command("not json").is_err());
    }

    #[test]
    fn process_lines_applies_and_acks() {
        let (handle, rx) = new_handle();
        let input = concat!(
            "{\"protocol\":1,\"cmd\":\"set_state\",\"state\":\"ingame3\"}\n",
            "{\"protocol\":1,\"cmd\":\"show\"}\n",
            "{\"protocol\":1,\"cmd\":\"set_flags\",\"pinned\":true,\"tab_enabled\":true,\"interactive\":false,\"auto_visible\":true}\n"
        );
        let mut out = Vec::new();
        let count = process_lines(Cursor::new(input), &mut out, &handle).unwrap();
        assert_eq!(count, 3);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().filter(|l| l.contains("\"ack\"")).count(), 3);
        // 入队命令顺序：SetState, Show, SetPinned/SetTab/SetInteractive/SetAuto, EOF Shutdown
        let mut cmds = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            cmds.push(cmd);
        }
        assert!(matches!(
            cmds[0],
            driver::OverlayCommand::SetState(OverlayState::InGameThree)
        ));
        assert!(matches!(cmds[1], driver::OverlayCommand::Show));
        assert!(matches!(cmds[2], driver::OverlayCommand::SetPinned(true)));
        assert!(matches!(cmds[6], driver::OverlayCommand::Shutdown));
    }

    #[test]
    fn child_receives_selection_data_and_clears_it_after_the_session() {
        let (handle, rx) = new_handle();
        let messages = concat!(
            "{\"protocol\":1,\"cmd\":\"set_input\",\"input\":{\"champ_select\":{",
            "\"local_player_cell_id\":3,\"my_team\":[{\"cell_id\":3,\"champion_id\":103,",
            "\"champion_pick_intent\":0,\"assigned_position\":\"middle\",\"team\":1,\"summoner_id\":0}],",
            "\"their_team\":[],\"bans\":{\"my_team\":[],\"their_team\":[],\"num_bans\":0},",
            "\"actions\":[],\"timer_phase\":\"BAN_PICK\",\"adjusted_time_left_ms\":23000,",
            "\"is_pick_in_progress\":true}}}\n",
            "{\"protocol\":1,\"cmd\":\"set_input\",\"input\":{}}\n",
        );
        let mut out = Vec::new();
        assert_eq!(
            process_lines(Cursor::new(messages), &mut out, &handle).unwrap(),
            2
        );
        let driver::OverlayCommand::SetInput(selection) = rx.try_recv().unwrap() else {
            panic!("selection snapshot was not delivered");
        };
        let data = selection.champ_select.unwrap();
        assert_eq!(data.my_team[0].champion_id, 103);
        assert_eq!(data.adjusted_time_left_ms, 23_000);
        let driver::OverlayCommand::SetInput(cleared) = rx.try_recv().unwrap() else {
            panic!("selection reset was not delivered");
        };
        assert!(cleared.champ_select.is_none());
    }

    #[test]
    fn invalid_line_reports_error_and_continues() {
        let (handle, _rx) = new_handle();
        let input = "oops\n{\"protocol\":1,\"cmd\":\"show\"}\n";
        let mut out = Vec::new();
        let count = process_lines(Cursor::new(input), &mut out, &handle).unwrap();
        assert_eq!(count, 1);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\"event\":\"error\""));
        assert!(text.contains("\"cmd\":\"show\""));
    }

    #[test]
    fn eof_triggers_shutdown() {
        let (handle, rx) = new_handle();
        let mut out = Vec::new();
        process_lines(Cursor::new(""), &mut out, &handle).unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(driver::OverlayCommand::Shutdown)
        ));
    }

    #[test]
    fn wire_state_maps_to_cli_names() {
        for state in OverlayState::ALL {
            let wire = WireState::from(state);
            let decoded: OverlayState = wire.into();
            assert_eq!(decoded, state);
        }
        assert_eq!(
            serde_json::to_string(&WireState::ChampSelect).unwrap(),
            "\"champ-select\""
        );
    }
}
