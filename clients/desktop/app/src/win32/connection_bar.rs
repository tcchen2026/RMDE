// SPDX-License-Identifier: Apache-2.0
//! The mstsc-style connection bar of full screen: it drops down at the top
//! centre with pin, computer name, minimize, restore and close. Unpinned,
//! it hides when the pointer leaves and returns when the pointer touches
//! the top edge. It never takes the keyboard from the remote desktop.
use super::ui::{self, Brushes, Fonts};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    IsWindowEnabled, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// 96-DPI pixels.
const WIDTH: i32 = 360;
const HEIGHT: i32 = 24;
const BUTTON: i32 = 30;
/// How long, in ms, the bar stays after the pointer leaves it, or after
/// it first drops down so the user sees where it lives.
const LINGER: u32 = 1500;
const HIDE: usize = 1;
/// The accent's hover and pressed shades, as the GTK client's.
const HOVER: windows::Win32::Foundation::COLORREF = ui::rgb(0x1a, 0x75, 0xc4);
const DOWN: windows::Win32::Foundation::COLORREF = ui::rgb(0x00, 0x4d, 0x94);

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Pin,
    Minimize,
    Restore,
    Close,
}

pub struct ConnectionBar {
    hwnd: Cell<HWND>,
    session: HWND,
    computer: String,
    fonts: RefCell<Option<Fonts>>,
    brushes: Brushes,
    pinned: Cell<bool>,
    /// In full screen, with the bar turned on.
    active: Cell<bool>,
    hover: Cell<Option<Part>>,
    pressed: Cell<Option<Part>>,
    minimize: Box<dyn Fn()>,
    restore: Box<dyn Fn()>,
    close: Box<dyn Fn()>,
}

impl ConnectionBar {
    /// A hidden bar over `session`; the buttons call `minimize`,
    /// `restore` and `close`.
    pub fn new(
        session: HWND,
        computer: &str,
        minimize: impl Fn() + 'static,
        restore: impl Fn() + 'static,
        close: impl Fn() + 'static,
    ) -> Rc<Self> {
        let this = Rc::new(Self {
            hwnd: Cell::new(HWND::default()),
            session,
            computer: computer.to_owned(),
            fonts: RefCell::new(None),
            brushes: Brushes::new(),
            pinned: Cell::new(false),
            active: Cell::new(false),
            hover: Cell::new(None),
            pressed: Cell::new(None),
            minimize: Box::new(minimize),
            restore: Box::new(restore),
            close: Box::new(close),
        });
        // Owned by the session window: above it, and gone with it.
        let hwnd = ui::create_window(
            &this,
            w!("RdeclientBar"),
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            WS_POPUP,
            computer,
            (0, 0, WIDTH, HEIGHT),
            Some(session),
        );
        this.hwnd.set(hwnd);
        this
    }

    /// Drops the bar down at the top of the session's monitor; unpinned,
    /// it hides again after a moment.
    pub fn show(&self) {
        self.active.set(true);
        let fonts = Fonts::new(self.session);
        let (w, h) = (fonts.px(WIDTH), fonts.px(HEIGHT));
        *self.fonts.borrow_mut() = Some(fonts);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            let _ = GetMonitorInfoW(MonitorFromWindow(self.session, MONITOR_DEFAULTTONEAREST), &mut info);
            let screen = info.rcMonitor;
            let x = screen.left + (screen.right - screen.left - w) / 2;
            let _ = SetWindowPos(self.hwnd.get(), Some(HWND_TOP), x, screen.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        self.hide_later();
    }

    /// The pointer touched the top edge.
    pub fn summon(&self) {
        if self.active.get() && !unsafe { IsWindowVisible(self.hwnd.get()) }.as_bool() {
            self.show();
        }
    }

    /// Leaving full screen.
    pub fn remove(&self) {
        self.active.set(false);
        unsafe {
            let _ = KillTimer(Some(self.hwnd.get()), HIDE);
        }
        ui::show(self.hwnd.get(), false);
    }

    fn hide_later(&self) {
        let hwnd = self.hwnd.get();
        unsafe {
            if self.pinned.get() {
                let _ = KillTimer(Some(hwnd), HIDE);
            } else {
                SetTimer(Some(hwnd), HIDE, LINGER, None);
            }
        }
    }

    /// The parts' rectangles: pin on the left, the window buttons on the right.
    fn parts(&self, fonts: &Fonts) -> [(Part, RECT); 4] {
        let (w, h, b) = (fonts.px(WIDTH), fonts.px(HEIGHT), fonts.px(BUTTON));
        let at = |left: i32| RECT { left, top: 0, right: left + b, bottom: h };
        [
            (Part::Pin, at(0)),
            (Part::Minimize, at(w - 3 * b)),
            (Part::Restore, at(w - 2 * b)),
            (Part::Close, at(w - b)),
        ]
    }

    fn part_at(&self, lparam: LPARAM) -> Option<Part> {
        let (x, y) = ((lparam.0 & 0xffff) as i16 as i32, ((lparam.0 >> 16) & 0xffff) as i16 as i32);
        let fonts = self.fonts.borrow();
        let parts = self.parts(fonts.as_ref()?);
        parts.iter().find(|(_, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom).map(|(p, _)| *p)
    }

    fn set_hover(&self, part: Option<Part>) {
        if self.hover.replace(part) != part {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd.get()), None, false);
            }
        }
    }

    fn paint(&self) {
        let hwnd = self.hwnd.get();
        let fonts = self.fonts.borrow();
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let hdc = BeginPaint(hwnd, &mut ps);
            if let Some(fonts) = fonts.as_ref() {
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                ui::fill(hdc, client, self.brushes.get(ui::ACCENT));
                SelectObject(hdc, HGDIOBJ(fonts.text.0));
                SetTextColor(hdc, ui::WHITE);
                SetBkMode(hdc, TRANSPARENT);
                let mut text: Vec<u16> = self.computer.encode_utf16().collect();
                let mut middle = RECT { left: fonts.px(BUTTON), right: client.right - 3 * fonts.px(BUTTON), ..client };
                DrawTextW(hdc, &mut text, &mut middle, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
                for (part, rect) in self.parts(fonts) {
                    let shade = if self.pressed.get() == Some(part) || part == Part::Pin && self.pinned.get() {
                        Some(DOWN)
                    } else if self.hover.get() == Some(part) {
                        Some(HOVER)
                    } else {
                        None
                    };
                    if let Some(shade) = shade {
                        ui::fill(hdc, rect, self.brushes.get(shade));
                    }
                    self.glyph(hdc, fonts, part, rect, shade.unwrap_or(ui::ACCENT));
                }
            }
            let _ = EndPaint(hwnd, &ps);
        }
    }

    /// White line glyphs, 10 96-DPI pixels square; `ground` fills the
    /// front square of Restore.
    fn glyph(&self, hdc: HDC, fonts: &Fonts, part: Part, rect: RECT, ground: windows::Win32::Foundation::COLORREF) {
        let p = |v: i32| fonts.px(v);
        let (cx, cy) = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
        unsafe {
            let pen = CreatePen(PS_SOLID, p(1), ui::WHITE);
            let old_pen = SelectObject(hdc, HGDIOBJ(pen.0));
            let line = |x0: i32, y0: i32, x1: i32, y1: i32| {
                let _ = MoveToEx(hdc, cx + p(x0), cy + p(y0), None);
                let _ = LineTo(hdc, cx + p(x1), cy + p(y1));
            };
            let frame = |left: i32, top: i32, right: i32, bottom: i32, fill: HBRUSH| {
                let old = SelectObject(hdc, HGDIOBJ(fill.0));
                let _ = Rectangle(hdc, cx + p(left), cy + p(top), cx + p(right), cy + p(bottom));
                SelectObject(hdc, old);
            };
            match part {
                Part::Pin => {
                    // A push pin: head, collar and needle; filled when pinned.
                    let head = if self.pinned.get() { ui::WHITE } else { ground };
                    frame(-3, -6, 4, 1, self.brushes.get(head));
                    line(-5, 1, 6, 1);
                    line(0, 1, 0, 7);
                }
                Part::Minimize => line(-5, 4, 6, 4),
                Part::Restore => {
                    frame(-3, -5, 6, 3, self.brushes.get(ground));
                    frame(-5, -3, 4, 5, self.brushes.get(ground));
                }
                Part::Close => {
                    line(-5, -5, 6, 6);
                    line(5, -5, -6, 6);
                }
            }
            SelectObject(hdc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }
    }
}

impl ui::Window for ConnectionBar {
    fn message(self: &Rc<Self>, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<isize> {
        match msg {
            WM_PAINT => self.paint(),
            WM_ERASEBKGND => return Some(1),
            // Clicks leave the keyboard with the session window.
            WM_MOUSEACTIVATE => return Some(MA_NOACTIVATE as isize),
            WM_MOUSEMOVE => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), HIDE);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                }
                self.set_hover(self.part_at(lparam));
            }
            WM_MOUSELEAVE => {
                self.set_hover(None);
                self.hide_later();
            }
            // While a box asks something, the session takes no clicks; nor
            // does its bar.
            WM_LBUTTONDOWN if !unsafe { IsWindowEnabled(self.session) }.as_bool() => {}
            WM_LBUTTONDOWN => {
                self.pressed.set(self.part_at(lparam));
                unsafe {
                    SetCapture(hwnd);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONUP => {
                let part = self.pressed.take().filter(|p| self.part_at(lparam) == Some(*p));
                unsafe {
                    let _ = ReleaseCapture();
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                match part {
                    Some(Part::Pin) => {
                        self.pinned.set(!self.pinned.get());
                        self.hide_later();
                    }
                    Some(Part::Minimize) => (self.minimize)(),
                    Some(Part::Restore) => (self.restore)(),
                    Some(Part::Close) => (self.close)(),
                    None => {}
                }
            }
            WM_CAPTURECHANGED => {
                if self.pressed.take().is_some() {
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            WM_TIMER if wparam.0 == HIDE => {
                unsafe {
                    let _ = KillTimer(Some(hwnd), HIDE);
                }
                if !self.pinned.get() && self.hover.get().is_none() {
                    ui::show(hwnd, false);
                }
            }
            _ => return None,
        }
        Some(0)
    }
}
