//! 抓屏/OCR 控制通道验收探针（无真局，不创建窗口/不抓帧）。
//!
//! 运行：cargo run -p rp-capture --example capture_control_probe -- --out <json>
//! 输出：状态迁移序列 + hooks 生命周期 + disabled/Drop 回收断言；失败退出码 1。

#[cfg(not(windows))]
fn main() {
    println!("skip: windows-only crate");
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match run() {
        Ok(summary) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&summary).unwrap_or_else(|_| "{}".to_string())
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("PROBE_FAILED: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn run() -> Result<serde_json::Value, String> {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use rp_capture::{CapturePipeline, PipelineHooks, PipelineState};

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);
    impl Recorder {
        fn push(&self, value: &str) {
            self.0.lock().unwrap().push(value.to_string());
        }
        fn get(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }
    struct Hooks(Recorder);
    impl PipelineHooks for Hooks {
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

    fn wait_for(pipeline: &CapturePipeline, expected: PipelineState) -> bool {
        for _ in 0..200 {
            if pipeline.status().state == expected {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    let started = Instant::now();
    let recorder = Recorder::default();
    let pipeline = CapturePipeline::spawn(true, Hooks(recorder.clone()));
    let control = pipeline.control();
    let mut sequence = Vec::new();

    if !wait_for(&pipeline, PipelineState::Idle) {
        return Err("初始状态不是 Idle".into());
    }
    for (command, expected) in [
        ("start", PipelineState::Running),
        ("pause", PipelineState::Paused),
        ("resume", PipelineState::Running),
        ("stop", PipelineState::Stopped),
        ("start", PipelineState::Running),
    ] {
        match command {
            "start" => {
                control.start();
            }
            "pause" => {
                control.pause();
            }
            "resume" => {
                control.resume();
            }
            "stop" => {
                control.stop();
            }
            _ => return Err(format!("未知命令 {command}")),
        }
        if !wait_for(&pipeline, expected) {
            return Err(format!("{command} 后状态不是 {expected:?}"));
        }
        sequence.push(command.to_string());
    }
    let status = pipeline.status();
    pipeline.shutdown();
    if status.events.len() < 5 {
        return Err(format!("事件数不足：{}", status.events.len()));
    }
    let hooks = recorder.get();
    if hooks
        != vec![
            "started", "paused", "resumed", "stopped", "started", "stopped",
        ]
    {
        return Err(format!("hooks 顺序异常：{hooks:?}"));
    }

    // disabled：Start 被忽略。
    let disabled_recorder = Recorder::default();
    let disabled = CapturePipeline::spawn(false, Hooks(disabled_recorder.clone()));
    disabled.control().start();
    std::thread::sleep(Duration::from_millis(30));
    if disabled.status().state != PipelineState::Disabled {
        return Err("disabled 模式 Start 后状态不是 Disabled".into());
    }
    if !disabled_recorder.get().is_empty() {
        return Err("disabled 模式触发了 hooks".into());
    }
    disabled.shutdown();

    // Drop 兜底：运行中直接 drop，hooks 收到 stopped。
    let drop_recorder = Recorder::default();
    {
        let pipeline = CapturePipeline::spawn(true, Hooks(drop_recorder.clone()));
        pipeline.control().start();
        if !wait_for(&pipeline, PipelineState::Running) {
            return Err("drop 场景未进入 Running".into());
        }
    }
    let drop_hooks = drop_recorder.get();
    if drop_hooks != vec!["started", "stopped"] {
        return Err(format!("Drop 回收 hooks 异常：{drop_hooks:?}"));
    }

    Ok(serde_json::json!({
        "schema": "rp-capture-control-probe-v1",
        "result": "PASS",
        "elapsed_ms": started.elapsed().as_millis(),
        "sequence": sequence,
        "hooks": hooks,
        "events": status.events.iter().map(|event| serde_json::json!({
            "seq": event.seq,
            "command": event.command.name(),
            "state": format!("{:?}", event.state),
            "at_ms": event.at_ms,
        })).collect::<Vec<_>>(),
        "disabled_start_ignored": true,
        "drop_cleanup_hooks": drop_hooks,
    }))
}
