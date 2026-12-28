//! overlay 原生窗口控制（HWND 封装）。
//!
//! 选型：窗口与内容用 eframe/egui 渲染（复用工作区已有的 0.37 依赖与中文字体方案），
//! 但**所有** Win32 行为（扩展样式、置顶、点透、显示/隐藏、DPI、句柄采样）都由本模块
//! 直接调 user32 完成，不经过 winit 的窗口标志位——因为 winit 在应用样式差异时会把
//! GWL_EXSTYLE 整体重写，会覆盖 WS_EX_NOACTIVATE 等自定义位。
//!
//! 点透实现：WS_EX_LAYERED | WS_EX_TRANSPARENT（Win32 文档指定的组合；实测见
//! docs/research/overlay-notes.md）。单独 WS_EX_TRANSPARENT 或 WM_NCHITTEST 返回
//! HTTRANSPARENT 都不能让点击跨进程穿透（后者只会把点击丢弃）。

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::error::{OverlayError, Result};
use crate::win32::{self, HandleStats, MonitorInfo, WindowRef, RECT};

/// 物理像素矩形（overlay 的坐标约定：位置/大小一律物理像素，换算见 docs）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhysicalRect {
    /// 左上角 X（物理像素，屏幕坐标）。
    pub x: i32,
    /// 左上角 Y（物理像素，屏幕坐标）。
    pub y: i32,
    /// 宽（物理像素）。
    pub width: i32,
    /// 高（物理像素）。
    pub height: i32,
}

impl PhysicalRect {
    /// 解析 `x,y,w,h` 形式（命令行/验收脚本用）。
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return None;
        }
        let mut values = [0i32; 4];
        for (index, part) in parts.iter().enumerate() {
            values[index] = part.parse().ok()?;
        }
        if values[2] <= 0 || values[3] <= 0 {
            return None;
        }
        Some(Self {
            x: values[0],
            y: values[1],
            width: values[2],
            height: values[3],
        })
    }

    /// 转 Win32 RECT。
    pub fn to_rect(self) -> RECT {
        RECT {
            left: self.x,
            top: self.y,
            right: self.x + self.width,
            bottom: self.y + self.height,
        }
    }

    /// 中心点。
    pub fn center(self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }

    /// JSON 片段。
    pub fn to_json(self) -> String {
        format!(
            "{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}",
            self.x, self.y, self.width, self.height
        )
    }
}

/// 计算默认窗口矩形：主屏水平居中、顶部偏下 6% 处。
///
/// 入参是逻辑尺寸（egui 点），按窗口 DPI 换算成物理像素，保证不同缩放级别下
/// 视觉大小一致。
pub fn default_physical_rect(logical_width: f32, logical_height: f32, dpi: u32) -> PhysicalRect {
    let scale = (dpi.max(96) as f64) / 96.0;
    let width = ((logical_width as f64) * scale).round().max(64.0) as i32;
    let height = ((logical_height as f64) * scale).round().max(64.0) as i32;
    let (screen_width, screen_height) = win32::screen_size();
    let x = ((screen_width - width) / 2).max(0);
    let y = ((screen_height as f64) * 0.06).round().max(0.0) as i32;
    PhysicalRect {
        x,
        y,
        width,
        height,
    }
}

/// 扩展样式快照（验收/日志用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StyleReport {
    /// GWL_EXSTYLE 原始值。
    pub ex_style: i32,
    /// 是否置顶（WS_EX_TOPMOST）。
    pub topmost: bool,
    /// 是否命中穿透（WS_EX_TRANSPARENT）。
    pub click_through: bool,
    /// 是否分层窗口（WS_EX_LAYERED）。
    pub layered: bool,
    /// 是否不抢焦点（WS_EX_NOACTIVATE）。
    pub no_activate: bool,
    /// 是否工具窗口（WS_EX_TOOLWINDOW）。
    pub tool_window: bool,
}

impl StyleReport {
    /// 从 HWND 采样。
    pub fn sample(hwnd: win32::HWND) -> Self {
        let ex_style = win32::ex_style(hwnd);
        Self {
            ex_style,
            topmost: ex_style & win32::WS_EX_TOPMOST != 0,
            click_through: ex_style & win32::WS_EX_TRANSPARENT != 0,
            layered: ex_style & win32::WS_EX_LAYERED != 0,
            no_activate: ex_style & win32::WS_EX_NOACTIVATE != 0,
            tool_window: ex_style & win32::WS_EX_TOOLWINDOW != 0,
        }
    }

    /// JSON 片段（验收日志）。
    pub fn to_json(self) -> String {
        format!(
            "{{\"ex_style\":\"0x{:08X}\",\"topmost\":{},\"click_through\":{},\"layered\":{},\"no_activate\":{},\"tool_window\":{}}}",
            self.ex_style,
            self.topmost,
            self.click_through,
            self.layered,
            self.no_activate,
            self.tool_window
        )
    }
}

/// 窗口完整快照（启动日志/DPI 证据）。
#[derive(Debug, Clone)]
pub struct WindowInfo {
    /// 窗口句柄。
    pub hwnd: usize,
    /// 进程 ID。
    pub pid: u32,
    /// 窗口标题。
    pub title: String,
    /// 窗口类名。
    pub class: String,
    /// 是否可见。
    pub visible: bool,
    /// 外框矩形（物理像素）。
    pub rect: PhysicalRect,
    /// 客户区尺寸（物理像素）。
    pub client_size: (i32, i32),
    /// 窗口 DPI。
    pub dpi: u32,
    /// 缩放比（dpi / 96）。
    pub scale: f64,
    /// 显示器信息。
    pub monitor: Option<MonitorInfo>,
    /// 扩展样式。
    pub styles: StyleReport,
    /// 进程 DPI 感知级别。
    pub dpi_awareness: String,
}

impl WindowInfo {
    /// 采样。
    pub fn sample(hwnd: win32::HWND) -> Self {
        let rect = win32::window_rect(hwnd);
        let client = win32::client_rect(hwnd);
        let dpi = win32::dpi_for_window(hwnd);
        let reference = win32::window_ref(hwnd);
        let (pid, title, class) = match reference {
            Some(reference) => (reference.pid, reference.title, reference.class),
            None => (0, String::new(), String::new()),
        };
        Self {
            hwnd: hwnd as usize,
            pid,
            title,
            class,
            visible: win32::is_visible(hwnd),
            rect: PhysicalRect {
                x: rect.left,
                y: rect.top,
                width: rect.width(),
                height: rect.height(),
            },
            client_size: (client.width(), client.height()),
            dpi,
            scale: dpi as f64 / 96.0,
            monitor: win32::monitor_info(hwnd),
            styles: StyleReport::sample(hwnd),
            dpi_awareness: win32::dpi_awareness().label().to_string(),
        }
    }

    /// JSON（单行，便于日志/验收脚本解析）。
    pub fn to_json(&self) -> String {
        let monitor = match self.monitor {
            Some(monitor) => format!(
                "{{\"handle\":{},\"rect\":[{},{},{},{}],\"work\":[{},{},{},{}],\"primary\":{}}}",
                monitor.handle,
                monitor.rect.left,
                monitor.rect.top,
                monitor.rect.right,
                monitor.rect.bottom,
                monitor.work.left,
                monitor.work.top,
                monitor.work.right,
                monitor.work.bottom,
                monitor.primary
            ),
            None => "null".to_string(),
        };
        format!(
            "{{\"hwnd\":{},\"pid\":{},\"title\":{:?},\"class\":{:?},\"visible\":{},\"rect\":{},\"client\":[{},{}],\"dpi\":{},\"scale\":{:.4},\"dpi_awareness\":\"{}\",\"monitor\":{},\"styles\":{}}}",
            self.hwnd,
            self.pid,
            self.title,
            self.class,
            self.visible,
            self.rect.to_json(),
            self.client_size.0,
            self.client_size.1,
            self.dpi,
            self.scale,
            self.dpi_awareness,
            monitor,
            self.styles.to_json()
        )
    }
}

/// overlay 主窗口（HWND 的薄封装）。
#[derive(Debug, Clone)]
pub struct OverlayWindow {
    hwnd: usize,
}

impl OverlayWindow {
    /// 从 eframe 的 CreationContext 取原生窗口。
    pub fn from_creation_context(cc: &eframe::CreationContext<'_>) -> Result<Self> {
        let window = cc.winit_window().ok_or_else(|| {
            OverlayError::Window(
                "eframe CreationContext 没有关联的 winit 窗口（headless？）".into(),
            )
        })?;
        let handle = window
            .window_handle()
            .map_err(|error| OverlayError::Window(format!("读取窗口句柄失败：{error}")))?;
        match handle.as_raw() {
            RawWindowHandle::Win32(win32_handle) => Ok(Self {
                hwnd: win32_handle.hwnd.get() as usize,
            }),
            other => Err(OverlayError::Window(format!(
                "不是 Win32 窗口句柄：{other:?}"
            ))),
        }
    }

    /// 从裸句柄构造（压测线程/探针复用）。
    pub fn from_raw(hwnd: usize) -> Self {
        Self { hwnd }
    }

    /// 原生句柄。
    pub fn hwnd(&self) -> win32::HWND {
        win32::hwnd(self.hwnd)
    }

    /// 句柄数值（跨线程传递用）。
    pub fn hwnd_usize(&self) -> usize {
        self.hwnd
    }

    /// 应用 overlay 必需扩展样式：不抢焦点 + 工具窗口。
    ///
    /// 返回是否发生了修改。WS_EX_TOOLWINDOW 让窗口不占任务栏、不进 Alt+Tab，
    /// 也避免误触任务栏预览。
    pub fn apply_overlay_styles(&self) -> bool {
        win32::add_ex_style(
            self.hwnd(),
            win32::WS_EX_NOACTIVATE | win32::WS_EX_TOOLWINDOW,
        )
    }

    /// 每帧调用：把扩展样式强制收敛到目标状态。
    ///
    /// winit 在应用自己的样式差异时会把 GWL_EXSTYLE 整体重写（实测首帧就会发生），
    /// 因此 NOACTIVATE/TOOLWINDOW/LAYERED/TRANSPARENT 必须每帧校正。
    /// 返回是否发生了修改。
    pub fn keep_styles(&self, click_through: bool) -> bool {
        let current = win32::ex_style(self.hwnd());
        let mut desired = current | win32::WS_EX_NOACTIVATE | win32::WS_EX_TOOLWINDOW;
        if click_through {
            desired |= win32::WS_EX_LAYERED | win32::WS_EX_TRANSPARENT;
        } else {
            desired &= !(win32::WS_EX_LAYERED | win32::WS_EX_TRANSPARENT);
        }
        if desired == current {
            return false;
        }
        win32::set_ex_style(self.hwnd(), desired);
        true
    }

    /// 切换鼠标点透（WS_EX_LAYERED | WS_EX_TRANSPARENT）。返回是否发生变化。
    ///
    /// 这是 Win32 文档指定的点透组合：分层窗口的命中测试基于窗口形状，带
    /// WS_EX_TRANSPARENT 时形状被忽略、鼠标消息传给下层窗口。实测见
    /// docs/research/overlay-notes.md「点透验收」。
    pub fn set_click_through(&self, enabled: bool) -> bool {
        let bits = win32::WS_EX_TRANSPARENT | win32::WS_EX_LAYERED;
        if enabled {
            win32::add_ex_style(self.hwnd(), bits)
        } else {
            win32::remove_ex_style(self.hwnd(), bits)
        }
    }

    /// 当前是否点透。
    pub fn is_click_through(&self) -> bool {
        win32::ex_style(self.hwnd()) & win32::WS_EX_TRANSPARENT != 0
    }

    /// 显示且不抢焦点（SW_SHOWNOACTIVATE + 置顶断言）。
    pub fn show_no_activate(&self) {
        win32::show_no_activate(self.hwnd());
    }

    /// 隐藏。
    pub fn hide(&self) {
        win32::hide_window(self.hwnd());
    }

    /// 当前是否可见。
    pub fn is_visible(&self) -> bool {
        win32::is_visible(self.hwnd())
    }

    /// 重新断言置顶（旧版每秒 moveTop 的等价实现）。
    pub fn assert_topmost(&self) -> bool {
        win32::assert_topmost(self.hwnd())
    }

    /// 以物理像素设置位置/大小。
    pub fn set_physical_rect(&self, rect: PhysicalRect) {
        win32::set_window_rect(self.hwnd(), rect.to_rect());
    }

    /// 当前外框矩形（物理像素）。
    pub fn physical_rect(&self) -> PhysicalRect {
        let rect = win32::window_rect(self.hwnd());
        PhysicalRect {
            x: rect.left,
            y: rect.top,
            width: rect.width(),
            height: rect.height(),
        }
    }

    /// 客户区尺寸（物理像素）。
    pub fn client_size(&self) -> (i32, i32) {
        let rect = win32::client_rect(self.hwnd());
        (rect.width(), rect.height())
    }

    /// 窗口 DPI。
    pub fn dpi(&self) -> u32 {
        win32::dpi_for_window(self.hwnd())
    }

    /// 缩放比（1.0 = 100%）。
    pub fn scale_factor(&self) -> f64 {
        self.dpi() as f64 / 96.0
    }

    /// 窗口所在显示器。
    pub fn monitor(&self) -> Option<MonitorInfo> {
        win32::monitor_info(self.hwnd())
    }

    /// 扩展样式快照。
    pub fn style_report(&self) -> StyleReport {
        StyleReport::sample(self.hwnd())
    }

    /// 窗口完整快照。
    pub fn info(&self) -> WindowInfo {
        WindowInfo::sample(self.hwnd())
    }

    /// 当前前台窗口。
    pub fn foreground(&self) -> Option<WindowRef> {
        let hwnd = win32::foreground_window();
        if hwnd == 0 {
            None
        } else {
            win32::window_ref(win32::hwnd(hwnd))
        }
    }

    /// 当前进程句柄/GDI/USER 计数。
    pub fn handle_stats(&self) -> HandleStats {
        win32::handle_stats()
    }

    /// 生命周期收尾：隐藏窗口并取消置顶（真正的 DestroyWindow 由 eframe 负责）。
    pub fn release(&self) {
        win32::hide_window(self.hwnd());
        win32::clear_topmost(self.hwnd());
    }
}
