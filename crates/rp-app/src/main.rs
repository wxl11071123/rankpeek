//! RankPeek Rust 版原生桌面入口（eframe/egui 0.37）。
//!
//! 按旧版 RP 1.6.1：frameless 窗口（默认 1200×800、最小 900×600、恢复上次 bounds），
//! 标题栏/侧栏/页面都由 app 模块自绘。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// UI 还原过渡期：保留旧版工具/数据函数，避免 dead_code 噪声。
#![allow(dead_code)]

mod announcements_ui;
mod app;
mod asset_cache;
mod asset_local;
mod assets;
mod champions;
mod cloud;
mod data;
mod elevation;
mod game_catalog;
mod home_state;
#[allow(dead_code)]
mod i18n;
mod icon;
mod legacy_matches;
mod logs;
mod match_detail_ui;
mod match_history_data;
mod opgg_window;
mod pages;
mod portable_session;
mod privacy;
mod recommend_update;
mod reports;
mod settings_store;
mod sidebar;
mod single_instance;
mod storage_bootstrap;
mod theme;
mod timeline_data;
mod titlebar;
mod tray;
mod window_chrome;

use eframe::egui;

/// 旧版默认内容区尺寸。
const DEFAULT_SIZE: [f32; 2] = [1200.0, 800.0];
/// 旧版最小内容区尺寸。
const MIN_SIZE: [f32; 2] = [900.0, 600.0];

fn main() -> eframe::Result<()> {
    // Overlay inherits the session and pinned data pack from its parent.
    if std::env::args().any(|arg| arg == "--overlay-ipc-stdio") {
        return run_overlay_ipc_child();
    }
    let portable = storage_bootstrap::is_portable();
    // Give the Rust taskbar group its own identity before any top-level window exists.
    #[cfg(windows)]
    {
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> i32;
        }
        let id: Vec<u16> = "io.rankpeek.rust.desktop\0".encode_utf16().collect();
        // SAFETY: id is NUL-terminated and stays alive throughout the call.
        let hr = unsafe { SetCurrentProcessExplicitAppUserModelID(id.as_ptr()) };
        if hr < 0 {
            eprintln!("RankPeek taskbar identity failed: {hr:#x}");
        }
    }
    // 单实例：第二个实例提示“已在运行”后退出；锁不可用时提示并退出。
    // 提权实例（--elevated-restart）最多等 12s，让旧实例优雅退出后接管（旧版行为）。
    let lock_result = if elevation::is_elevated_restart() {
        elevation::acquire_instance_lock_with_retry(elevation::INSTANCE_RETRY_TIMEOUT)
    } else {
        single_instance::acquire()
    };
    let _instance_lock = match lock_result {
        Ok(lock) => Some(lock),
        Err(single_instance::LockError::AlreadyRunning(pid)) => {
            single_instance::show_already_running(pid);
            return Ok(());
        }
        Err(_) => {
            single_instance::startup_error();
            return Ok(());
        }
    };
    let _session = if portable {
        match portable_session::session(&portable_session::base()) {
            Ok(session) => {
                portable_session::configure(&session);
                Some(session)
            }
            Err(_) => {
                single_instance::startup_error();
                return Ok(());
            }
        }
    } else {
        None
    };
    recommend_update::select_at_startup();

    // 计划任务存在时普通启动静默提权（旧版 RankPeekElevated）；提权启动注册/刷新任务。
    if !portable {
        if let Ok(exe) = std::env::current_exe() {
            if elevation::try_silent_elevate_on_start(&exe) {
                return Ok(());
            }
            elevation::ensure_task_on_elevated_start();
        }
    }

    let persisted = settings_store::SettingsStore::new().load_or_detected();
    let bounds = persisted
        .as_ref()
        .and_then(|settings| settings.window_bounds());
    let env_window_size = env_size("RANKPEEK_WINDOW_SIZE");
    // 持久化位置/尺寸一律 clamp 到当前可见工作区：拔副屏/部分越界/超屏/-32000 → 可见或主屏居中。
    let persisted_restore = bounds.map(|bounds| {
        let requested = env_window_size.unwrap_or_else(|| bounds.size());
        let (x, y, w, h) =
            window_chrome::clamp_restore_bounds(bounds.x, bounds.y, requested[0], requested[1]);
        (egui::pos2(x, y), [w, h])
    });
    let initial_size = env_window_size
        .or_else(|| persisted_restore.map(|(_, size)| size))
        .unwrap_or(DEFAULT_SIZE);
    let mut viewport = egui::ViewportBuilder::default()
        .with_decorations(false)
        .with_inner_size(initial_size)
        .with_min_inner_size(MIN_SIZE)
        .with_resizable(true)
        .with_title("RankPeek")
        .with_icon(icon::app_icon());
    // 验收/截图用窗口位置覆盖（产品界面不暴露）：
    // - -2400,-1800 等离屏取证钩子原样保留；
    // - -32000 等旧屏外标记视为无效，让窗口按默认居中。
    let env_position = env_size("RANKPEEK_WINDOW_POS")
        .and_then(|pos| window_chrome::sanitize_env_position(pos[0], pos[1]))
        .map(|(x, y)| egui::pos2(x, y));
    let restore_position = env_position.or_else(|| persisted_restore.map(|(position, _)| position));
    if let Some(position) = restore_position {
        viewport = viewport.with_position(position);
    }
    if std::env::var("RANKPEEK_START_INACTIVE").as_deref() == Ok("1") {
        viewport = viewport.with_active(false);
    }
    let options = eframe::NativeOptions {
        centered: restore_position.is_none(),
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "RankPeek",
        options,
        Box::new(|cc| Ok(Box::new(app::RankPeekApp::new(cc)))),
    )
}

/// 海斗悬浮窗 IPC 子进程：只跑真实 overlay app，不注册托盘/不写主设置/不抢单实例锁。
fn run_overlay_ipc_child() -> eframe::Result<()> {
    use std::sync::Arc;

    let emitter = rp_overlay::ipc::IpcEmitter::stdout();
    let ready_emitter = emitter.clone();
    let state_emitter = emitter.clone();
    let options = rp_overlay::OverlayOptions {
        state: rp_overlay::OverlayState::Hidden,
        flags: rp_overlay::OverlayFlags {
            pinned: false,
            tab_enabled: true,
            interactive: false,
            auto_visible: true,
        },
        input: None,
        use_mock: false,
        hotkeys: true,
        demo: false,
        phase_demo: false,
        force_tab: false,
        rect: None,
        log_path: Some(
            std::env::temp_dir().join(format!("rankpeek-overlay-ipc-{}.log", std::process::id())),
        ),
        title: "RankPeekOverlayIPC".to_string(),
        exit_after: None,
        on_ready: Some(Box::new(move |handle| {
            if let Err(error) =
                rp_overlay::ipc::spawn_stdio_server_with_emitter(handle, ready_emitter.clone())
            {
                eprintln!("overlay IPC server 启动失败：{error}");
            }
        })),
        on_state: Some(Arc::new(move |event: rp_overlay::StateEvent| {
            state_emitter.emit(rp_overlay::ChildEvent::State {
                state: rp_overlay::ipc::WireState::from(event.state),
                effective: rp_overlay::ipc::WireState::from(event.effective),
                flags: rp_overlay::ipc::WireFlags::from_flags(event.flags),
            });
        })),
        log_echo: false,
        stress_show_hide: None,
        hold_after: None,
    };
    match rp_overlay::run(options) {
        Ok(()) => Ok(()),
        Err(error) => {
            eprintln!("overlay IPC 子进程失败：{error}");
            std::process::exit(1);
        }
    }
}

fn env_size(name: &str) -> Option<[f32; 2]> {
    let value = std::env::var(name).ok()?;
    let (width, height) = value.trim().split_once('x')?;
    let width = width.trim().parse::<f32>().ok()?;
    let height = height.trim().parse::<f32>().ok()?;
    if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
        Some([width, height])
    } else {
        None
    }
}
