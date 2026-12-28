//! WGC 抓屏会话：启动、帧槽（最新帧语义）、FPS 节流、停止释放。
//!
//! 线程模型：
//! - WGC 的帧回调跑在 `windows-capture` 自己创建的捕获线程上（free-threaded 模式）；
//! - 回调里做 FPS 节流（不满足间隔的帧直接丢弃，不产生 GPU 回读）；
//! - 通过间隔的帧回读到 CPU、转成 RGBA8，写入"最新帧槽"（覆盖旧帧，旧帧计为过期丢弃）；
//! - 识别方在任意线程用 [`CaptureSession::recv_timeout`] 取最新帧。
//!
//! 生命周期：[`CaptureSession::stop`]（以及 `Drop`）会向捕获线程发 `WM_QUIT` 并 join，
//! 由 `windows-capture` 关闭 FramePool / GraphicsCaptureSession 并释放 D3D11 设备。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use windows_capture::capture::{
    CaptureControl, Context, GraphicsCaptureApiError, GraphicsCaptureApiHandler,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{Error as WgcApiError, InternalCaptureControl};
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window as WgcWindow;

use crate::error::CaptureError;
use crate::frame::{clamp_region, copy_rgba8, CapturedFrame, PixelFormat};
use crate::throttle::{FrameThrottle, ThrottleConfig};
use crate::window::WindowInfo;

/// 抓屏配置。
#[derive(Debug, Clone, Copy)]
pub struct CaptureConfig {
    /// 帧节流配置（10/15 FPS 等）。
    pub throttle: ThrottleConfig,
    /// 是否尝试关闭 Win11 的 WGC 黄色抓屏边框（不支持时自动回退）。
    pub hide_border: bool,
    /// 是否把节流间隔交给 WGC `MinUpdateInterval`（Win11 支持时减少帧回调）。
    pub os_min_update_interval: bool,
    /// WGC 回读缓冲的像素格式；输出一律是 RGBA8。`Bgra8` 用于验证 CPU 交换路径。
    pub source_format: PixelFormat,
    /// 只回读该区域（帧内坐标，物理像素）；`None` = 整帧回读。
    ///
    /// 设置后 WGC 侧用 `CopySubresourceRegion` 只把该子矩形拷到 staging texture，
    /// 大幅降低 GPU→CPU 回读量与转换耗时；`CapturedFrame` 的宽高即该区域尺寸，
    /// `region` 记录夹紧后的实际区域。区域完全在帧外时该帧按错误处理。
    pub readback_region: Option<rp_core::capture::ScreenRegion>,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            throttle: ThrottleConfig::new(10),
            hide_border: true,
            os_min_update_interval: true,
            source_format: PixelFormat::Rgba8,
            readback_region: None,
        }
    }
}

impl CaptureConfig {
    /// 按目标 FPS 创建默认配置。
    #[must_use]
    pub fn with_fps(fps: u32) -> Self {
        Self {
            throttle: ThrottleConfig::new(fps),
            ..Self::default()
        }
    }
}

/// 抓屏会话元信息（首帧到达后可用）。
#[derive(Debug, Clone, Serialize)]
pub struct CaptureInfo {
    /// 目标窗口信息（含屏幕坐标/DPI）。
    pub window: WindowInfo,
    /// 抓屏帧宽（物理像素）。
    pub frame_width: u32,
    /// 抓屏帧高（物理像素）。
    pub frame_height: u32,
    /// 输出 RGBA8 的行字节数。
    pub stride: u32,
    /// WGC 回读来源格式。
    pub source_format: PixelFormat,
    /// 来源缓冲行字节数（诊断 padding）。
    pub source_row_pitch: u32,
    /// 帧左上角对应的屏幕物理像素坐标。
    pub frame_origin: (i32, i32),
    /// 窗口 DPI。
    pub dpi: u32,
    /// 是否实际关闭了抓屏边框。
    pub border_hidden: bool,
    /// 是否实际启用了系统级最小更新间隔。
    pub os_min_update_interval: bool,
    /// 配置的回读区域（`None` = 整帧）。
    pub readback_region: Option<rp_core::capture::ScreenRegion>,
}

impl CaptureInfo {
    /// 把帧内坐标（物理像素）映射到屏幕物理像素坐标。
    #[must_use]
    pub fn frame_to_screen(&self, x: i32, y: i32) -> (i32, i32) {
        (self.frame_origin.0 + x, self.frame_origin.1 + y)
    }

    /// 把帧内区域映射到屏幕物理像素区域（供浮窗定位卡牌区/标题区）。
    #[must_use]
    pub fn frame_region_to_screen(
        &self,
        region: rp_core::capture::ScreenRegion,
    ) -> rp_core::capture::ScreenRegion {
        rp_core::capture::ScreenRegion::new(
            self.frame_origin.0 + region.x,
            self.frame_origin.1 + region.y,
            region.width,
            region.height,
        )
    }
}

/// 抓屏统计快照。
#[derive(Debug, Clone, Default, Serialize)]
pub struct CaptureStats {
    /// WGC 回调到达的帧数。
    pub frames_arrived: u64,
    /// 被 FPS 节流丢弃的帧数。
    pub frames_throttled: u64,
    /// 成功回读并转换的帧数。
    pub frames_copied: u64,
    /// 写入帧槽时覆盖掉的过期帧数（消费端跟不上）。
    pub frames_replaced: u64,
    /// 被消费端取走的帧数。
    pub frames_delivered: u64,
    /// 回读/转换失败次数。
    pub copy_failures: u64,
    /// 最近一帧的回读 + 转换耗时（微秒）。
    pub last_copy_micros: u64,
    /// 平均回读 + 转换耗时（微秒）。
    pub avg_copy_micros: u64,
    /// 首帧到达的 Unix 毫秒时间戳（0 = 未到）。
    pub first_frame_unix_ms: u64,
    /// 会话是否已结束（窗口关闭或 stop）。
    pub closed: bool,
    /// 最近一次错误信息。
    pub last_error: Option<String>,
}

/// 等待帧超时原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecvTimeoutError {
    /// 超时前没有新帧。
    Timeout,
    /// 会话已停止或目标窗口已关闭。
    Closed,
}

#[derive(Debug, Default)]
struct StatsAtomics {
    frames_arrived: AtomicU64,
    frames_throttled: AtomicU64,
    frames_copied: AtomicU64,
    frames_replaced: AtomicU64,
    frames_delivered: AtomicU64,
    copy_failures: AtomicU64,
    last_copy_micros: AtomicU64,
    total_copy_micros: AtomicU64,
    first_frame_unix_ms: AtomicU64,
}

struct SlotState {
    frame: Option<CapturedFrame>,
    closed: bool,
    last_error: Option<String>,
}

struct FrameSlot {
    state: Mutex<SlotState>,
    cv: Condvar,
    stats: StatsAtomics,
}

impl FrameSlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(SlotState {
                frame: None,
                closed: false,
                last_error: None,
            }),
            cv: Condvar::new(),
            stats: StatsAtomics::default(),
        })
    }

    fn push(&self, frame: CapturedFrame) {
        let replaced = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            let replaced = state.frame.is_some();
            state.frame = Some(frame);
            replaced
        };
        if replaced {
            self.stats.frames_replaced.fetch_add(1, Ordering::Relaxed);
        }
        self.cv.notify_all();
    }

    fn recv_timeout(&self, timeout: Duration) -> Result<CapturedFrame, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            if let Some(frame) = state.frame.take() {
                drop(state);
                self.stats.frames_delivered.fetch_add(1, Ordering::Relaxed);
                return Ok(frame);
            }
            if state.closed {
                return Err(RecvTimeoutError::Closed);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            let (guard, _) = self
                .cv
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|err| err.into_inner());
            state = guard;
        }
    }

    fn latest(&self) -> Option<CapturedFrame> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .frame
            .take()
    }

    fn last_error(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .last_error
            .clone()
    }

    fn mark_closed(&self, error: Option<String>) {
        {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            if !state.closed {
                state.closed = true;
                if error.is_some() {
                    state.last_error = error;
                }
            }
        }
        self.cv.notify_all();
    }

    fn is_closed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .closed
    }

    fn stats(&self) -> CaptureStats {
        let stats = &self.stats;
        let copied = stats.frames_copied.load(Ordering::Relaxed);
        let total = stats.total_copy_micros.load(Ordering::Relaxed);
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        CaptureStats {
            frames_arrived: stats.frames_arrived.load(Ordering::Relaxed),
            frames_throttled: stats.frames_throttled.load(Ordering::Relaxed),
            frames_copied: copied,
            frames_replaced: stats.frames_replaced.load(Ordering::Relaxed),
            frames_delivered: stats.frames_delivered.load(Ordering::Relaxed),
            copy_failures: stats.copy_failures.load(Ordering::Relaxed),
            last_copy_micros: stats.last_copy_micros.load(Ordering::Relaxed),
            avg_copy_micros: total.checked_div(copied).unwrap_or(0),
            first_frame_unix_ms: stats.first_frame_unix_ms.load(Ordering::Relaxed),
            closed: state.closed,
            last_error: state.last_error.clone(),
        }
    }
}

/// 帧处理错误（会让 WGC 捕获线程停止）。
#[derive(Debug, thiserror::Error)]
pub enum HandlerError {
    /// 从 D3D11 staging texture 回读失败。
    #[error("读取帧缓冲失败：{0}")]
    Buffer(String),
    /// 帧尺寸为 0。
    #[error("帧尺寸非法：{0}x{1}")]
    InvalidSize(u32, u32),
    /// 配置的回读区域完全在帧外。
    #[error("回读区域完全在帧外：{0:?}")]
    InvalidRegion(rp_core::capture::ScreenRegion),
}

#[derive(Clone)]
struct HandlerFlags {
    slot: Arc<FrameSlot>,
    throttle: ThrottleConfig,
    source_format: PixelFormat,
    readback_region: Option<rp_core::capture::ScreenRegion>,
}

struct CaptureHandler {
    slot: Arc<FrameSlot>,
    throttle: FrameThrottle,
    source_format: PixelFormat,
    readback_region: Option<rp_core::capture::ScreenRegion>,
    frame_index: u64,
    consecutive_errors: u32,
}

impl GraphicsCaptureApiHandler for CaptureHandler {
    type Flags = HandlerFlags;
    type Error = HandlerError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            slot: ctx.flags.slot,
            throttle: FrameThrottle::new(ctx.flags.throttle),
            source_format: ctx.flags.source_format,
            readback_region: ctx.flags.readback_region,
            frame_index: 0,
            consecutive_errors: 0,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let slot = Arc::clone(&self.slot);
        let stats = &slot.stats;
        stats.frames_arrived.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        if !self.throttle.should_deliver(now) {
            stats.frames_throttled.fetch_add(1, Ordering::Relaxed);
            return Ok(());
        }
        let started = Instant::now();
        match self.copy_frame(frame) {
            Ok(mut captured) => {
                let micros = started.elapsed().as_micros() as u64;
                captured.copy_micros = micros.min(u64::from(u32::MAX)) as u32;
                stats.frames_copied.fetch_add(1, Ordering::Relaxed);
                stats.last_copy_micros.store(micros, Ordering::Relaxed);
                stats.total_copy_micros.fetch_add(micros, Ordering::Relaxed);
                let _ = stats.first_frame_unix_ms.compare_exchange(
                    0,
                    captured.captured_unix_ms,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
                self.consecutive_errors = 0;
                slot.push(captured);
                Ok(())
            }
            Err(err) => {
                stats.copy_failures.fetch_add(1, Ordering::Relaxed);
                self.consecutive_errors += 1;
                if self.consecutive_errors >= 10 {
                    self.slot.mark_closed(Some(err.to_string()));
                    control.stop();
                    return Err(err);
                }
                Ok(())
            }
        }
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.slot.mark_closed(Some("目标窗口已关闭".to_string()));
        Ok(())
    }
}

impl CaptureHandler {
    fn copy_frame(&mut self, frame: &mut Frame) -> Result<CapturedFrame, HandlerError> {
        let frame_width = frame.width();
        let frame_height = frame.height();
        if frame_width == 0 || frame_height == 0 {
            return Err(HandlerError::InvalidSize(frame_width, frame_height));
        }
        // 只回读配置的区域（帧内坐标）；未配置或整帧时走全帧回读。
        let region = match self.readback_region {
            Some(requested) => clamp_region(requested, frame_width, frame_height)
                .ok_or(HandlerError::InvalidRegion(requested))?,
            None => rp_core::capture::ScreenRegion::new(0, 0, frame_width, frame_height),
        };
        let full_frame = region.x == 0
            && region.y == 0
            && region.width == frame_width
            && region.height == frame_height;
        let (data, source_row_pitch) = {
            let mut buffer = if full_frame {
                frame
                    .buffer()
                    .map_err(|err| HandlerError::Buffer(err.to_string()))?
            } else {
                frame
                    .buffer_crop(
                        region.x as u32,
                        region.y as u32,
                        region.right() as u32,
                        region.bottom() as u32,
                    )
                    .map_err(|err| HandlerError::Buffer(err.to_string()))?
            };
            let row_pitch = buffer.row_pitch();
            let raw = buffer.as_raw_buffer();
            let data = copy_rgba8(
                raw,
                region.width,
                region.height,
                row_pitch,
                self.source_format,
            );
            let expected = region.width as usize * region.height as usize * 4;
            if data.len() != expected {
                return Err(HandlerError::Buffer(format!(
                    "短读：期望 {expected} 字节，实际 {}（region={region:?} row_pitch={row_pitch}）",
                    data.len()
                )));
            }
            (data, row_pitch)
        };
        let qpc_100ns = frame.timestamp().map(|ts| ts.Duration).unwrap_or(0);
        let frame_index = self.frame_index;
        self.frame_index += 1;
        Ok(CapturedFrame {
            width: region.width,
            height: region.height,
            stride: region.width * 4,
            data,
            region,
            captured_unix_ms: rp_core::now_unix_ms(),
            qpc_100ns,
            frame_index,
            source_row_pitch,
            copy_micros: 0,
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct UsedSettings {
    border_hidden: bool,
    os_min_update_interval: bool,
}

/// 一个正在运行的 WGC 抓屏会话。
pub struct CaptureSession {
    control: Option<CaptureControl<CaptureHandler, HandlerError>>,
    slot: Arc<FrameSlot>,
    window: WindowInfo,
    config: CaptureConfig,
    used: UsedSettings,
    started_at: Instant,
    info: Mutex<Option<CaptureInfo>>,
}

impl CaptureSession {
    /// 启动对指定窗口的抓屏。
    ///
    /// 失败时已自动尝试降级（关闭边框、系统级最小更新间隔）并在不支持时回退。
    pub fn start(window: &WindowInfo, config: CaptureConfig) -> Result<Self, CaptureError> {
        if window.minimized {
            return Err(CaptureError::InvalidWindow(format!(
                "窗口已最小化（hwnd=0x{:X}），WGC 只能抓到黑屏",
                window.hwnd
            )));
        }
        if !window.visible {
            return Err(CaptureError::InvalidWindow(format!(
                "窗口不可见（hwnd=0x{:X}）",
                window.hwnd
            )));
        }
        if !crate::window::is_window_alive(window.hwnd) {
            return Err(CaptureError::InvalidWindow(format!(
                "窗口已不存在（hwnd=0x{:X}），目标进程可能已退出",
                window.hwnd
            )));
        }
        let slot = FrameSlot::new();
        let flags = HandlerFlags {
            slot: Arc::clone(&slot),
            throttle: config.throttle,
            source_format: config.source_format,
            readback_region: config.readback_region,
        };
        let color_format = match config.source_format {
            PixelFormat::Rgba8 => ColorFormat::Rgba8,
            PixelFormat::Bgra8 => ColorFormat::Bgra8,
        };
        let (control, used) =
            start_with_fallbacks(window.capture_window(), flags, color_format, config)?;
        Ok(Self {
            control: Some(control),
            slot,
            window: window.clone(),
            config,
            used,
            started_at: Instant::now(),
            info: Mutex::new(None),
        })
    }

    /// 阻塞等待下一帧（最多 `timeout`）。
    pub fn recv_timeout(&self, timeout: Duration) -> Result<CapturedFrame, RecvTimeoutError> {
        let frame = self.slot.recv_timeout(timeout)?;
        self.note_frame(&frame);
        Ok(frame)
    }

    /// 记录/刷新首帧元信息：窗口 resize / 分辨率切换后帧池会重建，
    /// 帧尺寸变化时同步刷新 `CaptureInfo`，保证浮窗拿到的 frame_origin 与当前帧尺寸匹配。
    fn note_frame(&self, frame: &CapturedFrame) {
        let mut info = self.info.lock().unwrap_or_else(|err| err.into_inner());
        let stale = info.as_ref().is_none_or(|current| {
            current.frame_width != frame.width || current.frame_height != frame.height
        });
        if stale {
            *info = Some(self.build_info(frame));
        }
    }

    /// 等待首帧；超时/关闭映射为 [`CaptureError`]。
    pub fn wait_first_frame(&self, timeout: Duration) -> Result<CapturedFrame, CaptureError> {
        match self.recv_timeout(timeout) {
            Ok(frame) => Ok(frame),
            Err(RecvTimeoutError::Timeout) => {
                Err(CaptureError::FirstFrameTimeout(timeout.as_millis() as u64))
            }
            Err(RecvTimeoutError::Closed) => Err(CaptureError::Closed),
        }
    }

    /// 取走帧槽里最新的帧（不阻塞）。同样会刷新 `CaptureInfo`。
    pub fn latest_frame(&self) -> Option<CapturedFrame> {
        let frame = self.slot.latest()?;
        self.note_frame(&frame);
        Some(frame)
    }

    /// 统计快照。
    #[must_use]
    pub fn stats(&self) -> CaptureStats {
        self.slot.stats()
    }

    /// 目标窗口信息。
    #[must_use]
    pub fn window(&self) -> &WindowInfo {
        &self.window
    }

    /// 当前配置。
    #[must_use]
    pub const fn config(&self) -> CaptureConfig {
        self.config
    }

    /// 首帧后得到的抓屏元信息。
    #[must_use]
    pub fn info(&self) -> Option<CaptureInfo> {
        self.info
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    /// 会话运行时长。
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// 捕获线程是否已结束（窗口关闭等）。
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.control
            .as_ref()
            .is_none_or(CaptureControl::is_finished)
    }

    /// 会话是否已关闭（帧槽已标记 closed）。
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.slot.is_closed()
    }

    /// 重新读取目标窗口当前的屏幕矩形（DWM 扩展帧边界，物理像素）。
    ///
    /// 游戏窗口可能被移动/缩放，浮窗定位前应重新读取；窗口已销毁时回退到启动时快照。
    #[must_use]
    pub fn current_window_bounds(&self) -> rp_core::capture::ScreenRegion {
        crate::window::window_geometry(self.window.hwnd)
            .map_or(self.window.bounds, |geometry| geometry.bounds)
    }

    /// 把帧内坐标（物理像素）映射到**当前**屏幕坐标。
    ///
    /// 与 [`CaptureInfo::frame_to_screen`] 的区别：这里每次都会重新读取窗口位置，
    /// 适合浮窗在目标窗口移动后重新定位。窗口已销毁时返回 `None`。
    #[must_use]
    pub fn frame_to_screen(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let window = crate::window::window_info_by_hwnd(self.window.hwnd).ok()?;
        let info = self.info()?;
        let (origin_x, origin_y) = window.capture_origin(info.frame_width, info.frame_height);
        Some((origin_x + x, origin_y + y))
    }

    /// 把帧内区域映射到**当前**屏幕区域（浮窗贴片定位用）。窗口已销毁时返回 `None`。
    #[must_use]
    pub fn frame_region_to_screen(
        &self,
        region: rp_core::capture::ScreenRegion,
    ) -> Option<rp_core::capture::ScreenRegion> {
        let (x, y) = self.frame_to_screen(region.x, region.y)?;
        Some(rp_core::capture::ScreenRegion::new(
            x,
            y,
            region.width,
            region.height,
        ))
    }

    /// 最近一次错误（窗口关闭、连续帧处理失败等）。
    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.slot.last_error()
    }

    /// 目标窗口句柄是否仍然有效（目标进程退出/窗口销毁后为 `false`）。
    #[must_use]
    pub fn window_is_alive(&self) -> bool {
        crate::window::is_window_alive(self.window.hwnd)
    }

    /// 等待会话结束（窗口关闭、捕获线程退出或已 `stop`），最多 `timeout`。
    ///
    /// 返回 `true` 表示会话已结束；`false` 表示超时仍存活。
    pub fn wait_closed(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.is_closed() || self.is_finished() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 停止抓屏并释放 D3D11/FramePool。可重复调用。
    pub fn stop(&mut self) -> Result<(), CaptureError> {
        let Some(control) = self.control.take() else {
            self.slot.mark_closed(None);
            return Ok(());
        };
        let result = control.stop();
        self.slot.mark_closed(None);
        match result {
            Ok(()) => Ok(()),
            Err(err) => Err(CaptureError::StopFailed(err.to_string())),
        }
    }

    fn build_info(&self, frame: &CapturedFrame) -> CaptureInfo {
        CaptureInfo {
            window: self.window.clone(),
            frame_width: frame.width,
            frame_height: frame.height,
            stride: frame.stride,
            source_format: self.config.source_format,
            source_row_pitch: frame.source_row_pitch,
            frame_origin: self.window.capture_origin(frame.width, frame.height),
            dpi: self.window.dpi,
            border_hidden: self.used.border_hidden,
            os_min_update_interval: self.used.os_min_update_interval,
            readback_region: self.config.readback_region,
        }
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn start_with_fallbacks(
    window: WgcWindow,
    flags: HandlerFlags,
    color_format: ColorFormat,
    config: CaptureConfig,
) -> Result<(CaptureControl<CaptureHandler, HandlerError>, UsedSettings), CaptureError> {
    let mut border_hidden = config.hide_border;
    let mut os_min_update =
        config.os_min_update_interval && config.throttle.os_min_update_interval().is_some();
    for _ in 0..4 {
        let border = if border_hidden {
            DrawBorderSettings::WithoutBorder
        } else {
            DrawBorderSettings::Default
        };
        let min_update = if os_min_update {
            config.throttle.os_min_update_interval().map_or(
                MinimumUpdateIntervalSettings::Default,
                MinimumUpdateIntervalSettings::Custom,
            )
        } else {
            MinimumUpdateIntervalSettings::Default
        };
        let settings = Settings::new(
            window,
            CursorCaptureSettings::Default,
            border,
            SecondaryWindowSettings::Default,
            min_update,
            DirtyRegionSettings::Default,
            color_format,
            flags.clone(),
        );
        match CaptureHandler::start_free_threaded(settings) {
            Ok(control) => {
                return Ok((
                    control,
                    UsedSettings {
                        border_hidden,
                        os_min_update_interval: os_min_update,
                    },
                ));
            }
            Err(err) => {
                if border_hidden && is_border_unsupported(&err) {
                    border_hidden = false;
                    continue;
                }
                if os_min_update && is_min_update_unsupported(&err) {
                    os_min_update = false;
                    continue;
                }
                return Err(CaptureError::StartFailed(err.to_string()));
            }
        }
    }
    Err(CaptureError::StartFailed(
        "WGC 启动降级重试次数超限".to_string(),
    ))
}

fn is_border_unsupported(err: &GraphicsCaptureApiError<HandlerError>) -> bool {
    matches!(
        err,
        GraphicsCaptureApiError::GraphicsCaptureApiError(WgcApiError::BorderConfigUnsupported)
    )
}

fn is_min_update_unsupported(err: &GraphicsCaptureApiError<HandlerError>) -> bool {
    matches!(
        err,
        GraphicsCaptureApiError::GraphicsCaptureApiError(
            WgcApiError::MinimumUpdateIntervalUnsupported
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_delivers_latest_and_counts_replaced() {
        let slot = FrameSlot::new();
        let frame = |index: u64| CapturedFrame {
            width: 1,
            height: 1,
            stride: 4,
            data: vec![0; 4],
            region: rp_core::capture::ScreenRegion::new(0, 0, 1, 1),
            captured_unix_ms: index,
            qpc_100ns: 0,
            frame_index: index,
            source_row_pitch: 4,
            copy_micros: 0,
        };
        slot.push(frame(0));
        slot.push(frame(1));
        assert_eq!(slot.stats().frames_replaced, 1);
        let got = slot.recv_timeout(Duration::from_millis(10)).unwrap();
        assert_eq!(got.frame_index, 1);
        assert_eq!(slot.stats().frames_delivered, 1);
    }

    #[test]
    fn slot_reports_timeout_then_closed() {
        let slot = FrameSlot::new();
        assert_eq!(
            slot.recv_timeout(Duration::from_millis(5)),
            Err(RecvTimeoutError::Timeout)
        );
        slot.mark_closed(Some("window closed".to_string()));
        assert_eq!(
            slot.recv_timeout(Duration::from_millis(5)),
            Err(RecvTimeoutError::Closed)
        );
        assert_eq!(slot.stats().last_error.as_deref(), Some("window closed"));
    }

    fn tiny_frame(index: u64) -> CapturedFrame {
        CapturedFrame {
            width: 1,
            height: 1,
            stride: 4,
            data: vec![0; 4],
            region: rp_core::capture::ScreenRegion::new(0, 0, 1, 1),
            captured_unix_ms: index,
            qpc_100ns: 0,
            frame_index: index,
            source_row_pitch: 4,
            copy_micros: 0,
        }
    }

    #[test]
    fn slot_drains_pending_frame_after_close() {
        // 关闭时槽里还有一帧：先交付该帧，再返回 Closed（不丢最后一帧）。
        let slot = FrameSlot::new();
        slot.push(tiny_frame(7));
        slot.mark_closed(Some("目标窗口已关闭".to_string()));
        let frame = slot.recv_timeout(Duration::from_millis(10)).unwrap();
        assert_eq!(frame.frame_index, 7);
        assert_eq!(
            slot.recv_timeout(Duration::from_millis(10)),
            Err(RecvTimeoutError::Closed)
        );
        assert_eq!(slot.last_error().as_deref(), Some("目标窗口已关闭"));
    }

    #[test]
    fn mark_closed_is_idempotent_and_keeps_first_error() {
        let slot = FrameSlot::new();
        slot.mark_closed(Some("first".to_string()));
        slot.mark_closed(Some("second".to_string()));
        slot.mark_closed(None);
        assert!(slot.is_closed());
        assert_eq!(slot.last_error().as_deref(), Some("first"));
        assert!(slot.stats().closed);
    }

    fn sample_window(hwnd: isize, visible: bool, minimized: bool) -> crate::window::WindowInfo {
        crate::window::WindowInfo {
            hwnd,
            title: "test".to_string(),
            class_name: "TestClass".to_string(),
            process_id: 0,
            process_name: "test.exe".to_string(),
            bounds: rp_core::capture::ScreenRegion::new(0, 0, 100, 100),
            client_origin: (0, 0),
            client_width: 100,
            client_height: 100,
            dpi: 96,
            visible,
            minimized,
            foreground: false,
        }
    }

    #[test]
    fn start_rejects_minimized_window_snapshot() {
        let window = sample_window(0x1234, true, true);
        let err = match CaptureSession::start(&window, CaptureConfig::default()) {
            Ok(_) => panic!("应拒绝该窗口"),
            Err(err) => err,
        };
        assert!(matches!(err, CaptureError::InvalidWindow(_)), "err={err}");
        assert!(err.to_string().contains("最小化"));
    }

    #[test]
    fn start_rejects_invisible_window_snapshot() {
        let window = sample_window(0x1234, false, false);
        let err = match CaptureSession::start(&window, CaptureConfig::default()) {
            Ok(_) => panic!("应拒绝该窗口"),
            Err(err) => err,
        };
        assert!(matches!(err, CaptureError::InvalidWindow(_)), "err={err}");
        assert!(err.to_string().contains("不可见"));
    }

    #[test]
    fn start_rejects_stale_hwnd() {
        // 句柄不存在（目标进程已退出/窗口已销毁）：不会创建捕获线程，直接报错。
        let window = sample_window(crate::window::destroyed_test_hwnd(), true, false);
        let err = match CaptureSession::start(&window, CaptureConfig::default()) {
            Ok(_) => panic!("应拒绝该窗口"),
            Err(err) => err,
        };
        assert!(matches!(err, CaptureError::InvalidWindow(_)), "err={err}");
        assert!(err.to_string().contains("不存在"), "err={err}");
    }
}
