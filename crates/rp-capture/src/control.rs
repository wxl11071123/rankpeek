//! 抓屏/OCR 管线控制通道（B 步最小实现）。
//!
//! 旧版依据（main.ts startHextechGameWatcher）：onInGame 时 captureRequests.setActive(true)，
//! onLeaveGame 时 setActive(false) + stopCaptureWindow；capture=off 时整条链路不启动。
//! 本模块只做控制/生命周期：命令线程 + 状态机 + 生命周期钩子（供真实抓屏/OCR 接入），
//! 不在这里启动 WGC/模型；真实后端的接入点是 PipelineHooks。
//!
//! 状态机：
//!   Disabled（capture_enabled=false）--Start--> 忽略
//!   Idle --Start--> Running --Pause--> Paused --Resume--> Running
//!   Running/Paused --Stop/Shutdown--> Stopped；管线 Drop 时自动 Stop（回收）。
//!
//! 无真局时用 MockHooks 断言生命周期，不创建窗口/不抓帧。

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

/// 管线命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineCommand {
    /// 进入局内：启动抓屏/OCR（capture_enabled=false 时忽略）。
    Start,
    /// 离开对局/关闭：停止并释放抓屏/OCR。
    Stop,
    /// 暂停（保留资源；旧版无显式 pause，预留给 TAB/隐藏策略）。
    Pause,
    /// 恢复。
    Resume,
    /// 退出管线线程（幂等）。
    Shutdown,
}

impl PipelineCommand {
    /// 命令名（日志/证据）。
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Shutdown => "shutdown",
        }
    }
}

/// 管线状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipelineState {
    /// capture_enabled=false：整条链路不启动。
    Disabled,
    /// 空闲（未开始）。
    Idle,
    /// 运行中（抓屏/OCR 应已启动）。
    Running,
    /// 暂停（资源保留）。
    Paused,
    /// 已停止。
    Stopped,
}

/// 一条状态迁移事件（证据/日志）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineEvent {
    /// 序号（从 1 开始）。
    pub seq: u64,
    /// 触发命令。
    pub command: PipelineCommand,
    /// 应用后的状态。
    pub state: PipelineState,
    /// 相对管线启动的毫秒数。
    pub at_ms: u64,
}

/// 管线状态快照。
#[derive(Debug, Clone)]
pub struct PipelineStatus {
    /// 当前状态。
    pub state: PipelineState,
    /// 是否允许抓屏/OCR。
    pub capture_enabled: bool,
    /// 状态迁移事件（有上限）。
    pub events: Vec<PipelineEvent>,
    /// 最近错误（保留接口）。
    pub last_error: Option<String>,
}

impl PipelineStatus {
    /// 当前是否运行中。
    pub fn is_running(&self) -> bool {
        self.state == PipelineState::Running
    }
}

/// 状态迁移钩子：真实抓屏/OCR 在这里 start/stop。
///
/// - 抓屏：started 里启动 WGC CaptureSession；stopped 里 stop/join；
/// - OCR：started 里启动识别消费线程/加载 Recognizer；stopped 里停线程；
/// - Pause/Resume 只影响消费节流，不释放资源（预留给后续 TAB 策略）。
pub trait PipelineHooks: Send + 'static {
    /// Start 生效（Idle/Stopped -> Running）。
    fn started(&mut self) {}
    /// Stop/Shutdown 生效（Running/Paused -> Stopped）。
    fn stopped(&mut self) {}
    /// Pause 生效（Running -> Paused）。
    fn paused(&mut self) {}
    /// Resume 生效（Paused -> Running）。
    fn resumed(&mut self) {}
}

/// 不做事（默认/测试用）。
#[derive(Debug, Default)]
pub struct NoopHooks;
impl PipelineHooks for NoopHooks {}

/// 状态事件上限（防止长跑无限增长）。
const MAX_EVENTS: usize = 64;

/// 管线控制端（可克隆、跨线程）。
#[derive(Debug, Clone)]
pub struct CaptureControl {
    tx: Sender<PipelineCommand>,
}

impl CaptureControl {
    /// 进入局内：启动。
    pub fn start(&self) -> bool {
        self.tx.send(PipelineCommand::Start).is_ok()
    }
    /// 离开对局：停止。
    pub fn stop(&self) -> bool {
        self.tx.send(PipelineCommand::Stop).is_ok()
    }
    /// 暂停。
    pub fn pause(&self) -> bool {
        self.tx.send(PipelineCommand::Pause).is_ok()
    }
    /// 恢复。
    pub fn resume(&self) -> bool {
        self.tx.send(PipelineCommand::Resume).is_ok()
    }
    /// 请求退出（线程会做最终 stop）。
    pub fn shutdown(&self) -> bool {
        self.tx.send(PipelineCommand::Shutdown).is_ok()
    }
}

/// 抓屏/OCR 管线（控制线程 + 状态快照）。
pub struct CapturePipeline {
    control: CaptureControl,
    join: Option<JoinHandle<()>>,
    status: Arc<Mutex<PipelineStatus>>,
}

impl CapturePipeline {
    /// 启动控制线程；capture_enabled=false 时为 Disabled（Start 被忽略）。
    pub fn spawn(capture_enabled: bool, mut hooks: impl PipelineHooks) -> Self {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(PipelineStatus {
            state: if capture_enabled {
                PipelineState::Idle
            } else {
                PipelineState::Disabled
            },
            capture_enabled,
            events: Vec::new(),
            last_error: None,
        }));
        let thread_status = Arc::clone(&status);
        let started = Instant::now();
        let join = std::thread::Builder::new()
            .name("rp-capture-control".to_string())
            .spawn(move || {
                let mut state = thread_status
                    .lock()
                    .map(|s| s.state)
                    .unwrap_or(PipelineState::Idle);
                let mut seq = 0u64;
                while let Ok(command) = rx.recv() {
                    let next = match command {
                        PipelineCommand::Start => {
                            if !capture_enabled
                                || !matches!(state, PipelineState::Idle | PipelineState::Stopped)
                            {
                                state
                            } else {
                                hooks.started();
                                PipelineState::Running
                            }
                        }
                        PipelineCommand::Stop => {
                            if matches!(state, PipelineState::Running | PipelineState::Paused) {
                                hooks.stopped();
                                PipelineState::Stopped
                            } else {
                                state
                            }
                        }
                        PipelineCommand::Pause => {
                            if state == PipelineState::Running {
                                hooks.paused();
                                PipelineState::Paused
                            } else {
                                state
                            }
                        }
                        PipelineCommand::Resume => {
                            if state == PipelineState::Paused {
                                hooks.resumed();
                                PipelineState::Running
                            } else {
                                state
                            }
                        }
                        PipelineCommand::Shutdown => {
                            if matches!(state, PipelineState::Running | PipelineState::Paused) {
                                hooks.stopped();
                            }
                            state = PipelineState::Stopped;
                            seq += 1;
                            if let Ok(mut status) = thread_status.lock() {
                                status.state = state;
                                status.events.push(PipelineEvent {
                                    seq,
                                    command,
                                    state,
                                    at_ms: started.elapsed().as_millis() as u64,
                                });
                                if status.events.len() > MAX_EVENTS {
                                    let excess = status.events.len() - MAX_EVENTS;
                                    status.events.drain(0..excess);
                                }
                            }
                            return;
                        }
                    };
                    state = next;
                    seq += 1;
                    if let Ok(mut status) = thread_status.lock() {
                        status.state = state;
                        status.events.push(PipelineEvent {
                            seq,
                            command,
                            state,
                            at_ms: started.elapsed().as_millis() as u64,
                        });
                        if status.events.len() > MAX_EVENTS {
                            let excess = status.events.len() - MAX_EVENTS;
                            status.events.drain(0..excess);
                        }
                    }
                }
                // 发送端全部 drop（父进程退出/漏发 Shutdown）：兜底回收。
                if matches!(state, PipelineState::Running | PipelineState::Paused) {
                    hooks.stopped();
                    if let Ok(mut status) = thread_status.lock() {
                        status.state = PipelineState::Stopped;
                    }
                }
            })
            .expect("spawn rp-capture-control");
        Self {
            control: CaptureControl { tx },
            join: Some(join),
            status,
        }
    }

    /// 控制端（克隆给 app/overlay 阶段接线）。
    pub fn control(&self) -> CaptureControl {
        self.control.clone()
    }

    /// 状态快照。
    pub fn status(&self) -> PipelineStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or(PipelineStatus {
                state: PipelineState::Stopped,
                capture_enabled: false,
                events: Vec::new(),
                last_error: Some("状态锁不可用".to_string()),
            })
    }

    /// 显式 shutdown 并等待线程结束；返回最终状态快照。
    pub fn shutdown(mut self) -> PipelineStatus {
        let _ = self.control.shutdown();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        self.status()
    }
}

impl Drop for CapturePipeline {
    fn drop(&mut self) {
        let _ = self.control.shutdown();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<&'static str>>>);

    impl Recorder {
        fn push(&self, value: &'static str) {
            self.0.lock().unwrap().push(value);
        }
        fn get(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    struct RecordingHooks(Recorder);
    impl PipelineHooks for RecordingHooks {
        fn started(&mut self) {
            self.0.push("started");
        }
        fn stopped(&mut self) {
            self.0.push("stopped");
        }
        fn paused(&mut self) {
            self.0.push("paused");
        }
        fn resumed(&mut self) {
            self.0.push("resumed");
        }
    }

    fn wait_for(pipeline: &CapturePipeline, state: PipelineState) -> PipelineStatus {
        for _ in 0..200 {
            let status = pipeline.status();
            if status.state == state {
                return status;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        pipeline.status()
    }

    #[test]
    fn lifecycle_start_pause_resume_stop_shutdown() {
        let recorder = Recorder::default();
        let pipeline = CapturePipeline::spawn(true, RecordingHooks(recorder.clone()));
        let control = pipeline.control();
        assert_eq!(pipeline.status().state, PipelineState::Idle);

        assert!(control.start());
        assert_eq!(
            wait_for(&pipeline, PipelineState::Running).state,
            PipelineState::Running
        );
        assert!(control.pause());
        assert_eq!(
            wait_for(&pipeline, PipelineState::Paused).state,
            PipelineState::Paused
        );
        assert!(control.resume());
        assert_eq!(
            wait_for(&pipeline, PipelineState::Running).state,
            PipelineState::Running
        );
        assert!(control.stop());
        let status = wait_for(&pipeline, PipelineState::Stopped);
        assert_eq!(status.state, PipelineState::Stopped);
        assert!(status.events.len() >= 4);
        assert_eq!(
            recorder.get(),
            vec!["started", "paused", "resumed", "stopped"]
        );
        pipeline.shutdown();
    }

    #[test]
    fn duplicate_and_out_of_order_commands_are_idempotent() {
        let recorder = Recorder::default();
        let pipeline = CapturePipeline::spawn(true, RecordingHooks(recorder.clone()));
        let control = pipeline.control();
        control.pause();
        control.stop();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(pipeline.status().state, PipelineState::Idle);
        assert!(recorder.get().is_empty());
        control.start();
        control.start();
        assert_eq!(
            wait_for(&pipeline, PipelineState::Running).state,
            PipelineState::Running
        );
        assert_eq!(recorder.get(), vec!["started"]);
        pipeline.shutdown();
    }

    #[test]
    fn disabled_mode_ignores_start_and_cleanup() {
        let recorder = Recorder::default();
        let pipeline = CapturePipeline::spawn(false, RecordingHooks(recorder.clone()));
        let control = pipeline.control();
        assert_eq!(pipeline.status().state, PipelineState::Disabled);
        control.start();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(pipeline.status().state, PipelineState::Disabled);
        assert!(recorder.get().is_empty());
        let final_status = pipeline.shutdown();
        assert_eq!(final_status.state, PipelineState::Stopped);
    }

    #[test]
    fn drop_without_shutdown_stops_hooks() {
        #[derive(Clone)]
        struct CountHooks(Arc<AtomicU32>);
        impl PipelineHooks for CountHooks {
            fn started(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn stopped(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let count = Arc::new(AtomicU32::new(0));
        {
            let pipeline = CapturePipeline::spawn(true, CountHooks(count.clone()));
            pipeline.control().start();
            for _ in 0..200 {
                if pipeline.status().is_running() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(pipeline.status().is_running());
        }
        assert_eq!(count.load(Ordering::SeqCst), 2, "started + stopped");
    }

    #[test]
    fn ocr_consumer_lifecycle_is_started_and_stopped() {
        struct OcrStub {
            alive: Arc<AtomicU32>,
        }
        impl PipelineHooks for OcrStub {
            fn started(&mut self) {
                self.alive.fetch_add(1, Ordering::SeqCst);
            }
            fn stopped(&mut self) {
                self.alive.fetch_add(1, Ordering::SeqCst);
            }
        }
        let alive = Arc::new(AtomicU32::new(0));
        let pipeline = CapturePipeline::spawn(
            true,
            OcrStub {
                alive: alive.clone(),
            },
        );
        let control = pipeline.control();
        control.start();
        wait_for(&pipeline, PipelineState::Running);
        control.stop();
        wait_for(&pipeline, PipelineState::Stopped);
        assert_eq!(alive.load(Ordering::SeqCst), 2);
        pipeline.shutdown();
    }
}
