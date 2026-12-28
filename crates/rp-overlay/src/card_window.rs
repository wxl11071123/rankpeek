//! A display-only window: permanent click-through, no activation and no frame.
use crate::{strip::centers, win32 as w, PhysicalRect};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CardLabel {
    pub slot: usize,
    pub top: String,
    pub sub: String,
    pub sub_color: u32,
    pub color: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Frame {
    pub band: PhysicalRect,
    pub cards: Vec<(PhysicalRect, CardLabel)>,
}

/// The user's reference is a 16:9 game client; card spacing is height-scaled
/// and centered inside the client (including when it is on another monitor).
pub(crate) fn geometry(area: PhysicalRect, count: usize) -> Vec<PhysicalRect> {
    let centers = centers(count);
    if centers.is_empty() || area.width <= 0 || area.height <= 0 {
        return vec![];
    }
    let span = centers.iter().map(|x| x.abs()).fold(0., f32::max) + 128.;
    let hs = area.height as f32 / 1080.;
    let xs = hs.min(area.width as f32 / (2. * span));
    let y = area.y + (617. * hs).round() as i32;
    let h = (62. * hs).round().max(1.) as i32;
    let width = (242. * xs).round().max(1.) as i32;
    centers
        .iter()
        .map(|dx| PhysicalRect {
            x: area.x + (area.width as f32 / 2. + dx * xs).round() as i32 - width / 2,
            y,
            width,
            height: h,
        })
        .collect()
}
pub(crate) fn frame(area: PhysicalRect, count: usize, labels: Vec<CardLabel>) -> Option<Frame> {
    let rects = geometry(area, count);
    let first = rects.first()?;
    let last = rects.last()?;
    let band = PhysicalRect {
        width: last.x + last.width - first.x,
        ..*first
    };
    let cards = labels
        .into_iter()
        .filter_map(|label| {
            rects.get(label.slot).map(|r| {
                (
                    PhysicalRect {
                        x: r.x - band.x,
                        y: 0,
                        ..*r
                    },
                    label,
                )
            })
        })
        .collect::<Vec<_>>();
    (!cards.is_empty()).then_some(Frame { band, cards })
}

type Handle = *mut std::ffi::c_void;
const KEY: u32 = 0x00ff00ff;

#[repr(C)]
struct Size {
    cx: i32,
    cy: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetDC(hwnd: w::HWND) -> Handle;
    fn ReleaseDC(hwnd: w::HWND, dc: Handle) -> i32;
    fn FillRect(dc: Handle, rect: *const w::RECT, brush: Handle) -> i32;
    fn DrawTextW(dc: Handle, text: *const u16, len: i32, rect: *mut w::RECT, format: u32) -> i32;
    fn UpdateLayeredWindow(
        hwnd: w::HWND,
        dst: Handle,
        pos: *const w::POINT,
        size: *const Size,
        src: Handle,
        src_pos: *const w::POINT,
        key: u32,
        blend: Handle,
        flags: u32,
    ) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateCompatibleBitmap(dc: Handle, width: i32, height: i32) -> Handle;
    fn SelectObject(dc: Handle, obj: Handle) -> Handle;
    fn DeleteObject(obj: Handle) -> i32;
    fn DeleteDC(dc: Handle) -> i32;
    fn CreateSolidBrush(color: u32) -> Handle;
    fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        ori: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out: u32,
        clip: u32,
        quality: u32,
        family: u32,
        face: *const u16,
    ) -> Handle;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn SetTextColor(dc: Handle, color: u32) -> u32;
}
struct Dc(Handle);
impl Drop for Dc {
    fn drop(&mut self) {
        unsafe {
            DeleteDC(self.0);
        }
    }
}
struct Screen(Handle);
impl Drop for Screen {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(std::ptr::null_mut(), self.0);
        }
    }
}
struct Obj(Handle);
impl Drop for Obj {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}
struct Selection(Handle, Handle);
impl Drop for Selection {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.0, self.1);
        }
    }
}

#[derive(Default)]
pub(crate) struct Window {
    hwnd: Option<w::HWND>,
    last: Option<Frame>,
    visible: bool,
    retry_at: Option<std::time::Instant>,
}
impl Window {
    /// Throttle retries after a transient GDI failure, even with a stationary frame.
    pub(crate) fn sync(&mut self, frame: Option<Frame>) -> bool {
        if self.last == frame
            && self
                .retry_at
                .is_none_or(|when| std::time::Instant::now() < when)
        {
            return true;
        }
        self.retry_at = None;
        self.last = frame;
        let Some(frame) = &self.last else {
            if self.visible {
                if let Some(hwnd) = self.hwnd {
                    w::hide_window(hwnd);
                }
            }
            self.visible = false;
            return true;
        };
        let hwnd = *self.hwnd.get_or_insert_with(|| {
            let class = w::wide("STATIC");
            let name = w::wide("RankPeek · 海克斯贴片");
            unsafe {
                w::CreateWindowExW(
                    (w::WS_EX_NOACTIVATE
                        | w::WS_EX_TOOLWINDOW
                        | w::WS_EX_LAYERED
                        | w::WS_EX_TRANSPARENT) as u32
                        | 8,
                    class.as_ptr(),
                    name.as_ptr(),
                    0x80000000,
                    0,
                    0,
                    1,
                    1,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    w::GetModuleHandleW(std::ptr::null()),
                    std::ptr::null_mut(),
                )
            }
        });
        if hwnd.is_null() || !upload(hwnd, frame) {
            if !hwnd.is_null() && self.visible {
                w::hide_window(hwnd);
            }
            if hwnd.is_null() {
                self.hwnd = None;
            }
            self.visible = false;
            self.retry_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
            return false;
        }
        if !self.visible {
            // WS_EX_TOPMOST is set at creation; neither repaint nor TAB requires raising it.
            unsafe {
                w::ShowWindow(hwnd, 4);
            } // SW_SHOWNOACTIVATE
            self.visible = true;
        }
        true
    }
}
impl Drop for Window {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd {
            unsafe {
                w::DestroyWindow(hwnd);
            }
        }
    }
}

// DrawTextW may inspect the first WCHAR even for a zero count. An empty
// Vec<u16> has a dangling (0x2) data pointer. Only pass terminated, nonempty text.
fn draw_line(text: &str) -> Option<Vec<u16>> {
    (!text.is_empty()).then(|| w::wide(text))
}

fn upload(hwnd: w::HWND, frame: &Frame) -> bool {
    let b = frame.band;
    // Every owned resource is freed, and selected objects are deselected first.
    unsafe {
        let screen = Screen(GetDC(std::ptr::null_mut()));
        if screen.0.is_null() {
            return false;
        }
        let dc = Dc(CreateCompatibleDC(screen.0));
        if dc.0.is_null() {
            return false;
        }
        let bitmap = Obj(CreateCompatibleBitmap(screen.0, b.width, b.height));
        let transparent = Obj(CreateSolidBrush(KEY));
        if [bitmap.0, transparent.0].iter().any(|p| p.is_null()) {
            return false;
        }
        let old = SelectObject(dc.0, bitmap.0);
        if old.is_null() {
            return false;
        }
        let _bitmap = Selection(dc.0, old);
        let full = w::RECT {
            left: 0,
            top: 0,
            right: b.width,
            bottom: b.height,
        };
        if FillRect(dc.0, &full, transparent.0) == 0 {
            return false;
        }
        let face = w::wide("Microsoft YaHei UI");
        let make_font = |h: i32, weight: i32| {
            Obj(CreateFontW(
                -h,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                4, // ANTIALIASED_QUALITY on an opaque inset background.
                0,
                face.as_ptr(),
            ))
        };
        let fill = Obj(CreateSolidBrush(0x001a1710));
        let rim = Obj(CreateSolidBrush(0x00447391));
        if fill.0.is_null() || rim.0.is_null() {
            return false;
        }
        let top_font = make_font((b.height * 26 / 100).max(9), 700);
        let sub_font = make_font((b.height * 23 / 100).max(8), 600);
        if top_font.0.is_null() || sub_font.0.is_null() {
            return false;
        }
        SetBkMode(dc.0, 1); // TRANSPARENT text background; color key handles the gaps.
        for (card, label) in &frame.cards {
            let r = card.to_rect();
            let mid = (r.bottom + r.top) / 2;
            let mut bg = r;
            if label.sub.is_empty() {
                bg.top += b.height / 5;
                bg.bottom -= b.height / 5;
            }
            FillRect(dc.0, &bg, rim.0);
            bg.left += 1;
            bg.top += 1;
            bg.right -= 1;
            bg.bottom -= 1;
            FillRect(dc.0, &bg, fill.0);
            for (mut rect, text, color, font) in [
                (
                    if label.sub.is_empty() {
                        bg
                    } else {
                        w::RECT { bottom: mid, ..bg }
                    },
                    &label.top,
                    label.color,
                    top_font.0,
                ),
                (
                    w::RECT { top: mid, ..r },
                    &label.sub,
                    label.sub_color,
                    sub_font.0,
                ),
            ] {
                let Some(text) = draw_line(text) else {
                    continue;
                };
                let old = SelectObject(dc.0, font);
                if old.is_null() {
                    return false;
                }
                let _font = Selection(dc.0, old);
                SetTextColor(dc.0, color);
                DrawTextW(
                    dc.0,
                    text.as_ptr(),
                    -1,
                    &mut rect,
                    0x1 | 0x4 | 0x20 | 0x8000 | 0x800,
                );
            }
        }
        UpdateLayeredWindow(
            hwnd,
            screen.0,
            &w::POINT { x: b.x, y: b.y },
            &Size {
                cx: b.width,
                cy: b.height,
            },
            dc.0,
            &w::POINT { x: 0, y: 0 },
            KEY,
            std::ptr::null_mut(),
            1,
        ) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_stats_skip_empty_draw_and_terminate_real_labels() {
        assert_eq!(draw_line(""), None);
        let label = draw_line("样本不足").unwrap();
        assert_eq!(label.last(), Some(&0));
        assert_eq!(
            String::from_utf16(&label[..label.len() - 1]).unwrap(),
            "样本不足"
        );
    }

    #[test]
    fn windows_publishes_and_hides_an_offscreen_click_through_frame() {
        let mut window = Window::default();
        let model = frame(
            PhysicalRect {
                x: -30000,
                y: -30000,
                width: 1920,
                height: 1080,
            },
            3,
            vec![CardLabel {
                slot: 1,
                top: "53.40%   +1.2".into(),
                sub: "出场 23% · 400 场".into(),
                sub_color: 0x00d4bfac,
                color: 0x00f4f6f2,
            }],
        )
        .unwrap();
        assert!(
            window.sync(Some(model.clone())),
            "Win32 error {}",
            w::last_error()
        );
        let hwnd = window.hwnd.unwrap();
        let styles = w::ex_style(hwnd);
        for flag in [w::WS_EX_LAYERED, w::WS_EX_TRANSPARENT, w::WS_EX_NOACTIVATE] {
            assert_ne!(styles & flag, 0);
        }
        assert!(w::is_visible(hwnd));
        assert_eq!(w::window_rect(hwnd), model.band.to_rect());
        assert!(window.sync(Some(model.clone())));
        let mut missing = model;
        missing.cards[0].1.top = "样本不足".into();
        missing.cards[0].1.sub.clear();
        assert!(window.sync(Some(missing)));
        assert!(window.sync(None));
        assert!(!w::is_visible(hwnd));
        drop(window);
        assert!(!w::is_window(hwnd));
    }

    #[test]
    fn reference_cards_land_inside_the_red_boxes() {
        let rects = geometry(
            PhysicalRect {
                x: 0,
                y: 0,
                width: 2048,
                height: 1152,
            },
            3,
        );
        for (r, (left, right)) in rects
            .into_iter()
            .zip([(497, 770), (886, 1162), (1280, 1561)])
        {
            assert!(r.x >= left && r.x + r.width <= right, "{r:?}");
            assert!(r.y >= 647 && r.y + r.height <= 733, "{r:?}");
        }
    }
    #[test]
    fn scale_tracks_game_client_not_desktop_or_monitor_origin() {
        for (w, h) in [
            (1600, 900),
            (1920, 1080),
            (2560, 1440),
            (3840, 2160),
            (3440, 1440),
            (1024, 768),
        ] {
            for n in [3, 4] {
                let area = PhysicalRect {
                    x: -500,
                    y: 80,
                    width: w,
                    height: h,
                };
                let r = geometry(area, n);
                assert_eq!(r.len(), n);
                assert!(r.iter().all(|r| r.x >= area.x
                    && r.x + r.width <= area.x + w
                    && ((r.y - area.y) as f64 / h as f64 - 617. / 1080.).abs() < 0.002));
                assert!(r.windows(2).all(|p| p[0].x + p[0].width < p[1].x));
            }
        }
    }
}
