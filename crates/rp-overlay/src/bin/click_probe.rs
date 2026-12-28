//! 点透验收探针窗口（原生 Win32，不依赖 egui/eframe）。
//!
//! 用途：验证 overlay 点透模式下点击能落到下层窗口（跨进程真实点击，不是 WindowFromPoint）。
//! 用法：
//!   rp-overlay-probe --rect 500,300,700,400 --click-after 3000 --seconds 8 --log probe.log
//! 行为：创建置顶普通窗口 → 到 `--click-after` 毫秒时在窗口中心合成一次左键单击 →
//! 统计 WM_LBUTTONDOWN 次数 → 退出时输出 `PROBE_RESULT {"clicks":N}`。
//! 判定：overlay 点透生效时 clicks=1；overlay 拦截点击时 clicks=0。

// release 下不创建控制台窗口，避免终端窗口干扰 Z 序/前台窗口验收。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use rp_overlay::win32;

/// 收到的左键按下次数。
static CLICKS: AtomicU32 = AtomicU32::new(0);
/// 日志文件路径。
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

fn log_line(line: &str) {
    println!("{line}");
    if let Some(path) = LOG_PATH.get() {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

unsafe extern "system" fn probe_wndproc(
    hwnd: win32::HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        win32::WM_LBUTTONDOWN => {
            let count = CLICKS.fetch_add(1, Ordering::Relaxed) + 1;
            log_line(&format!("PROBE_CLICK {count}"));
            0
        }
        win32::WM_CLOSE => {
            // SAFETY: 关闭自己的窗口。
            unsafe {
                win32::DestroyWindow(hwnd);
            }
            0
        }
        win32::WM_DESTROY => {
            // SAFETY: 退出消息循环。
            unsafe {
                win32::PostQuitMessage(0);
            }
            0
        }
        // SAFETY: 其余消息交回系统默认处理。
        _ => unsafe { win32::DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn parse_args() -> (win32::RECT, u64, u64, Option<PathBuf>, bool, bool) {
    let mut rect = win32::RECT {
        left: 500,
        top: 300,
        right: 1200,
        bottom: 700,
    };
    let mut click_after = 3000u64;
    let mut seconds = 8u64;
    let mut log = None;
    let mut topmost = true;
    let mut transparent = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--rect" => {
                if let Some(value) = args.next() {
                    let parts: Vec<i32> = value
                        .split(',')
                        .filter_map(|part| part.trim().parse().ok())
                        .collect();
                    if parts.len() == 4 {
                        rect = win32::RECT {
                            left: parts[0],
                            top: parts[1],
                            right: parts[0] + parts[2],
                            bottom: parts[1] + parts[3],
                        };
                    }
                }
            }
            "--click-after" => {
                if let Some(value) = args.next() {
                    click_after = value.parse().unwrap_or(click_after);
                }
            }
            "--seconds" => {
                if let Some(value) = args.next() {
                    seconds = value.parse().unwrap_or(seconds);
                }
            }
            "--log" => {
                if let Some(value) = args.next() {
                    log = Some(PathBuf::from(value));
                }
            }
            "--no-topmost" => topmost = false,
            "--transparent" => transparent = true,
            _ => {}
        }
    }
    (rect, click_after, seconds, log, topmost, transparent)
}

fn main() -> ExitCode {
    let (rect, click_after_ms, seconds, log, topmost, transparent) = parse_args();
    if let Some(path) = log.clone() {
        let _ = LOG_PATH.set(path);
    }
    win32::set_dpi_awareness_pmv2();
    let class_name = win32::wide("RankPeekClickProbe");
    let title = win32::wide("RankPeekClickProbe");
    // SAFETY: 注册类、创建窗口、消息循环都是 Win32 标准流程。
    unsafe {
        let instance = win32::GetModuleHandleW(std::ptr::null());
        let class = win32::WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(probe_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: 0,
            hCursor: win32::LoadCursorW(std::ptr::null_mut(), win32::IDC_ARROW),
            hbrBackground: win32::COLOR_WINDOW_BRUSH,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        if win32::RegisterClassW(&class) == 0 {
            eprintln!("RegisterClassW 失败：{}", win32::last_error());
            return ExitCode::FAILURE;
        }
        let mut ex_style = if topmost {
            win32::WS_EX_TOPMOST as u32
        } else {
            0
        };
        if transparent {
            ex_style |= win32::WS_EX_TRANSPARENT as u32;
        }
        let hwnd = win32::CreateWindowExW(
            ex_style,
            class_name.as_ptr(),
            title.as_ptr(),
            win32::WS_OVERLAPPEDWINDOW | win32::WS_VISIBLE,
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null_mut(),
        );
        if hwnd.is_null() {
            eprintln!("CreateWindowExW 失败：{}", win32::last_error());
            return ExitCode::FAILURE;
        }
        win32::ShowWindow(hwnd, win32::SW_SHOW);
        win32::SetForegroundWindow(hwnd);
        let hwnd_value = hwnd as usize;
        let styles = rp_overlay::window::StyleReport::sample(hwnd);
        log_line(&format!(
            "PROBE_SHOWN {{\"hwnd\":{},\"rect\":[{},{},{},{}],\"topmost\":{},\"styles\":{}}}",
            hwnd_value,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            topmost,
            styles.to_json()
        ));

        // 自点击线程：到时间后在窗口中心合成一次真实左键单击，并记录点击后的前台窗口。
        let center = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(click_after_ms));
            log_line(&format!("PROBE_SEND_CLICK {},{}", center.0, center.1));
            win32::click_at(center.0, center.1);
            std::thread::sleep(Duration::from_millis(250));
            let foreground = win32::foreground_window();
            let described = win32::window_ref(win32::hwnd(foreground))
                .map(|window| window.summary())
                .unwrap_or_else(|| "<null>".to_string());
            log_line(&format!("PROBE_FOREGROUND {described}"));
            let under = win32::window_from_point(center.0, center.1)
                .map(|window| window.summary())
                .unwrap_or_else(|| "<null>".to_string());
            log_line(&format!("PROBE_WINDOW_FROM_POINT {under}"));
        });

        // 自动关闭线程。
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(seconds * 1000));
            win32::PostMessageW(hwnd_value as win32::HWND, win32::WM_CLOSE, 0, 0);
        });

        let mut msg = win32::MSG::default();
        loop {
            let result = win32::GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
            if result <= 0 {
                break;
            }
            win32::TranslateMessage(&msg);
            win32::DispatchMessageW(&msg);
        }
    }
    log_line(&format!(
        "PROBE_RESULT {{\"clicks\":{}}}",
        CLICKS.load(Ordering::Relaxed)
    ));
    ExitCode::SUCCESS
}
