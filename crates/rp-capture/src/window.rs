//! 窗口枚举与定位（只读）：按标题 / 进程名 / HWND 找本地窗口。
//!
//! 只调用 `EnumWindows` / `GetWindowTextW` / `QueryFullProcessImageNameW` 等只读 API，
//! 不打开目标进程内存、不注入、不发消息。
//!
//! 坐标约定：全部是**物理像素**（进程需为 Per-Monitor-V2 DPI aware，
//! 见 [`ensure_dpi_awareness`]）。`bounds` 使用 DWM `DWMWA_EXTENDED_FRAME_BOUNDS`
//! （即窗口在屏幕上实际可见的矩形，不含不可见的调整边框）。

use std::ffi::c_void;
use std::mem::size_of;

use rp_core::capture::ScreenRegion;
use serde::Serialize;
use windows::core::{Owned, BOOL, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, TRUE};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetClientRect, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, GWL_EXSTYLE, GWL_STYLE, WS_CHILD, WS_EX_TOOLWINDOW,
};
use windows_capture::window::Window as WgcWindow;

use crate::error::CaptureError;

/// 窗口查询条件；所有字段为 `None` 时匹配任意可抓取窗口（不推荐）。
#[derive(Debug, Clone, Default)]
pub struct WindowQuery {
    /// 精确 HWND（十进制/十六进制由调用方转换）。
    pub hwnd: Option<isize>,
    /// 标题包含的子串（不区分大小写）。
    pub title_contains: Option<String>,
    /// 进程名（如 `notepad.exe`，不区分大小写；可省略 `.exe`）。
    pub process_name: Option<String>,
}

impl WindowQuery {
    /// 按标题子串查询。
    pub fn by_title(title: impl Into<String>) -> Self {
        Self {
            title_contains: Some(title.into()),
            ..Self::default()
        }
    }

    /// 按进程名查询。
    pub fn by_process(process: impl Into<String>) -> Self {
        Self {
            process_name: Some(process.into()),
            ..Self::default()
        }
    }

    /// 按 HWND 查询。
    pub const fn by_hwnd(hwnd: isize) -> Self {
        Self {
            hwnd: Some(hwnd),
            title_contains: None,
            process_name: None,
        }
    }

    /// 返回查询条件的人类可读描述（用于错误信息）。
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(hwnd) = self.hwnd {
            parts.push(format!("hwnd=0x{hwnd:X}"));
        }
        if let Some(title) = &self.title_contains {
            parts.push(format!("title~\"{title}\""));
        }
        if let Some(process) = &self.process_name {
            parts.push(format!("process=\"{process}\""));
        }
        if parts.is_empty() {
            "<任意窗口>".to_string()
        } else {
            parts.join(" ")
        }
    }
}

/// 一个可抓取的顶层窗口。所有坐标均为物理像素。
#[derive(Debug, Clone, Serialize)]
pub struct WindowInfo {
    /// 窗口句柄（`HWND` 的数值）。
    pub hwnd: isize,
    /// 窗口标题。
    pub title: String,
    /// 窗口类名（诊断用，例如 `Notepad`）。
    pub class_name: String,
    /// 所属进程 ID。
    pub process_id: u32,
    /// 进程可执行文件名（小写，例如 `notepad.exe`；无权限时为空串）。
    pub process_name: String,
    /// 窗口在屏幕上的可见矩形（DWM 扩展帧边界）。
    pub bounds: ScreenRegion,
    /// 客户区左上角的屏幕坐标。
    pub client_origin: (i32, i32),
    /// 客户区宽（物理像素）。
    pub client_width: u32,
    /// 客户区高（物理像素）。
    pub client_height: u32,
    /// 窗口 DPI（96 = 100% 缩放）。
    pub dpi: u32,
    /// 是否可见。
    pub visible: bool,
    /// 是否最小化（最小化窗口 WGC 抓到黑屏，拒绝启动）。
    pub minimized: bool,
    /// 是否前台窗口。
    pub foreground: bool,
}

impl WindowInfo {
    /// 构造 WGC 捕获目标。
    #[must_use]
    pub fn capture_window(&self) -> WgcWindow {
        WgcWindow::from_raw_hwnd(self.hwnd as *mut c_void)
    }

    /// 抓屏帧左上角对应的屏幕物理像素坐标。
    ///
    /// 经验规则（见 docs/research/capture-notes.md）：窗口捕获的帧尺寸等于
    /// DWM 扩展帧边界时，原点就是 `bounds` 左上角；若系统只给客户区尺寸，
    /// 原点则是客户区左上角。用实际帧尺寸自动判断。
    #[must_use]
    pub fn capture_origin(&self, frame_width: u32, frame_height: u32) -> (i32, i32) {
        if frame_width == self.client_width && frame_height == self.client_height {
            self.client_origin
        } else {
            (self.bounds.x, self.bounds.y)
        }
    }

    /// 标题是否包含子串（不区分大小写）。
    #[must_use]
    pub fn title_matches(&self, needle: &str) -> bool {
        self.title.to_lowercase().contains(&needle.to_lowercase())
    }

    /// 进程名是否匹配（不区分大小写；可省略 `.exe`）。
    #[must_use]
    pub fn process_matches(&self, needle: &str) -> bool {
        if self.process_name.is_empty() {
            return false;
        }
        let needle = needle.to_ascii_lowercase();
        let process = &self.process_name;
        process == &needle
            || process
                .strip_suffix(".exe")
                .is_some_and(|stem| stem == needle)
            || (needle.ends_with(".exe") && process == needle.trim_end_matches(".exe"))
    }

    /// 匹配查询条件。
    #[must_use]
    pub fn matches(&self, query: &WindowQuery) -> bool {
        if let Some(hwnd) = query.hwnd {
            if self.hwnd != hwnd {
                return false;
            }
        }
        if let Some(title) = &query.title_contains {
            if !self.title_matches(title) {
                return false;
            }
        }
        if let Some(process) = &query.process_name {
            if !self.process_matches(process) {
                return false;
            }
        }
        true
    }
}

/// 把当前进程设为 Per-Monitor-V2 DPI aware，保证窗口坐标是物理像素。
///
/// 若进程已设置过 DPI awareness（例如宿主已设置），返回 `Err`，可忽略。
pub fn ensure_dpi_awareness() -> Result<(), CaptureError> {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .map_err(|err| CaptureError::win32("SetProcessDpiAwarenessContext", &err))
}

/// 枚举当前会话里所有可抓取的顶层窗口（按 Z 序，前台优先）。
pub fn enumerate_windows() -> Result<Vec<WindowInfo>, CaptureError> {
    let mut windows: Vec<WindowInfo> = Vec::new();
    let ptr = &mut windows as *mut Vec<WindowInfo> as isize;
    unsafe { EnumWindows(Some(enum_windows_callback), LPARAM(ptr)) }
        .map_err(|err| CaptureError::Enumeration(err.to_string()))?;
    Ok(windows)
}

/// 窗口几何快照（不含标题/进程名，刷新成本低，适合浮窗高频刷新）。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct WindowGeometry {
    /// 窗口在屏幕上的可见矩形（DWM 扩展帧边界，物理像素）。
    pub bounds: ScreenRegion,
    /// 客户区左上角屏幕坐标。
    pub client_origin: (i32, i32),
    /// 客户区宽（物理像素）。
    pub client_width: u32,
    /// 客户区高（物理像素）。
    pub client_height: u32,
    /// 窗口 DPI（96 = 100%）。
    pub dpi: u32,
}

/// 读取窗口几何信息（DWM 边界/客户区/DPI），比 [`window_info_by_hwnd`] 少做
/// 标题/类名/进程名查询，适合浮窗按帧刷新定位。窗口不存在时返回 `None`。
#[must_use]
pub fn window_geometry(hwnd: isize) -> Option<WindowGeometry> {
    if !is_window_alive(hwnd) {
        return None;
    }
    let hwnd = HWND(hwnd as *mut c_void);
    let bounds = unsafe { window_bounds(hwnd) }?;
    let (client_origin, client_width, client_height) = unsafe { client_geometry(hwnd) };
    Some(WindowGeometry {
        bounds,
        client_origin,
        client_width,
        client_height,
        dpi: unsafe { GetDpiForWindow(hwnd) },
    })
}

/// 判断窗口句柄是否仍指向一个存在的窗口（只读）。
///
/// 目标进程退出或窗口销毁后返回 `false`；抓屏会话可据此清理并上报。
#[must_use]
pub fn is_window_alive(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe { IsWindow(Some(HWND(hwnd as *mut c_void))).as_bool() }
}

/// 按 HWND 读取窗口的最新信息（标题/类名/DWM 边界/客户区/DPI）。
///
/// 浮窗工位在目标窗口移动/缩放后可用它刷新坐标；窗口已销毁时返回 `InvalidWindow`。
pub fn window_info_by_hwnd(hwnd: isize) -> Result<WindowInfo, CaptureError> {
    if hwnd == 0 {
        return Err(CaptureError::InvalidWindow("hwnd=0".to_string()));
    }
    unsafe { window_info(HWND(hwnd as *mut c_void)) }.ok_or_else(|| {
        CaptureError::InvalidWindow(format!("窗口不存在或不可见（hwnd=0x{hwnd:X}）"))
    })
}

/// 按条件找第一个匹配的窗口。
pub fn find_window(query: &WindowQuery) -> Result<WindowInfo, CaptureError> {
    let windows = enumerate_windows()?;
    windows
        .into_iter()
        .find(|window| window.matches(query))
        .ok_or_else(|| CaptureError::WindowNotFound(query.describe()))
}

unsafe extern "system" fn enum_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(lparam.0 as *mut Vec<WindowInfo>) };
    if let Some(info) = unsafe { window_info(hwnd) } {
        windows.push(info);
    }
    TRUE
}

unsafe fn window_info(hwnd: HWND) -> Option<WindowInfo> {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return None;
    }
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    if style & (WS_CHILD.0 as isize) != 0 || ex_style & (WS_EX_TOOLWINDOW.0 as isize) != 0 {
        return None;
    }
    if unsafe { is_cloaked(hwnd) } {
        return None;
    }

    let mut process_id = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
    if process_id == 0 {
        return None;
    }
    let bounds = unsafe { window_bounds(hwnd) }?;
    if bounds.is_empty() {
        return None;
    }
    let (client_origin, client_width, client_height) = unsafe { client_geometry(hwnd) };
    Some(WindowInfo {
        hwnd: hwnd.0 as isize,
        title: unsafe { window_title(hwnd) },
        class_name: unsafe { window_class(hwnd) },
        process_id,
        process_name: process_name(process_id),
        bounds,
        client_origin,
        client_width,
        client_height,
        dpi: unsafe { GetDpiForWindow(hwnd) },
        visible: true,
        minimized: unsafe { IsIconic(hwnd) }.as_bool(),
        foreground: unsafe { GetForegroundWindow() } == hwnd,
    })
}

unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            size_of::<u32>() as u32,
        )
    }
    .is_ok();
    ok && cloaked != 0
}

unsafe fn window_title(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe fn window_class(hwnd: HWND) -> String {
    let mut buf = vec![0u16; 256];
    let copied = unsafe { GetClassNameW(hwnd, &mut buf) };
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..copied as usize])
}

unsafe fn window_bounds(hwnd: HWND) -> Option<ScreenRegion> {
    let mut rect = RECT::default();
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut rect as *mut RECT as *mut c_void,
            size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !dwm_ok || rect.right <= rect.left || rect.bottom <= rect.top {
        rect = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut rect) }.ok()?;
    }
    let width = (rect.right - rect.left).max(0) as u32;
    let height = (rect.bottom - rect.top).max(0) as u32;
    Some(ScreenRegion::new(rect.left, rect.top, width, height))
}

unsafe fn client_geometry(hwnd: HWND) -> ((i32, i32), u32, u32) {
    let mut rect = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rect) }.is_err() {
        return ((0, 0), 0, 0);
    }
    let mut origin = POINT { x: 0, y: 0 };
    let _ = unsafe { ClientToScreen(hwnd, &mut origin) };
    (
        (origin.x, origin.y),
        (rect.right - rect.left).max(0) as u32,
        (rect.bottom - rect.top).max(0) as u32,
    )
}

/// Lowercase executable name only. An inaccessible process yields an empty string.
pub fn process_name(process_id: u32) -> String {
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) })
    else {
        return String::new();
    };
    let handle = unsafe { Owned::new(handle) };
    let mut buf = vec![0u16; 1024];
    let mut size = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(
            *handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
    }
    .is_ok();
    if !ok || size == 0 {
        return String::new();
    }
    let path = String::from_utf16_lossy(&buf[..size as usize]);
    path.rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

// HWND values are reused by the desktop. Own the window instead of guessing
// that a particular nonzero handle is unassigned on the test machine.
#[cfg(test)]
pub(crate) fn destroyed_test_hwnd() -> isize {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};
    // SAFETY: system window class, message-only parent, same-thread destruction.
    unsafe {
        let hwnd = CreateWindowExW(
            Default::default(),
            w!("STATIC"),
            w!(""),
            Default::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )
        .expect("create test window");
        let id = hwnd.0 as isize;
        assert!(is_window_alive(id));
        DestroyWindow(hwnd).expect("destroy test window");
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(process_name: &str, title: &str) -> WindowInfo {
        WindowInfo {
            hwnd: 0x1234,
            title: title.to_string(),
            class_name: "Notepad".to_string(),
            process_id: 42,
            process_name: process_name.to_string(),
            bounds: ScreenRegion::new(100, 200, 800, 600),
            client_origin: (108, 262),
            client_width: 784,
            client_height: 530,
            dpi: 96,
            visible: true,
            minimized: false,
            foreground: true,
        }
    }

    #[test]
    fn title_matching_is_case_insensitive() {
        let window = sample("notepad.exe", "无标题 - 记事本");
        assert!(window.title_matches("记事本"));
        assert!(window.title_matches("无标题"));
        assert!(!window.title_matches("chrome"));
    }

    #[test]
    fn process_matching_accepts_with_and_without_exe() {
        let window = sample("notepad.exe", "x");
        assert!(window.process_matches("notepad.exe"));
        assert!(window.process_matches("notepad"));
        assert!(window.process_matches("NOTEPAD"));
        assert!(!window.process_matches("explorer.exe"));
    }

    #[test]
    fn query_matches_combined_conditions() {
        let window = sample("notepad.exe", "hello world");
        assert!(window.matches(&WindowQuery::by_title("world")));
        assert!(window.matches(&WindowQuery::by_process("notepad")));
        let mut query = WindowQuery::by_title("world");
        query.process_name = Some("notepad.exe".to_string());
        assert!(window.matches(&query));
        query.process_name = Some("other.exe".to_string());
        assert!(!window.matches(&query));
    }

    #[test]
    fn zero_hwnd_is_not_alive() {
        assert!(!is_window_alive(0));
    }

    #[test]
    fn window_geometry_invalid_hwnd_is_none() {
        assert!(window_geometry(0).is_none());
        assert!(window_geometry(destroyed_test_hwnd()).is_none());
    }

    #[test]
    fn window_info_by_invalid_hwnd_errors() {
        assert!(matches!(
            window_info_by_hwnd(0),
            Err(CaptureError::InvalidWindow(_))
        ));
        assert!(matches!(
            window_info_by_hwnd(destroyed_test_hwnd()),
            Err(CaptureError::InvalidWindow(_))
        ));
    }

    #[test]
    fn capture_origin_uses_client_when_sizes_match() {
        let window = sample("notepad.exe", "x");
        assert_eq!(window.capture_origin(784, 530), (108, 262));
        assert_eq!(window.capture_origin(800, 600), (100, 200));
    }
}
