//! 系统托盘（Shell_NotifyIconW + 原生右键菜单），行为对齐旧版 RP 1.6.1。
//!
//! 旧入口：旧版托盘图标右键菜单（trayBehavior.ts:27-40）：
//! 显示主窗口 / 隐藏到托盘 / ─ / 首页 / 召唤师信息 / 战绩查询 / ─ / 开发者工具 / 退出；
//! 左键点击切换主窗口显隐（main.ts:824-851）。
//!
//! 实现要点：
//! - 自包含 raw Win32 FFI（Shell_NotifyIconW / 原生菜单 / 隐藏窗口），不新增 rp-app 依赖；
//! - 托盘回调窗口建在 eframe 主线程，winit 的事件循环会 DispatchMessage 把
//!   WM_APP+1 / WM_COMMAND 发到本模块的 WndProc；
//! - 显示/隐藏/退出直接对主窗口 HWND 操作（主窗口隐藏时 eframe 不跑 ui，只能用原生调用）；
//! - 导航类动作（首页/召唤师/战绩）入队，由 app.rs 的 logic() 每帧 poll 后切页；
//! - 退出用 PostMessage(WM_CLOSE)，winit/eframe 走正常关闭流程（旧版"关闭=退出"）。

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::logs;

type HWND = *mut c_void;
type HINSTANCE = *mut c_void;
type HMENU = *mut c_void;
type HICON = *mut c_void;
type BOOL = i32;
type HMODULE = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct POINT {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct GUID {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// NOTIFYICONDATAW（x64 布局；cbSize = size_of::<Self>()）。
#[repr(C)]
struct NOTIFYICONDATAW {
    cbSize: u32,
    hWnd: HWND,
    uID: u32,
    uFlags: u32,
    uCallbackMessage: u32,
    hIcon: HICON,
    szTip: [u16; 128],
    dwState: u32,
    dwStateMask: u32,
    szInfo: [u16; 256],
    uVersionOrTimeout: u32,
    szInfoTitle: [u16; 64],
    dwInfoFlags: u32,
    guidItem: GUID,
    hBalloonIcon: HICON,
}

/// 窗口类注册结构（托盘窗口与启动画面窗口共用；字段类型按 Win32 x64 布局）。
#[repr(C)]
pub(crate) struct WNDCLASSW {
    pub(crate) style: u32,
    pub(crate) lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, usize, isize) -> isize>,
    pub(crate) cbClsExtra: i32,
    pub(crate) cbWndExtra: i32,
    pub(crate) hInstance: HINSTANCE,
    pub(crate) hIcon: usize,
    pub(crate) hCursor: usize,
    pub(crate) hbrBackground: usize,
    pub(crate) lpszMenuName: *const u16,
    pub(crate) lpszClassName: *const u16,
}

/// 注册窗口类（splash 复用，避免两处重复声明 RegisterClassW/WNDCLASSW）。
///
/// # Safety
/// 调用方保证结构体与字符串指针在调用期间有效。
pub(crate) unsafe fn register_window_class(class: &WNDCLASSW) -> u16 {
    // SAFETY: 由调用方保证入参有效。
    unsafe { RegisterClassW(class) }
}

#[repr(C)]
struct MSG {
    hwnd: HWND,
    message: u32,
    wParam: usize,
    lParam: isize,
    time: u32,
    pt: POINT,
}

const WM_APP: u32 = 0x8000;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_NULL: u32 = 0x0000;
const WM_DESTROY: u32 = 0x0002;
const WM_CLOSE: u32 = 0x0010;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_RBUTTONUP: u32 = 0x0205;

const NIM_ADD: u32 = 0;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;
const NIF_MESSAGE: u32 = 0x1;
const NIF_ICON: u32 = 0x2;
const NIF_TIP: u32 = 0x4;
const NOTIFYICON_VERSION_4: u32 = 4;

const MF_STRING: u32 = 0x0000;
const MF_SEPARATOR: u32 = 0x0800;
const TPM_RETURNCMD: u32 = 0x0100;
const TPM_RIGHTBUTTON: u32 = 0x0002;

const WS_POPUP: u32 = 0x8000_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const SW_RESTORE: i32 = 9;

const IMAGE_ICON: u32 = 1;
const LR_LOADFROMFILE: u32 = 0x0010;
const LR_DEFAULTSIZE: u32 = 0x0040;
const IDI_APPLICATION: usize = 32512;

/// 托盘图标（复用旧版 RankPeek 1.6.1 的 icon.png，与窗口图标同源）。
const ICON_PNG: &[u8] = include_bytes!("../assets/rankpeek-icon.png");

// 菜单命令 ID（与旧版 getTrayMenuEntries 顺序一致）。
const ID_SHOW: u32 = 1;
const ID_HIDE: u32 = 2;
const ID_NAV_HOME: u32 = 3;
const ID_NAV_SUMMONER: u32 = 4;
const ID_NAV_MATCH_HISTORY: u32 = 5;
const ID_DEVTOOLS: u32 = 6;
const ID_QUIT: u32 = 7;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static TRAY_ICON: AtomicIsize = AtomicIsize::new(0);

/// 从托盘菜单触发的、需要 app 处理的导航类动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// 切到首页（旧版 tray:navigate '/'）。
    NavigateHome,
    /// 切到召唤师信息。
    NavigateSummoner,
    /// 切到战绩查询。
    NavigateMatchHistory,
    /// 打开开发者工具（egui 版无 devtools，app 侧只记日志/提示）。
    ToggleDevTools,
}

fn actions() -> &'static Mutex<VecDeque<TrayAction>> {
    static ACTIONS: OnceLock<Mutex<VecDeque<TrayAction>>> = OnceLock::new();
    ACTIONS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn push_action(action: TrayAction) {
    if let Ok(mut queue) = actions().lock() {
        queue.push_back(action);
    }
}

/// app 每帧调用：取出一条待处理的托盘导航动作。
pub fn poll_action() -> Option<TrayAction> {
    actions()
        .lock()
        .ok()
        .and_then(|mut queue| queue.pop_front())
}

/// 托盘是否已安装。
pub fn is_installed() -> bool {
    INSTALLED.load(Ordering::Relaxed)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassW(class: *const WNDCLASSW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: HWND,
        menu: HMENU,
        instance: HINSTANCE,
        param: *mut c_void,
    ) -> HWND;
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn DestroyWindow(hwnd: HWND) -> BOOL;
    fn PostMessageW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> BOOL;
    fn PostQuitMessage(code: i32);
    fn CreatePopupMenu() -> HMENU;
    fn AppendMenuW(menu: HMENU, flags: u32, id: usize, item: *const u16) -> BOOL;
    fn DestroyMenu(menu: HMENU) -> BOOL;
    fn TrackPopupMenu(
        menu: HMENU,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        hwnd: HWND,
        rect: *const c_void,
    ) -> BOOL;
    fn GetCursorPos(point: *mut POINT) -> BOOL;
    fn SetForegroundWindow(hwnd: HWND) -> BOOL;
    fn ShowWindow(hwnd: HWND, cmd: i32) -> BOOL;
    fn IsWindow(hwnd: HWND) -> BOOL;
    fn IsWindowVisible(hwnd: HWND) -> BOOL;
    fn IsIconic(hwnd: HWND) -> BOOL;
    fn LoadImageW(
        instance: HINSTANCE,
        name: *const u16,
        image_type: u32,
        cx: i32,
        cy: i32,
        load: u32,
    ) -> *mut c_void;
    fn LoadIconW(instance: HINSTANCE, name: *const u16) -> HICON;
    fn DestroyIcon(icon: HICON) -> BOOL;
    fn Shell_NotifyIconW(message: u32, data: *const NOTIFYICONDATAW) -> BOOL;
    fn EnumWindows(
        callback: Option<unsafe extern "system" fn(HWND, isize) -> BOOL>,
        param: isize,
    ) -> BOOL;
    fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
    fn GetWindowTextW(hwnd: HWND, buffer: *mut u16, len: i32) -> i32;
    fn GetClassNameW(hwnd: HWND, buffer: *mut u16, len: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> HMODULE;
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        WM_TRAY_CALLBACK => {
            // NOTIFYICON_VERSION_4：lParam 低 16 位是鼠标消息。
            let event = (lparam as usize) & 0xFFFF;
            match event as u32 {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => toggle_main_window(),
                WM_RBUTTONUP => {
                    // SAFETY: 只在托盘窗口过程内展示原生菜单。
                    unsafe {
                        show_menu(hwnd);
                    }
                }
                _ => {}
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: 标准消息循环退出。
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        // SAFETY: 其它消息交回默认处理。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn main_hwnd() -> HWND {
    ensure_main_hwnd()
}

/// 供 window_chrome 等模块查询本进程主窗口句柄（isize 便于跨模块使用）。
pub(crate) fn current_main_hwnd() -> isize {
    main_hwnd() as isize
}

/// 托盘窗口句柄（仅测试/诊断用；未安装返回 0）。
#[cfg(test)]
pub(crate) fn tray_hwnd_for_test() -> isize {
    TRAY_HWND.load(Ordering::Relaxed)
}

pub(crate) fn show_main_window() {
    let hwnd = main_hwnd();
    if hwnd.is_null() {
        logs::log("[tray] 显示主窗口失败：尚未找到主窗口 HWND");
        return;
    }
    // 统一走 window_chrome 激活助手：还原最小化/显示隐藏窗 + AttachThreadInput 前置。
    let visible = crate::window_chrome::activate_window(hwnd as isize, true);
    logs::log(format!(
        "[tray] 显示主窗口 hwnd=0x{:X} visible={visible}",
        hwnd as usize
    ));
}

fn hide_main_window() {
    let hwnd = main_hwnd();
    if hwnd.is_null() {
        return;
    }
    // SAFETY: 只操作自己进程的主窗口。
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
    logs::log("[tray] 隐藏到托盘");
}

fn toggle_main_window() {
    let hwnd = main_hwnd();
    if hwnd.is_null() {
        return;
    }
    // SAFETY: 只读查询窗口状态。
    let visible = unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 };
    if visible {
        hide_main_window();
    } else {
        show_main_window();
    }
}

/// 旧版"关闭=退出"：发 WM_CLOSE 让 eframe/winit 走正常关闭流程。
fn quit_app() {
    let hwnd = main_hwnd();
    if hwnd.is_null() {
        return;
    }
    logs::log("[tray] 退出");
    // SAFETY: 向自己的主窗口投递关闭消息。
    unsafe {
        PostMessageW(hwnd, WM_CLOSE, 0, 0);
    }
}

fn dispatch_menu_command(command: u32) {
    match command {
        ID_SHOW => show_main_window(),
        ID_HIDE => hide_main_window(),
        ID_NAV_HOME => {
            show_main_window();
            push_action(TrayAction::NavigateHome);
        }
        ID_NAV_SUMMONER => {
            show_main_window();
            push_action(TrayAction::NavigateSummoner);
        }
        ID_NAV_MATCH_HISTORY => {
            show_main_window();
            push_action(TrayAction::NavigateMatchHistory);
        }
        ID_DEVTOOLS => push_action(TrayAction::ToggleDevTools),
        ID_QUIT => quit_app(),
        _ => {}
    }
}

fn append_item(menu: HMENU, flags: u32, id: u32, label: &str) {
    let text = wide(label);
    // SAFETY: 菜单/字符串在调用期间有效；AppendMenuW 会复制字符串。
    unsafe {
        AppendMenuW(menu, flags, id as usize, text.as_ptr());
    }
}

/// SAFETY: 必须在拥有托盘窗口的线程调用（托盘窗口过程 / 本模块 install）。
unsafe fn show_menu(hwnd: HWND) {
    // SAFETY: 原生菜单 API 的标准用法。
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        append_item(menu, MF_STRING, ID_SHOW, "显示主窗口");
        append_item(menu, MF_STRING, ID_HIDE, "隐藏到托盘");
        append_item(menu, MF_SEPARATOR, 0, "");
        append_item(menu, MF_STRING, ID_NAV_HOME, "首页");
        append_item(menu, MF_STRING, ID_NAV_SUMMONER, "召唤师信息");
        append_item(menu, MF_STRING, ID_NAV_MATCH_HISTORY, "战绩查询");
        append_item(menu, MF_SEPARATOR, 0, "");
        append_item(menu, MF_STRING, ID_DEVTOOLS, "开发者工具");
        append_item(menu, MF_STRING, ID_QUIT, "退出");

        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        // 先抢前台，否则点菜单外区域菜单不会消失（Shell_NotifyIcon 经典要求）。
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        PostMessageW(hwnd, WM_NULL, 0, 0);
        if command != 0 {
            dispatch_menu_command(command as u32);
        }
    }
}

/// 把 PNG 包装成单图 ICO（Vista+ 支持 PNG 压缩的 ICO）。
fn build_ico_from_png(png: &[u8]) -> Option<Vec<u8>> {
    if png.len() < 8 || png.len() > u32::MAX as usize {
        return None;
    }
    let mut ico = Vec::with_capacity(22 + png.len());
    ico.extend_from_slice(&[0, 0]); // reserved
    ico.extend_from_slice(&[1, 0]); // type = icon
    ico.extend_from_slice(&[1, 0]); // count = 1
                                    // ICONDIRENTRY：w/h=0 表示 256，color=0，reserved=0，planes=1，bpp=32
    ico.extend_from_slice(&[0, 0, 0, 0]);
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes());
    ico.extend_from_slice(png);
    Some(ico)
}

fn load_tray_icon() -> HICON {
    if let Some(ico) = build_ico_from_png(ICON_PNG) {
        let path = std::env::temp_dir().join(format!("rankpeek-tray-{}.ico", std::process::id()));
        if std::fs::write(&path, &ico).is_ok() {
            let name = wide(&path.to_string_lossy());
            // SAFETY: 从刚写出的 ICO 文件加载图标；加载后删除临时文件不影响句柄。
            let icon = unsafe {
                LoadImageW(
                    std::ptr::null_mut(),
                    name.as_ptr(),
                    IMAGE_ICON,
                    0,
                    0,
                    LR_LOADFROMFILE | LR_DEFAULTSIZE,
                )
            };
            let _ = std::fs::remove_file(&path);
            if !icon.is_null() {
                return icon as HICON;
            }
        }
    }
    logs::log("[tray] 图标加载失败，退回系统默认图标");
    // SAFETY: 取系统默认应用图标。
    unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16) }
}

static FOUND_MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn find_main_window_callback(hwnd: HWND, _param: isize) -> BOOL {
    // SAFETY: EnumWindows 回调内只做只读查询。
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != GetCurrentProcessId() {
            return 1;
        }
        let mut class_buffer = [0u16; 64];
        let class_len = GetClassNameW(hwnd, class_buffer.as_mut_ptr(), class_buffer.len() as i32);
        if class_len > 0
            && String::from_utf16_lossy(&class_buffer[..class_len as usize])
                == "RankPeekSplashWindow"
        {
            return 1;
        }
        let mut title_buffer = [0u16; 64];
        let title_len = GetWindowTextW(hwnd, title_buffer.as_mut_ptr(), title_buffer.len() as i32);
        if title_len > 0
            && String::from_utf16_lossy(&title_buffer[..title_len as usize]) == "RankPeek"
        {
            FOUND_MAIN_HWND.store(hwnd as isize, Ordering::Relaxed);
            return 0;
        }
        1
    }
}

/// 按"当前进程 + 标题 RankPeek + 非 splash"找主窗口（隐藏到托盘时也能找到；不依赖 winit/raw-window-handle 依赖）。
fn find_main_window() -> isize {
    FOUND_MAIN_HWND.store(0, Ordering::Relaxed);
    // SAFETY: EnumWindows 只枚举当前桌面顶层窗口。
    unsafe {
        EnumWindows(Some(find_main_window_callback), 0);
    }
    FOUND_MAIN_HWND.load(Ordering::Relaxed)
}

/// 安装托盘（由 app.rs 在 App::new 里调用，自动按 PID+标题找主窗口）。
///
/// 注意：eframe 首帧渲染前主窗口可能还不可见/标题未就绪，因此**不依赖**立刻找到
/// 主窗口：托盘窗口先建好，显示/隐藏/退出时再惰性查找主窗口（ensure_main_hwnd）。
/// 返回是否安装成功；失败只记日志，不影响主界面。
pub fn install() -> bool {
    // 验收钩子：强制走“安装时 main_hwnd=0、首帧后惰性解析”路径，验证托盘先装后绑。
    let force_lazy = std::env::var("RANKPEEK_TRAY_FORCE_LAZY").ok().as_deref() == Some("1");
    let main_hwnd_value = if force_lazy { 0 } else { find_main_window() };
    if main_hwnd_value == 0 {
        logs::log("[tray] 主窗口尚未就绪，托盘先安装、显示/隐藏时惰性查找");
    }
    install_with(main_hwnd_value)
}

/// 惰性解析主窗口 HWND（tray 安装后主窗口才被 eframe 显示出来）。
fn ensure_main_hwnd() -> HWND {
    let cached = MAIN_HWND.load(Ordering::Relaxed);
    if cached != 0 {
        // 缓存句柄可能已失效（窗口重建/退出后）；存活则直接用。
        // SAFETY: IsWindow 对任意句柄安全，仅查询。
        if unsafe { IsWindow(cached as HWND) } != 0 {
            return cached as HWND;
        }
        MAIN_HWND.store(0, Ordering::Relaxed);
    }
    let found = find_main_window();
    if found != 0 {
        MAIN_HWND.store(found, Ordering::Relaxed);
    }
    found as HWND
}

fn install_with(main_hwnd_value: isize) -> bool {
    if INSTALLED.load(Ordering::Relaxed) {
        return true;
    }
    // 首帧竞态：App::new 可能早于 eframe 主窗创建，此时 main_hwnd=0 也必须安装托盘；
    // 后续 show/hide/remove_dwm_border 通过 ensure_main_hwnd() 惰性解析真实 HWND。
    if main_hwnd_value != 0 {
        MAIN_HWND.store(main_hwnd_value, Ordering::Relaxed);
    }

    let class_name = wide("RankPeekTrayWindow");
    let window_name = wide("RankPeekTrayWindow");
    // SAFETY: 注册窗口类 + 创建隐藏消息窗口（winit 事件循环负责 DispatchMessage）。
    let tray_hwnd = unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(tray_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            logs::log("[tray] RegisterClassW 失败（可能类已存在），继续尝试创建窗口");
        }
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class_name.as_ptr(),
            window_name.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        )
    };
    if tray_hwnd.is_null() {
        logs::log("[tray] CreateWindowExW 失败");
        return false;
    }
    TRAY_HWND.store(tray_hwnd as isize, Ordering::Relaxed);

    let icon = load_tray_icon();
    TRAY_ICON.store(icon as isize, Ordering::Relaxed);
    let mut data = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: tray_hwnd,
        uID: 1,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        szTip: [0; 128],
        dwState: 0,
        dwStateMask: 0,
        szInfo: [0; 256],
        uVersionOrTimeout: 0,
        szInfoTitle: [0; 64],
        dwInfoFlags: 0,
        guidItem: GUID {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        },
        hBalloonIcon: std::ptr::null_mut(),
    };
    let tooltip = wide("RankPeek");
    data.szTip[..tooltip.len()].copy_from_slice(&tooltip);

    // SAFETY: NOTIFYICONDATAW 已按 Win32 约定初始化。
    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) != 0 };
    if !added {
        logs::log("[tray] Shell_NotifyIconW(NIM_ADD) 失败");
        // 清理半成品，避免 TRAY_HWND/图标句柄泄漏后无法重试。
        // SAFETY: 只销毁本函数刚创建的窗口/图标。
        unsafe {
            DestroyWindow(tray_hwnd);
            if !icon.is_null() {
                DestroyIcon(icon);
            }
        }
        TRAY_HWND.store(0, Ordering::Relaxed);
        TRAY_ICON.store(0, Ordering::Relaxed);
        return false;
    }
    data.uVersionOrTimeout = NOTIFYICON_VERSION_4;
    // SAFETY: 同一 NOTIFYICONDATAW，仅设置版本号。
    unsafe {
        Shell_NotifyIconW(NIM_SETVERSION, &data);
    }
    INSTALLED.store(true, Ordering::Relaxed);
    logs::log(format!(
        "[tray] 已安装 hwnd=0x{:X} main_hwnd=0x{:X}（{}）菜单：显示主窗口/隐藏到托盘/首页/召唤师信息/战绩查询/开发者工具/退出",
        tray_hwnd as usize,
        MAIN_HWND.load(Ordering::Relaxed) as usize,
        if main_hwnd_value == 0 { "首帧前惰性解析" } else { "已绑定主窗" }
    ));
    true
}

/// 卸载托盘（由 app.rs 的 on_exit 调用）。
pub fn shutdown() {
    if !INSTALLED.swap(false, Ordering::Relaxed) {
        return;
    }
    let tray_hwnd = TRAY_HWND.swap(0, Ordering::Relaxed) as HWND;
    let icon = TRAY_ICON.swap(0, Ordering::Relaxed) as HICON;
    if !tray_hwnd.is_null() {
        // SAFETY: 删除自己添加的通知图标并销毁托盘窗口。
        unsafe {
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: tray_hwnd,
                uID: 1,
                uFlags: 0,
                uCallbackMessage: 0,
                hIcon: std::ptr::null_mut(),
                szTip: [0; 128],
                dwState: 0,
                dwStateMask: 0,
                szInfo: [0; 256],
                uVersionOrTimeout: 0,
                szInfoTitle: [0; 64],
                dwInfoFlags: 0,
                guidItem: GUID {
                    data1: 0,
                    data2: 0,
                    data3: 0,
                    data4: [0; 8],
                },
                hBalloonIcon: std::ptr::null_mut(),
            };
            Shell_NotifyIconW(NIM_DELETE, &data);
            DestroyWindow(tray_hwnd);
        }
    }
    if !icon.is_null() {
        // SAFETY: 销毁自加载图标。
        unsafe {
            DestroyIcon(icon);
        }
    }
    logs::log("[tray] 已卸载");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ico_wrapper_has_valid_header() {
        // 任意 PNG 字节也可以验证容器结构（真实图标在 load_tray_icon 里用）。
        let fake_png = [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let ico = build_ico_from_png(&fake_png).expect("ico");
        assert_eq!(ico.len(), 22 + fake_png.len());
        assert_eq!(&ico[0..2], &[0, 0]);
        assert_eq!(u16::from_le_bytes([ico[2], ico[3]]), 1);
        assert_eq!(u16::from_le_bytes([ico[4], ico[5]]), 1);
        assert_eq!(u32::from_le_bytes([ico[18], ico[19], ico[20], ico[21]]), 22);
    }

    #[test]
    fn ico_wrapper_rejects_empty() {
        assert!(build_ico_from_png(&[]).is_none());
    }

    #[test]
    fn wide_string_is_nul_terminated() {
        let wide = wide("RankPeek");
        assert_eq!(wide.last(), Some(&0));
        assert_eq!(wide.len(), 9);
    }
}
