//! 窗口外观与桌面窗口工具（Windows）：
//! - 去掉 Win11 frameless 最外圈的 DWM 主题边框；
//! - 多屏可见工作区 clamp（恢复位置、-32000 旧位置、拔副屏、部分越界、超屏尺寸）；
//! - 统一激活助手（托盘/第二次启动/启动画面收尾使用；Show/Restore + AttachThreadInput + SetForegroundWindow）。
//!
//! 纯函数（`clamp_restore_bounds_in`/`choose_work_area` 等）与 Win32 查询分离，便于单测。

#![allow(non_upper_case_globals, non_snake_case, clippy::upper_case_acronyms)]

#[cfg(windows)]
#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: isize,
        attribute: u32,
        value: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
}

/// 屏幕工作区（去掉任务栏后的可见区域，虚拟桌面坐标）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WorkArea {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn is_valid(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// 窗口矩形（屏幕坐标、外框逻辑像素；四舍五入后的整数用于 clamp）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl WindowRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    fn intersection_area(self, area: WorkArea) -> i64 {
        let left = self.x.max(area.x) as i64;
        let top = self.y.max(area.y) as i64;
        let right = (self.x as i64 + self.width as i64).min(area.x as i64 + area.width as i64);
        let bottom = (self.y as i64 + self.height as i64).min(area.y as i64 + area.height as i64);
        (right - left).max(0) * (bottom - top).max(0)
    }
}

fn sane_i32(value: f32, fallback: i32) -> i32 {
    if value.is_finite() {
        value.round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
    } else {
        fallback
    }
}

fn center_in_area(bounds: WindowRect, area: WorkArea) -> WindowRect {
    let width = if bounds.width > 0 {
        bounds.width.min(area.width)
    } else {
        area.width
    };
    let height = if bounds.height > 0 {
        bounds.height.min(area.height)
    } else {
        area.height
    };
    WindowRect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

fn clamp_to_area(bounds: WindowRect, area: WorkArea) -> WindowRect {
    let width = if bounds.width > 0 {
        bounds.width.min(area.width)
    } else {
        area.width
    };
    let height = if bounds.height > 0 {
        bounds.height.min(area.height)
    } else {
        area.height
    };
    let max_x = area.x + area.width - width;
    let max_y = area.y + area.height - height;
    WindowRect {
        x: bounds.x.clamp(area.x, max_x.max(area.x)),
        y: bounds.y.clamp(area.y, max_y.max(area.y)),
        width,
        height,
    }
}

/// 选择与 `bounds` 交集最大的可见工作区；无交集时返回主工作区（areas[0]）作为中心落点。
pub fn choose_work_area(bounds: WindowRect, areas: &[WorkArea]) -> Option<WorkArea> {
    let valid: Vec<WorkArea> = areas
        .iter()
        .copied()
        .filter(|area| area.is_valid())
        .collect();
    if valid.is_empty() {
        return None;
    }
    let mut best: Option<(WorkArea, i64)> = None;
    for area in &valid {
        let overlap = bounds.intersection_area(*area);
        if overlap > 0 && best.map(|(_, current)| overlap > current).unwrap_or(true) {
            best = Some((*area, overlap));
        }
    }
    best.map(|(area, _)| area)
        .or_else(|| valid.first().copied())
}

/// 纯逻辑：把窗口 bounds 落到可见工作区。
/// - 与某个工作区有交集：选交集最大的工作区，宽高裁剪到工作区并 clamp x/y（保留用户位置，只挪必要量）；
/// - 无交集（旧位置 -32000、拔掉副屏、完全屏外）：在主工作区内居中（与旧版启动默认居中一致）。
pub fn clamp_restore_bounds_in(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    areas: &[WorkArea],
) -> (f32, f32, f32, f32) {
    let Some(area) = choose_work_area(
        WindowRect::new(
            sane_i32(x, i32::MIN / 4),
            sane_i32(y, i32::MIN / 4),
            sane_i32(width, 0),
            sane_i32(height, 0),
        ),
        areas,
    ) else {
        return (x, y, width, height);
    };
    let raw = WindowRect::new(
        sane_i32(x, area.x + area.width / 2),
        sane_i32(y, area.y + area.height / 2),
        sane_i32(width, area.width),
        sane_i32(height, area.height),
    );
    let overlap = raw.intersection_area(area);
    let clamped = if overlap > 0 && raw.width > 0 && raw.height > 0 {
        clamp_to_area(raw, area)
    } else {
        center_in_area(raw, area)
    };
    (
        clamped.x as f32,
        clamped.y as f32,
        clamped.width as f32,
        clamped.height as f32,
    )
}

/// 仅把 x/y 夹到可见工作区（宽高由调用方决定；位置无交集则主工作区居中）。
pub fn clamp_restore_position_in(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    areas: &[WorkArea],
) -> (f32, f32) {
    let (x, y, _, _) = clamp_restore_bounds_in(x, y, width, height, areas);
    (x, y)
}

/// 环境变量验收位置：-32000 等旧屏外标记返回 None（让调用方居中）；普通位置原样保留。
/// 这保留了既有验收钩子（如 `RANKPEEK_WINDOW_POS=-2400,-1800` 离屏截图）的语义。
pub fn sanitize_env_position(x: f32, y: f32) -> Option<(f32, f32)> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    if x <= -10_000.0 || y <= -10_000.0 {
        return None;
    }
    Some((x, y))
}

/// 查询当前所有显示器可见工作区；主显示器排在首位。
#[cfg(windows)]
pub fn visible_work_areas() -> Vec<WorkArea> {
    use std::ffi::c_void;

    #[repr(C)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct MONITORINFO {
        cbSize: u32,
        rcMonitor: RECT,
        rcWork: RECT,
        dwFlags: u32,
    }
    type HMONITOR = *mut c_void;
    type HDC = *mut c_void;

    #[link(name = "user32")]
    extern "system" {
        fn EnumDisplayMonitors(
            hdc: HDC,
            clip: *const RECT,
            callback: Option<unsafe extern "system" fn(HMONITOR, HDC, *mut RECT, isize) -> i32>,
            data: isize,
        ) -> i32;
        fn GetMonitorInfoW(monitor: HMONITOR, info: *mut MONITORINFO) -> i32;
        fn GetSystemMetrics(index: i32) -> i32;
    }

    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        data: isize,
    ) -> i32 {
        let list = data as *mut Vec<(WorkArea, bool)>;
        // SAFETY: data 指向调用栈上的 Vec，回调期间有效。
        unsafe {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                rcMonitor: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                rcWork: RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                },
                dwFlags: 0,
            };
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return 1;
            }
            let area = WorkArea::new(
                info.rcWork.left,
                info.rcWork.top,
                info.rcWork.right - info.rcWork.left,
                info.rcWork.bottom - info.rcWork.top,
            );
            if area.is_valid() {
                (*list).push((area, info.dwFlags & 1 != 0));
            }
        }
        1
    }

    let mut collected: Vec<(WorkArea, bool)> = Vec::new();
    // SAFETY: 回调只写入调用栈上的 Vec；EnumDisplayMonitors 不保留指针。
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(collect),
            &mut collected as *mut Vec<(WorkArea, bool)> as isize,
        );
    }
    if !collected.is_empty() {
        // 主显示器优先；其余保持枚举顺序。
        collected.sort_by_key(|(_, primary)| if *primary { 0 } else { 1 });
        return collected.into_iter().map(|(area, _)| area).collect();
    }
    // 兜底（EnumDisplayMonitors 失败/无输出）：整屏主区；由调用方再做 -32000/居中处理。
    // SAFETY: 只读系统指标。
    let (width, height) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    if width > 0 && height > 0 {
        vec![WorkArea::new(0, 0, width, height)]
    } else {
        Vec::new()
    }
}

#[cfg(not(windows))]
pub fn visible_work_areas() -> Vec<WorkArea> {
    Vec::new()
}

/// Windows 入口：把保存的窗口 bounds clamp 到当前可见工作区。
pub fn clamp_restore_bounds(x: f32, y: f32, width: f32, height: f32) -> (f32, f32, f32, f32) {
    clamp_restore_bounds_in(x, y, width, height, &visible_work_areas())
}

/// 尝试给本进程主窗口关闭 DWM 边框；找到并设置成功返回 true。
#[cfg(windows)]
pub fn remove_dwm_border() -> bool {
    let hwnd = crate::tray::current_main_hwnd();
    if hwnd == 0 {
        return false;
    }
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    // SAFETY: hwnd 来自本进程托盘模块缓存的主窗口句柄；属性值指针指向栈上 u32，长度 4。
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &DWMWA_COLOR_NONE as *const u32 as *const core::ffi::c_void,
            4,
        )
    };
    result == 0
}

#[cfg(not(windows))]
pub fn remove_dwm_border() -> bool {
    true
}

/// 稳健激活窗口：确保可见/还原最小化，再 AttachThreadInput + BringWindowToTop + SetForegroundWindow。
/// `ensure_visible=false` 仅用于已可见窗口的纯前置（例如启动画面收尾）。
/// 返回 `true` 表示调用后窗口是可见的（最小化已还原）；是否真正成为前台由系统策略决定，调用方只记日志。
#[cfg(windows)]
pub fn activate_window(hwnd: isize, ensure_visible: bool) -> bool {
    use std::ffi::c_void;

    type HWND = *mut c_void;
    const SW_SHOW: i32 = 5;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SW_RESTORE: i32 = 9;

    #[link(name = "user32")]
    extern "system" {
        fn IsWindow(hwnd: HWND) -> i32;
        fn IsWindowVisible(hwnd: HWND) -> i32;
        fn IsIconic(hwnd: HWND) -> i32;
        fn ShowWindow(hwnd: HWND, command: i32) -> i32;
        fn SetForegroundWindow(hwnd: HWND) -> i32;
        fn BringWindowToTop(hwnd: HWND) -> i32;
        fn GetForegroundWindow() -> HWND;
        fn GetWindowThreadProcessId(hwnd: HWND, pid: *mut u32) -> u32;
        fn GetCurrentThreadId() -> u32;
        fn AttachThreadInput(attach: u32, attach_to: u32, do_attach: i32) -> i32;
        fn SetFocus(hwnd: HWND) -> HWND;
    }

    if hwnd == 0 {
        return false;
    }
    // 验收/离屏取证钩子：RANKPEEK_START_INACTIVE=1 时只显示/还原，不抢用户前台焦点。
    let no_activate = std::env::var("RANKPEEK_START_INACTIVE").ok().as_deref() == Some("1");
    let hwnd = hwnd as HWND;
    // SAFETY: 只操作调用方给出的窗口句柄；所有查询/设置均为 Win32 标准用法。
    unsafe {
        if IsWindow(hwnd) == 0 {
            return false;
        }
        if ensure_visible {
            let iconic = IsIconic(hwnd) != 0;
            let visible = IsWindowVisible(hwnd) != 0;
            if no_activate {
                if iconic || !visible {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            } else {
                if iconic {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                if !visible || iconic {
                    ShowWindow(hwnd, SW_SHOW);
                }
            }
        }
        if !no_activate {
            let fg = GetForegroundWindow();
            let current = GetCurrentThreadId();
            let mut fg_thread = 0u32;
            if !fg.is_null() {
                let mut fg_pid = 0u32;
                fg_thread = GetWindowThreadProcessId(fg, &mut fg_pid);
            }
            let mut target_pid = 0u32;
            let target_thread = GetWindowThreadProcessId(hwnd, &mut target_pid);
            let mut attached_fg = false;
            let mut attached_target = false;
            if fg_thread != 0 && fg_thread != current {
                attached_fg = AttachThreadInput(current, fg_thread, 1) != 0;
            }
            if target_thread != 0 && target_thread != current && target_thread != fg_thread {
                attached_target = AttachThreadInput(current, target_thread, 1) != 0;
            }
            BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(hwnd);
            if attached_target {
                AttachThreadInput(current, target_thread, 0);
            }
            if attached_fg {
                AttachThreadInput(current, fg_thread, 0);
            }
        }
        let visible = IsWindowVisible(hwnd) != 0;
        let foreground = GetForegroundWindow() == hwnd;
        if foreground {
            crate::logs::log(format!("[window] 已激活 hwnd=0x{:X}", hwnd as usize));
        } else if ensure_visible && visible {
            crate::logs::log(format!(
                "[window] 已显示/还原 hwnd=0x{:X}（系统未立即授予前台，保持可见）",
                hwnd as usize
            ));
        }
        visible
    }
}

#[cfg(not(windows))]
pub fn activate_window(hwnd: isize, _ensure_visible: bool) -> bool {
    hwnd != 0
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn remove_dwm_border_before_window_is_noop() {
        // 测试进程没有可见主窗，调用应安全返回 false，不 panic。
        let result = super::remove_dwm_border();
        assert!(!result);
    }

    #[test]
    fn activate_window_rejects_zero_handle() {
        assert!(!activate_window(0, true));
    }
}

#[cfg(test)]
mod work_area_tests {
    use super::*;

    fn primary() -> WorkArea {
        WorkArea::new(0, 0, 1920, 1040)
    }

    fn secondary() -> WorkArea {
        WorkArea::new(1920, 0, 2560, 1400)
    }

    #[test]
    fn visible_bounds_stay_put() {
        let areas = [primary()];
        assert_eq!(
            clamp_restore_bounds_in(100.0, 80.0, 1200.0, 800.0, &areas),
            (100.0, 80.0, 1200.0, 800.0)
        );
    }

    #[test]
    fn old_minimized_position_centers_on_primary() {
        let areas = [primary()];
        let (x, y, w, h) = clamp_restore_bounds_in(-32000.0, -32000.0, 1200.0, 800.0, &areas);
        assert_eq!((x, y, w, h), (360.0, 120.0, 1200.0, 800.0));
    }

    #[test]
    fn removed_secondary_monitor_centers_on_primary() {
        let areas = [primary()];
        let (x, y, w, h) = clamp_restore_bounds_in(3000.0, 100.0, 1200.0, 800.0, &areas);
        assert_eq!((x, y, w, h), (360.0, 120.0, 1200.0, 800.0));
        assert!(x >= 0.0 && x + w <= 1920.0 && y >= 0.0 && y + h <= 1040.0);
    }

    #[test]
    fn partially_offscreen_right_is_clamped_within_work_area() {
        let areas = [primary()];
        // x=1500..2700 与主工作区 0..1920 有 420px 交集：应保留 y，右缘拉到 1920。
        let (x, y, w, h) = clamp_restore_bounds_in(1500.0, 100.0, 1200.0, 800.0, &areas);
        assert_eq!((x, y, w, h), (720.0, 100.0, 1200.0, 800.0));
        assert!(x + w <= 1920.0);
    }

    #[test]
    fn oversized_window_is_shrunk_to_work_area() {
        let areas = [primary()];
        let (x, y, w, h) = clamp_restore_bounds_in(0.0, 0.0, 3000.0, 2000.0, &areas);
        assert_eq!((x, y, w, h), (0.0, 0.0, 1920.0, 1040.0));
    }

    #[test]
    fn second_monitor_bounds_stay_on_second_monitor() {
        let areas = [primary(), secondary()];
        let (x, y, w, h) = clamp_restore_bounds_in(2000.0, 100.0, 1200.0, 800.0, &areas);
        assert_eq!((x, y, w, h), (2000.0, 100.0, 1200.0, 800.0));
    }

    #[test]
    fn right_edge_on_second_monitor_is_clamped_there() {
        // 第二屏右缘 4480；保存 x=4000 宽 1200 时与第二屏有交集，应留在第二屏并夹到 3280。
        let areas = [primary(), secondary()];
        let (x, y, w, h) = clamp_restore_bounds_in(4000.0, 200.0, 1200.0, 800.0, &areas);
        assert_eq!((x, y, w, h), (3280.0, 200.0, 1200.0, 800.0));
        assert!(x >= 1920.0 && x + w <= 4480.0);
    }

    #[test]
    fn env_marker_is_sanitized_but_small_negative_hook_is_kept() {
        assert_eq!(sanitize_env_position(-32000.0, -32000.0), None);
        assert_eq!(sanitize_env_position(f32::NAN, 10.0), None);
        assert_eq!(
            sanitize_env_position(-2400.0, -1800.0),
            Some((-2400.0, -1800.0))
        );
    }
}
