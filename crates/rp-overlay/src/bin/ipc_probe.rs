//! overlay IPC 端到端探针（验收用）：真实 spawn 子进程，验证
//! ready / 状态消息 / 命令 ack / 退出清理 / ready 超时 / 崩溃回收 / shutdown kill。
//!
//! 用法（需先把两个 bin 一起构建）：
//!   cargo build -p rp-overlay --bins
//!   target/debug/ipc-probe.exe [--child <ipc-child.exe>] [--out <summary.json>]
//!
//! 输出：逐步 [STEP]/[PASS]/[FAIL] 日志 + 末尾 JSON summary；失败退出码 1。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use rp_overlay::ipc::{ParentCommand, WireState};
use rp_overlay::supervisor::{ChildSpec, Supervisor, SupervisorConfig, SupervisorEvent};

fn main() -> std::process::ExitCode {
    match run() {
        Ok(summary) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&summary)
                    .unwrap_or_else(|_| "{\"result\":\"PASS\"}".into())
            );
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("[FAIL] {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn s<T>(result: Result<T, rp_overlay::OverlayError>) -> Result<T, String> {
    result.map_err(|error| format!("{error}"))
}

fn run() -> Result<Value, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let child = resolve_child(&args)?;
    let real_child = resolve_real_child(&args);
    let out_path = args
        .iter()
        .position(|a| a == "--out")
        .and_then(|index| args.get(index + 1))
        .map(PathBuf::from);
    println!("[INFO] child={}", child.display());

    let mut scenarios: Vec<Value> = vec![
        scenario_lifecycle(&child)?,
        scenario_no_ready(&child)?,
        scenario_crash(&child)?,
        scenario_hang_shutdown(&child)?,
        scenario_drop_cleanup(&child)?,
    ];
    if let Some(real_child) = real_child.as_deref() {
        scenarios.push(scenario_real_lifecycle(real_child)?);
        scenarios.push(scenario_real_crash(real_child)?);
    } else {
        println!("[WARN] 未找到 overlay-ipc-child.exe，跳过真实 app 场景");
    }

    let summary = json!({
        "schema": "rankpeek-overlay-ipc-step2-v1",
        "result": "PASS",
        "generated_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0),
        "child": child.to_string_lossy(),
        "real_child": real_child.as_ref().map(|p| p.to_string_lossy().to_string()),
        "protocol": rp_overlay::ipc::PROTOCOL_VERSION,
        "scenarios": scenarios,
    });
    if let Some(path) = out_path {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建输出目录失败：{error}"))?;
        }
        let text = serde_json::to_string_pretty(&summary).map_err(|error| error.to_string())?;
        std::fs::write(&path, text).map_err(|error| format!("写 summary 失败：{error}"))?;
        println!("[INFO] summary={}", path.display());
    }
    Ok(summary)
}

fn scenario_lifecycle(child: &Path) -> Result<Value, String> {
    println!("[STEP] lifecycle: spawn/ready/set_state/show/hide/set_flags/shutdown");
    let started = Instant::now();
    let mut supervisor = s(Supervisor::spawn(config(
        child,
        Duration::from_secs(2),
        Duration::from_secs(2),
    )))?;
    let ready = supervisor
        .wait_ready()
        .map_err(|error| format!("lifecycle ready 失败：{error}"))?;
    let ready_at = started.elapsed();
    let SupervisorEvent::Ready { pid } = ready else {
        return Err("lifecycle ready 事件类型异常".into());
    };
    println!(
        "[PASS] ready pid={pid} protocol={} waited={ready_at:?}",
        rp_overlay::ipc::PROTOCOL_VERSION
    );

    s(supervisor.send_and_ack(&ParentCommand::SetState {
        state: WireState::InGameThree,
    }))?;
    let state_event = wait_for_state(&supervisor, Duration::from_secs(1))?;
    println!("[PASS] set_state ack+state: {state_event}");

    s(supervisor.send_and_ack(&ParentCommand::SetFlags {
        pinned: true,
        tab_enabled: true,
        interactive: false,
        auto_visible: true,
    }))?;
    s(supervisor.send_and_ack(&ParentCommand::Show))?;
    s(supervisor.send_and_ack(&ParentCommand::Hide))?;
    println!("[PASS] show/hide/set_flags ack");

    let shutdown_started = Instant::now();
    supervisor
        .shutdown()
        .map_err(|error| format!("lifecycle shutdown 失败：{error}"))?;
    let shutdown_waited = shutdown_started.elapsed();
    let alive = supervisor.alive().map_err(|error| error.to_string())?;
    if alive {
        return Err("lifecycle shutdown 后子进程仍存活".into());
    }
    println!("[PASS] shutdown 清理 waited={shutdown_waited:?}");
    Ok(json!({
        "name": "lifecycle",
        "result": "PASS",
        "pid": pid,
        "ready_ms": ready_at.as_millis(),
        "shutdown_ms": shutdown_waited.as_millis(),
    }))
}

fn scenario_no_ready(child: &Path) -> Result<Value, String> {
    println!("[STEP] no_ready: wait_ready 超时");
    let mut config = config(
        child,
        Duration::from_millis(500),
        Duration::from_millis(500),
    );
    config.child.args.push("--no-ready".to_string());
    let mut supervisor = s(Supervisor::spawn(config))?;
    let started = Instant::now();
    let error = match supervisor.wait_ready() {
        Ok(event) => return Err(format!("no_ready 场景不应 ready：{event:?}")),
        Err(error) => error,
    };
    let waited = started.elapsed();
    let message = error.to_string();
    if !message.contains("超时") {
        return Err(format!("no_ready 预期超时，实际：{message}"));
    }
    let _ = supervisor.shutdown();
    println!("[PASS] no_ready 超时 waited={waited:?} error={message}");
    Ok(json!({
        "name": "no_ready_timeout",
        "result": "PASS",
        "waited_ms": waited.as_millis(),
        "error": message,
    }))
}

fn scenario_crash(child: &Path) -> Result<Value, String> {
    println!("[STEP] crash_after_ready: ready 后崩溃回收");
    let mut config = config(child, Duration::from_secs(2), Duration::from_millis(800));
    config.child.args.push("--crash-after-ready".to_string());
    let mut supervisor = s(Supervisor::spawn(config))?;
    supervisor
        .wait_ready()
        .map_err(|error| format!("crash 场景 ready 失败：{error}"))?;
    std::thread::sleep(Duration::from_millis(300));
    let alive = supervisor.alive().map_err(|error| error.to_string())?;
    let event = supervisor.recv(Duration::from_millis(200));
    let _ = supervisor.shutdown();
    if alive
        && !matches!(
            event,
            Some(SupervisorEvent::ChildExit { .. }) | Some(SupervisorEvent::Eof)
        )
    {
        return Err(format!(
            "crash 后未观测到退出：alive={alive} event={event:?}"
        ));
    }
    println!("[PASS] crash 回收 alive={alive} event={event:?}");
    Ok(json!({
        "name": "crash_after_ready",
        "result": "PASS",
        "alive_after_300ms": alive,
    }))
}

fn scenario_hang_shutdown(child: &Path) -> Result<Value, String> {
    println!("[STEP] hang: shutdown 超时 kill");
    let mut config = config(child, Duration::from_secs(2), Duration::from_millis(400));
    config.child.args.push("--hang".to_string());
    let mut supervisor = s(Supervisor::spawn(config))?;
    supervisor
        .wait_ready()
        .map_err(|error| format!("hang 场景 ready 失败：{error}"))?;
    let started = Instant::now();
    supervisor
        .shutdown()
        .map_err(|error| format!("hang shutdown 失败：{error}"))?;
    let waited = started.elapsed();
    let alive = supervisor.alive().map_err(|error| error.to_string())?;
    if alive {
        return Err("hang 场景 shutdown 后仍存活".into());
    }
    if waited < Duration::from_millis(300) {
        return Err(format!(
            "hang 场景 shutdown 过早返回：{waited:?}（应等待超时后 kill）"
        ));
    }
    println!("[PASS] hang shutdown kill waited={waited:?}");
    Ok(json!({
        "name": "shutdown_timeout_kill",
        "result": "PASS",
        "waited_ms": waited.as_millis(),
    }))
}

fn scenario_drop_cleanup(child: &Path) -> Result<Value, String> {
    println!("[STEP] drop_cleanup: Supervisor Drop 后不留孤儿");
    let mut supervisor = s(Supervisor::spawn(config(
        child,
        Duration::from_secs(2),
        Duration::from_secs(2),
    )))?;
    supervisor
        .wait_ready()
        .map_err(|error| format!("drop 场景 ready 失败：{error}"))?;
    let pid = supervisor.pid().ok_or("drop 场景 pid 缺失")?;
    drop(supervisor);
    std::thread::sleep(Duration::from_millis(500));
    let alive = process_exists(pid);
    if alive {
        return Err(format!("Drop 后子进程 {pid} 仍存活（孤儿）"));
    }
    println!("[PASS] drop 清理 pid={pid} 已退出");
    Ok(json!({
        "name": "drop_cleanup",
        "result": "PASS",
        "pid": pid,
    }))
}

fn scenario_real_lifecycle(child: &Path) -> Result<Value, String> {
    println!("[STEP] real_app: 真实 overlay app 子进程 spawn/ready/初始 state/set_state/shutdown");
    let log_path = std::env::temp_dir().join(format!(
        "rankpeek-overlay-ipc-probe-{}.log",
        std::process::id()
    ));
    let spec = ChildSpec::new(child)
        .arg("--overlay-ipc-stdio")
        .arg("--state")
        .arg("ingame3")
        .arg("--log")
        .arg(log_path.to_string_lossy().to_string());
    let mut config = SupervisorConfig::new(spec);
    config.ready_timeout = Duration::from_secs(10);
    config.shutdown_timeout = Duration::from_secs(5);
    let started = Instant::now();
    let mut supervisor = s(Supervisor::spawn(config))?;
    let ready = supervisor
        .wait_ready()
        .map_err(|error| format!("真实 app ready 失败：{error}"))?;
    let SupervisorEvent::Ready { pid } = ready else {
        return Err("真实 app ready 事件异常".into());
    };
    let ready_ms = started.elapsed().as_millis();
    println!("[PASS] real app ready pid={pid} waited={ready_ms}ms");

    let initial = wait_for_state(&supervisor, Duration::from_secs(3))?;
    println!("[PASS] real app 初始 state: {initial}");

    let ack = s(supervisor.send_and_ack(&ParentCommand::SetState {
        state: WireState::InGameFour,
    }))?;
    println!("[PASS] real app set_state ack: {ack:?}");
    let state = wait_for_state(&supervisor, Duration::from_secs(2))?;
    if !state.contains("InGameFour") {
        return Err(format!("真实 app state 事件未更新为 InGameFour：{state}"));
    }
    println!("[PASS] real app state 事件: {state}");

    let shutdown_started = Instant::now();
    s(supervisor.shutdown())?;
    let shutdown_ms = shutdown_started.elapsed().as_millis();
    let alive = s(supervisor.alive())?;
    if alive {
        return Err("真实 app shutdown 后仍存活".into());
    }
    println!("[PASS] real app shutdown 清理 waited={shutdown_ms}ms");
    Ok(json!({
        "name": "real_app_lifecycle",
        "result": "PASS",
        "pid": pid,
        "ready_ms": ready_ms,
        "shutdown_ms": shutdown_ms,
        "initial_state": initial,
        "state_after_set": state,
    }))
}

fn scenario_real_crash(child: &Path) -> Result<Value, String> {
    println!("[STEP] real_app_crash: 真实 app 被外部 kill 后的回收");
    let log_path = std::env::temp_dir().join(format!(
        "rankpeek-overlay-ipc-crash-{}.log",
        std::process::id()
    ));
    let spec = ChildSpec::new(child)
        .arg("--overlay-ipc-stdio")
        .arg("--state")
        .arg("ingame3")
        .arg("--log")
        .arg(log_path.to_string_lossy().to_string());
    let mut config = SupervisorConfig::new(spec);
    config.ready_timeout = Duration::from_secs(10);
    config.shutdown_timeout = Duration::from_secs(2);
    let mut supervisor = s(Supervisor::spawn(config))?;
    supervisor
        .wait_ready()
        .map_err(|error| format!("真实 app crash 场景 ready 失败：{error}"))?;
    let pid = supervisor.pid().ok_or("真实 app crash 场景 pid 缺失")?;
    let status = Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status()
        .map_err(|error| format!("taskkill 失败：{error}"))?;
    if !status.success() {
        return Err("taskkill 返回失败".into());
    }
    let mut exited = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        match supervisor.recv(Duration::from_millis(100)) {
            Some(SupervisorEvent::ChildExit { .. }) | Some(SupervisorEvent::Eof) => {
                exited = true;
                break;
            }
            _ => {}
        }
    }
    let _ = supervisor.shutdown();
    let alive = s(supervisor.alive())?;
    if alive || !exited {
        return Err(format!(
            "真实 app 被 kill 后未正确回收（exited={exited} alive={alive}）"
        ));
    }
    println!("[PASS] real app crash 回收 pid={pid}");
    Ok(json!({
        "name": "real_app_crash",
        "result": "PASS",
        "pid": pid,
    }))
}

fn config(child: &Path, ready: Duration, shutdown: Duration) -> SupervisorConfig {
    let mut config = SupervisorConfig::new(ChildSpec::new(child));
    config.ready_timeout = ready;
    config.shutdown_timeout = shutdown;
    config.max_restarts = 2;
    config
}

fn wait_for_state(supervisor: &Supervisor, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(SupervisorEvent::State {
            state,
            effective,
            flags,
        }) = supervisor.recv(Duration::from_millis(25))
        {
            return Ok(format!(
                "state={state:?} effective={effective:?} flags={flags:?}"
            ));
        }
        if Instant::now() >= deadline {
            return Err("等待 state 事件超时".into());
        }
    }
}

fn process_exists(pid: u32) -> bool {
    let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).contains(&pid.to_string()),
        Err(_) => false,
    }
}

fn resolve_real_child(args: &[String]) -> Option<PathBuf> {
    if let Some(index) = args.iter().position(|a| a == "--real-child") {
        return args.get(index + 1).map(PathBuf::from);
    }
    let current = std::env::current_exe().ok()?;
    let candidate = current.parent()?.join(if cfg!(windows) {
        "overlay-ipc-child.exe"
    } else {
        "overlay-ipc-child"
    });
    candidate.exists().then_some(candidate)
}

fn resolve_child(args: &[String]) -> Result<PathBuf, String> {
    if let Some(index) = args.iter().position(|a| a == "--child") {
        let path = args.get(index + 1).ok_or("--child 缺少路径")?;
        return Ok(PathBuf::from(path));
    }
    if let Ok(path) = std::env::var("RANKPEEK_OVERLAY_IPC_CHILD") {
        return Ok(PathBuf::from(path));
    }
    let current = std::env::current_exe().map_err(|error| format!("current_exe 失败：{error}"))?;
    let dir = current.parent().ok_or("current_exe 无父目录")?;
    let candidate = dir.join(if cfg!(windows) {
        "ipc-child.exe"
    } else {
        "ipc-child"
    });
    if candidate.exists() {
        Ok(candidate)
    } else {
        Err(format!(
            "找不到 ipc-child.exe（{}）；先执行 cargo build -p rp-overlay --bins 或传 --child",
            candidate.display()
        ))
    }
}
