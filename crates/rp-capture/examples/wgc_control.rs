//! 控制实验：只用 windows-capture 起停（空帧处理、不做 D3D 回读），测量每轮句柄增长。
//!
//! 用来区分生命周期句柄增长来自：
//! - WGC/windows-capture 的会话创建与销毁（本实验仍保留）；
//! - 本 crate 的帧回读/帧槽/节流路径（本实验跳过）。
//!
//! 用法：cargo run -p rp-capture --example wgc_control -- --title notepad-fixture --cycles 40

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window as WgcWindow;

use rp_capture::window::{self, WindowQuery};

struct NoopHandler {
    seen: Arc<AtomicBool>,
}

impl GraphicsCaptureApiHandler for NoopHandler {
    type Flags = Arc<AtomicBool>;
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { seen: ctx.flags })
    }

    fn on_frame_arrived(
        &mut self,
        _frame: &mut Frame,
        control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        self.seen.store(true, Ordering::Relaxed);
        control.stop();
        Ok(())
    }
}

fn handles() -> u32 {
    unsafe {
        let mut count = 0u32;
        let _ = GetProcessHandleCount(GetCurrentProcess(), &mut count);
        count
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut title = "notepad-fixture".to_string();
    let mut cycles = 40u32;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--title" => {
                index += 1;
                if let Some(value) = args.get(index) {
                    title = value.clone();
                }
            }
            "--cycles" => {
                index += 1;
                cycles = args.get(index).and_then(|v| v.parse().ok()).unwrap_or(40);
            }
            other => eprintln!("忽略参数 {other}"),
        }
        index += 1;
    }
    let _ = window::ensure_dpi_awareness();
    let target = match window::find_window(&WindowQuery::by_title(title)) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            std::process::exit(1);
        }
    };
    let wgc_window = WgcWindow::from_raw_hwnd(target.hwnd as *mut std::ffi::c_void);
    let before = handles();
    println!(
        "control: window=0x{:X} before_handles={before}",
        target.hwnd
    );
    let mut failures = 0u32;
    for cycle in 0..cycles {
        let seen = Arc::new(AtomicBool::new(false));
        let settings = Settings::new(
            wgc_window,
            CursorCaptureSettings::Default,
            DrawBorderSettings::WithoutBorder,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Rgba8,
            Arc::clone(&seen),
        );
        match NoopHandler::start_free_threaded(settings) {
            Ok(control) => {
                let deadline = Instant::now() + Duration::from_secs(5);
                while !seen.load(Ordering::Relaxed) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if seen.load(Ordering::Relaxed) {
                    let _ = control.wait();
                } else {
                    failures += 1;
                    let _ = control.stop();
                }
            }
            Err(err) => {
                failures += 1;
                eprintln!("cycle {cycle} start failed: {err}");
            }
        }
        if cycle % 5 == 4 || cycle + 1 == cycles {
            println!("cycle {:>3}/{} handles={}", cycle + 1, cycles, handles());
        }
    }
    let after = handles();
    println!(
        "control: after_handles={after} delta={} failures={failures}",
        after as i64 - before as i64
    );
}
