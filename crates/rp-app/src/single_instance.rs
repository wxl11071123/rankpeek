//! Hold the lock file open with exclusive write access. No executable-name test.
use std::io::Write;
use std::path::{Path, PathBuf};
// File ownership is authoritative across executable renames.

/// 锁文件名。
pub const LOCK_FILE: &str = "rankpeek.lock";

/// 获取锁失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockError {
    /// 已有实例在运行（含 PID；PID 未知时为 0）。
    AlreadyRunning(u32),
    /// 文件系统错误（不阻塞启动，调用方可以选择继续）。
    Io(String),
}

impl std::fmt::Display for LockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning(pid) => write!(f, "RankPeek 已在运行（PID {pid}）"),
            Self::Io(message) => write!(f, "单实例锁不可用: {message}"),
        }
    }
}

/// 持有的实例锁；Drop 时删除锁文件。
#[derive(Debug)]
pub struct InstanceLock {
    path: PathBuf,
    handle: Option<std::fs::File>,
}
impl Drop for InstanceLock {
    fn drop(&mut self) {
        drop(self.handle.take());
        // A newly acquired Windows handle denies deletion.
        #[cfg(windows)]
        let _ = std::fs::remove_file(&self.path);
    }
}
pub fn acquire() -> Result<InstanceLock, LockError> {
    if crate::storage_bootstrap::is_portable() {
        let base = crate::portable_session::base();
        crate::portable_session::fs_root(&base).map_err(|e| LockError::Io(e.to_string()))?;
        acquire_at(&base)
    } else {
        acquire_at(&crate::settings_store::ui_data_root())
    }
}
pub fn acquire_at(dir: &Path) -> Result<InstanceLock, LockError> {
    let io = |e: std::io::Error| LockError::Io(e.to_string());
    std::fs::create_dir_all(dir).map_err(io)?;
    let path = dir.join(LOCK_FILE);
    let busy = || LockError::AlreadyRunning(read_pid(&path).unwrap_or(0));
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(false);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1);
    }
    let mut file = opts.open(&path).map_err(|e| {
        if cfg!(windows) && e.raw_os_error() == Some(32) {
            busy()
        } else {
            io(e)
        }
    })?;
    #[cfg(not(windows))]
    file.try_lock().map_err(|_| busy())?;
    file.set_len(0).map_err(io)?;
    write!(file, "{}", std::process::id()).map_err(io)?;
    Ok(InstanceLock {
        path,
        handle: Some(file),
    })
}
pub fn read_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse()
        .ok()
        .filter(|id| *id > 0)
}
pub fn startup_error() {
    #[cfg(windows)]
    {
        let msg: Vec<u16> =
            "RankPeek 无法创建本地数据目录或启动锁。请确认临时目录可写、空间充足，再重新启动。\0"
                .encode_utf16()
                .collect();
        let title: Vec<u16> = "RankPeek\0".encode_utf16().collect();
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                msg.as_ptr(),
                title.as_ptr(),
                16,
            );
        }
    }
}
/// 窗口候选角色：托盘隐藏消息窗、启动画面、主窗口、其它。
#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowRole {
    Tray,
    Main,
    Other,
}

#[cfg(windows)]
fn classify_window(
    class_name: &str,
    title: &str,
    width: i32,
    height: i32,
    iconic: bool,
) -> WindowRole {
    if class_name == "RankPeekTrayWindow" {
        return WindowRole::Tray;
    }
    // 最小化主窗的 GetWindowRect 会变成 160x28 的图标矩形（-32000）；必须以 IsIconic 识别为主窗，
    if title == "RankPeek" && (iconic || (width >= 800 && height >= 500)) {
        return WindowRole::Main;
    }
    WindowRole::Other
}

/// 第二实例的聚焦目标选择（纯逻辑，单测）：
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct FocusCandidates {
    visible_main: isize,
    hidden_main: isize,
}

#[cfg(windows)]
fn pick_focus_target(candidates: FocusCandidates) -> Option<isize> {
    if candidates.visible_main != 0 {
        Some(candidates.visible_main)
    } else if candidates.hidden_main != 0 {
        Some(candidates.hidden_main)
    } else {
        None
    }
}

/// 第二次启动：静默聚焦已有窗口（旧版单实例行为；不弹窗、不显示 PID）。
/// - 主窗可见：还原（最小化）并前置；
/// - 隐藏到托盘：找到隐藏主窗并 Show/激活（旧版 showMainWindow 行为）。
#[cfg(windows)]
pub fn show_already_running(pid: u32) {
    match focus_window_of_process(pid) {
        Some(()) => crate::logs::log(format!(
            "[single-instance] 已有实例 PID {pid}，已静默聚焦现有窗口"
        )),
        None => crate::logs::log(format!(
            "[single-instance] 已有实例 PID {pid}，未找到主窗/托盘窗口，静默退出"
        )),
    }
}

/// 枚举目标进程顶层窗口并聚焦：可见主窗 > 隐藏主窗（托盘）。
#[cfg(windows)]
fn focus_window_of_process(pid: u32) -> Option<()> {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};

    type Hwnd = *mut c_void;
    type Bool = i32;

    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    extern "system" {
        fn EnumWindows(
            callback: Option<unsafe extern "system" fn(Hwnd, isize) -> Bool>,
            lparam: isize,
        ) -> Bool;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: Hwnd) -> Bool;
        fn GetClassNameW(hwnd: Hwnd, buffer: *mut u16, len: i32) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buffer: *mut u16, len: i32) -> i32;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> Bool;
        fn IsIconic(hwnd: Hwnd) -> Bool;
    }

    static VISIBLE_MAIN: AtomicIsize = AtomicIsize::new(0);
    static HIDDEN_MAIN: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn enum_proc(hwnd: Hwnd, lparam: isize) -> Bool {
        let wanted = lparam as u32;
        let mut owner = 0u32;
        // SAFETY: hwnd 由 EnumWindows 传入；owner 指向栈上 u32。
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut owner);
        }
        if owner != wanted {
            return 1;
        }
        let mut class_buffer = [0u16; 64];
        let class_len =
            unsafe { GetClassNameW(hwnd, class_buffer.as_mut_ptr(), class_buffer.len() as i32) };
        let class_name = if class_len > 0 {
            String::from_utf16_lossy(&class_buffer[..class_len as usize])
        } else {
            String::new()
        };
        let mut title_buffer = [0u16; 128];
        let title_len =
            unsafe { GetWindowTextW(hwnd, title_buffer.as_mut_ptr(), title_buffer.len() as i32) };
        let title = if title_len > 0 {
            String::from_utf16_lossy(&title_buffer[..title_len as usize])
        } else {
            String::new()
        };
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        let has_rect = unsafe { GetWindowRect(hwnd, &mut rect) } != 0;
        let (width, height) = if has_rect {
            (rect.right - rect.left, rect.bottom - rect.top)
        } else {
            (0, 0)
        };
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        let iconic = unsafe { IsIconic(hwnd) } != 0;
        match classify_window(&class_name, &title, width, height, iconic) {
            WindowRole::Main if visible => {
                VISIBLE_MAIN.store(hwnd as isize, Ordering::SeqCst);
            }
            WindowRole::Main => {
                if HIDDEN_MAIN.load(Ordering::SeqCst) == 0 {
                    HIDDEN_MAIN.store(hwnd as isize, Ordering::SeqCst);
                }
            }
            _ => {}
        }
        1
    }

    if pid == 0 {
        return None;
    }
    VISIBLE_MAIN.store(0, Ordering::SeqCst);
    HIDDEN_MAIN.store(0, Ordering::SeqCst);
    // SAFETY: 回调签名与 Win32 一致，lparam 携带目标 PID；仅枚举当前桌面顶层窗口。
    unsafe {
        EnumWindows(Some(enum_proc), pid as isize);
    }
    let target = pick_focus_target(FocusCandidates {
        visible_main: VISIBLE_MAIN.load(Ordering::SeqCst),
        hidden_main: HIDDEN_MAIN.load(Ordering::SeqCst),
    })?;
    if target == 0 {
        return None;
    }
    // 隐藏主窗（托盘）也交给统一激活助手：ensure_visible 会 ShowWindow + 前置/还原。
    crate::window_chrome::activate_window(target, true);
    Some(())
}

/// 非 Windows：打印提示（无窗口可聚焦）。
#[cfg(not(windows))]
pub fn show_already_running(pid: u32) {
    eprintln!("RankPeek 已在运行（PID {pid}），请使用已打开的窗口。");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rp-app-single-instance-{tag}-{}-{}",
            std::process::id(),
            rp_core::now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn second_instance_is_rejected_and_release_allows_reacquire() {
        let dir = temp_dir("exclusive");
        let first = acquire_at(&dir).expect("first lock");
        assert!(dir.join(LOCK_FILE).is_file());
        assert_eq!(read_pid(&dir.join(LOCK_FILE)), Some(std::process::id()));
        match acquire_at(&dir) {
            Err(LockError::AlreadyRunning(pid)) => assert_eq!(pid, std::process::id()),
            other => panic!("第二个实例应被拒绝: {other:?}"),
        }
        drop(first);
        #[cfg(windows)]
        assert!(!dir.join(LOCK_FILE).exists(), "Drop 应删除锁文件");
        let again = acquire_at(&dir).expect("reacquire after release");
        drop(again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_lock_with_dead_pid_is_replaced() {
        let dir = temp_dir("stale");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(LOCK_FILE), "999999").expect("write stale lock");
        let lock = acquire_at(&dir).expect("stale lock should be replaced");
        assert_eq!(read_pid(&dir.join(LOCK_FILE)), Some(std::process::id()));
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_lock_is_replaced() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join(LOCK_FILE), "not-a-pid").expect("write corrupt lock");
        let lock = acquire_at(&dir).expect("corrupt lock should be replaced");
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn main_windows_are_classified_by_title_class_and_size() {
        assert_eq!(
            classify_window("Chrome_WidgetWin_1", "RankPeek", 1505, 1198, false),
            WindowRole::Main
        );
        // 最小化主窗：GetWindowRect 变成 160x28 图标矩形，仍须识别为 Main。
        assert_eq!(
            classify_window("Chrome_WidgetWin_1", "RankPeek", 160, 28, true),
            WindowRole::Main
        );
        assert_eq!(
            classify_window("RankPeekSplashWindow", "RankPeek", 480, 520, false),
            WindowRole::Other
        );
        assert_eq!(
            classify_window("RankPeekTrayWindow", "RankPeekTrayWindow", 0, 0, false),
            WindowRole::Tray
        );
        assert_eq!(
            classify_window("Other", "RankPeek", 400, 300, false),
            WindowRole::Other
        );
        assert_eq!(
            classify_window("Other", "NotRankPeek", 1200, 800, false),
            WindowRole::Other
        );
    }

    #[cfg(windows)]
    #[test]
    fn focus_target_prefers_visible_main_then_hidden_tray_main() {
        let all = FocusCandidates {
            visible_main: 11,
            hidden_main: 33,
        };
        assert_eq!(pick_focus_target(all), Some(11));
        let tray_hidden = FocusCandidates {
            visible_main: 0,
            hidden_main: 33,
        };
        assert_eq!(
            pick_focus_target(tray_hidden),
            Some(33),
            "托盘隐藏时二次启动应唤醒主窗"
        );
        assert_eq!(pick_focus_target(FocusCandidates::default()), None);
    }
}
