// SPDX-License-Identifier: Apache-2.0
//! What the client's windows share: modeless dialogs made from an empty
//! template (so Tab, Enter and Escape work as in any Windows dialog), the
//! system message font at the window's DPI, the accent colours, and
//! controls placed in 96-DPI pixels scaled to the window's DPI.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, CreateSolidBrush, DeleteObject, FillRect, HBRUSH, HDC, HFONT, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::WindowsAndMessaging::*;

/// The accent blue (#0065bd), as on the desktop and in the GTK client.
pub const ACCENT: COLORREF = rgb(0x00, 0x65, 0xbd);
pub const WHITE: COLORREF = rgb(0xff, 0xff, 0xff);
/// The pale button row, and the grey of lines and notes.
pub const PANEL: COLORREF = rgb(0xf7, 0xf7, 0xf7);
pub const LINE: COLORREF = rgb(0xde, 0xdf, 0xde);
pub const MUTED: COLORREF = rgb(0x63, 0x61, 0x63);
/// The banner's second line, a lighter blue on the accent.
pub const BANNER_TEXT: COLORREF = rgb(0xd6, 0xe7, 0xf7);

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

pub const IDOK: i32 = 1;
pub const IDCANCEL: i32 = 2;
/// DWLP_USER on 64-bit Windows: after DWLP_MSGRESULT and DWLP_DLGPROC.
const DWLP_USER: WINDOW_LONG_PTR_INDEX = WINDOW_LONG_PTR_INDEX(16);

/// A dialog's message handler: Some(result) when it handled the message.
/// It may be re-entered (setting a control's text sends a notification
/// at once), so it takes `&self` state behind RefCells.
pub type Handler = Rc<dyn Fn(HWND, u32, WPARAM, LPARAM) -> Option<isize>>;

/// Creates a modeless dialog, hidden, with `title`; `handler` gets its
/// messages from WM_INITDIALOG on. The caller sizes, fills and shows it.
pub fn dialog(owner: Option<HWND>, title: &str, handler: Handler) -> HWND {
    let style = (WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN).0
        | DS_MODALFRAME as u32
        | DS_CENTER as u32;
    let hwnd = create(owner, style, title, handler);
    // The taskbar button and Alt+Tab show the program's icon.
    send(hwnd, WM_SETICON, ICON_BIG as usize, icon(false).0 as isize);
    send(hwnd, WM_SETICON, ICON_SMALL as usize, icon(true).0 as isize);
    hwnd
}

/// The program's icon (resource 1) at the system's large or small size;
/// shared, so never destroyed.
pub fn icon(small: bool) -> HICON {
    let (w, h) = if small { (SM_CXSMICON, SM_CYSMICON) } else { (SM_CXICON, SM_CYICON) };
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        LoadImageW(Some(instance.into()), PCWSTR(1 as *const u16), IMAGE_ICON, GetSystemMetrics(w), GetSystemMetrics(h), LR_SHARED)
    }
    .map_or(HICON::default(), |icon| HICON(icon.0))
}

/// A dialog inside `parent`, as a property sheet's page: Tab moves into
/// and out of its controls. Hidden until shown.
pub fn child_dialog(parent: HWND, handler: Handler) -> HWND {
    // No WS_CLIPCHILDREN: its erase must reach inside the group boxes.
    create(Some(parent), WS_CHILD.0 | DS_CONTROL as u32, "", handler)
}

fn create(owner: Option<HWND>, style: u32, title: &str, handler: Handler) -> HWND {
    // DLGTEMPLATE, then empty menu and class, then the title: all u16
    // words after the header, and the whole template DWORD-aligned.
    let mut words: Vec<u16> = vec![
        style as u16,
        (style >> 16) as u16,
        WS_EX_CONTROLPARENT.0 as u16,
        (WS_EX_CONTROLPARENT.0 >> 16) as u16,
        0, // no items
        0, 0, 100, 100, // x, y, cx, cy in dialog units; resized later
        0, 0, // no menu, the standard class
    ];
    words.extend(title.encode_utf16());
    words.push(0);
    let mut aligned = vec![0u32; words.len().div_ceil(2)];
    // SAFETY: `aligned` holds at least `words.len()` u16s.
    unsafe {
        std::ptr::copy_nonoverlapping(words.as_ptr(), aligned.as_mut_ptr() as *mut u16, words.len());
    }
    let raw = Box::into_raw(Box::new(handler));
    // SAFETY: the template outlives the call; `raw` is reclaimed on WM_NCDESTROY.
    unsafe {
        CreateDialogIndirectParamW(
            GetModuleHandleW(None).ok().map(Into::into),
            aligned.as_ptr() as *const DLGTEMPLATE,
            owner,
            Some(dialog_proc),
            LPARAM(raw as isize),
        )
    }
    .expect("CreateDialogIndirectParamW")
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(hwnd, DWLP_USER, lparam.0);
        }
        let raw = GetWindowLongPtrW(hwnd, DWLP_USER) as *mut Handler;
        if raw.is_null() {
            return 0;
        }
        // Moving a dialog runs a modal loop; the wake event is checked meanwhile.
        if msg == WM_ENTERSIZEMOVE || msg == WM_EXITSIZEMOVE {
            modal_wakes(hwnd, msg == WM_ENTERSIZEMOVE);
        }
        let handler = (*raw).clone();
        let result = handler(hwnd, msg, wparam, lparam);
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, DWLP_USER, 0);
            drop(Box::from_raw(raw));
        }
        match result {
            // WM_INITDIALOG: FALSE keeps the focus where the handler put it.
            None if msg == WM_INITDIALOG => 0,
            None => 0,
            Some(value) => value,
        }
    }
}

/// The message font at a DPI: plain, bold for headings, larger for the
/// banner title, and Consolas at the same size for ssh's messages.
pub struct Fonts {
    pub text: HFONT,
    pub bold: HFONT,
    pub title: HFONT,
    pub mono: HFONT,
    pub dpi: u32,
}

impl Fonts {
    pub fn new(hwnd: HWND) -> Self {
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        // SAFETY: `metrics` is sized for the call.
        unsafe {
            let _ = SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                metrics.cbSize,
                Some(&mut metrics as *mut _ as *mut _),
                0,
                dpi,
            );
        }
        let mut font = metrics.lfMessageFont;
        if font.lfHeight == 0 {
            font.lfHeight = -(12 * dpi as i32 / 96);
        }
        let text = unsafe { CreateFontIndirectW(&font) };
        let weight = font.lfWeight;
        font.lfWeight = 700;
        let bold = unsafe { CreateFontIndirectW(&font) };
        font.lfWeight = weight;
        let mut fixed = font;
        fixed.lfFaceName = [0; 32];
        for (to, from) in fixed.lfFaceName.iter_mut().zip("Consolas".encode_utf16()) {
            *to = from;
        }
        let mono = unsafe { CreateFontIndirectW(&fixed) };
        font.lfHeight = font.lfHeight * 7 / 4;
        let title = unsafe { CreateFontIndirectW(&font) };
        Self { text, bold, title, mono, dpi }
    }

    /// 96-DPI pixels at this DPI.
    pub fn px(&self, value: i32) -> i32 {
        (value * self.dpi as i32 + 48) / 96
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for font in [self.text, self.bold, self.title, self.mono] {
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
        }
    }
}

/// Solid brushes, made once and deleted with their owner.
pub struct Brushes(RefCell<Vec<(u32, HBRUSH)>>);

impl Brushes {
    pub fn new() -> Self {
        Self(RefCell::new(Vec::new()))
    }

    pub fn get(&self, color: COLORREF) -> HBRUSH {
        let mut brushes = self.0.borrow_mut();
        if let Some(&(_, brush)) = brushes.iter().find(|(c, _)| *c == color.0) {
            return brush;
        }
        let brush = unsafe { CreateSolidBrush(color) };
        brushes.push((color.0, brush));
        brush
    }
}

impl Drop for Brushes {
    fn drop(&mut self) {
        for (_, brush) in self.0.borrow().iter() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(brush.0));
            }
        }
    }
}

pub fn fill(hdc: HDC, rect: RECT, brush: HBRUSH) {
    unsafe {
        FillRect(hdc, &rect, brush);
    }
}

/// Adds a child control at 96-DPI pixels, in the message font; `ex` is
/// its extended style, such as an edit field's sunken edge.
#[allow(clippy::too_many_arguments)]
pub fn control_ex(
    parent: HWND,
    fonts: &Fonts,
    ex: WINDOW_EX_STYLE,
    class: PCWSTR,
    text: &str,
    style: u32,
    id: i32,
    (x, y, w, h): (i32, i32, i32, i32),
) -> HWND {
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            class,
            &HSTRING::from(text),
            WINDOW_STYLE(style) | WS_CHILD | WS_VISIBLE,
            fonts.px(x),
            fonts.px(y),
            fonts.px(w),
            fonts.px(h),
            Some(parent),
            Some(HMENU(id as isize as *mut _)),
            None,
            None,
        )
    }
    .expect("CreateWindowExW");
    set_font(hwnd, fonts.text);
    hwnd
}

pub fn set_font(hwnd: HWND, font: HFONT) {
    unsafe {
        SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
    }
}

pub fn text(hwnd: HWND) -> String {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    let mut buffer = vec![0u16; len as usize + 1];
    let n = unsafe { GetWindowTextW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..n as usize])
}

pub fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
    }
}

pub fn send(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> LRESULT {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }
}

pub fn checked(hwnd: HWND) -> bool {
    send(hwnd, BM_GETCHECK, 0, 0).0 == 1
}

pub fn set_checked(hwnd: HWND, on: bool) {
    send(hwnd, BM_SETCHECK, on as usize, 0);
}

pub fn show(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
    }
}

/// Resizes a dialog's client area to 96-DPI pixels, keeping it centred
/// on its owner or the screen when `center`.
pub fn size_client(hwnd: HWND, fonts: &Fonts, w: i32, h: i32) {
    let mut rect = RECT { left: 0, top: 0, right: fonts.px(w), bottom: fonts.px(h) };
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
        let ex = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
        let _ = AdjustWindowRectExForDpi(&mut rect, style, false, ex, fonts.dpi);
        let mut window = RECT::default();
        let _ = GetWindowRect(hwnd, &mut window);
        let (cx, cy) = ((window.left + window.right) / 2, (window.top + window.bottom) / 2);
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        let _ = SetWindowPos(hwnd, None, cx - w / 2, cy - h / 2, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// A one-shot flag for windows that answer once, as the GTK dialogs do.
pub struct Once(Cell<bool>);

impl Once {
    pub fn new() -> Self {
        Self(Cell::new(false))
    }

    /// True the first time only.
    pub fn first(&self) -> bool {
        !self.0.replace(true)
    }
}

/// A window class's owner: its messages, with DefWindowProc for None.
pub trait Window: 'static {
    fn message(self: &Rc<Self>, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<isize>;
}

/// Creates a window of `class` (registered on first use) that holds a
/// reference to `owner` until WM_NCDESTROY.
#[allow(clippy::too_many_arguments)]
pub fn create_window<T: Window>(
    owner: &Rc<T>,
    class: PCWSTR,
    ex: WINDOW_EX_STYLE,
    style: WINDOW_STYLE,
    title: &str,
    (x, y, w, h): (i32, i32, i32, i32),
    parent: Option<HWND>,
) -> HWND {
    let instance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let window_class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc::<T>),
        hInstance: instance.into(),
        hIcon: icon(false),
        hIconSm: icon(true),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: class,
        ..Default::default()
    };
    // Fails harmlessly once the class exists.
    unsafe { RegisterClassExW(&window_class) };
    let raw = Rc::into_raw(owner.clone());
    let hwnd = unsafe {
        CreateWindowExW(ex, class, &HSTRING::from(title), style, x, y, w, h, parent, None, Some(instance.into()), Some(raw as *const _))
    };
    // On failure the reference may already be gone with WM_NCDESTROY, so
    // it isn't reclaimed; the panic ends the program anyway.
    hwnd.unwrap_or_else(|error| panic!("CreateWindowExW: {error}"))
}

unsafe extern "system" fn window_proc<T: Window>(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const T;
        if raw.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        // A reference for this call; the window's own goes at WM_NCDESTROY.
        Rc::increment_strong_count(raw);
        let this = Rc::from_raw(raw);
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            Rc::decrement_strong_count(raw);
        }
        match this.message(hwnd, msg, wparam, lparam) {
            Some(result) => LRESULT(result),
            None => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Windows' modal loops (moving, sizing, menus, scrollbars) don't return
/// to the message loop, so a 15 ms timer checks the wake event while one
/// runs on `hwnd`.
pub fn modal_wakes(hwnd: HWND, on: bool) {
    const MODAL: usize = 0x7e1;
    unsafe extern "system" fn tick(_: HWND, _: u32, _: usize, _: u32) {
        super::poll_wake();
    }
    unsafe {
        if on {
            SetTimer(Some(hwnd), MODAL, 15, Some(tick));
        } else {
            let _ = KillTimer(Some(hwnd), MODAL);
        }
    }
}
