//! Fallback for a lost game cursor clip. Only runs while LCU reports a live game.
//! Never change an existing clip or pull the pointer back from another monitor.
use crate::win32::{self as w, POINT, RECT};
use std::{
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

/// Owned by the desktop app, so closing/restarting the HUD cannot strand a clip.
pub struct GameCursorGuard {
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl GameCursorGuard {
    pub fn start() -> std::io::Result<Self> {
        let (stop, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("rp-game-cursor".into())
            .spawn(move || {
                let mut guard = Protection::default();
                let mut desktop = Desktop::default();
                loop {
                    if guard
                        .owned
                        .is_some_and(|t| t.hwnd != w::foreground_window())
                    {
                        guard.update(&mut desktop, None);
                    }
                    let target = desktop.target();
                    let active = desktop
                        .verified
                        .is_some_and(|(hwnd, _)| hwnd == w::foreground_window());
                    guard.update(&mut desktop, target);
                    let delay = if active || guard.owned.is_some() {
                        16
                    } else {
                        180
                    };
                    if !matches!(
                        rx.recv_timeout(Duration::from_millis(delay)),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
                guard.release(&mut desktop);
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for GameCursorGuard {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Target {
    hwnd: usize,
    pid: u32,
    bounds: RECT,
    desktop: RECT,
}

fn covers_monitor(client: RECT, monitor: RECT, desktop: RECT) -> bool {
    // The client and the virtual desktop both use signed screen coordinates.
    // Ordinary windowed games must allow moving to another app.
    client == monitor
        && monitor != desktop
        && client.width() >= 800
        && client.height() >= 540
        && desktop.left <= client.left
        && desktop.top <= client.top
        && desktop.right >= client.right
        && desktop.bottom >= client.bottom
}

trait Cursor {
    fn clip(&self) -> Option<RECT>;
    fn confine(&mut self, target: Target) -> bool;
    fn clear(&mut self) -> bool;
}

#[derive(Default)]
struct Protection {
    owned: Option<Target>,
    previous: Option<Target>,
}
impl Protection {
    fn release(&mut self, os: &mut impl Cursor) {
        let Some(owned) = self.owned else { return };
        // Windows has no ownership token. A changed clip belongs to someone else.
        if let Some(actual) = os.clip() {
            if actual != owned.bounds || os.clear() {
                self.owned = None;
            }
        }
    }

    fn update(&mut self, os: &mut impl Cursor, target: Option<Target>) {
        if self.owned.is_some() && self.owned != target {
            self.release(os);
        }
        // Wait for stable geometry after focus changes. If the game loses its own
        // clip afterwards, we can repair it on the first unrestricted sample.
        let stable = self.previous == target;
        self.previous = target;
        let Some(t) = target else { return };
        if !stable || self.owned.is_some_and(|old| old != t) {
            return;
        }
        let Some(current) = os.clip() else { return };
        if current == t.bounds {
            return;
        }
        self.owned = None;
        if current == t.desktop && os.confine(t) {
            self.owned = Some(t);
        }
    }
}

#[derive(Default)]
struct Desktop {
    // Avoid repeated process opens in the hot path. Recheck HWND/PID every tick.
    verified: Option<(usize, u32)>,
    f9_down: bool,
    paused: bool,
}
impl Desktop {
    fn suspended(&mut self, pressed: bool, switching: bool) -> bool {
        if pressed && !self.f9_down && !switching {
            self.paused = !self.paused;
        }
        self.f9_down = pressed;
        self.paused || switching
    }
    fn target(&mut self) -> Option<Target> {
        let hwnd = w::foreground_window();
        let h = w::hwnd(hwnd);
        let desktop = w::extended_desktop()?;
        let pid = w::visible_pid(h)?;
        if pid == std::process::id() {
            return None;
        }
        let monitor = w::monitor_info(h)?.rect;
        let bounds = w::screen_client(h)?;
        if !covers_monitor(bounds, monitor, desktop) {
            return None;
        }
        if self.verified != Some((hwnd, pid)) {
            if rp_capture::window::process_name(pid) != "league of legends.exe" {
                return None;
            }
            self.verified = Some((hwnd, pid));
        }
        if self.suspended(w::is_key_down(w::VK_F9), switching()) {
            return None;
        }
        Some(Target {
            hwnd,
            pid,
            bounds,
            desktop,
        })
    }
}

fn switching() -> bool {
    const ALT: i32 = 0x12;
    const LWIN: i32 = 0x5b;
    const RWIN: i32 = 0x5c;
    (w::is_key_down(ALT) && w::is_key_down(w::VK_TAB))
        || w::is_key_down(LWIN)
        || w::is_key_down(RWIN)
}

fn inside(p: POINT, b: RECT) -> bool {
    (b.left..b.right).contains(&p.x) && (b.top..b.bottom).contains(&p.y)
}
impl Cursor for Desktop {
    fn clip(&self) -> Option<RECT> {
        w::cursor_clip()
    }
    fn clear(&mut self) -> bool {
        w::write_cursor_clip(None)
    }
    fn confine(&mut self, t: Target) -> bool {
        // Revalidate immediately before touching shared desktop state.
        self.target() == Some(t)
            && self.clip() == Some(t.desktop)
            && w::checked_cursor_pos().is_some_and(|p| inside(p, t.bounds))
            && w::foreground_window() == t.hwnd
            && w::write_cursor_clip(Some(t.bounds))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
    fn game() -> Target {
        Target {
            hwnd: 7,
            pid: 42,
            bounds: rect(0, 0, 2560, 1440),
            desktop: rect(-1920, 0, 2560, 1440),
        }
    }
    // The test desktop is entirely in memory. No test calls the system ClipCursor.
    struct Fake {
        actual: Option<RECT>,
        pointer: POINT,
        writes: Vec<Option<RECT>>,
        can_write: bool,
        foreground: bool,
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                actual: Some(game().desktop),
                pointer: POINT { x: 1420, y: 686 },
                writes: Vec::new(),
                can_write: true,
                foreground: true,
            }
        }
    }
    impl Cursor for Fake {
        fn clip(&self) -> Option<RECT> {
            self.actual
        }
        fn confine(&mut self, t: Target) -> bool {
            if !self.foreground || !self.can_write || !inside(self.pointer, t.bounds) {
                return false;
            }
            self.writes.push(Some(t.bounds));
            self.actual = Some(t.bounds);
            true
        }
        fn clear(&mut self) -> bool {
            if !self.can_write {
                return false;
            }
            self.writes.push(None);
            self.actual = Some(game().desktop);
            true
        }
    }
    fn stable(s: &mut Protection, os: &mut Fake) {
        s.update(os, Some(game()));
        s.update(os, Some(game()));
    }
    #[test]
    fn extended_display_geometry_and_edges() {
        let main = game().bounds;
        let left = rect(-1920, 0, 0, 1080);
        let upper = rect(-384, -2160, 3456, 0);
        for (screen, desktop) in [
            (main, game().desktop),
            (left, game().desktop),
            (upper, rect(-384, -2160, 3456, 1440)),
            (main, rect(0, 0, 4480, 1440)),
        ] {
            assert!(covers_monitor(screen, screen, desktop));
            assert!(inside(
                POINT {
                    x: screen.left,
                    y: screen.top
                },
                screen
            ));
            assert!(inside(
                POINT {
                    x: screen.right - 1,
                    y: screen.bottom - 1
                },
                screen
            ));
            assert!(!inside(
                POINT {
                    x: screen.right,
                    y: screen.top
                },
                screen
            ));
            assert!(!inside(
                POINT {
                    x: screen.left,
                    y: screen.bottom
                },
                screen
            ));
        }
        assert!(!covers_monitor(main, main, main));
        assert!(!covers_monitor(
            rect(10, 10, 1600, 910),
            main,
            game().desktop
        ));
        assert!(!covers_monitor(left, main, game().desktop));
        assert!(!covers_monitor(left, left, main));
    }
    #[test]
    fn repairs_lost_native_clip_without_repeated_writes() {
        let mut s = Protection::default();
        let mut os = Fake {
            actual: Some(game().bounds),
            ..Fake::default()
        };
        stable(&mut s, &mut os);
        assert!(s.owned.is_none());
        assert!(os.writes.is_empty());
        os.actual = Some(game().desktop);
        for _ in 0..1000 {
            s.update(&mut os, Some(game()));
        }
        assert_eq!(os.writes, [Some(game().bounds)]);
        s.update(&mut os, None);
        s.release(&mut os);
        assert_eq!(os.writes, [Some(game().bounds), None]);
    }
    #[test]
    fn never_unlock_game_or_overwrite_another_restriction() {
        for native in [game().bounds, rect(500, 400, 501, 401)] {
            let mut s = Protection::default();
            let mut os = Fake {
                actual: Some(native),
                ..Fake::default()
            };
            stable(&mut s, &mut os);
            s.update(&mut os, None);
            assert!(os.writes.is_empty());
        }
        let mut s = Protection::default();
        let mut os = Fake::default();
        stable(&mut s, &mut os);
        let foreign = rect(100, 100, 200, 200);
        os.actual = Some(foreign);
        s.update(&mut os, None);
        assert_eq!(os.actual, Some(foreign));
        assert!(s.owned.is_none());
        assert_eq!(os.writes.len(), 1);
    }
    #[test]
    fn alt_tab_reentry_outside_and_shutdown() {
        let mut s = Protection::default();
        let mut os = Fake::default();
        stable(&mut s, &mut os);
        s.update(&mut os, None);
        os.pointer.x = -5;
        stable(&mut s, &mut os);
        assert_eq!(os.writes, [Some(game().bounds), None]);
        os.pointer.x = 0;
        os.foreground = false;
        stable(&mut s, &mut os);
        assert!(s.owned.is_none());
        os.foreground = true;
        stable(&mut s, &mut os);
        assert_eq!(s.owned, Some(game()));
        s.release(&mut os);
        assert_eq!(
            os.writes,
            [Some(game().bounds), None, Some(game().bounds), None]
        );
    }
    #[test]
    fn moved_window_requires_stable_geometry() {
        let mut s = Protection::default();
        let mut os = Fake::default();
        stable(&mut s, &mut os);
        let moved = Target {
            bounds: rect(-1920, 0, 0, 1080),
            ..game()
        };
        os.pointer.x = -640;
        s.update(&mut os, Some(moved));
        assert!(s.owned.is_none());
        s.update(&mut os, Some(moved));
        assert_eq!(s.owned, Some(moved));
        s.release(&mut os);
        assert_eq!(
            os.writes,
            [Some(game().bounds), None, Some(moved.bounds), None]
        );
    }
    #[test]
    fn f9_edges_and_switching_are_independent() {
        let mut d = Desktop::default();
        assert!(!d.suspended(false, false));
        assert!(d.suspended(false, true));
        assert!(!d.suspended(false, false));
        for _ in 0..30 {
            assert!(d.suspended(true, false));
        }
        assert!(d.suspended(false, false));
        assert!(!d.suspended(true, false));
        assert!(!d.suspended(false, false));
    }
    #[test]
    fn failed_read_or_write_does_not_claim_ownership() {
        let mut s = Protection::default();
        let mut os = Fake {
            actual: None,
            ..Fake::default()
        };
        stable(&mut s, &mut os);
        assert!(s.owned.is_none());
        os.can_write = false;
        os.actual = Some(game().desktop);
        stable(&mut s, &mut os);
        assert!(s.owned.is_none());
        os.can_write = true;
        stable(&mut s, &mut os);
        os.can_write = false;
        s.update(&mut os, None);
        assert_eq!(s.owned, Some(game()));
        os.can_write = true;
        s.update(&mut os, None);
        assert!(s.owned.is_none());
    }
}
