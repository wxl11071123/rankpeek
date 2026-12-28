//! 管理员权限检测、提权重启与计划任务，行为对齐旧版 RP 1.6.1。
//!
//! 旧入口/出处：`src/main/elevation.ts` + `elevationTask.ts` + `main.ts:3326-3378`：
//! - 当前是否管理员：IsUserAnAdmin；
//! - 提权重启：**同步** ShellExecuteW(..., "runas", exe, "--elevated-restart", cwd, SW_SHOWNORMAL)，
//!   失败不退出当前实例（旧版 1.5.0 修复：之前 helper 方案会出现"旧窗口关了、新窗口没起"）；
//! - 计划任务 `RankPeekElevated`：提权实例注册 `/RL HIGHEST`，之后普通实例 `schtasks /Run` 静默提权；
//! - 单实例：`--elevated-restart` 实例在抢实例锁时轮询重试最多 12s，等旧实例优雅退出后接管；
//! - 循环保护：`elevation-attempt.json` 记录最近一次尝试，避免 UAC 拒绝后无限重启。
//!
//! 接线方式（main.rs，拿到 `--elevated-restart` 后）：
//! ```ignore
//! mod elevation;
//! let is_restart = elevation::is_elevated_restart();
//! let lock = if is_restart { elevation::acquire_instance_lock_with_retry(Duration::from_secs(12)) } else { ... };
//! ```
//! 触发提权（设置页/贴片提示）调用 `elevation::relaunch_elevated()`。
//!
//! 说明：UAC 弹窗属于交互授权，自动化验收只能验证"非交互部分"（管理员检测、
//! 参数构造、计划任务查询/注册、单实例重试、循环保护），UAC 交互待人工。

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::logs;
use crate::single_instance::{self, InstanceLock, LockError};

/// 计划任务名（旧版同名，uninstall/回滚脚本会删除它）。
pub const ELEVATED_TASK_NAME: &str = "RankPeekElevated";
/// 提权重启参数（旧版同名）。
pub const ELEVATED_RESTART_ARG: &str = "--elevated-restart";
/// 提权实例等待旧实例退出的最长时间（旧版 12s）。
pub const INSTANCE_RETRY_TIMEOUT: Duration = Duration::from_secs(12);
/// 单实例重试间隔。
pub const INSTANCE_RETRY_INTERVAL: Duration = Duration::from_millis(250);
/// 循环保护窗口：5 分钟内不重复尝试静默提权。
pub const ELEVATION_RETRY_WINDOW_MS: u64 = 5 * 60 * 1000;
/// ShellExecuteW 成功返回值下限（>32 为成功）。
pub const SHELL_EXECUTE_SUCCESS_MIN: isize = 32;
/// 提权尝试记录文件名。
pub const ELEVATION_ATTEMPT_FILE: &str = "elevation-attempt.json";

#[cfg(windows)]
type BOOL = i32;
#[cfg(windows)]
type HWND = *mut std::ffi::c_void;

#[cfg(windows)]
#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
    fn IsUserAnAdmin() -> BOOL;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 当前进程是否管理员。
#[cfg(windows)]
pub fn is_elevated() -> bool {
    // SAFETY: 只读查询当前进程令牌。
    unsafe { IsUserAnAdmin() != 0 }
}

/// 非 Windows：永远 false（本工位只支持 Windows）。
#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// 当前进程是否由提权重启拉起（argv 含 --elevated-restart）。
pub fn is_elevated_restart() -> bool {
    std::env::args().any(|arg| arg == ELEVATED_RESTART_ARG)
}

/// 提权重启结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelaunchOutcome {
    /// 是否成功拉起提权实例。
    pub ok: bool,
    /// ShellExecuteW 返回码（>32 成功）。
    pub code: Option<isize>,
    /// 失败原因（成功为 None）。
    pub error: Option<String>,
}

/// 以管理员身份重启（同步弹 UAC，不退出当前进程）。
///
/// 调用方拿到 ok 后自行决定何时退出（旧版语义：设置页/贴片提示触发）。
#[cfg(windows)]
pub fn relaunch_elevated() -> RelaunchOutcome {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return RelaunchOutcome {
                ok: false,
                code: None,
                error: Some(format!("current_exe 失败: {error}")),
            }
        }
    };
    let exe_text = exe.to_string_lossy().to_string();
    let parameters = quote_argument(ELEVATED_RESTART_ARG);
    let directory = exe
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .unwrap_or_default();
    relaunch_with(&exe_text, &parameters, &directory)
}

/// 非 Windows：不支持提权。
#[cfg(not(windows))]
pub fn relaunch_elevated() -> RelaunchOutcome {
    RelaunchOutcome {
        ok: false,
        code: None,
        error: Some("仅支持 Windows".to_string()),
    }
}

/// 拆出可注入的实际 ShellExecuteW 调用，便于测试与日志。
#[cfg(windows)]
fn relaunch_with(exe: &str, parameters: &str, directory: &str) -> RelaunchOutcome {
    let operation = wide("runas");
    let file = wide(exe);
    let parameters = wide(parameters);
    let directory = wide(directory);
    // SAFETY: 全部指针指向调用期间有效的 UTF-16 缓冲区。
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            parameters.as_ptr(),
            directory.as_ptr(),
            1, // SW_SHOWNORMAL
        )
    };
    let ok = code > SHELL_EXECUTE_SUCCESS_MIN;
    logs::log(format!(
        "[elevation] ShellExecuteW(runas) exe={exe} params={parameters:?} code={code}"
    ));
    RelaunchOutcome {
        ok,
        code: Some(code),
        error: if ok {
            None
        } else {
            Some(shell_execute_error(code))
        },
    }
}

#[cfg(not(windows))]
fn relaunch_with(_exe: &str, _parameters: &str, _directory: &str) -> RelaunchOutcome {
    RelaunchOutcome {
        ok: false,
        code: None,
        error: Some("仅支持 Windows".to_string()),
    }
}

/// ShellExecuteW 返回码 → 可读原因（旧版 elevation.ts 同款）。
pub fn shell_execute_error(code: isize) -> String {
    match code {
        0 => "out-of-memory-or-zero".to_string(),
        2 => "exe-not-found".to_string(),
        3 => "path-not-found".to_string(),
        5 => "access-denied（UAC 被拒绝？）".to_string(),
        31 => "no-association".to_string(),
        other => format!("shell-execute-failed({other})"),
    }
}

/// Windows 命令行参数转义（旧版 quoteCommandLineArgument 的等价实现）。
pub fn quote_argument(value: &str) -> String {
    if !value.is_empty() && !value.contains([' ', '"', '\t']) {
        return value.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for character in value.chars() {
        if character == '\\' {
            backslashes += 1;
            continue;
        }
        if character == '"' {
            quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
            quoted.push('"');
            backslashes = 0;
            continue;
        }
        quoted.push_str(&"\\".repeat(backslashes));
        quoted.push(character);
        backslashes = 0;
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

fn creation_flags_no_window() -> u32 {
    0x0800_0000
}

fn run_command(exe: &str, args: &[String]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    Command::new(exe)
        .args(args)
        .creation_flags(creation_flags_no_window())
        .output()
        .map(|output| {
            let stdout = String::from_utf8_lossy(&output.stdout).to_string();
            if output.status.success() {
                Ok(stdout)
            } else {
                Err(format!(
                    "exit={:?} stdout={stdout} stderr={}",
                    output.status.code(),
                    String::from_utf8_lossy(&output.stderr)
                ))
            }
        })
        .map_err(|error| error.to_string())?
}

/// `schtasks /Create` 参数（纯函数，便于单测）。
pub fn build_task_create_args(exe: &str) -> Vec<String> {
    vec![
        "/Create".to_string(),
        "/TN".to_string(),
        ELEVATED_TASK_NAME.to_string(),
        "/TR".to_string(),
        format!("\"{exe}\" {ELEVATED_RESTART_ARG}"),
        "/SC".to_string(),
        "ONCE".to_string(),
        "/ST".to_string(),
        "00:00".to_string(),
        "/RL".to_string(),
        "HIGHEST".to_string(),
        "/F".to_string(),
    ]
}

/// 注册/刷新提权计划任务（必须在提权进程里调用）。
pub fn register_task(exe: &Path) -> Result<(), String> {
    let exe_text = exe.to_string_lossy().to_string();
    let args = build_task_create_args(&exe_text);
    run_command("schtasks.exe", &args)
        .map(|_| {
            logs::log(format!(
                "[elevation] 已注册计划任务 {ELEVATED_TASK_NAME} -> {exe_text}"
            ))
        })
        .map_err(|error| {
            logs::log(format!("[elevation] 注册计划任务失败：{error}"));
            error
        })
}

/// 查询计划任务 XML（用于核对任务里的 exe 路径）。
pub fn query_task_xml() -> Option<String> {
    let args = [
        "/Query".to_string(),
        "/TN".to_string(),
        ELEVATED_TASK_NAME.to_string(),
        "/XML".to_string(),
    ];
    run_command("schtasks.exe", &args).ok()
}

/// 从 schtasks XML 提取 `<Command>`。
pub fn parse_task_command(xml: &str) -> Option<String> {
    let start = xml.find("<Command>")? + "<Command>".len();
    let end = xml[start..].find("</Command>")? + start;
    let command = xml[start..end].trim();
    if command.is_empty() {
        None
    } else {
        Some(command.replace("&quot;", "\""))
    }
}

/// 计划任务是否已注册，且指向指定 exe（防便携版/旧路径残留把正式版拉错）。
pub fn task_matches(exe: &Path) -> bool {
    let Some(xml) = query_task_xml() else {
        return false;
    };
    let Some(command) = parse_task_command(&xml) else {
        return false;
    };
    let expected = exe.to_string_lossy().to_string();
    command.eq_ignore_ascii_case(&expected)
}

/// 静默运行计划任务（普通权限即可；任务本身 HIGHEST）。
pub fn run_task() -> Result<(), String> {
    let args = [
        "/Run".to_string(),
        "/TN".to_string(),
        ELEVATED_TASK_NAME.to_string(),
    ];
    run_command("schtasks.exe", &args)
        .map(|_| {
            logs::log("[elevation] schtasks /Run 静默提权");
        })
        .map_err(|error| {
            logs::log(format!("[elevation] 运行计划任务失败：{error}"));
            error
        })
}

/// 删除计划任务（卸载/回滚脚本也可直接调 schtasks）。
pub fn delete_task() -> Result<(), String> {
    let args = [
        "/Delete".to_string(),
        "/TN".to_string(),
        ELEVATED_TASK_NAME.to_string(),
        "/F".to_string(),
    ];
    run_command("schtasks.exe", &args).map(|_| ())
}

fn attempt_file() -> PathBuf {
    crate::settings_store::ui_data_root().join(ELEVATION_ATTEMPT_FILE)
}

/// 读最近一次提权尝试时间（Unix 毫秒）。
pub fn last_attempt_unix_ms() -> Option<u64> {
    let text = std::fs::read_to_string(attempt_file()).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    value.get("lastAttemptUnixMs")?.as_u64()
}

/// 记录一次提权尝试（循环保护用）。
pub fn record_attempt(now_unix_ms: u64) {
    let path = attempt_file();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = serde_json::json!({
        "lastAttemptUnixMs": now_unix_ms,
        "pid": std::process::id(),
        "elevated": is_elevated(),
    });
    let _ = std::fs::write(path, payload.to_string());
}

/// 循环保护判定：距上次尝试是否已超过窗口期。
pub fn attempt_allowed(last_attempt: Option<u64>, now_unix_ms: u64) -> bool {
    match last_attempt {
        Some(last) => now_unix_ms.saturating_sub(last) >= ELEVATION_RETRY_WINDOW_MS,
        None => true,
    }
}

/// 启动时尝试"静默提权"（普通实例）：仅在任务存在且指向当前 exe 时触发。
///
/// 返回 true 表示已把启动权交给提权实例（调用方应尽快退出）。
pub fn try_silent_elevate_on_start(exe: &Path) -> bool {
    if is_elevated() || is_elevated_restart() {
        return false;
    }
    if !task_matches(exe) {
        return false;
    }
    let now = rp_core::now_unix_ms();
    if !attempt_allowed(last_attempt_unix_ms(), now) {
        logs::log("[elevation] 5 分钟内已尝试过提权，跳过（循环保护）");
        return false;
    }
    record_attempt(now);
    match run_task() {
        Ok(()) => {
            logs::log("[elevation] 已通过计划任务静默提权，等待新实例接管");
            true
        }
        Err(_) => false,
    }
}

/// 提权实例启动时注册/刷新计划任务。
pub fn ensure_task_on_elevated_start() {
    if !is_elevated() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !task_matches(&exe) {
        let _ = register_task(&exe);
    }
}

/// 带重试的单实例锁（提权实例等待旧实例优雅退出，最多 timeout）。
pub fn acquire_instance_lock_with_retry(timeout: Duration) -> Result<InstanceLock, LockError> {
    let deadline = Instant::now() + timeout;
    loop {
        match single_instance::acquire() {
            Ok(lock) => return Ok(lock),
            Err(LockError::AlreadyRunning(pid)) => {
                if Instant::now() >= deadline {
                    logs::log(format!(
                        "[elevation] 等待旧实例退出超时（pid={pid}），放弃重试"
                    ));
                    return Err(LockError::AlreadyRunning(pid));
                }
                std::thread::sleep(INSTANCE_RETRY_INTERVAL);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quote_argument_matches_windows_rules() {
        assert_eq!(quote_argument("--elevated-restart"), "--elevated-restart");
        assert_eq!(quote_argument(""), "\"\"");
        assert_eq!(quote_argument("a b"), "\"a b\"");
        assert_eq!(quote_argument("a\"b"), "\"a\\\"b\"");
        assert_eq!(
            quote_argument("C:\\Path\\RankPeek.exe"),
            "C:\\Path\\RankPeek.exe"
        );
    }

    #[test]
    fn task_create_args_include_restart_and_highest() {
        let args = build_task_create_args("C:\\Apps\\RankPeek.exe");
        let joined = args.join(" ");
        assert!(joined.contains("/Create"));
        assert!(joined.contains(ELEVATED_TASK_NAME));
        assert!(joined.contains(ELEVATED_RESTART_ARG));
        assert!(joined.contains("/RL HIGHEST"));
        assert_eq!(args.last().map(String::as_str), Some("/F"));
    }

    #[test]
    fn parse_task_command_extracts_exe() {
        let xml = "<Task><Actions><Exec><Command>C:\\Apps\\RankPeek.exe</Command></Exec></Actions></Task>";
        assert_eq!(
            parse_task_command(xml).as_deref(),
            Some("C:\\Apps\\RankPeek.exe")
        );
        assert_eq!(parse_task_command("<Task/>"), None);
    }

    #[test]
    fn attempt_loop_protection() {
        assert!(attempt_allowed(None, 1_000_000));
        assert!(!attempt_allowed(Some(1_000_000), 1_000_100));
        assert!(attempt_allowed(
            Some(1_000_000),
            1_000_000 + ELEVATION_RETRY_WINDOW_MS
        ));
    }

    #[test]
    fn shell_execute_error_messages() {
        assert!(shell_execute_error(5).contains("access-denied"));
        assert_eq!(shell_execute_error(2), "exe-not-found");
    }
}
