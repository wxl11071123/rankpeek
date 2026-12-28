//! eframe App 实现与运行入口。
//!
//! 设计要点（与 docs/research/overlay-notes.md 对应）：
//! - 窗口用 eframe/egui 渲染，透明由 eframe 的 glutin 透明配置 + winit 的
//!   DwmEnableBlurBehindWindow 完成（per-pixel alpha）；
//! - 显示/隐藏、置顶、点透、扩展样式全部直接调 user32，**不使用** winit 的
//!   set_visible/set_cursor_hittest——winit 在应用样式差异时会把 GWL_EXSTYLE
//!   整体重写，因此每帧用 keep_styles 收敛；
//! - 隐藏时 eframe 只跑 `logic`（不渲染），热键轮询线程/心跳线程负责唤醒；
//! - 输入只读：`OverlayInput` 由 Mock 或外部 `OverlayHandle::set_input` 推送。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;

use crate::cli::CliOptions;
use crate::driver::{self, OverlayCommand, OverlayHandle};
use crate::error::{OverlayError, Result};
use crate::hotkeys::{Hotkey, HotkeyPoller};
use crate::input::OverlayInput;
use crate::log::EventLog;
use crate::mock::Mock;
use crate::state::{OverlayController, OverlayFlags, OverlayState};
use crate::state_events::{StateCallback, StateEvent};
use crate::ui;
use crate::win32::{HandleStats, MemoryStats};
use crate::window::{self, OverlayWindow, PhysicalRect};

/// 窗口就绪回调（拿到 [`OverlayHandle`] 后可由 rp-client watcher 线程推送数据）。
pub type OnReady = Box<dyn FnOnce(OverlayHandle) + Send>;

/// overlay 启动参数（独立运行与 rp-app 嵌入共用）。
pub struct OverlayOptions {
    /// 初始 base 状态。
    pub state: OverlayState,
    /// 行为开关。
    pub flags: OverlayFlags,
    /// 初始只读输入快照（None 且 use_mock 时用 Mock 数据）。
    pub input: Option<OverlayInput>,
    /// 是否使用 Mock 数据（今晚无真实对局时 true）。
    pub use_mock: bool,
    /// 是否启动全局热键轮询。
    pub hotkeys: bool,
    /// 自动轮播 5 个状态（截图/演示）。
    pub demo: bool,
    /// 用 Mock LCU 阶段驱动（验证进局/退局/断开自动隐藏）。
    pub phase_demo: bool,
    /// 模拟 TAB 按住（无真实键盘的验收钩子）。
    pub force_tab: bool,
    /// 固定窗口矩形（物理像素；None 时主屏居中顶部）。
    pub rect: Option<PhysicalRect>,
    /// 事件日志文件。
    pub log_path: Option<std::path::PathBuf>,
    /// 窗口标题。
    pub title: String,
    /// 启动后自动退出时长。
    pub exit_after: Option<Duration>,
    /// 窗口就绪回调。
    pub on_ready: Option<OnReady>,
    /// 状态变更回调（tick 内比对 state/effective/flags 后触发；None=不通知）。
    pub on_state: Option<StateCallback>,
    /// 事件日志是否 echo 到 stdout（子进程 IPC 模式必须 false，避免污染 JSONL）。
    pub log_echo: bool,
    /// 100 次 show/hide 压测次数。
    pub stress_show_hide: Option<u32>,
    /// 压测结束后保持时长（便于外部采样句柄）。
    pub hold_after: Option<Duration>,
}

impl Default for OverlayOptions {
    fn default() -> Self {
        Self {
            state: OverlayState::InGameThree,
            flags: OverlayFlags::default(),
            input: None,
            use_mock: true,
            hotkeys: true,
            demo: false,
            phase_demo: false,
            force_tab: false,
            rect: None,
            log_path: None,
            title: "RankPeekOverlay".to_string(),
            exit_after: None,
            on_ready: None,
            on_state: None,
            log_echo: true,
            stress_show_hide: None,
            hold_after: None,
        }
    }
}

impl OverlayOptions {
    /// 从命令行参数构造。
    pub fn from_cli(cli: CliOptions) -> Self {
        Self {
            state: cli.state,
            flags: OverlayFlags {
                pinned: cli.pinned,
                tab_enabled: !cli.tab_disabled,
                interactive: cli.interactive,
                auto_visible: !cli.no_auto_show,
            },
            input: None,
            use_mock: true,
            hotkeys: !cli.no_hotkeys,
            demo: cli.demo,
            phase_demo: cli.phase_demo,
            force_tab: cli.force_tab,
            rect: cli.rect,
            log_path: cli.log,
            title: cli.title,
            exit_after: cli.seconds.map(Duration::from_secs_f64),
            on_ready: None,
            on_state: None,
            log_echo: true,
            stress_show_hide: cli.stress_show_hide,
            hold_after: cli.hold_ms.map(Duration::from_millis),
        }
    }
}

/// 隐藏状态下的重绘心跳（`--no-hotkeys` 时兜底，保证状态机/退出计时仍推进）。
struct RepaintTicker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RepaintTicker {
    fn start(ctx: egui::Context) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let worker = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("rp-overlay-ticker".to_string())
            .spawn(move || {
                while !worker.load(Ordering::Relaxed) {
                    ctx.request_repaint();
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
            .ok();
        Self { stop, thread }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for RepaintTicker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 100 次 show/hide 压测结果。
#[derive(Debug, Clone, Copy)]
pub struct StressReport {
    /// 实际循环次数。
    pub cycles: u32,
    /// 压测前句柄/GDI/USER。
    pub before: HandleStats,
    /// 压测后句柄/GDI/USER。
    pub after: HandleStats,
    /// 压测前内存。
    pub before_memory: MemoryStats,
    /// 压测后内存。
    pub after_memory: MemoryStats,
    /// 总耗时（毫秒）。
    pub elapsed_ms: u128,
}

impl StressReport {
    /// 单行 JSON（验收日志）。
    pub fn to_json(&self) -> String {
        let (handles_delta, gdi_delta, user_delta) = self.after.delta_from(self.before);
        format!(
            "{{\"cycles\":{},\"elapsed_ms\":{},\"before\":{},\"after\":{},\"delta\":{{\"process_handles\":{},\"gdi_objects\":{},\"user_objects\":{}}},\"memory_delta_bytes\":{}}}",
            self.cycles,
            self.elapsed_ms,
            self.before.to_json(),
            self.after.to_json(),
            handles_delta,
            gdi_delta,
            user_delta,
            self.after_memory.working_set_bytes as i64 - self.before_memory.working_set_bytes as i64
        )
    }

    /// 是否通过泄漏判定（句柄/GDI/USER 增量在阈值内）。
    pub fn is_clean(&self) -> bool {
        let (handles, gdi, user) = self.after.delta_from(self.before);
        handles <= 8 && gdi <= 2 && user <= 2
    }
}

/// 压测线程共享结果。
struct StressRun {
    report: Arc<Mutex<Option<StressReport>>>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StressRun {
    fn start(hwnd: usize, cycles: u32, wake: impl Fn() + Send + 'static) -> Self {
        let report = Arc::new(Mutex::new(None));
        let done = Arc::new(AtomicBool::new(false));
        let report_worker = Arc::clone(&report);
        let done_worker = Arc::clone(&done);
        let thread = std::thread::Builder::new()
            .name("rp-overlay-stress".to_string())
            .spawn(move || {
                let window = OverlayWindow::from_raw(hwnd);
                std::thread::sleep(Duration::from_millis(800));
                let before = window.handle_stats();
                let before_memory = win32_memory();
                let started = Instant::now();
                for _ in 0..cycles {
                    window.show_no_activate();
                    std::thread::sleep(Duration::from_millis(25));
                    window.hide();
                    std::thread::sleep(Duration::from_millis(15));
                }
                std::thread::sleep(Duration::from_millis(300));
                let after = window.handle_stats();
                let after_memory = win32_memory();
                if let Ok(mut slot) = report_worker.lock() {
                    *slot = Some(StressReport {
                        cycles,
                        before,
                        after,
                        before_memory,
                        after_memory,
                        elapsed_ms: started.elapsed().as_millis(),
                    });
                }
                done_worker.store(true, Ordering::Relaxed);
                wake();
            })
            .ok();
        Self {
            report,
            done,
            thread,
        }
    }

    fn poll(&self) -> Option<StressReport> {
        if !self.done.load(Ordering::Relaxed) {
            return None;
        }
        self.report.lock().ok().and_then(|slot| *slot)
    }
}

impl Drop for StressRun {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn win32_memory() -> MemoryStats {
    crate::win32::memory_stats()
}

/// 自动演示状态。
struct DemoState {
    index: usize,
    next_at: Instant,
}

/// LCU 阶段演示序列（阶段, 是否连接）。
const PHASE_DEMO_SEQUENCE: [(rp_core::game::GameflowPhase, bool); 4] = [
    (rp_core::game::GameflowPhase::ChampSelect, true),
    (rp_core::game::GameflowPhase::InProgress, true),
    (rp_core::game::GameflowPhase::EndOfGame, true),
    (rp_core::game::GameflowPhase::InProgress, false),
];

/// overlay 主 App。
pub struct OverlayApp {
    hud: crate::hud::Hud,
    card_strip: crate::card_window::Window,
    window: OverlayWindow,
    options: OverlayOptions,
    controller: OverlayController,
    input: OverlayInput,
    use_mock: bool,
    handle: OverlayHandle,
    commands: Receiver<OverlayCommand>,
    hotkeys: Option<HotkeyPoller>,
    ticker: Option<RepaintTicker>,
    stress: Option<StressRun>,
    demo: Option<DemoState>,
    phase_demo: Option<DemoState>,
    log: EventLog,
    info: window::WindowInfo,
    font: Option<&'static str>,
    started: Instant,
    exit_at: Option<Instant>,
    last_visible: bool,
    last_click_through: bool,
    last_topmost_assert: Instant,
    last_state: OverlayState,
    /// 最后一次已发出的状态事件（None=尚未发）。
    emitted_state: Option<StateEvent>,
    frames: u64,
}

impl OverlayApp {
    fn new(
        cc: &eframe::CreationContext<'_>,
        options: OverlayOptions,
        mut log: EventLog,
    ) -> Result<Self> {
        let window = OverlayWindow::from_creation_context(cc)?;
        // Apply before positioning or showing the first frame. winit can subsequently
        // rewrite the extended styles, so also reject activation in the message path.
        window.apply_overlay_styles();
        if !crate::win32::install_no_activate(window.hwnd()) {
            log.log("STYLE", "WM_MOUSEACTIVATE 保护安装失败，保留窗口样式保护");
        }
        let font = ui::install_fonts(&cc.egui_ctx);
        let dpi = window.dpi();
        let mut controller = OverlayController::new(options.state, options.flags);
        if options.force_tab {
            controller.set_tab_held(true);
        }
        // 初始窗口尺寸按状态布局（TAB 预览更矮、选人更高）。
        let (initial_width, initial_height) = ui::preferred_logical_size(controller.effective());
        let rect = options
            .rect
            .unwrap_or_else(|| window::default_physical_rect(initial_width, initial_height, dpi));
        window.set_physical_rect(rect);

        let click_through = !controller.flags().interactive;
        window.keep_styles(click_through);

        let (handle, commands) = driver::channel();
        let use_mock = options.use_mock;
        let mut input = options.input.clone().unwrap_or_default();
        if use_mock {
            input = Mock::input(controller.effective());
        }

        let info = window.info();
        log.log(
            "INIT",
            &format!(
                "state={} flags={} mock={use_mock} font={font:?}",
                controller.effective().as_cli(),
                controller.flags().to_json()
            ),
        );
        log.json("WINDOW", &info.to_json());
        log.json("INPUT", &input.to_json());

        let hotkeys = if options.hotkeys {
            let ctx = cc.egui_ctx.clone();
            Some(HotkeyPoller::start(move || ctx.request_repaint()))
        } else {
            None
        };
        let ticker = if options.hotkeys {
            None
        } else {
            Some(RepaintTicker::start(cc.egui_ctx.clone()))
        };

        let started = Instant::now();
        let exit_at = options.exit_after.map(|after| started + after);
        let visible = controller.visible();
        if visible {
            window.show_no_activate();
        }
        log.log(
            "VISIBLE",
            &format!(
                "visible={visible} state={} click_through={click_through}",
                controller.effective().as_cli()
            ),
        );

        let stress = options.stress_show_hide.map(|cycles| {
            let ctx = cc.egui_ctx.clone();
            StressRun::start(window.hwnd_usize(), cycles, move || ctx.request_repaint())
        });
        if stress.is_some() {
            log.log("STRESS", "开始 show/hide 压测");
        }

        let demo = options.demo.then(|| DemoState {
            index: 0,
            next_at: started + Duration::from_millis(600),
        });
        let phase_demo = options.phase_demo.then(|| DemoState {
            index: 0,
            next_at: started + Duration::from_millis(600),
        });

        let last_state = controller.effective();
        let mut app = Self {
            hud: Default::default(),
            card_strip: Default::default(),
            window,
            options,
            controller,
            input,
            use_mock,
            handle,
            commands,
            hotkeys,
            ticker,
            stress,
            demo,
            phase_demo,
            log,
            info,
            font,
            started,
            exit_at,
            last_visible: visible,
            last_click_through: click_through,
            last_topmost_assert: Instant::now(),
            last_state,
            emitted_state: None,
            frames: 0,
        };
        if let Some(callback) = app.options.on_ready.take() {
            callback(app.handle.clone());
        }
        // 初始状态事件：父进程 ready 后即可拿到当前快照。
        app.emit_state_if_changed();
        Ok(app)
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();

        // 0) 外部命令 + 自动演示。
        self.drain_commands(ctx);
        // Dispatch after the click frame so the feedback is visible before UAC.
        if self.hud.take_admin_request() {
            if self.options.on_state.is_some() {
                crate::ipc::IpcEmitter::stdout().emit(crate::ipc::ChildEvent::RequestAdmin);
            } else {
                self.hud.admin_restart_failed(false);
            }
        }
        self.tick_demo(now);
        self.tick_phase_demo(now);
        let log = &mut self.log;
        self.hud.poll(|line| {
            log.log("CARDS", line);
        });
        if let Some(report) = self.hud.take_model_report() {
            self.log.log("RECOMMEND", &report);
        }
        if self.hud.take_pin_toggle() {
            self.controller.toggle_pinned();
        }
        if self.hud.active() && self.controller.base().is_in_game() {
            let next = if self.hud.cards() == 4 {
                OverlayState::InGameFour
            } else {
                OverlayState::InGameThree
            };
            if self.controller.base() != next {
                self.controller.set_base(next);
            }
        }

        // 1) 热键：TAB 按住状态 + 调试快捷键上升沿。
        if let Some(hotkeys) = &self.hotkeys {
            if !self.options.force_tab {
                let held = hotkeys.tab_held();
                if self.controller.set_tab_held(held) {
                    self.log.log(
                        "TAB",
                        &format!(
                            "held={held} effective={}",
                            self.controller.effective().as_cli()
                        ),
                    );
                }
            }
            let edges = hotkeys.drain_edges();
            for key in edges {
                self.handle_hotkey(key);
            }
        }

        // 2) 扩展样式保活：winit 首帧会整体重写 GWL_EXSTYLE，这里每帧收敛回目标状态。
        let live = self.hud.is_live();
        // The right panel itself can be clicked; no shared full-width HWND to toggle.
        let click_through = if self.hud.active() {
            false
        } else {
            !self.controller.flags().interactive
        };
        if self.window.keep_styles(click_through) {
            self.log.log(
                "STYLE",
                &format!(
                    "校正扩展样式 click_through={click_through} styles={}",
                    self.window.style_report().to_json()
                ),
            );
        }

        // 3) 置顶重断言：旧版每秒 moveTop 的等价实现。
        if now.duration_since(self.last_topmost_assert) >= Duration::from_secs(1) {
            self.last_topmost_assert = now;
            if !live && self.controller.visible() {
                let _ = self.window.assert_topmost();
            }
            self.log.log(
                "DIAG",
                &format!(
                    "visible={} click_through={} styles={}",
                    self.window.is_visible(),
                    self.window.is_click_through(),
                    self.window.style_report().to_json()
                ),
            );
        }

        // 4) 压测期间由压测线程直接 show/hide，App 不做可见性同步。
        if self.stress.is_none() {
            // 4.1 可见性同步（SW_SHOWNOACTIVATE / SW_HIDE）。
            // 注意：eframe 在首帧渲染后会强制 set_visible(true)（“先画出来再显示”），
            // 所以这里对比**实际窗口状态**而不是期望状态，发现不一致立即纠正。
            let in_game = live && self.controller.base().is_in_game();
            let flags = self.controller.flags();
            let tab = flags.tab_enabled && self.controller.tab_held();
            let desired = if live {
                in_game
                    && self
                        .hud
                        .right_visible(tab, flags.pinned, flags.auto_visible)
            } else {
                self.controller.visible() && (!self.hud.active() || self.hud.visible())
            };
            if !self.card_strip.sync(if in_game && flags.auto_visible {
                self.hud.strip_frame()
            } else {
                None
            }) {
                self.log.log("CARD_STRIP", "native overlay render failed");
            }
            if desired && self.hud.active() {
                if let Some(rect) = self.hud.panel_bounds(self.window.scale_factor()) {
                    if rect != self.window.physical_rect() {
                        self.window.set_physical_rect(rect);
                    }
                }
            }
            let actual = self.window.is_visible();
            if desired != actual {
                if desired {
                    // Legacy showInactive + raise, only on the hidden-to-visible edge.
                    self.window.show_no_activate();
                } else {
                    self.window.hide();
                }
                self.last_visible = desired;
                self.log.log(
                    "VISIBLE",
                    &format!(
                        "visible={desired} (was {actual}) state={} tab_held={}",
                        self.controller.effective().as_cli(),
                        self.controller.tab_held()
                    ),
                );
                ctx.request_repaint();
            }
            // 4.2 状态变化：窗口尺寸 + Mock 输入刷新。
            let state = self.controller.effective();
            if state != self.last_state {
                self.last_state = state;
                if !self.hud.active() {
                    self.apply_state_geometry(state);
                }
                if self.use_mock {
                    self.input = Mock::input(state);
                }
                self.log.log(
                    "STATE",
                    &format!(
                        "effective={} cards={:?} input={}",
                        state.as_cli(),
                        self.controller.effective_cards(),
                        self.input.to_json()
                    ),
                );
            }
        } else {
            self.last_state = self.controller.effective();
        }

        // 5) 点透切换日志（实际样式由 keep_styles 收敛）。
        if click_through != self.last_click_through {
            self.last_click_through = click_through;
            self.log.log(
                "POINTER",
                &format!(
                    "click_through={click_through} styles={}",
                    self.window.style_report().to_json()
                ),
            );
        }

        // 6) 压测结果回收 + 保持期退出。
        if let Some(stress) = &self.stress {
            if let Some(report) = stress.poll() {
                self.log.log(
                    "STRESS_RESULT",
                    &format!("{} clean={}", report.to_json(), report.is_clean()),
                );
                self.stress = None;
                let hold = self.options.hold_after.unwrap_or(Duration::from_secs(2));
                self.exit_at = Some(Instant::now() + hold);
                self.log.log(
                    "STRESS",
                    &format!(
                        "压测完成，保持 {}ms 后退出（供外部采样句柄）",
                        hold.as_millis()
                    ),
                );
            }
        }

        // 7) 定时退出。
        if let Some(exit_at) = self.exit_at {
            if now >= exit_at {
                self.exit_at = None;
                self.log
                    .log("EXIT", &format!("达到退出时限，frames={}", self.frames));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        // 8) 状态事件：命令/热键/阶段演示等全部应用后，变化才通知。
        self.emit_state_if_changed();

        // 9) 重绘调度：可见时 100ms（TAB/状态及时刷新），隐藏时 250ms 兜底。
        let visible = self.window.is_visible();
        ctx.request_repaint_after(if visible {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(250)
        });
    }

    /// 当前状态快照（唯一来源：OverlayController）。
    fn current_state_event(&self) -> StateEvent {
        StateEvent {
            state: self.controller.base(),
            effective: self.controller.effective(),
            flags: self.controller.flags(),
            at_ms: self.started.elapsed().as_millis() as u64,
        }
    }

    /// state/effective/flags 有变化时调用 on_state，并记录最后快照。
    fn emit_state_if_changed(&mut self) {
        let event = self.current_state_event();
        // 只在 state/effective/flags 变化时通知；at_ms 每次不同但不能算变化（否则每帧刷 IPC）。
        let changed = match self.emitted_state {
            Some(previous) => {
                previous.state != event.state
                    || previous.effective != event.effective
                    || previous.flags != event.flags
            }
            None => true,
        };
        if !changed {
            return;
        }
        self.emitted_state = Some(event);
        if let Some(callback) = self.options.on_state.as_ref() {
            callback(event);
        }
        self.log.json(
            "STATE_EVENT",
            &format!(
                "{{\"state\":\"{}\",\"effective\":\"{}\",\"flags\":{}}}",
                event.state.as_cli(),
                event.effective.as_cli(),
                event.flags.to_json()
            ),
        );
    }

    fn apply_state_geometry(&mut self, state: OverlayState) {
        let (logical_width, logical_height) = ui::preferred_logical_size(state);
        let scale = self.window.scale_factor();
        let current = self.window.physical_rect();
        let width = ((logical_width as f64) * scale).round().max(64.0) as i32;
        let height = ((logical_height as f64) * scale).round().max(64.0) as i32;
        let rect = PhysicalRect {
            x: current.x + (current.width - width) / 2,
            y: current.y,
            width,
            height,
        };
        self.window.set_physical_rect(rect);
        self.log.log(
            "GEOMETRY",
            &format!(
                "state={} logical={}x{} scale={:.2} physical={}",
                state.as_cli(),
                logical_width,
                logical_height,
                scale,
                rect.to_json()
            ),
        );
    }

    fn tick_demo(&mut self, now: Instant) {
        let Some(demo) = self.demo.as_mut() else {
            return;
        };
        if now < demo.next_at {
            return;
        }
        demo.index = (demo.index + 1) % Mock::demo_sequence().len();
        demo.next_at = now + Duration::from_millis(2500);
        let state = Mock::demo_sequence()[demo.index];
        if state == OverlayState::TabPeek {
            self.controller.set_base(OverlayState::InGameThree);
            self.controller.set_tab_held(true);
        } else {
            self.controller.set_base(state);
            self.controller.set_tab_held(false);
        }
        self.log.log(
            "DEMO",
            &format!(
                "state={} effective={}",
                state.as_cli(),
                self.controller.effective().as_cli()
            ),
        );
    }

    fn tick_phase_demo(&mut self, now: Instant) {
        let Some(demo) = self.phase_demo.as_mut() else {
            return;
        };
        if now < demo.next_at {
            return;
        }
        demo.index = (demo.index + 1) % PHASE_DEMO_SEQUENCE.len();
        demo.next_at = now + Duration::from_millis(2500);
        let (phase, connected) = PHASE_DEMO_SEQUENCE[demo.index].clone();
        let mut snapshot = Mock::client(phase.clone());
        if !connected {
            snapshot.state = rp_core::client::ConnectionState::Disconnected;
        }
        let changed = self.controller.apply_client(&snapshot);
        if self.use_mock {
            self.input = Mock::input(self.controller.effective());
        }
        self.log.log(
            "PHASE",
            &format!(
                "phase={} connected={} base={} effective={} visible={} changed={}",
                phase.as_lcu(),
                connected,
                self.controller.base().as_cli(),
                self.controller.effective().as_cli(),
                self.controller.visible(),
                changed
            ),
        );
    }

    fn drain_commands(&mut self, ctx: &egui::Context) {
        while let Ok(command) = self.commands.try_recv() {
            match command {
                OverlayCommand::Show => {
                    if self.controller.base() == OverlayState::Hidden {
                        self.controller.set_base(OverlayState::InGameThree);
                    }
                    let mut flags = self.controller.flags();
                    flags.auto_visible = true;
                    self.controller.set_flags(flags);
                }
                OverlayCommand::Hide => {
                    self.controller.set_base(OverlayState::Hidden);
                }
                OverlayCommand::ToggleVisible => {
                    if self.controller.visible() {
                        self.controller.set_base(OverlayState::Hidden);
                    } else if self.controller.base() == OverlayState::Hidden {
                        self.controller.set_base(OverlayState::InGameThree);
                    }
                }
                OverlayCommand::SetState(state) => {
                    self.controller.set_base(state);
                }
                OverlayCommand::SetInput(input) => {
                    self.hud.configure(
                        ctx,
                        input.haidou.as_ref(),
                        input.client.phase == rp_core::game::GameflowPhase::ChampSelect,
                    );
                    self.input = *input;
                    self.use_mock = false;
                    self.log.json("INPUT", &self.input.to_json());
                }
                OverlayCommand::SetInteractive(interactive) => {
                    self.controller.set_interactive(interactive);
                }
                OverlayCommand::SetPinned(pinned) => {
                    let mut flags = self.controller.flags();
                    flags.pinned = pinned;
                    self.controller.set_flags(flags);
                }
                OverlayCommand::SetTabEnabled(enabled) => {
                    let mut flags = self.controller.flags();
                    flags.tab_enabled = enabled;
                    self.controller.set_flags(flags);
                }
                OverlayCommand::SetAutoVisible(auto_visible) => {
                    let mut flags = self.controller.flags();
                    flags.auto_visible = auto_visible;
                    self.controller.set_flags(flags);
                }
                OverlayCommand::AdminRestartFailed { denied } => {
                    self.hud.admin_restart_failed(denied);
                    ctx.request_repaint();
                }
                OverlayCommand::Shutdown => {
                    self.log.log("COMMAND", "收到 Shutdown");
                    self.exit_at = Some(Instant::now());
                }
            }
        }
        let _ = ctx;
    }

    fn handle_hotkey(&mut self, key: Hotkey) {
        if self.hud.active() {
            if self.hud.is_live() && !self.hud.visible() {
                return;
            }
            if key == Hotkey::F6 && self.hud.is_live() && self.controller.base().is_in_game() {
                self.hud.toggle_layout();
                return;
            }
            // F9 is the game's cursor toggle. The live panel has its own pin button.
            if (self.hud.is_live() && key == Hotkey::F9)
                || matches!(key, Hotkey::F6 | Hotkey::F7 | Hotkey::F8)
            {
                return;
            }
        }
        match key {
            Hotkey::Tab => {
                // TAB 的按住/松开由轮询线程的 tab_held 驱动，这里不处理。
            }
            Hotkey::F6 => {
                if self.controller.base().is_in_game() {
                    let next = if self.controller.base() == OverlayState::InGameFour {
                        OverlayState::InGameThree
                    } else {
                        OverlayState::InGameFour
                    };
                    if self.controller.set_base(next) {
                        self.log
                            .log("HOTKEY", &format!("F6 布局切换 → {}", next.label_zh()));
                    }
                }
            }
            Hotkey::F7 => {
                let next = self.controller.cycle_base();
                self.log
                    .log("HOTKEY", &format!("F7 循环状态 → {}", next.label_zh()));
            }
            Hotkey::F8 => {
                let interactive = self.controller.toggle_interactive();
                self.log.log(
                    "HOTKEY",
                    &format!("F8 {}", if interactive { "可交互" } else { "点透" }),
                );
            }
            Hotkey::F9 => {
                let pinned = self.controller.toggle_pinned();
                self.log.log("HOTKEY", &format!("F9 常驻={pinned}"));
            }
            Hotkey::F10 => {
                let enabled = self.controller.toggle_tab_enabled();
                self.log
                    .log("HOTKEY", &format!("F10 TAB 全局开关={enabled}"));
            }
            Hotkey::F11 => {
                let auto = self.controller.toggle_auto_visible();
                self.log.log("HOTKEY", &format!("F11 自动显示={auto}"));
            }
            Hotkey::F12 => {
                if self.controller.set_base(OverlayState::Hidden) {
                    self.log.log("HOTKEY", "F12 隐藏");
                }
            }
        }
        self.log.json(
            "FLAGS",
            &format!("{{\"flags\":{}}}", self.controller.flags().to_json()),
        );
    }
}

impl eframe::App for OverlayApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // 全透明清屏：窗口透明区域透出下层（游戏/桌面）。
        [0.0, 0.0, 0.0, 0.0]
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tick(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // eframe already runs logic() before ui(), including on visible frames.
        self.frames += 1;
        if self.frames % 30 == 1 {
            self.info = self.window.info();
        }
        if self.hud.active() {
            self.hud.draw(
                ui,
                self.controller.effective(),
                self.controller.flags().pinned,
            );
            if let Some(slot) = self.hud.request_lookup.take() {
                if self.options.on_state.is_some() {
                    crate::ipc::IpcEmitter::stdout()
                        .emit(crate::ipc::ChildEvent::RequestLookup { slot });
                }
            }
            return;
        }
        let view = ui::OverlayView {
            state: self.controller.effective(),
            controller: &self.controller,
            input: &self.input,
            info: &self.info,
            frames: self.frames,
            mock: self.use_mock,
            font: self.font,
        };
        ui::draw(ui, &view);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // 生命周期收尾：隐藏窗口、取消置顶、停止线程、刷新日志。
        self.window.release();
        if let Some(hotkeys) = self.hotkeys.as_mut() {
            hotkeys.stop();
        }
        self.ticker = None;
        self.stress = None;
        self.log.log(
            "EXIT",
            &format!(
                "overlay 退出：frames={} uptime_ms={} log_lines={}",
                self.frames,
                self.started.elapsed().as_millis(),
                self.log.lines()
            ),
        );
        self.log.flush();
    }
}

/// 启动 overlay 窗口（阻塞直到窗口关闭）。
pub fn run(options: OverlayOptions) -> Result<()> {
    let mut log = EventLog::new(options.log_path.as_deref())?;
    if !options.log_echo {
        // 子进程 IPC 模式：stdout 只允许 JSONL，事件日志只进文件。
        log.set_echo(false);
    }
    let title = options.title.clone();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([ui::LOGICAL_WIDTH, ui::LOGICAL_HEIGHT])
            .with_min_inner_size([320.0, 120.0])
            .with_title(title.clone())
            .with_decorations(false)
            .with_transparent(true)
            .with_visible(false)
            .with_active(false)
            .with_taskbar(false)
            .with_resizable(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop),
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        &title,
        native_options,
        Box::new(move |cc| {
            let app = OverlayApp::new(cc, options, log).map_err(
                |error: OverlayError| -> Box<dyn std::error::Error + Send + Sync> {
                    Box::new(error)
                },
            )?;
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| OverlayError::Eframe(error.to_string()))
}
