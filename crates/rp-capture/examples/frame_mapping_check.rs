//! 验证：目标窗口移动后，浮窗定位用的帧→屏幕映射能实时刷新。
//!
//! 场景：overlay 贴片按“卡牌区屏幕矩形”定位；游戏窗口可能被移动。本示例
//! 抓一帧后把目标窗口移动 (dx,dy)，再调用 `CaptureSession::frame_region_to_screen`
//! 检查映射是否跟随窗口移动，最后恢复窗口位置。
//!
//! 只对本地测试窗口（如 notepad）使用；**不要对游戏窗口运行**。
//!
//! 用法：
//! ```text
//! cargo run -p rp-capture --example frame_mapping_check -- --title notepad-fixture --dx 100 --dy 50
//! ```

use std::ffi::c_void;
use std::process::ExitCode;
use std::time::Duration;

use rp_capture::session::{CaptureConfig, CaptureSession};
use rp_capture::window::{self, WindowQuery};
use rp_core::capture::ScreenRegion;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowRect, SetWindowPos, SWP_NOSIZE, SWP_NOZORDER,
};

fn main() -> ExitCode {
    let mut title: Option<String> = None;
    let mut process: Option<String> = None;
    let mut dx = 100i32;
    let mut dy = 50i32;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].clone();
        index += 1;
        let value = args.get(index).cloned();
        match flag.as_str() {
            "--title" => title = value,
            "--process" => process = value,
            "--dx" => dx = value.and_then(|raw| raw.parse().ok()).unwrap_or(100),
            "--dy" => dy = value.and_then(|raw| raw.parse().ok()).unwrap_or(50),
            other => {
                eprintln!("未知参数：{other}");
                return ExitCode::from(2);
            }
        }
        index += 1;
    }
    if title.is_none() && process.is_none() {
        eprintln!("需要 --title / --process（仅本地测试窗口）");
        return ExitCode::from(2);
    }
    let _ = window::ensure_dpi_awareness();
    let query = WindowQuery {
        hwnd: None,
        title_contains: title,
        process_name: process,
    };
    let target = match window::find_window(&query) {
        Ok(target) => target,
        Err(err) => {
            eprintln!("找窗口失败：{err}");
            return ExitCode::from(1);
        }
    };
    let mut session = match CaptureSession::start(&target, CaptureConfig::with_fps(10)) {
        Ok(session) => session,
        Err(err) => {
            eprintln!("启动抓屏失败：{err}");
            return ExitCode::from(1);
        }
    };
    let frame = match session.wait_first_frame(Duration::from_secs(5)) {
        Ok(frame) => frame,
        Err(err) => {
            eprintln!("等待首帧失败：{err}");
            let _ = session.stop();
            return ExitCode::from(1);
        }
    };
    let probe_region = ScreenRegion::new(0, 0, frame.width.min(100), frame.height.min(100));
    let before_bounds = session.current_window_bounds();
    let before = match session.frame_region_to_screen(probe_region) {
        Some(region) => region,
        None => {
            eprintln!("窗口已失效，无法映射");
            let _ = session.stop();
            return ExitCode::from(1);
        }
    };
    println!(
        "移动前：窗口边界 {:?}，帧内 {:?} → 屏幕 {:?}",
        before_bounds, probe_region, before
    );

    let hwnd = HWND(target.hwnd as *mut c_void);
    let move_to = |x: i32, y: i32| -> bool {
        unsafe { SetWindowPos(hwnd, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER) }.is_ok()
    };
    // SetWindowPos 用的是窗口矩形（含不可见的调整边框），DWM 边界与它有少量偏移，
    // 因此先记录原始窗口矩形用于恢复；映射正确性用“窗口实际边界位移”校验。
    let mut window_rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut window_rect) }.is_err() {
        eprintln!("读取窗口矩形失败");
        let _ = session.stop();
        return ExitCode::from(1);
    }
    if !move_to(window_rect.left + dx, window_rect.top + dy) {
        eprintln!("移动窗口失败（可能不是本地测试窗口）");
        let _ = session.stop();
        return ExitCode::from(1);
    }
    std::thread::sleep(Duration::from_millis(400));

    let after_bounds = session.current_window_bounds();
    let after = match session.frame_region_to_screen(probe_region) {
        Some(region) => region,
        None => {
            eprintln!("移动后窗口映射失败");
            let _ = session.stop();
            return ExitCode::from(1);
        }
    };
    println!(
        "移动后：窗口边界 {:?}，帧内 {:?} → 屏幕 {:?}",
        after_bounds, probe_region, after
    );
    let delta = (after.x - before.x, after.y - before.y);
    let bounds_delta = (
        after_bounds.x - before_bounds.x,
        after_bounds.y - before_bounds.y,
    );
    println!(
        "映射位移：({}, {})；窗口实际边界位移：({}, {})；请求移动：({}, {})（SetWindowPos 含隐藏边框偏移）",
        delta.0, delta.1, bounds_delta.0, bounds_delta.1, dx, dy
    );

    // 恢复窗口位置（用原始窗口矩形，避免 DWM 边框偏移累积）
    let restored = move_to(window_rect.left, window_rect.top);
    std::thread::sleep(Duration::from_millis(200));
    let _ = session.stop();

    if bounds_delta == (0, 0) {
        eprintln!("FAIL：窗口没有移动，测试无效");
        return ExitCode::from(2);
    }
    if delta != bounds_delta {
        eprintln!("FAIL：帧→屏幕映射没有跟随窗口移动（overlay 会错位）");
        return ExitCode::from(2);
    }
    if !restored {
        eprintln!("警告：窗口位置恢复失败");
    }
    println!("PASS：窗口移动后 frame_region_to_screen 实时刷新正确");
    ExitCode::SUCCESS
}
