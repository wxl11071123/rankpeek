//! rp-overlay 集成：把识别/推荐结果推进「局内三卡」浮窗，并截图存证。
//!
//! 集成方式（与 docs/research/overlay-notes.md `4.3 一致）：
//! 1. 主线程调用 `rp_overlay::run(OverlayOptions { on_ready, .. })`（阻塞）；
//! 2. on_ready 回调把 `OverlayHandle` 发给 worker 线程；
//! 3. worker 推送 `OverlayInput`（识别 + 推荐），显示三卡面板；
//! 4. worker 用 rp-capture 抓 overlay 窗口截图，随后 `shutdown()` 让主线程退出。

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    SRCCOPY,
};

use rp_core::client::{ClientSnapshot, ConnectionState};
use rp_core::game::GameflowPhase;
use rp_core::recognize::RecognitionResult;
use rp_core::recommend::RecommendationList;
use rp_overlay::{OverlayFlags, OverlayInput, OverlayOptions, OverlayState};

use crate::sources;

/// demo overlay 窗口标题。
pub const OVERLAY_TITLE: &str = "RankPeekOverlay-Demo";
/// demo overlay 固定物理像素矩形（x, y, w, h）；截图也抓这块屏幕区域。
pub const OVERLAY_RECT: (i32, i32, u32, u32) = (780, 86, 1000, 340);

/// overlay 演示证据。
pub struct OverlayEvidence {
    pub screenshot: Option<PathBuf>,
    pub log: PathBuf,
    pub error: Option<String>,
}

/// 启动 overlay（主线程阻塞），worker 推送结果并截图。
pub fn show(
    recognition: RecognitionResult,
    recommendations: Option<RecommendationList>,
    out_dir: &Path,
) -> OverlayEvidence {
    let _ = std::fs::create_dir_all(out_dir);
    let log_path = out_dir.join("overlay.log");
    let (sender, receiver) = mpsc::channel::<rp_overlay::OverlayHandle>();
    let shot_dir = out_dir.to_path_buf();
    let worker = std::thread::Builder::new()
        .name("rp-demo-overlay-driver".to_string())
        .spawn(move || -> Option<PathBuf> {
            let handle = receiver.recv_timeout(Duration::from_secs(10)).ok()?;
            let client = ClientSnapshot {
                state: ConnectionState::Connected,
                phase: GameflowPhase::InProgress,
                updated_at_unix_ms: rp_core::now_unix_ms(),
                ..ClientSnapshot::default()
            };
            let input = OverlayInput {
                haidou: None,
                client,
                recognition: Some(recognition),
                recommendations,
                champ_select: None,
                updated_at_unix_ms: rp_core::now_unix_ms(),
            };
            handle.set_input(input);
            handle.set_state(OverlayState::InGameThree);
            handle.set_pinned(true);
            handle.set_auto_visible(true);
            handle.show();
            // 等 eframe 完成首帧渲染/样式收敛后再截图。
            std::thread::sleep(Duration::from_millis(1800));
            let screenshot = capture_overlay_window(&shot_dir);
            handle.shutdown();
            screenshot
        })
        .ok();

    let options = OverlayOptions {
        state: OverlayState::InGameThree,
        flags: OverlayFlags {
            pinned: true,
            tab_enabled: false,
            interactive: false,
            auto_visible: true,
        },
        input: None,
        use_mock: false,
        hotkeys: false,
        demo: false,
        phase_demo: false,
        force_tab: false,
        // 固定物理像素矩形，保证截图区域确定（1000x340 为三卡面板逻辑尺寸，DPI 96 下 1:1）。
        rect: Some(rp_overlay::PhysicalRect {
            x: OVERLAY_RECT.0,
            y: OVERLAY_RECT.1,
            width: OVERLAY_RECT.2 as i32,
            height: OVERLAY_RECT.3 as i32,
        }),
        log_path: Some(log_path.clone()),
        title: OVERLAY_TITLE.to_string(),
        exit_after: Some(Duration::from_secs(30)),
        log_echo: true,
        on_state: None,
        on_ready: Some(Box::new(move |handle| {
            let _ = sender.send(handle);
        })),
        stress_show_hide: None,
        hold_after: None,
    };
    let run_error = rp_overlay::run(options).err().map(|err| err.to_string());
    let screenshot = worker.and_then(|handle| handle.join().ok()).flatten();
    OverlayEvidence {
        screenshot,
        log: log_path,
        error: run_error,
    }
}

/// 抓 overlay 所在屏幕区域（桌面 + 透明浮窗合成后的画面），保存 PNG。
fn capture_overlay_window(out_dir: &Path) -> Option<PathBuf> {
    let (width, height, data) = capture_screen_rect(
        OVERLAY_RECT.0,
        OVERLAY_RECT.1,
        OVERLAY_RECT.2,
        OVERLAY_RECT.3,
    )?;
    let path = out_dir.join(format!("overlay-{}.png", rp_core::now_unix_ms()));
    sources::save_png(&path, width, height, &data).ok()?;
    Some(path)
}

/// GDI BitBlt 抓屏幕矩形 -> 紧密 RGBA8（自上而下）。
fn capture_screen_rect(x: i32, y: i32, width: u32, height: u32) -> Option<(u32, u32, Vec<u8>)> {
    if width == 0 || height == 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        if screen.0.is_null() {
            return None;
        }
        let memory = CreateCompatibleDC(Some(screen));
        if memory.0.is_null() {
            ReleaseDC(None, screen);
            return None;
        }
        let bitmap = CreateCompatibleBitmap(screen, width as i32, height as i32);
        if bitmap.0.is_null() {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return None;
        }
        let old = SelectObject(memory, HGDIOBJ(bitmap.0));
        let mut rgba = Vec::new();
        if BitBlt(
            memory,
            0,
            0,
            width as i32,
            height as i32,
            Some(screen),
            x,
            y,
            SRCCOPY,
        )
        .is_ok()
        {
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = width as i32;
            info.bmiHeader.biHeight = -(height as i32);
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB.0;
            let mut buffer = vec![0u8; (width * height * 4) as usize];
            let lines = GetDIBits(
                memory,
                bitmap,
                0,
                height,
                Some(buffer.as_mut_ptr() as *mut c_void),
                &mut info,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                for pixel in buffer.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                    pixel[3] = 255;
                }
                rgba = buffer;
            }
        }
        SelectObject(memory, old);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        if rgba.is_empty() {
            None
        } else {
            Some((width, height, rgba))
        }
    }
}
