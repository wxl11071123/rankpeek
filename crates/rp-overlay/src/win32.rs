//! 最小 Win32 FFI 封装。
//!
//! 为什么手写 FFI 而不是引入 windows/windows-sys：
//! - overlay 只需要约 25 个 user32/gdi32/kernel32/psapi 函数，手写声明编译开销最小；
//! - 避免与 winit/eframe 依赖树里的 windows-sys 版本/feature 产生耦合；
//! - 所有 `unsafe` 都集中在本模块，其余模块只调用安全封装。
//!
//! 所有调用都假定当前进程是 Per-Monitor DPI aware（winit 在创建事件循环时会
//! 调用 SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)，见 docs/research/overlay-notes.md）。

#![allow(non_snake_case, non_camel_case_types, clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;

/// 窗口句柄。
pub type HWND = *mut c_void;
/// 显示器句柄。
pub type HMONITOR = *mut c_void;
/// 进程/通用句柄。
pub type HANDLE = *mut c_void;
/// 模块实例句柄。
pub type HINSTANCE = *mut c_void;
/// Win32 BOOL。
pub type BOOL = i32;
/// Win32 DWORD。
pub type DWORD = u32;

/// Win32 RECT。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RECT {
    /// 左边界（物理像素，含）。
    pub left: i32,
    /// 上边界（物理像素，含）。
    pub top: i32,
    /// 右边界（物理像素，不含）。
    pub right: i32,
    /// 下边界（物理像素，不含）。
    pub bottom: i32,
}

impl RECT {
    /// 宽度。
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    /// 高度。
    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

/// Win32 POINT。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct POINT {
    /// 横坐标。
    pub x: i32,
    /// 纵坐标。
    pub y: i32,
}

/// MONITORINFO（cbSize 由 Default 填好）。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MONITORINFO {
    /// 结构体大小，必须为 size_of::<MONITORINFO>()。
    pub cbSize: u32,
    /// 显示器全矩形。
    pub rcMonitor: RECT,
    /// 显示器工作区矩形（去掉任务栏）。
    pub rcWork: RECT,
    /// 显示器标志位（MONITORINFOF_PRIMARY）。
    pub dwFlags: u32,
}

impl Default for MONITORINFO {
    fn default() -> Self {
        Self {
            cbSize: std::mem::size_of::<Self>() as u32,
            rcMonitor: RECT::default(),
            rcWork: RECT::default(),
            dwFlags: 0,
        }
    }
}

/// PROCESS_MEMORY_COUNTERS（只取前几个字段，足够观测工作集）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct PROCESS_MEMORY_COUNTERS {
    /// 结构体大小。
    pub cb: u32,
    /// 缺页次数。
    pub PageFaultCount: u32,
    /// 峰值工作集（字节）。
    pub PeakWorkingSetSize: usize,
    /// 当前工作集（字节）。
    pub WorkingSetSize: usize,
    /// 分页池峰值。
    pub QuotaPeakPagedPoolUsage: usize,
    /// 分页池当前值。
    pub QuotaPagedPoolUsage: usize,
    /// 非分页池峰值。
    pub QuotaPeakNonPagedPoolUsage: usize,
    /// 非分页池当前值。
    pub QuotaNonPagedPoolUsage: usize,
    /// 页面文件使用量。
    pub PagefileUsage: usize,
    /// 页面文件使用量峰值。
    pub PeakPagefileUsage: usize,
}

// ---------------------------------------------------------------------------
// 常量（只抄本工位用到的）
// ---------------------------------------------------------------------------

/// GetWindowLongW 的扩展样式索引。
pub const GWL_EXSTYLE: i32 = -20;
/// GetWindowLongW 的普通样式索引。
pub const GWL_STYLE: i32 = -16;

/// 扩展样式：命中测试穿透（配合 SetWindowPos/ShowWindow 实现点透）。
pub const WS_EX_TRANSPARENT: i32 = 0x0000_0020;
/// 扩展样式：工具窗口（不占任务栏、不进 Alt+Tab）。
pub const WS_EX_TOOLWINDOW: i32 = 0x0000_0080;
/// 扩展样式：置顶。
pub const WS_EX_TOPMOST: i32 = 0x0000_0008;
/// 扩展样式：分层窗口。
pub const WS_EX_LAYERED: i32 = 0x0008_0000;
/// 扩展样式：不抢焦点（点击/显示都不激活）。
pub const WS_EX_NOACTIVATE: i32 = 0x0800_0000;

/// SetWindowPos 的 HWND_TOPMOST。
pub const HWND_TOPMOST: isize = -1;
/// SetWindowPos 的 HWND_NOTOPMOST。
pub const HWND_NOTOPMOST: isize = -2;

/// SetWindowPos：不改变大小。
pub const SWP_NOSIZE: u32 = 0x0001;
/// SetWindowPos：不改变位置。
pub const SWP_NOMOVE: u32 = 0x0002;
/// SetWindowPos：不改变 Z 序。
pub const SWP_NOZORDER: u32 = 0x0004;
/// SetWindowPos：不激活窗口。
pub const SWP_NOACTIVATE: u32 = 0x0010;
/// SetWindowPos：强制重算非客户区。
pub const SWP_FRAMECHANGED: u32 = 0x0020;
/// SetWindowPos：显示窗口。
pub const SWP_SHOWWINDOW: u32 = 0x0040;
/// SetWindowPos：隐藏窗口。
pub const SWP_HIDEWINDOW: u32 = 0x0080;
/// SetWindowPos：异步（跨线程调用时用）。
pub const SWP_ASYNCWINDOWPOS: u32 = 0x4000;

/// ShowWindow：隐藏。
pub const SW_HIDE: i32 = 0;
/// ShowWindow：显示但不激活。
pub const SW_SHOWNOACTIVATE: i32 = 4;
/// ShowWindow：显示并激活（overlay 不用）。
pub const SW_SHOW: i32 = 5;

/// MonitorFromWindow：最近的显示器。
pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
/// MONITORINFOF_PRIMARY。
pub const MONITORINFOF_PRIMARY: u32 = 1;

/// GetWindowLongPtrW / SetWindowLongPtrW：窗口过程指针索引。
pub const GWLP_WNDPROC: i32 = -4;

/// WM_NCHITTEST：命中测试消息。
pub const WM_NCHITTEST: u32 = 0x0084;
/// WM_MOUSEMOVE。
pub const WM_MOUSEMOVE: u32 = 0x0200;
/// WM_LBUTTONDOWN。
pub const WM_LBUTTONDOWN: u32 = 0x0201;
/// WM_LBUTTONUP。
pub const WM_LBUTTONUP: u32 = 0x0202;
/// HTTRANSPARENT：命中测试穿透（让鼠标消息落到下层窗口）。
pub const HTTRANSPARENT: isize = -1;

/// 虚拟键：TAB。
pub const VK_TAB: i32 = 0x09;
/// 虚拟键：ESC。
pub const VK_ESCAPE: i32 = 0x1B;
/// 虚拟键：F6。
pub const VK_F6: i32 = 0x75;
/// 虚拟键：F7。
pub const VK_F7: i32 = 0x76;
/// 虚拟键：F8。
pub const VK_F8: i32 = 0x77;
/// 虚拟键：F9。
pub const VK_F9: i32 = 0x78;
/// 虚拟键：F10。
pub const VK_F10: i32 = 0x79;
/// 虚拟键：F11。
pub const VK_F11: i32 = 0x7A;
/// 虚拟键：F12。
pub const VK_F12: i32 = 0x7B;

/// GetGuiResources：GDI 对象数。
pub const GR_GDIOBJECTS: u32 = 0;
/// GetGuiResources：USER 对象数。
pub const GR_USEROBJECTS: u32 = 1;

/// GetSystemMetrics：主屏宽（物理像素）。
pub const SM_CXSCREEN: i32 = 0;
/// GetSystemMetrics：主屏高（物理像素）。
pub const SM_CYSCREEN: i32 = 1;

/// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2。
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

/// WM_PAINT。
pub const WM_PAINT: u32 = 0x000F;
/// WM_DESTROY。
pub const WM_DESTROY: u32 = 0x0002;
/// WM_CLOSE。
pub const WM_CLOSE: u32 = 0x0010;
/// WM_TIMER。
pub const WM_TIMER: u32 = 0x0113;

/// 窗口样式：WS_OVERLAPPEDWINDOW。
pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
/// 窗口样式：WS_VISIBLE。
pub const WS_VISIBLE: u32 = 0x1000_0000;
/// CreateWindowExW：默认坐标。
pub const CW_USEDEFAULT: i32 = -2147483648;
/// 系统箭头光标资源 ID。
pub const IDC_ARROW: usize = 32512;
/// 背景色：COLOR_WINDOW（系统窗口底色）。
pub const COLOR_WINDOW_BRUSH: usize = 5;

/// 窗口过程类型。
pub type WNDPROC = Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>;

/// WNDCLASSW（RegisterClassW 入参）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct WNDCLASSW {
    /// 类样式。
    pub style: u32,
    /// 窗口过程。
    pub lpfnWndProc: WNDPROC,
    /// 类额外字节。
    pub cbClsExtra: i32,
    /// 窗口额外字节。
    pub cbWndExtra: i32,
    /// 模块句柄。
    pub hInstance: HINSTANCE,
    /// 图标。
    pub hIcon: usize,
    /// 光标。
    pub hCursor: usize,
    /// 背景刷。
    pub hbrBackground: usize,
    /// 菜单名。
    pub lpszMenuName: *const u16,
    /// 类名。
    pub lpszClassName: *const u16,
}

/// MSG（GetMessageW 出参）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct MSG {
    /// 目标窗口。
    pub hwnd: HWND,
    /// 消息号。
    pub message: u32,
    /// wParam。
    pub wParam: usize,
    /// lParam。
    pub lParam: isize,
    /// 时间戳。
    pub time: u32,
    /// 光标位置。
    pub pt: POINT,
}

/// mouse_event：左键按下。
pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
/// mouse_event：左键抬起。
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;

// ---------------------------------------------------------------------------
// FFI 声明
// ---------------------------------------------------------------------------

#[link(name = "user32")]
extern "system" {
    fn GetWindowLongW(hwnd: HWND, nindex: i32) -> i32;
    pub fn GetWindowLongPtrW(hwnd: HWND, nindex: i32) -> isize;
    pub fn SetWindowLongPtrW(hwnd: HWND, nindex: i32, value: isize) -> isize;
    pub fn CallWindowProcW(
        previous: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
        hwnd: HWND,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize;
    pub fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize;
    pub fn RegisterClassW(class: *const WNDCLASSW) -> u16;
    pub fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: HWND,
        menu: HWND,
        instance: HINSTANCE,
        param: *mut c_void,
    ) -> HWND;
    pub fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> BOOL;
    pub fn TranslateMessage(msg: *const MSG) -> BOOL;
    pub fn DispatchMessageW(msg: *const MSG) -> isize;
    pub fn PostQuitMessage(code: i32);
    pub fn PostMessageW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> BOOL;
    pub fn DestroyWindow(hwnd: HWND) -> BOOL;
    pub fn LoadCursorW(instance: HINSTANCE, cursor_name: usize) -> usize;
    pub fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    fn SetWindowLongW(hwnd: HWND, nindex: i32, value: i32) -> i32;
    fn SetWindowPos(
        hwnd: HWND,
        insert_after: HWND,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> BOOL;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL;
    fn IsWindow(hwnd: HWND) -> BOOL;
    fn IsWindowVisible(hwnd: HWND) -> BOOL;
    fn GetForegroundWindow() -> HWND;
    fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> BOOL;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn MonitorFromWindow(hwnd: HWND, flags: u32) -> HMONITOR;
    fn GetMonitorInfoW(hmon: HMONITOR, info: *mut MONITORINFO) -> BOOL;
    fn GetAsyncKeyState(vk: i32) -> i16;
    fn WindowFromPoint(pt: POINT) -> HWND;
    fn GetClassNameW(hwnd: HWND, buf: *mut u16, n: i32) -> i32;
    fn GetWindowTextW(hwnd: HWND, buf: *mut u16, n: i32) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn GetCursorPos(pt: *mut POINT) -> BOOL;
    fn SetCursorPos(x: i32, y: i32) -> BOOL;
    fn mouse_event(flags: u32, dx: u32, dy: u32, data: u32, extra: usize);
    fn SetProcessDpiAwarenessContext(ctx: isize) -> BOOL;
    fn GetThreadDpiAwarenessContext() -> isize;
    fn GetAwarenessFromDpiAwarenessContext(ctx: isize) -> i32;
    fn AreDpiAwarenessContextsEqual(a: isize, b: isize) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    fn GetProcessHandleCount(process: HANDLE, count: *mut u32) -> BOOL;
    fn GetLastError() -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn GetGuiResources(process: HANDLE, flags: u32) -> u32;
}

#[link(name = "psapi")]
extern "system" {
    fn GetProcessMemoryInfo(
        process: HANDLE,
        counters: *mut PROCESS_MEMORY_COUNTERS,
        cb: u32,
    ) -> BOOL;
}

// ---------------------------------------------------------------------------
// 安全封装
// ---------------------------------------------------------------------------

/// 最近一次 Win32 错误码。
pub fn last_error() -> u32 {
    // SAFETY: GetLastError 无参数、无副作用。
    unsafe { GetLastError() }
}

/// 把句柄包装成 HWND。
pub fn hwnd(value: usize) -> HWND {
    value as HWND
}

/// 读取窗口扩展样式。
pub fn ex_style(hwnd: HWND) -> i32 {
    // SAFETY: 读取窗口样式，句柄无效时返回 0。
    unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) }
}

/// 写入窗口扩展样式，返回旧值。
pub fn set_ex_style(hwnd: HWND, style: i32) -> i32 {
    // SAFETY: 只修改扩展样式位。
    unsafe { SetWindowLongW(hwnd, GWL_EXSTYLE, style) }
}

/// 追加扩展样式位，返回是否真的发生了变化。
pub fn add_ex_style(hwnd: HWND, bits: i32) -> bool {
    let old = ex_style(hwnd);
    if old & bits == bits {
        return false;
    }
    set_ex_style(hwnd, old | bits);
    true
}

/// 移除扩展样式位，返回是否真的发生了变化。
pub fn remove_ex_style(hwnd: HWND, bits: i32) -> bool {
    let old = ex_style(hwnd);
    if old & bits == 0 {
        return false;
    }
    set_ex_style(hwnd, old & !bits);
    true
}

/// 窗口当前是否可见（IsWindowVisible）。
pub fn is_visible(hwnd: HWND) -> bool {
    // SAFETY: 只读查询。
    unsafe { IsWindowVisible(hwnd) == 1 }
}

/// 窗口句柄是否仍然有效。
pub fn is_window(hwnd: HWND) -> bool {
    // SAFETY: 只读查询。
    unsafe { IsWindow(hwnd) == 1 }
}

/// 显示窗口且不抢焦点（ShowWindow(SW_SHOWNOACTIVATE) + 置顶 + 不激活）。
pub fn show_no_activate(hwnd: HWND) {
    // SAFETY: 标准窗口显示调用；SW_SHOWNOACTIVATE 保证不激活。
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST as HWND,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// 隐藏窗口。
pub fn hide_window(hwnd: HWND) {
    // SAFETY: 标准窗口隐藏调用。
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
}

/// 重新断言置顶（旧版每秒 moveTop 的等价实现），不改变位置/大小/焦点。
pub fn assert_topmost(hwnd: HWND) -> bool {
    // SAFETY: SetWindowPos 只调整 Z 序。
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST as HWND,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        ) != 0
    }
}

/// 取消置顶。
pub fn clear_topmost(hwnd: HWND) -> bool {
    // SAFETY: SetWindowPos 只调整 Z 序。
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_NOTOPMOST as HWND,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        ) != 0
    }
}

/// 以物理像素设置窗口位置/大小（不激活、异步）。
pub fn set_window_rect(hwnd: HWND, rect: RECT) -> bool {
    // SAFETY: 只改窗口几何。
    unsafe {
        SetWindowPos(
            hwnd,
            0 as HWND,
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        ) != 0
    }
}

/// 读取窗口外框矩形（物理像素，含阴影边框）。
pub fn window_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: 输出参数由栈上变量提供。
    unsafe {
        GetWindowRect(hwnd, &mut rect);
    }
    rect
}

/// 读取客户区矩形（物理像素）。
pub fn client_rect(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: 输出参数由栈上变量提供。
    unsafe {
        GetClientRect(hwnd, &mut rect);
    }
    rect
}

/// 窗口所在显示器的 DPI（96/120/144/...）。
pub fn dpi_for_window(hwnd: HWND) -> u32 {
    // SAFETY: 只读查询；Windows 10 1607+ 可用。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        96
    } else {
        dpi
    }
}

/// 显示器信息（全矩形 + 工作区 + 主屏标志）。
#[derive(Debug, Clone, Copy)]
pub struct MonitorInfo {
    /// 显示器句柄（数值化，便于日志）。
    pub handle: usize,
    /// 全矩形（物理像素）。
    pub rect: RECT,
    /// 工作区矩形（物理像素）。
    pub work: RECT,
    /// 是否主显示器。
    pub primary: bool,
}

/// 查询窗口所在显示器信息。
pub fn monitor_info(hwnd: HWND) -> Option<MonitorInfo> {
    // SAFETY: 查询显示器信息，失败返回 None。
    unsafe {
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if hmon.is_null() {
            return None;
        }
        let mut info = MONITORINFO::default();
        if GetMonitorInfoW(hmon, &mut info) == 0 {
            return None;
        }
        Some(MonitorInfo {
            handle: hmon as usize,
            rect: info.rcMonitor,
            work: info.rcWork,
            primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
        })
    }
}

/// 按键当前是否按住（GetAsyncKeyState 高位）。
pub fn is_key_down(vk: i32) -> bool {
    // SAFETY: 只读查询键盘状态。
    unsafe { GetAsyncKeyState(vk) as u16 & 0x8000 != 0 }
}

/// 前台窗口句柄（可能为空）。
pub fn foreground_window() -> usize {
    // SAFETY: 只读查询。
    unsafe { GetForegroundWindow() as usize }
}

/// 窗口描述（句柄/进程/类名/标题）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRef {
    /// 窗口句柄。
    pub hwnd: usize,
    /// 所属进程 ID。
    pub pid: u32,
    /// 窗口类名。
    pub class: String,
    /// 窗口标题。
    pub title: String,
}

impl WindowRef {
    /// 单行摘要（日志/验收用）。
    pub fn summary(&self) -> String {
        format!(
            "hwnd=0x{:X} pid={} class={:?} title={:?}",
            self.hwnd, self.pid, self.class, self.title
        )
    }
}

/// 读取窗口描述；句柄无效时返回 None。
pub fn window_ref(hwnd: HWND) -> Option<WindowRef> {
    if hwnd.is_null() {
        return None;
    }
    let mut class_buf = [0u16; 256];
    let mut title_buf = [0u16; 512];
    // SAFETY: 输出缓冲区大小固定且足够。
    let (class_len, title_len, pid) = unsafe {
        let class_len = GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32);
        let title_len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        (class_len.max(0) as usize, title_len.max(0) as usize, pid)
    };
    Some(WindowRef {
        hwnd: hwnd as usize,
        pid,
        class: String::from_utf16_lossy(&class_buf[..class_len.min(class_buf.len())]),
        title: String::from_utf16_lossy(&title_buf[..title_len.min(title_buf.len())]),
    })
}

/// 指定屏幕坐标点下方的窗口（用于点透命中测试）。
pub fn window_from_point(x: i32, y: i32) -> Option<WindowRef> {
    // SAFETY: 只读查询。
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        window_ref(hwnd)
    }
}

/// 进程句柄/GDI/USER 对象计数（生命周期压测用）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HandleStats {
    /// 进程句柄数（GetProcessHandleCount）。
    pub process_handles: u32,
    /// GDI 对象数（GetGuiResources(GR_GDIOBJECTS)）。
    pub gdi_objects: u32,
    /// USER 对象数（GetGuiResources(GR_USEROBJECTS)）。
    pub user_objects: u32,
}

impl HandleStats {
    /// 与另一次采样做差（after - before）。
    pub fn delta_from(self, before: Self) -> (i64, i64, i64) {
        (
            self.process_handles as i64 - before.process_handles as i64,
            self.gdi_objects as i64 - before.gdi_objects as i64,
            self.user_objects as i64 - before.user_objects as i64,
        )
    }

    /// JSON 片段。
    pub fn to_json(self) -> String {
        format!(
            "{{\"process_handles\":{},\"gdi_objects\":{},\"user_objects\":{}}}",
            self.process_handles, self.gdi_objects, self.user_objects
        )
    }
}

/// 采样当前进程句柄/GDI/USER 计数。
pub fn handle_stats() -> HandleStats {
    // SAFETY: 查询自身进程资源计数。
    unsafe {
        let process = GetCurrentProcess();
        let mut handles = 0u32;
        let _ = GetProcessHandleCount(process, &mut handles);
        HandleStats {
            process_handles: handles,
            gdi_objects: GetGuiResources(process, GR_GDIOBJECTS),
            user_objects: GetGuiResources(process, GR_USEROBJECTS),
        }
    }
}

/// 进程内存统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryStats {
    /// 当前工作集（字节）。
    pub working_set_bytes: usize,
    /// 页面文件使用量（字节）。
    pub pagefile_usage_bytes: usize,
}

/// 采样当前进程内存。
pub fn memory_stats() -> MemoryStats {
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: 输出结构体大小已按 Win32 约定填好。
    unsafe {
        let process = GetCurrentProcess();
        if GetProcessMemoryInfo(process, &mut counters, counters.cb) == 0 {
            return MemoryStats::default();
        }
    }
    MemoryStats {
        working_set_bytes: counters.WorkingSetSize,
        pagefile_usage_bytes: counters.PagefileUsage,
    }
}

/// 进程 DPI 感知级别（诊断用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DpiAwareness {
    /// 不感知（系统缩放拉伸）。
    Unaware,
    /// 系统级感知。
    SystemAware,
    /// 每显示器感知（v1）。
    PerMonitorAware,
    /// 每显示器感知 v2（overlay 期望值）。
    PerMonitorAwareV2,
    /// 其它未知值。
    Unknown(i32),
}

impl DpiAwareness {
    /// 日志用名称。
    pub fn label(self) -> &'static str {
        match self {
            Self::Unaware => "unaware",
            Self::SystemAware => "system-aware",
            Self::PerMonitorAware => "per-monitor",
            Self::PerMonitorAwareV2 => "per-monitor-v2",
            Self::Unknown(_) => "unknown",
        }
    }
}

/// 查询当前线程/进程的 DPI 感知级别。
///
/// GetAwarenessFromDpiAwarenessContext 对 per-monitor v1/v2 都返回 2，因此先用
/// AreDpiAwarenessContextsEqual 精确比较 PMv2（overlay 期望值）。
pub fn dpi_awareness() -> DpiAwareness {
    const CONTEXT_UNAWARE: isize = -1;
    const CONTEXT_SYSTEM_AWARE: isize = -2;
    const CONTEXT_PER_MONITOR_AWARE: isize = -3;
    // SAFETY: 只读查询。
    unsafe {
        let ctx = GetThreadDpiAwarenessContext();
        if AreDpiAwarenessContextsEqual(ctx, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 {
            return DpiAwareness::PerMonitorAwareV2;
        }
        if AreDpiAwarenessContextsEqual(ctx, CONTEXT_PER_MONITOR_AWARE) != 0 {
            return DpiAwareness::PerMonitorAware;
        }
        if AreDpiAwarenessContextsEqual(ctx, CONTEXT_SYSTEM_AWARE) != 0 {
            return DpiAwareness::SystemAware;
        }
        if AreDpiAwarenessContextsEqual(ctx, CONTEXT_UNAWARE) != 0 {
            return DpiAwareness::Unaware;
        }
        match GetAwarenessFromDpiAwarenessContext(ctx) {
            0 => DpiAwareness::Unaware,
            1 => DpiAwareness::SystemAware,
            2 => DpiAwareness::PerMonitorAware,
            other => DpiAwareness::Unknown(other),
        }
    }
}

/// 主动声明 Per-Monitor V2（独立 probe 进程用；主进程由 winit 负责）。
pub fn set_dpi_awareness_pmv2() -> bool {
    // SAFETY: 进程级 DPI 感知声明，只能成功一次。
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 }
}

/// 主显示器尺寸（物理像素）。
pub fn screen_size() -> (i32, i32) {
    // SAFETY: 只读查询。
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// 当前光标位置（物理像素）。
pub fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    // SAFETY: 输出参数由栈上变量提供。
    unsafe {
        GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

/// 把 Rust 字符串转成以 NUL 结尾的 UTF-16（Win32 W 函数入参）。
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 在屏幕坐标处合成一次左键单击（验收脚本用，避免依赖 PowerShell SendInput）。
pub fn click_at(x: i32, y: i32) {
    // SAFETY: 输入注入只影响鼠标。
    unsafe {
        SetCursorPos(x, y);
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
        std::thread::sleep(std::time::Duration::from_millis(30));
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
    }
}

// Only subclass our own eframe HWND, on its UI thread. MA_NOACTIVATE preserves
// the button press for the panel (MA_NOACTIVATEANDEAT would discard it).
const WM_MOUSEACTIVATE: u32 = 0x0021;
const MA_NOACTIVATE: isize = 3;
const WM_NCDESTROY: u32 = 0x0082;
type SubclassProc = unsafe extern "system" fn(HWND, u32, usize, isize, usize, usize) -> isize;
#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(h: HWND, proc: SubclassProc, id: usize, data: usize) -> BOOL;
    fn RemoveWindowSubclass(h: HWND, proc: SubclassProc, id: usize) -> BOOL;
    fn DefSubclassProc(h: HWND, msg: u32, wp: usize, lp: isize) -> isize;
}

unsafe extern "system" fn no_activate_proc(
    h: HWND,
    msg: u32,
    wp: usize,
    lp: isize,
    id: usize,
    _: usize,
) -> isize {
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE;
    }
    // SAFETY: the callback is invoked on this window's owning thread. No
    // borrowed state or other window procedures are replaced.
    unsafe {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(h, no_activate_proc, id);
        }
        DefSubclassProc(h, msg, wp, lp)
    }
}
pub(crate) fn install_no_activate(h: HWND) -> bool {
    // SAFETY: called at creation on the overlay thread with a static callback.
    unsafe { SetWindowSubclass(h, no_activate_proc, 1, 0) != 0 }
}

#[link(name = "user32")]
extern "system" {
    fn ClipCursor(bounds: *const RECT) -> BOOL;
    fn GetClipCursor(bounds: *mut RECT) -> BOOL;
    fn ClientToScreen(h: HWND, p: *mut POINT) -> BOOL;
    fn IsIconic(h: HWND) -> BOOL;
}

pub(crate) fn visible_pid(h: HWND) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: user32 checks the handle and writes to a local DWORD.
    unsafe {
        if h.is_null() || !is_visible(h) || IsIconic(h) != 0 {
            return None;
        }
        GetWindowThreadProcessId(h, &mut pid);
    }
    (pid != 0).then_some(pid)
}

pub(crate) fn screen_client(h: HWND) -> Option<RECT> {
    let mut b = client_rect(h);
    let mut p = POINT::default();
    // SAFETY: client origin is translated to physical screen coordinates.
    if b.right <= 0 || b.bottom <= 0 || unsafe { ClientToScreen(h, &mut p) } == 0 {
        return None;
    }
    b.left = p.x;
    b.top = p.y;
    b.right = p.x.checked_add(b.right)?;
    b.bottom = p.y.checked_add(b.bottom)?;
    Some(b)
}

pub(crate) fn extended_desktop() -> Option<RECT> {
    const SM_CMONITORS: i32 = 80;
    const SM_XVIRTUALSCREEN: i32 = 76;
    const SM_YVIRTUALSCREEN: i32 = 77;
    const SM_CXVIRTUALSCREEN: i32 = 78;
    const SM_CYVIRTUALSCREEN: i32 = 79;
    // SAFETY: read-only GetSystemMetrics queries; the virtual origin may be negative.
    unsafe {
        if GetSystemMetrics(SM_CMONITORS) < 2 {
            return None;
        }
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        Some(RECT {
            left,
            top,
            right: left.checked_add(GetSystemMetrics(SM_CXVIRTUALSCREEN))?,
            bottom: top.checked_add(GetSystemMetrics(SM_CYVIRTUALSCREEN))?,
        })
    }
}
pub(crate) fn checked_cursor_pos() -> Option<POINT> {
    let mut p = POINT::default();
    // SAFETY: local output, ignore on failure including desktop switches.
    (unsafe { GetCursorPos(&mut p) } != 0).then_some(p)
}
pub(crate) fn cursor_clip() -> Option<RECT> {
    let mut r = RECT::default();
    // SAFETY: local output, ignore on failure.
    (unsafe { GetClipCursor(&mut r) } != 0).then_some(r)
}
pub(crate) fn write_cursor_clip(rect: Option<RECT>) -> bool {
    // SAFETY: the pointer is null for release or valid until the call returns.
    unsafe { ClipCursor(rect.as_ref().map_or(std::ptr::null(), std::ptr::from_ref)) != 0 }
}

#[cfg(test)]
mod activation_tests {
    use super::*;
    #[link(name = "user32")]
    extern "system" {
        fn SendMessageW(h: HWND, msg: u32, wp: usize, lp: isize) -> isize;
    }
    #[test]
    fn hidden_panel_rejects_activation_even_during_style_reset() {
        let class = wide("STATIC");
        let title = wide("RankPeek activation test");
        // SAFETY: no WS_VISIBLE. All messages go to this private, hidden test
        // window, on its owning thread. No global input is generated.
        unsafe {
            let h = CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                0x80000000,
                0,
                0,
                64,
                64,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert!(!h.is_null());
            let panel = crate::OverlayWindow::from_raw(h as usize);
            panel.apply_overlay_styles();
            assert!(install_no_activate(h));
            for pass in [true, false, true, false] {
                panel.keep_styles(pass);
                assert!(panel.style_report().no_activate);
                assert_eq!(panel.is_click_through(), pass);
                remove_ex_style(h, WS_EX_NOACTIVATE);
                assert_eq!(
                    SendMessageW(h, WM_MOUSEACTIVATE, h as usize, (0x0201 << 16) | 1),
                    MA_NOACTIVATE
                );
                assert!(!is_visible(h));
            }
            assert_ne!(DestroyWindow(h), 0);
        }
    }
}
