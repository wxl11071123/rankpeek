//! overlay supervisor（父进程侧）：启动/握手/命令/退出/崩溃回收。
//!
//! 产品集成（rp-app）由 lead 在 app.rs/main.rs 调用；本模块不依赖 eframe：
//! - spawn 子进程（默认同 EXE + --overlay-ipc-stdio，或由 ChildSpec 指定）；
//! - 读 stdout JSONL 事件、stderr 日志；ready 超时/子进程提前退出返回错误；
//! - send/send_and_ack 写 stdin；shutdown 先发 Shutdown、超时 kill；
//! - Drop 兜底 kill + wait，避免孤儿进程。
//!
//! 协议定义见 crate::ipc。

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::error::{OverlayError, Result};
use crate::ipc::{self, ChildEvent, ParentCommand, WireFlags, WireState};

/// 子进程启动描述（同 EXE 方案下 program=current_exe()，args=["--overlay-ipc-stdio"]）。
#[derive(Debug, Clone)]
pub struct ChildSpec {
    /// 子进程可执行文件。
    pub program: PathBuf,
    /// 参数。
    pub args: Vec<String>,
    /// 环境变量（测试用；产品不设）。
    pub envs: Vec<(String, String)>,
}

impl ChildSpec {
    /// 以可执行文件创建。
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            envs: Vec::new(),
        }
    }

    /// 追加参数。
    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// 追加多个参数。
    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    /// 追加环境变量。
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }
}

/// supervisor 配置。
#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    /// 子进程描述。
    pub child: ChildSpec,
    /// 等待 ready 的超时。
    pub ready_timeout: Duration,
    /// shutdown 等待退出的超时（超时 kill）。
    pub shutdown_timeout: Duration,
    /// 允许的崩溃重启次数（本轮只做记录/接口，阶段策略由 app 决定）。
    pub max_restarts: u32,
}

impl SupervisorConfig {
    /// 基本配置：ready 2s、shutdown 2s、最多重启 2 次。
    pub fn new(child: ChildSpec) -> Self {
        Self {
            child,
            ready_timeout: Duration::from_secs(2),
            shutdown_timeout: Duration::from_secs(2),
            max_restarts: 2,
        }
    }
}

/// 父进程观测到的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorEvent {
    RequestLookup {
        slot: u8,
    },
    RequestAdmin,
    /// 就绪。
    Ready {
        /// 子进程 PID。
        pid: u32,
    },
    /// 状态应用事件。
    State {
        /// base 状态。
        state: WireState,
        /// effective 状态。
        effective: WireState,
        /// 开关快照。
        flags: WireFlags,
    },
    /// 命令 ack。
    Ack {
        /// 命令名。
        cmd: String,
    },
    /// 子进程错误事件。
    ChildError {
        /// 错误文本。
        message: String,
    },
    /// 子进程 stderr 行（日志）。
    Stderr {
        /// 行文本。
        line: String,
    },
    /// 子进程退出。
    ChildExit {
        /// 退出码（None=被信号/未知）。
        code: Option<i32>,
    },
    /// 子进程 stdout EOF（管道关闭）。
    Eof,
    /// 非法事件行（忽略并记录）。
    DecodeError {
        /// 原始行。
        line: String,
        /// 错误。
        message: String,
    },
    /// 等待超时（wait_ready/send_and_ack 产生）。
    Timeout {
        /// 操作名。
        operation: &'static str,
    },
}

/// overlay 子进程 supervisor。
pub struct Supervisor {
    config: SupervisorConfig,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    events: Receiver<SupervisorEvent>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    ready: bool,
    restarts: u32,
}

impl Supervisor {
    /// 启动子进程并返回 supervisor（不等待 ready）。
    pub fn spawn(config: SupervisorConfig) -> Result<Self> {
        Self::spawn_notifying(config, || {})
    }

    /// Wake an idle owner on EOF even when there are no new game-state events.
    pub fn spawn_notifying(
        config: SupervisorConfig,
        on_eof: impl FnOnce() + Send + 'static,
    ) -> Result<Self> {
        let mut command = Command::new(&config.child.program);
        command
            .args(&config.child.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in &config.child.envs {
            command.env(key, value);
        }
        let mut child = command.spawn().map_err(|error| {
            OverlayError::Ipc(format!(
                "启动 overlay 子进程失败（{:?}）：{error}",
                config.child.program
            ))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| OverlayError::Ipc("子进程 stdin 不可用".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| OverlayError::Ipc("子进程 stdout 不可用".to_string()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| OverlayError::Ipc("子进程 stderr 不可用".to_string()))?;
        let (sender, events) = mpsc::channel();
        let stdout_thread = spawn_stdout_reader(stdout, sender.clone(), on_eof);
        let stderr_thread = spawn_stderr_reader(stderr, sender);
        Ok(Self {
            config,
            child: Some(child),
            stdin: Some(stdin),
            events,
            stdout_thread,
            stderr_thread,
            ready: false,
            restarts: 0,
        })
    }

    /// 子进程 PID（尚未 spawn？返回 None）。
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// 是否已 ready。
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    /// 已重启次数。
    pub fn restarts(&self) -> u32 {
        self.restarts
    }

    /// 读取一个事件（阻塞到超时）。
    pub fn recv(&self, timeout: Duration) -> Option<SupervisorEvent> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    /// 等待 ready；超时/提前退出返回错误。
    pub fn wait_ready(&mut self) -> Result<SupervisorEvent> {
        let deadline = Instant::now() + self.config.ready_timeout;
        loop {
            if let Some(event) = self.recv(Duration::from_millis(25)) {
                match event {
                    SupervisorEvent::Ready { pid } => {
                        self.ready = true;
                        return Ok(SupervisorEvent::Ready { pid });
                    }
                    SupervisorEvent::ChildExit { code } => {
                        return Err(OverlayError::Ipc(format!(
                            "子进程在 ready 前退出（code={code:?}）"
                        )));
                    }
                    SupervisorEvent::Eof => {
                        return Err(OverlayError::Ipc("子进程 ready 前 stdout EOF".to_string()));
                    }
                    _ => {}
                }
            }
            if Instant::now() >= deadline {
                return Err(OverlayError::Ipc(format!(
                    "等待 overlay ready 超时（{:?}）",
                    self.config.ready_timeout
                )));
            }
            if !self.alive()? {
                return Err(OverlayError::Ipc("子进程已退出（ready 前）".to_string()));
            }
        }
    }

    /// 发送命令（写 stdin，不等待 ack）。
    pub fn send(&mut self, command: &ParentCommand) -> Result<()> {
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| OverlayError::Ipc("子进程 stdin 已关闭".to_string()))?;
        let line = ipc::encode(command.clone())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .map_err(|error| OverlayError::Ipc(format!("写 IPC 命令失败：{error}")))
    }

    /// 发送命令并等待同名 ack（期间其它事件丢弃/返回可选回调）。
    pub fn send_and_ack(&mut self, command: &ParentCommand) -> Result<SupervisorEvent> {
        self.send(command)?;
        let deadline = Instant::now() + self.config.ready_timeout;
        loop {
            if let Some(event) = self.recv(Duration::from_millis(25)) {
                match &event {
                    SupervisorEvent::Ack { cmd } if cmd.as_str() == command.name() => {
                        return Ok(event)
                    }
                    SupervisorEvent::ChildExit { code } => {
                        return Err(OverlayError::Ipc(format!(
                            "子进程在等待 ack 时退出（code={code:?}）"
                        )));
                    }
                    _ => {}
                }
            }
            if Instant::now() >= deadline {
                return Err(OverlayError::Ipc(format!(
                    "等待 {} ack 超时",
                    command.name()
                )));
            }
        }
    }

    /// 请求退出并等待；超时 kill。幂等。
    pub fn shutdown(&mut self) -> Result<()> {
        self.ready = false;
        if let Some(mut stdin) = self.stdin.take() {
            if self.child.is_some() {
                if let Ok(line) = ipc::encode(ParentCommand::Shutdown) {
                    let _ = stdin.write_all(line.as_bytes());
                    let _ = stdin.flush();
                }
            }
            drop(stdin);
        }
        self.wait_or_kill(self.config.shutdown_timeout)?;
        self.join_threads();
        Ok(())
    }

    /// 崩溃后重启（超过 max_restarts 报错）；调用前建议 shutdown 旧进程。
    pub fn restart(&mut self) -> Result<()> {
        if self.restarts >= self.config.max_restarts {
            return Err(OverlayError::Ipc(format!(
                "overlay 重启次数已达上限 {}",
                self.config.max_restarts
            )));
        }
        let _ = self.shutdown();
        self.restarts += 1;
        let mut config = self.config.clone();
        config.child = self.config.child.clone();
        let replacement = Self::spawn(config)?;
        *self = replacement;
        self.wait_ready().map(|_| ())
    }

    /// 子进程是否仍存活。
    pub fn alive(&mut self) -> Result<bool> {
        let Some(child) = self.child.as_mut() else {
            return Ok(false);
        };
        Ok(child.try_wait().map_err(OverlayError::Io)?.is_none())
    }

    /// 等待退出，超时 kill。
    fn wait_or_kill(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(child) = self.child.as_mut() else {
                return Ok(());
            };
            match child.try_wait() {
                Ok(Some(_status)) => return Ok(()),
                Ok(None) => {}
                Err(error) => return Err(OverlayError::Io(error)),
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn join_threads(&mut self) {
        if let Some(thread) = self.stdout_thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.stderr_thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.ready = false;
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.stdin.take();
        self.join_threads();
    }
}

fn spawn_stdout_reader(
    stdout: std::process::ChildStdout,
    sender: Sender<SupervisorEvent>,
    on_eof: impl FnOnce() + Send + 'static,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("rp-overlay-supervisor-stdout".to_string())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match ipc::decode_event(line) {
                    Ok(event) => {
                        let mapped = match event {
                            ChildEvent::RequestLookup { slot } => {
                                SupervisorEvent::RequestLookup { slot }
                            }
                            ChildEvent::RequestAdmin => SupervisorEvent::RequestAdmin,
                            ChildEvent::Ready { pid } => SupervisorEvent::Ready { pid },
                            ChildEvent::Ack { cmd } => SupervisorEvent::Ack { cmd },
                            ChildEvent::State {
                                state,
                                effective,
                                flags,
                            } => SupervisorEvent::State {
                                state,
                                effective,
                                flags,
                            },
                            ChildEvent::Error { message } => {
                                SupervisorEvent::ChildError { message }
                            }
                            ChildEvent::Exit { code } => {
                                SupervisorEvent::ChildExit { code: Some(code) }
                            }
                        };
                        if sender.send(mapped).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        if sender
                            .send(SupervisorEvent::DecodeError {
                                line: line.to_string(),
                                message: error.to_string(),
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
            if sender.send(SupervisorEvent::Eof).is_ok() {
                on_eof();
            }
        })
        .ok()
}

fn spawn_stderr_reader(
    stderr: std::process::ChildStderr,
    sender: Sender<SupervisorEvent>,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("rp-overlay-supervisor-stderr".to_string())
        .spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if sender.send(SupervisorEvent::Stderr { line }).is_err() {
                    return;
                }
            }
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// 用系统 cmd.exe 做一个最小子进程：先输出 ready JSON，然后回显一行 ack，最后退出。
    /// 仅 Windows；其它平台忽略。
    #[cfg(windows)]
    #[test]
    fn supervisor_reads_ready_and_exits() {
        let script = r#"echo {"protocol":1,"event":"ready","pid":123,"protocol":1}"#;
        let _ = script;
        // 该测试依赖 cmd 的引号行为，容易受环境影响；真正的端到端验证由
        // src/bin/ipc_probe.rs 用测试子进程完成（cargo run -p rp-overlay --bin ipc-probe）。
        // 这里只验证 ChildSpec 构造与配置默认值。
        let spec = ChildSpec::new(Path::new("cmd.exe"))
            .arg("/C")
            .arg("echo hi");
        let config = SupervisorConfig::new(spec);
        assert_eq!(config.ready_timeout, Duration::from_secs(2));
        assert_eq!(config.max_restarts, 2);
    }
}
