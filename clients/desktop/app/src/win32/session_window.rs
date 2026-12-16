// SPDX-License-Identifier: Apache-2.0
//! The session window: the remote desktop at 1:1 with scrollbars, or fit
//! to the window; or full screen with the connection bar. The window menu
//! is the system menu, and the title carries the state. Input goes to the
//! remote desktop. With resize-v1, the desktop follows the window's size,
//! or the monitor's in full screen. With ime-v1, the local input method
//! composes for the remote text field. With cursor-v1, the host's cursor
//! shape is shown locally.
use super::connection_bar::ConnectionBar;
use super::{dialog, ui};
use crate::connections::{Connection, Keys};
use rdcore::{Cursor, DesktopSize, Frame, Purpose, Session, State, Status, Target};
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::UI::Input::Ime::{
    ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
    ImmSetCandidateWindow, ImmSetCompositionWindow, CANDIDATEFORM, CFS_EXCLUDE, CFS_POINT,
    COMPOSITIONFORM, GCS_RESULTSTR, HIMC, IACE_DEFAULT,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardOwner,
    GetClipboardSequenceNumber, IsClipboardFormatAvailable, OpenClipboard, RemoveClipboardFormatListener,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, VIRTUAL_KEY, VK_CANCEL, VK_CONTROL, VK_ESCAPE,
    VK_LWIN, VK_MENU, VK_PAUSE, VK_PROCESSKEY, VK_RWIN, VK_SNAPSHOT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Repaints are coalesced to at most 60 per second.
const FRAME: Duration = Duration::from_micros(16_667);
/// One desktop_size request this long, in ms, after the user stops resizing.
const RESIZE_DEBOUNCE: u32 = 300;

const CLASS: PCWSTR = w!("RdeclientSession");
const REPAINT: usize = 1;
const RESIZE: usize = 2;

/// The window menu's own items: below 0xF000, low four bits clear.
const FULL_SCREEN: usize = 0x10;
const FIT: usize = 0x20;
const REFRESH: usize = 0x30;
const DISCONNECT: usize = 0x40;

/// CF_UNICODETEXT.
const UNICODE_TEXT: u32 = 13;

/// x, y, width and height.
type Area = (i32, i32, i32, i32);

thread_local! {
    /// The keyboard hook and the window whose system keys it takes.
    static HOOK: RefCell<Option<(HHOOK, Weak<SessionWindow>)>> = const { RefCell::new(None) };
}

type Sessions = Arc<Mutex<Arc<Session>>>;

/// The desktop's pixels in a DIB section, selected into a memory DC.
struct Image {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl Image {
    fn new(width: u32, height: u32) -> Option<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                // Top-down, as the frame.
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        unsafe {
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let dc = CreateCompatibleDC(None);
            let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
            Some(Self { dc, bitmap, previous, bits: bits as *mut u8, width, height })
        }
    }

    /// Copies a rectangle of a frame of this size.
    fn copy(&self, frame: &Frame, (x, y, w, h): (u32, u32, u32, u32)) {
        // GDI may still be reading the bits for a blit.
        unsafe {
            let _ = GdiFlush();
        }
        let line = w as usize * 4;
        for row in y as usize..(y + h) as usize {
            let from = row * frame.stride + x as usize * 4;
            let to = (row * self.width as usize + x as usize) * 4;
            // SAFETY: the rectangle is inside both images, which have this size.
            unsafe {
                std::ptr::copy_nonoverlapping(frame.bgra[from..from + line].as_ptr(), self.bits.add(to), line);
            }
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
        }
    }
}

pub struct SessionWindow {
    hwnd: Cell<HWND>,
    connection: Connection,
    target: Target,
    notify: Arc<dyn Fn() + Send + Sync>,
    /// Shared with the control thread; Reconnect replaces the session.
    sessions: Sessions,
    fit: Cell<bool>,
    fullscreen: Cell<bool>,
    /// Where the window was before full screen.
    placement: Cell<WINDOWPLACEMENT>,
    state: Cell<Option<State>>,
    /// The size last asked of the host, in HELLO or a desktop_size request.
    requested: Cell<Option<DesktopSize>>,
    sized: Cell<bool>,
    quitting: Cell<bool>,
    image: RefCell<Option<Image>>,
    repaint_due: Cell<bool>,
    painted: Cell<Instant>,
    /// The 1:1 view's scroll position.
    scroll: Cell<(i32, i32)>,
    pointer: Cell<(i32, i32)>,
    /// Held mouse buttons, as bits from BTN_LEFT; they keep the capture.
    buttons: Cell<u32>,
    no_wheel: Cell<bool>,
    /// Ctrl+Alt+Break was pressed; its release stays local too.
    break_down: Cell<bool>,
    transfer: Cell<Option<u8>>,
    clipboard_version: Cell<Option<u32>>,
    /// cursor-v1: the revision last shown, and the cursor, which is ours
    /// to destroy when made from an image.
    cursor_revision: Cell<u64>,
    cursor: Cell<(HCURSOR, bool)>,
    /// ime-v1: the remote field taking text, except passwords: its
    /// purpose and cursor, in client coordinates.
    field: Cell<Option<(Purpose, Area)>>,
    bar: RefCell<Option<Rc<ConnectionBar>>>,
}

/// The primary monitor, or the window's.
fn monitor(hwnd: Option<HWND>) -> MONITORINFO {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let monitor = match hwnd {
            Some(hwnd) => MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
            None => MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY),
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
    }
    info
}

fn size(rect: &RECT) -> (i32, i32) {
    (rect.right - rect.left, rect.bottom - rect.top)
}

/// The window's client size and HELLO's desktop size, before anything
/// connects: 80% of the work area, or the monitor in full screen. Window
/// coordinates are device pixels (per-monitor DPI awareness).
pub fn initial_size(connection: &Connection) -> ((i32, i32), DesktopSize) {
    let info = monitor(None);
    let (width, height) = size(&info.rcWork);
    let (width, height) = (width * 4 / 5, height * 4 / 5);
    let desktop = if connection.fullscreen {
        let (w, h) = size(&info.rcMonitor);
        DesktopSize::fit(w as u32, h as u32)
    } else {
        DesktopSize::fit(width as u32, height as u32)
    };
    ((width, height), desktop)
}

/// A CSS cursor name as the nearest system cursor.
fn system_cursor(name: &str) -> PCWSTR {
    match name {
        "text" | "vertical-text" => IDC_IBEAM,
        "pointer" => IDC_HAND,
        "wait" => IDC_WAIT,
        "progress" => IDC_APPSTARTING,
        "crosshair" | "cell" => IDC_CROSS,
        "move" | "all-scroll" | "grab" | "grabbing" => IDC_SIZEALL,
        "ew-resize" | "col-resize" | "e-resize" | "w-resize" => IDC_SIZEWE,
        "ns-resize" | "row-resize" | "n-resize" | "s-resize" => IDC_SIZENS,
        "nwse-resize" | "nw-resize" | "se-resize" => IDC_SIZENWSE,
        "nesw-resize" | "ne-resize" | "sw-resize" => IDC_SIZENESW,
        "not-allowed" | "no-drop" => IDC_NO,
        "help" => IDC_HELP,
        _ => IDC_ARROW,
    }
}

/// A cursor from the host's premultiplied RGBA; icons take straight
/// alpha in BGRA order.
fn image_cursor(w: u32, h: u32, hot_x: i32, hot_y: i32, rgba: &[u8]) -> Option<HCURSOR> {
    let mut bgra = Vec::with_capacity(rgba.len());
    for p in rgba.chunks_exact(4) {
        let a = p[3] as u32;
        let straight = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a / 2) / a).min(255) as u8 };
        bgra.extend_from_slice(&[straight(p[2]), straight(p[1]), straight(p[0]), p[3]]);
    }
    let mask = vec![0u8; w.div_ceil(16) as usize * 2 * h as usize];
    unsafe {
        let color = CreateBitmap(w as i32, h as i32, 1, 32, Some(bgra.as_ptr() as *const _));
        let mask = CreateBitmap(w as i32, h as i32, 1, 1, Some(mask.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: false.into(),
            xHotspot: hot_x.max(0) as u32,
            yHotspot: hot_y.max(0) as u32,
            hbmMask: mask,
            hbmColor: color,
        };
        let cursor = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        cursor.map(|icon| HCURSOR(icon.0))
    }
}

fn arrow() -> HCURSOR {
    unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default()
}

fn low(value: usize) -> u32 {
    (value & 0xffff) as u32
}

/// AltGr comes as a Left Ctrl press, then Right Alt's, at the same time;
/// the host must see AltGr alone, or AltGr+Q is a shortcut, not @. A
/// release of the Ctrl the host never saw is dropped by the core.
fn altgr_control(hwnd: HWND, key: u16, lparam: LPARAM) -> bool {
    if key != VK_CONTROL.0 || lparam.0 & (1 << 24) != 0 {
        return false;
    }
    let mut next = MSG::default();
    unsafe {
        PeekMessageW(&mut next, Some(hwnd), WM_KEYFIRST, WM_KEYLAST, PM_NOREMOVE).as_bool()
            && matches!(next.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && next.wParam.0 as u16 == VK_MENU.0
            && next.lParam.0 & (1 << 24) != 0
            && next.time as i32 == GetMessageTime()
    }
}

/// A mouse message's client position.
fn point(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xffff) as i16 as i32, ((lparam.0 >> 16) & 0xffff) as i16 as i32)
}

fn down(key: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(key.0 as i32) < 0 }
}

/// The clipboard's text, with Windows' CR LF as the host's LF.
fn read_clipboard(hwnd: HWND, version: Option<u32>) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let text = (|| {
            if version != Some(GetClipboardSequenceNumber()) || super::file_transfer::has_files() {
                return None;
            }
            let global = HGLOBAL(GetClipboardData(UNICODE_TEXT).ok()?.0);
            let pointer = GlobalLock(global) as *const u16;
            if pointer.is_null() {
                return None;
            }
            let limit = (GlobalSize(global) / 2).min(65537);
            let length = (0..limit).take_while(|&i| *pointer.add(i) != 0).count();
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(pointer, length));
            let _ = GlobalUnlock(global);
            Some(text.replace("\r\n", "\n"))
        })();
        let _ = CloseClipboard();
        text
    }
}

fn write_clipboard(hwnd: HWND, text: &str) {
    let wide: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(global) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let pointer = GlobalLock(global) as *mut u16;
            if !pointer.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len());
                let _ = GlobalUnlock(global);
            }
            // The clipboard owns the memory once it takes it.
            if pointer.is_null() || SetClipboardData(UNICODE_TEXT, Some(HANDLE(global.0))).is_err() {
                let _ = GlobalFree(Some(global));
            }
        }
        let _ = CloseClipboard();
    }
}

impl SessionWindow {
    /// Opens on an attached session; `size` is the client size from
    /// `initial_size`.
    pub fn new(
        connection: Connection,
        target: Target,
        sessions: Sessions,
        notify: Arc<dyn Fn() + Send + Sync>,
        (width, height): (i32, i32),
    ) -> Rc<Self> {
        let this = Rc::new(Self {
            hwnd: Cell::new(HWND::default()),
            fit: Cell::new(connection.fit),
            fullscreen: Cell::new(false),
            placement: Cell::new(WINDOWPLACEMENT::default()),
            requested: Cell::new(target.desktop_size),
            connection,
            target,
            notify,
            sessions,
            state: Cell::new(None),
            sized: Cell::new(false),
            quitting: Cell::new(false),
            image: RefCell::new(None),
            repaint_due: Cell::new(false),
            painted: Cell::new(Instant::now()),
            scroll: Cell::new((0, 0)),
            pointer: Cell::new((0, 0)),
            buttons: Cell::new(0),
            no_wheel: Cell::new(false),
            break_down: Cell::new(false),
            transfer: Cell::new(None),
            clipboard_version: Cell::new(None),
            cursor_revision: Cell::new(0),
            cursor: Cell::new((arrow(), false)),
            field: Cell::new(None),
            bar: RefCell::new(None),
        });
        this.create(width, height);
        let hwnd = this.hwnd.get();
        let (minimized, restored, closed) = (Rc::downgrade(&this), Rc::downgrade(&this), Rc::downgrade(&this));
        let bar = ConnectionBar::new(
            hwnd,
            &this.connection.computer,
            move || {
                if let Some(this) = minimized.upgrade() {
                    unsafe {
                        let _ = ShowWindow(this.hwnd.get(), SW_MINIMIZE);
                    }
                }
            },
            move || {
                if let Some(this) = restored.upgrade() {
                    this.set_fullscreen(false);
                }
            },
            move || {
                if let Some(this) = closed.upgrade() {
                    this.close_request();
                }
            },
        );
        *this.bar.borrow_mut() = Some(bar);
        // Keys go to the host as they are until a remote field takes text.
        unsafe {
            let _ = ImmAssociateContextEx(hwnd, HIMC::default(), 0);
        }
        unsafe {
            if this.connection.clipboard {
                let _ = AddClipboardFormatListener(hwnd);
            }
            let menu = GetSystemMenu(hwnd, false);
            for (id, text) in [
                (FULL_SCREEN, w!("&Full screen\tCtrl+Alt+Break")),
                (FIT, w!("Fit &session to window")),
                (REFRESH, w!("&Refresh")),
                (DISCONNECT, w!("&Disconnect")),
            ] {
                let _ = InsertMenuW(menu, SC_CLOSE, MF_BYCOMMAND | MF_STRING, id, text);
            }
            let _ = InsertMenuW(menu, SC_CLOSE, MF_BYCOMMAND | MF_SEPARATOR, 0, None);
        }
        this.set_fit(this.fit.get());
        if this.connection.fullscreen {
            this.set_fullscreen(true);
        }
        // Shown first, so a takeover dialog has an owner on screen.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        this.wake();
        this
    }

    /// Creates the window with this client size, centred in the work area.
    fn create(self: &Rc<Self>, width: i32, height: i32) {
        let style = WS_OVERLAPPEDWINDOW;
        let mut rect = RECT { left: 0, top: 0, right: width, bottom: height };
        unsafe {
            let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE(0), GetDpiForSystem());
        }
        let work = monitor(None).rcWork;
        let (w, h) = size(&rect);
        let (x, y) = (work.left + (size(&work).0 - w) / 2, work.top + (size(&work).1 - h) / 2);
        let title = format!("{} - RMDE", self.connection.computer);
        let hwnd = ui::create_window(self, CLASS, WINDOW_EX_STYLE(0), style, &title, (x, y, w, h), None);
        self.hwnd.set(hwnd);
    }

    /// The computer part of the destination, for messages.
    pub fn host(&self) -> &str {
        self.connection.host()
    }

    fn session(&self) -> Arc<Session> {
        self.sessions.lock().unwrap().clone()
    }

    fn active(&self) -> bool {
        unsafe { GetForegroundWindow() == self.hwnd.get() }
    }

    /// Runs on the UI thread after core, control or signal wakes.
    pub fn wake(self: &Rc<Self>) {
        if self.quitting.get() {
            return;
        }
        if crate::termination::requested() {
            return self.quit();
        }
        let session = self.session();
        let status = session.status();
        if status.state == State::Closed && status.reason == "user_disconnect" {
            return self.quit();
        }
        if status.state == State::Connecting {
            let this = self.clone();
            dialog::show_connect_prompt(self.hwnd.get(), &self.connection, &session, move || this.quit());
        }
        let previous = self.state.replace(Some(status.state));
        let changed = previous != Some(status.state);
        let percent = crate::file_transfer::percent(&session);
        if self.transfer.replace(percent) != percent || changed {
            self.show_status(&status);
        }
        // A session that closed before the window opened (a quick takeover)
        // sizes the window too.
        let first = match status.state {
            State::Attached => true,
            State::Closed => previous.is_none() && status.generation > 0,
            State::Connecting => false,
        };
        if changed && first {
            if status.resize {
                // The window may have changed while connecting.
                self.size_changed();
            } else {
                self.size_window(status.width, status.height);
            }
        }
        if changed {
            match status.state {
                State::Attached if self.connection.clipboard => {
                    self.clipboard_version.set(None);
                    self.offer_clipboard();
                }
                State::Closed => {
                    let this = self.clone();
                    dialog::takeover(self.hwnd.get(), self.host(), &status.reason, &session.ssh_log(), move |reconnect| {
                        if reconnect {
                            this.reconnect();
                        } else {
                            this.quit();
                        }
                    });
                }
                _ => {}
            }
        }
        if status.state == State::Attached {
            super::file_transfer::handle(self.hwnd.get(), &self.connection.computer, &session);
        }
        if let Some(action) = session.clipboard_action() {
            match action {
                rdcore::ClipboardAction::Copy(text) => {
                    write_clipboard(self.hwnd.get(), &text);
                }
                rdcore::ClipboardAction::Paste(version) => {
                    let text = read_clipboard(self.hwnd.get(), self.clipboard_version.get());
                    let _ = session.clipboard_answer(version, text.as_deref());
                }
            }
        }
        self.update_field(&session);
        self.update_cursor(&session);
        self.schedule_repaint();
    }

    /// ime-v1: the input method gets keys only while a field that isn't a
    /// password takes text, and composes where the field's cursor is.
    fn update_field(&self, session: &Session) {
        let field = session
            .field()
            .filter(|f| f.purpose != Purpose::Password)
            .and_then(|f| Some((f.purpose, self.client_rect(f.rect)?)));
        let previous = self.field.replace(field);
        if previous == field {
            return;
        }
        let hwnd = self.hwnd.get();
        unsafe {
            let Some((_, (x, y, w, h))) = field else {
                let _ = ImmAssociateContextEx(hwnd, HIMC::default(), 0);
                return;
            };
            if previous.is_none() {
                let _ = ImmAssociateContextEx(hwnd, HIMC::default(), IACE_DEFAULT);
            }
            let context = ImmGetContext(hwnd);
            let composition = COMPOSITIONFORM { dwStyle: CFS_POINT, ptCurrentPos: POINT { x, y }, ..Default::default() };
            let _ = ImmSetCompositionWindow(context, &composition);
            let candidates = CANDIDATEFORM {
                dwIndex: 0,
                dwStyle: CFS_EXCLUDE,
                ptCurrentPos: POINT { x, y: y + h },
                rcArea: RECT { left: x, top: y, right: x + w, bottom: y + h },
            };
            let _ = ImmSetCandidateWindow(context, &candidates);
            let _ = ImmReleaseContext(hwnd, context);
        }
    }

    /// The input method's result goes to the host as text; its keys
    /// arrived as VK_PROCESSKEY and stayed here.
    fn composed(&self, lparam: LPARAM) {
        if lparam.0 as u32 & GCS_RESULTSTR.0 == 0 {
            return;
        }
        let hwnd = self.hwnd.get();
        unsafe {
            let context = ImmGetContext(hwnd);
            let bytes = ImmGetCompositionStringW(context, GCS_RESULTSTR, None, 0);
            if bytes > 0 {
                let mut text = vec![0u16; bytes as usize / 2];
                ImmGetCompositionStringW(context, GCS_RESULTSTR, Some(text.as_mut_ptr() as *mut _), bytes as u32);
                let _ = self.session().text(&String::from_utf16_lossy(&text));
            }
            let _ = ImmReleaseContext(hwnd, context);
        }
    }

    /// While the window is active and key combinations go to the remote
    /// computer (per Local Resources), a low-level hook takes the ones
    /// Windows acts on before the window sees them. `active` comes from
    /// WM_ACTIVATE: while it is sent, the window is still in front.
    fn update_hook(self: &Rc<Self>, active: bool) {
        let remote = !self.quitting.get()
            && active
            && match self.connection.keys {
                Keys::Local => false,
                Keys::Remote => true,
                Keys::FullScreen => self.fullscreen.get(),
            };
        HOOK.with_borrow_mut(|hook| unsafe {
            if remote && hook.is_none() {
                if let Ok(handle) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), None, 0) {
                    *hook = Some((handle, Rc::downgrade(self)));
                }
            } else if !remote {
                if let Some((handle, _)) = hook.take() {
                    let _ = UnhookWindowsHookEx(handle);
                }
            }
        });
    }

    /// Alt+Tab, Alt+Esc, Ctrl+Esc and the Windows keys go to the host.
    /// A release that comes after its modifier's goes the usual way.
    fn system_key(&self, key: &KBDLLHOOKSTRUCT, pressed: bool) -> bool {
        let alt = key.flags.contains(LLKHF_ALTDOWN);
        let ctrl = unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) } < 0;
        let take = match VIRTUAL_KEY(key.vkCode as u16) {
            VK_LWIN | VK_RWIN => true,
            VK_TAB => alt,
            VK_ESCAPE => alt || ctrl,
            _ => false,
        };
        if take {
            if let Some(evdev) = crate::windows_keys::evdev(key.scanCode as u16, key.flags.contains(LLKHF_EXTENDED)) {
                let _ = self.session().key(evdev, pressed);
            }
        }
        take
    }

    fn show_status(&self, status: &Status) {
        let computer = &self.connection.computer;
        let title = match status.state {
            State::Connecting => format!("{computer} (connecting…) - RMDE"),
            State::Attached if self.transfer.get().is_some() => format!(
                "{computer} (file transfer {}%) - RMDE", self.transfer.get().unwrap()
            ),
            State::Attached => format!("{computer} - RMDE"),
            State::Closed => format!("{computer} (disconnected) - RMDE"),
        };
        unsafe {
            let _ = SetWindowTextW(self.hwnd.get(), &HSTRING::from(title));
        }
    }

    fn update_cursor(&self, session: &Session) {
        let Some((revision, cursor, rgba)) = session.cursor(self.cursor_revision.get()) else {
            return;
        };
        self.cursor_revision.set(revision);
        let next = match &cursor {
            Cursor::Shape(name) => (unsafe { LoadCursorW(None, system_cursor(name)) }.unwrap_or_default(), false),
            Cursor::Hidden => (HCURSOR::default(), false),
            Cursor::Image { w, h, hot_x, hot_y, .. } => rgba
                .and_then(|rgba| image_cursor(*w, *h, *hot_x, *hot_y, &rgba))
                .map_or((arrow(), false), |cursor| (cursor, true)),
        };
        let (previous, owned) = self.cursor.replace(next);
        unsafe {
            // The new cursor shows at once if the pointer is over the desktop.
            let mut at = POINT::default();
            if GetCursorPos(&mut at).is_ok() && WindowFromPoint(at) == self.hwnd.get() {
                SetCursor(Some(next.0));
            }
            if owned {
                let _ = DestroyIcon(HICON(previous.0));
            }
        }
    }

    fn close_request(self: &Rc<Self>) {
        if self.session().status().state == State::Closed {
            return self.quit();
        }
        let this = self.clone();
        dialog::close(self.hwnd.get(), move || this.quit());
    }

    fn set_fullscreen(self: &Rc<Self>, on: bool) {
        if self.fullscreen.replace(on) == on {
            return;
        }
        let hwnd = self.hwnd.get();
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            if on {
                let mut placement = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    ..Default::default()
                };
                let _ = GetWindowPlacement(hwnd, &mut placement);
                self.placement.set(placement);
                let screen = monitor(Some(hwnd)).rcMonitor;
                SetWindowLongW(hwnd, GWL_STYLE, (style & !WS_OVERLAPPEDWINDOW.0) as i32);
                let (w, h) = size(&screen);
                let _ = SetWindowPos(hwnd, Some(HWND_TOP), screen.left, screen.top, w, h, SWP_NOOWNERZORDER | SWP_FRAMECHANGED);
            } else {
                SetWindowLongW(hwnd, GWL_STYLE, (style | WS_OVERLAPPEDWINDOW.0) as i32);
                let _ = SetWindowPlacement(hwnd, &self.placement.get());
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED;
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags);
            }
        }
        if let Some(bar) = self.bar.borrow().as_ref() {
            if on && self.connection.connection_bar {
                bar.show();
            } else {
                bar.remove();
            }
        }
        self.update_hook(self.active());
        self.layout();
        self.size_changed();
    }

    fn set_fit(self: &Rc<Self>, fit: bool) {
        self.fit.set(fit);
        unsafe {
            let check = if fit { MF_CHECKED } else { MF_UNCHECKED };
            CheckMenuItem(GetSystemMenu(self.hwnd.get(), false), FIT as u32, (MF_BYCOMMAND | check).0);
        }
        self.layout();
        self.size_changed();
    }

    /// Without resize-v1, sizes the window to the desktop on the first
    /// attach, within the work area; scrollbars cover the rest. In full
    /// screen, that is the size it leaves full screen at.
    fn size_window(&self, width: u32, height: u32) {
        if self.sized.replace(true) {
            return;
        }
        let hwnd = self.hwnd.get();
        let mut rect = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
        unsafe {
            // Full screen drops the frame; the size is for the window with it.
            let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32) | WS_OVERLAPPEDWINDOW;
            let _ = AdjustWindowRectExForDpi(&mut rect, style, false, WINDOW_EX_STYLE(0), GetDpiForWindow(hwnd));
        }
        let work = monitor(Some(hwnd)).rcWork;
        let (w, h) = (size(&rect).0.min(size(&work).0), size(&rect).1.min(size(&work).1));
        let (x, y) = (work.left + (size(&work).0 - w) / 2, work.top + (size(&work).1 - h) / 2);
        if self.fullscreen.get() {
            // The placement is in workspace coordinates, from the work area.
            let screen = monitor(Some(hwnd)).rcMonitor;
            let (dx, dy) = (work.left - screen.left, work.top - screen.top);
            let mut placement = self.placement.get();
            placement.rcNormalPosition = RECT { left: x - dx, top: y - dy, right: x - dx + w, bottom: y - dy + h };
            self.placement.set(placement);
            return;
        }
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// Restarts the debounce for one desktop_size request. *Fit session to
    /// window* keeps the desktop's size.
    fn size_changed(&self) {
        if !self.fit.get() {
            unsafe { SetTimer(Some(self.hwnd.get()), RESIZE, RESIZE_DEBOUNCE, None) };
        }
    }

    fn request_size(&self) {
        let Some(size) = self.content_size() else {
            return;
        };
        if self.requested.get() != Some(size) && self.session().desktop_size(size).is_ok() {
            self.requested.set(Some(size));
        }
    }

    /// The desktop size to ask for: the client area's without its
    /// scrollbars, which come and go with the desktop, or the monitor's in
    /// full screen. Smaller windows get scrollbars.
    fn content_size(&self) -> Option<DesktopSize> {
        let hwnd = self.hwnd.get();
        if self.fullscreen.get() {
            let (w, h) = size(&monitor(Some(hwnd)).rcMonitor);
            return Some(DesktopSize::fit(w as u32, h as u32));
        }
        let (w, h) = self.unscrolled_size();
        (w > 0 && h > 0).then(|| DesktopSize::fit(w as u32, h as u32))
    }

    /// The client size without the scrollbars that are showing.
    fn unscrolled_size(&self) -> (i32, i32) {
        let hwnd = self.hwnd.get();
        let (mut w, mut h) = self.client_size();
        unsafe {
            let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
            let dpi = GetDpiForWindow(hwnd);
            if style & WS_VSCROLL.0 != 0 {
                w += GetSystemMetricsForDpi(SM_CXVSCROLL, dpi);
            }
            if style & WS_HSCROLL.0 != 0 {
                h += GetSystemMetricsForDpi(SM_CYHSCROLL, dpi);
            }
        }
        (w, h)
    }

    fn client_size(&self) -> (i32, i32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd.get(), &mut rect);
        }
        size(&rect)
    }

    /// 1:1 in a window smaller than the desktop scrolls; fit and full
    /// screen don't. Showing a scrollbar resizes the client area, which
    /// comes back here; a desktop that fits once they are gone hides them.
    fn layout(&self) {
        let hwnd = self.hwnd.get();
        let desktop = self.image.borrow().as_ref().map_or((0, 0), |i| (i.width as i32, i.height as i32));
        let (uw, uh) = self.unscrolled_size();
        let scrolls = !self.fit.get() && !self.fullscreen.get() && (desktop.0 > uw || desktop.1 > uh);
        for (bar, length) in [(SB_HORZ, desktop.0), (SB_VERT, desktop.1)] {
            // Read each time: the first bar may have shrunk the client area.
            let (cw, ch) = self.client_size();
            let page = if bar == SB_HORZ { cw } else { ch };
            let info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_RANGE | SIF_PAGE,
                nMin: 0,
                nMax: if scrolls { (length - 1).max(0) } else { 0 },
                nPage: if scrolls { page.max(0) as u32 } else { 1 },
                ..Default::default()
            };
            unsafe { SetScrollInfo(hwnd, bar, &info, true) };
        }
        self.scroll.set((self.scroll_position(SB_HORZ), self.scroll_position(SB_VERT)));
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
    }

    fn scroll_position(&self, bar: SCROLLBAR_CONSTANTS) -> i32 {
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_POS,
            ..Default::default()
        };
        unsafe {
            let _ = GetScrollInfo(self.hwnd.get(), bar, &mut info);
        }
        info.nPos
    }

    fn scrolled(&self, bar: SCROLLBAR_CONSTANTS, wparam: WPARAM) {
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            ..Default::default()
        };
        unsafe {
            let _ = GetScrollInfo(self.hwnd.get(), bar, &mut info);
        }
        let line = 40;
        let position = match SCROLLBAR_COMMAND(low(wparam.0) as i32) {
            SB_LINEUP => info.nPos - line,
            SB_LINEDOWN => info.nPos + line,
            SB_PAGEUP => info.nPos - info.nPage as i32,
            SB_PAGEDOWN => info.nPos + info.nPage as i32,
            SB_THUMBTRACK | SB_THUMBPOSITION => info.nTrackPos,
            SB_TOP => 0,
            SB_BOTTOM => info.nMax,
            _ => return,
        };
        self.scroll_to(bar, position);
    }

    fn scroll_to(&self, bar: SCROLLBAR_CONSTANTS, position: i32) {
        let info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_POS,
            nPos: position,
            ..Default::default()
        };
        unsafe { SetScrollInfo(self.hwnd.get(), bar, &info, true) };
        self.scroll.set((self.scroll_position(SB_HORZ), self.scroll_position(SB_VERT)));
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd.get()), None, false);
        }
    }

    /// Client pixels per desktop pixel, and the desktop's top-left corner
    /// in the client. Fit and full screen centre it.
    fn placement(&self) -> Option<(f64, i32, i32)> {
        let (dw, dh) = self.image.borrow().as_ref().map(|i| (i.width as i32, i.height as i32))?;
        let (cw, ch) = self.client_size();
        if self.fit.get() {
            let scale = (f64::from(cw) / f64::from(dw)).min(f64::from(ch) / f64::from(dh));
            if scale <= 0.0 {
                return None;
            }
            let length = |v: i32| (f64::from(v) * scale).round() as i32;
            Some((scale, (cw - length(dw)) / 2, (ch - length(dh)) / 2))
        } else if self.fullscreen.get() {
            Some((1.0, ((cw - dw) / 2).max(0), ((ch - dh) / 2).max(0)))
        } else {
            let (x, y) = self.scroll.get();
            Some((1.0, -x, -y))
        }
    }

    /// Desktop to client coordinates, for the input method's cursor.
    fn client_rect(&self, (x, y, w, h): Area) -> Option<Area> {
        let (scale, left, top) = self.placement()?;
        let at = |v: i32, origin: i32| origin + (f64::from(v) * scale).floor() as i32;
        let length = |v: i32| ((f64::from(v) * scale).ceil() as i32).max(1);
        Some((at(x, left), at(y, top), length(w), length(h)))
    }

    /// Client to desktop coordinates.
    fn desktop_point(&self, (x, y): (i32, i32)) -> (i32, i32) {
        let Some((scale, left, top)) = self.placement() else {
            return (0, 0);
        };
        (
            (f64::from(x - left) / scale).floor() as i32,
            (f64::from(y - top) / scale).floor() as i32,
        )
    }

    fn schedule_repaint(&self) {
        if self.repaint_due.get() {
            return;
        }
        let delay = (self.painted.get() + FRAME).saturating_duration_since(Instant::now());
        if delay.is_zero() {
            return self.repaint();
        }
        self.repaint_due.set(true);
        unsafe { SetTimer(Some(self.hwnd.get()), REPAINT, delay.as_millis().max(1) as u32, None) };
    }

    /// Copies the damaged rectangle under the core's lock, then has
    /// Windows paint it.
    fn repaint(&self) {
        self.painted.set(Instant::now());
        let mut image = self.image.borrow_mut();
        let damage = self.session().frame(|frame| {
            let dirty = frame.dirty?;
            let resized = image.as_ref().map(|i| (i.width, i.height)) != Some((frame.width, frame.height));
            let rect = if resized {
                *image = Image::new(frame.width, frame.height);
                (0, 0, frame.width, frame.height)
            } else {
                let x = dirty.x.min(frame.width);
                let y = dirty.y.min(frame.height);
                (x, y, dirty.width.min(frame.width - x), dirty.height.min(frame.height - y))
            };
            if rect.2 == 0 || rect.3 == 0 {
                return None;
            }
            image.as_ref()?.copy(frame, rect);
            Some((rect, resized))
        });
        drop(image);
        match damage.flatten() {
            Some((_, true)) => self.layout(),
            Some((rect, false)) => self.invalidate(rect),
            None => {}
        }
    }

    fn invalidate(&self, (x, y, w, h): (u32, u32, u32, u32)) {
        let Some((scale, left, top)) = self.placement() else {
            return;
        };
        // One pixel more around a scaled rectangle, which blends its neighbours.
        let at = |v: u32, origin: i32, up: bool| {
            let v = f64::from(v) * scale;
            origin + if up { v.ceil() as i32 + 1 } else { v.floor() as i32 - 1 }
        };
        let rect = RECT { left: at(x, left, false), top: at(y, top, false), right: at(x + w, left, true), bottom: at(y + h, top, true) };
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd.get()), Some(&rect), false);
        }
    }

    fn paint(&self) {
        let hwnd = self.hwnd.get();
        let mut ps = PAINTSTRUCT::default();
        let image = self.image.borrow();
        unsafe {
            let hdc = BeginPaint(hwnd, &mut ps);
            let black = HBRUSH(GetStockObject(BLACK_BRUSH).0);
            match (image.as_ref(), self.placement()) {
                (Some(image), Some((scale, left, top))) => {
                    let length = |v: u32| (f64::from(v) * scale).round() as i32;
                    let shown = RECT { left, top, right: left + length(image.width), bottom: top + length(image.height) };
                    // Around the desktop is black, as in mstsc.
                    let saved = SaveDC(hdc);
                    ExcludeClipRect(hdc, shown.left, shown.top, shown.right, shown.bottom);
                    FillRect(hdc, &ps.rcPaint, black);
                    let _ = RestoreDC(hdc, saved);
                    let mut part = RECT::default();
                    if IntersectRect(&mut part, &ps.rcPaint, &shown).as_bool() {
                        self.draw(hdc, image, part, (scale, left, top));
                    }
                }
                _ => {
                    FillRect(hdc, &ps.rcPaint, black);
                }
            }
            let _ = EndPaint(hwnd, &ps);
        }
    }

    /// Draws the desktop's part under `part` (client coordinates): 1:1, or
    /// the source rectangle rounded outward and stretched with HALFTONE.
    fn draw(&self, hdc: HDC, image: &Image, part: RECT, (scale, left, top): (f64, i32, i32)) {
        unsafe {
            if scale == 1.0 {
                let (w, h) = size(&part);
                let _ = BitBlt(hdc, part.left, part.top, w, h, Some(image.dc), part.left - left, part.top - top, SRCCOPY);
                return;
            }
            let source = |v: i32, origin: i32, limit: u32, up: bool| {
                let v = f64::from(v - origin) / scale;
                (if up { v.ceil() } else { v.floor() } as i32).clamp(0, limit as i32)
            };
            let (x0, x1) = (source(part.left, left, image.width, false), source(part.right, left, image.width, true));
            let (y0, y1) = (source(part.top, top, image.height, false), source(part.bottom, top, image.height, true));
            let to = |v: i32, origin: i32| origin + (f64::from(v) * scale).round() as i32;
            SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
            let _ = StretchBlt(
                hdc,
                to(x0, left),
                to(y0, top),
                to(x1, left) - to(x0, left),
                to(y1, top) - to(y0, top),
                Some(image.dc),
                x0,
                y0,
                x1 - x0,
                y1 - y0,
                SRCCOPY,
            );
        }
    }

    /// Scan codes as evdev codes; autorepeat goes as repeat-v1's repeats,
    /// or not at all. Ctrl+Alt+Break toggles full screen, as in mstsc.
    fn key(self: &Rc<Self>, msg: u32, wparam: WPARAM, lparam: LPARAM) {
        let pressed = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let key = wparam.0 as u16;
        if key == VK_PROCESSKEY.0 || pressed && altgr_control(self.hwnd.get(), key, lparam) {
            return;
        }
        let pause = key == VK_CANCEL.0 || key == VK_PAUSE.0;
        if pause && pressed && down(VK_CONTROL) && down(VK_MENU) {
            self.break_down.set(true);
            return self.set_fullscreen(!self.fullscreen.get());
        }
        if pause && !pressed && self.break_down.replace(false) {
            return;
        }
        let scan = ((lparam.0 >> 16) & 0xff) as u16;
        let extended = lparam.0 & (1 << 24) != 0;
        let Some(evdev) = crate::windows_keys::evdev(scan, extended) else {
            return;
        };
        let session = self.session();
        // Windows takes Print Screen's press; the release is all that comes.
        if key == VK_SNAPSHOT.0 && !pressed {
            let _ = session.key(evdev, true);
        }
        let _ = session.key(evdev, pressed);
    }

    fn motion(&self, at: (i32, i32)) {
        // The top edge brings back the connection bar.
        if self.fullscreen.get() && at.1 < 1 {
            if let Some(bar) = self.bar.borrow().as_ref() {
                bar.summon();
            }
        }
        let (x, y) = self.desktop_point(at);
        self.pointer.set((x, y));
        let _ = self.session().pointer_move(x, y);
    }

    /// BTN_LEFT, BTN_RIGHT or BTN_MIDDLE; held buttons keep the capture,
    /// so a drag continues outside the window.
    fn button(&self, code: u16, pressed: bool, at: (i32, i32)) {
        let (x, y) = self.desktop_point(at);
        self.pointer.set((x, y));
        let bit = 1 << (code - 272);
        let held = self.buttons.get();
        unsafe {
            if pressed && held == 0 {
                SetCapture(self.hwnd.get());
            }
            self.buttons.set(if pressed { held | bit } else { held & !bit });
            if !pressed && held & !bit == 0 {
                let _ = ReleaseCapture();
            }
        }
        let _ = self.session().pointer_button(x, y, code, pressed);
    }

    /// wheel-v1 takes 120 per notch, as Windows; Windows counts up as
    /// positive, the host down. Without wheel-v1 the wheel scrolls the view.
    fn wheel(&self, horizontal: bool, wparam: WPARAM) {
        let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
        if self.no_wheel.get() {
            if !horizontal {
                self.scroll_to(SB_VERT, self.scroll.get().1 - delta);
            }
            return;
        }
        let (dx, dy) = if horizontal { (delta, 0) } else { (0, -delta) };
        let (x, y) = self.pointer.get();
        if let Err(error) = self.session().wheel(x, y, dx, dy) {
            if error == "host lacks wheel-v1" {
                self.no_wheel.set(true);
            }
        }
    }

    fn focus_lost(&self) {
        let session = self.session();
        let _ = session.release_all();
    }

    fn offer_clipboard(&self) {
        unsafe {
            let version = GetClipboardSequenceNumber();
            if self.clipboard_version.replace(Some(version)) == Some(version)
                || GetClipboardOwner().ok() == Some(self.hwnd.get()) {
                return;
            }
            let available = IsClipboardFormatAvailable(UNICODE_TEXT).is_ok()
                && !super::file_transfer::has_files();
            let _ = self.session().clipboard_changed(available);
        }
    }

    pub fn reconnect(self: &Rc<Self>) {
        let mut target = self.target.clone();
        target.desktop_size = self.content_size().or(target.desktop_size);
        match Session::connect(target.clone(), self.notify.clone()) {
            Ok(session) => {
                self.requested.set(target.desktop_size);
                let old = std::mem::replace(&mut *self.sessions.lock().unwrap(), Arc::new(session));
                old.close();
                self.state.set(None);
                self.no_wheel.set(false);
                // Also moves the control loop to the new session.
                (self.notify)();
            }
            Err(error) => {
                let this = self.clone();
                dialog::takeover(self.hwnd.get(), self.host(), &error.to_string(), "", move |reconnect| {
                    if reconnect {
                        this.reconnect();
                    } else {
                        this.quit();
                    }
                });
            }
        }
    }

    /// Closes the window and ends the message loop; the desktop and its
    /// programs keep running.
    pub fn quit(&self) {
        if !self.quitting.replace(true) {
            unsafe {
                let _ = DestroyWindow(self.hwnd.get());
                PostQuitMessage(0);
            }
        }
    }

}

impl ui::Window for SessionWindow {
    fn message(self: &Rc<Self>, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<isize> {
        match msg {
            WM_PAINT => self.paint(),
            WM_ERASEBKGND => return Some(1),
            WM_SIZE => {
                if wparam.0 as u32 != SIZE_MINIMIZED {
                    self.layout();
                    self.size_changed();
                }
            }
            WM_DPICHANGED => {
                // SAFETY: lParam is the suggested window rectangle.
                let suggested = unsafe { &*(lparam.0 as *const RECT) };
                // Full screen stays on the whole monitor.
                let screen = monitor(Some(hwnd)).rcMonitor;
                let rect = if self.fullscreen.get() { &screen } else { suggested };
                let (w, h) = size(rect);
                unsafe {
                    let _ = SetWindowPos(hwnd, None, rect.left, rect.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
            // Scrollbars, the title bar and the borders run a modal loop
            // inside DefWindowProc; the wake event is checked meanwhile.
            WM_NCLBUTTONDOWN => unsafe {
                ui::modal_wakes(hwnd, true);
                let _ = DefWindowProcW(hwnd, msg, wparam, lparam);
                ui::modal_wakes(hwnd, false);
            },
            WM_TIMER => match wparam.0 {
                REPAINT => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), REPAINT);
                    }
                    self.repaint_due.set(false);
                    self.repaint();
                }
                RESIZE => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), RESIZE);
                    }
                    self.request_size();
                }
                _ => return None,
            },
            WM_ENTERMENULOOP | WM_EXITMENULOOP => {
                ui::modal_wakes(hwnd, msg == WM_ENTERMENULOOP);
                return None;
            }
            WM_HSCROLL => self.scrolled(SB_HORZ, wparam),
            WM_VSCROLL => self.scrolled(SB_VERT, wparam),
            // System keys go to the host as well: no menu, no beep.
            WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => self.key(msg, wparam, lparam),
            WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR => {}
            WM_MOUSEMOVE => self.motion(point(lparam)),
            WM_LBUTTONDOWN | WM_LBUTTONUP => self.button(272, msg == WM_LBUTTONDOWN, point(lparam)),
            WM_RBUTTONDOWN | WM_RBUTTONUP => self.button(273, msg == WM_RBUTTONDOWN, point(lparam)),
            WM_MBUTTONDOWN | WM_MBUTTONUP => self.button(274, msg == WM_MBUTTONDOWN, point(lparam)),
            WM_CAPTURECHANGED => self.buttons.set(0),
            WM_MOUSEWHEEL => self.wheel(false, wparam),
            WM_MOUSEHWHEEL => self.wheel(true, wparam),
            WM_SETCURSOR if low(lparam.0 as usize) == HTCLIENT => unsafe {
                SetCursor(Some(self.cursor.get().0));
                return Some(1);
            },
            WM_CLIPBOARDUPDATE if self.connection.clipboard => self.offer_clipboard(),
            WM_ACTIVATE => {
                if low(wparam.0) == WA_INACTIVE {
                    self.focus_lost();
                }
                self.update_hook(low(wparam.0) != WA_INACTIVE);
                return None;
            }
            WM_IME_COMPOSITION => {
                self.composed(lparam);
                return None;
            }
            WM_SYSCOMMAND => match wparam.0 & 0xfff0 {
                FULL_SCREEN => self.set_fullscreen(true),
                FIT => self.set_fit(!self.fit.get()),
                REFRESH => {
                    let _ = self.session().refresh();
                }
                DISCONNECT => self.close_request(),
                _ => return None,
            },
            WM_CLOSE => self.close_request(),
            WM_DESTROY => unsafe {
                if self.connection.clipboard {
                    let _ = RemoveClipboardFormatListener(self.hwnd.get());
                }
                self.update_hook(false);
                let (cursor, owned) = self.cursor.replace((HCURSOR::default(), false));
                if owned {
                    let _ = DestroyIcon(HICON(cursor.0));
                }
                return None;
            },
            _ => return None,
        }
        Some(0)
    }
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, lParam is the key's KBDLLHOOKSTRUCT.
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let pressed = matches!(wparam.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let window = HOOK.with_borrow(|hook| hook.as_ref().and_then(|(_, window)| window.upgrade()));
        // Only for the window in front, whatever activation messages said.
        let window = window.filter(|window| window.active());
        if window.is_some_and(|window| window.system_key(key, pressed)) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
