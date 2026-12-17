// SPDX-License-Identifier: Apache-2.0
//! The connection dialog, as mstsc's and the GTK client's: a compact view
//! with the computer and the user name it implies, and Show Options with
//! five tabs. Positions are 96-DPI pixels; the dialog is 500 wide.
use super::ui::{self, Brushes, Fonts, IDCANCEL, IDOK};
use crate::connections::{self, Connection, Keys, PROFILES};
use crate::display::Display;
use crate::login::{self, Logins};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, DrawTextW, EndPaint, SelectObject, SetBkColor, SetBkMode, SetTextColor, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, HDC, HGDIOBJ, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::UI::Controls::Dialogs::{GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OPENFILENAMEW};
use windows::Win32::UI::Controls::{
    EM_SETCUEBANNER, NMHDR, TCITEMW, TCIF_TEXT, TCM_ADJUSTRECT, TCM_GETCURSEL, TCM_INSERTITEMW,
    TCN_SELCHANGE,
    WC_TABCONTROLW,
};
use windows::Win32::Graphics::Gdi::InvalidateRect;
use windows::Win32::System::SystemServices::{SS_LEFT, SS_NOPREFIX};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;

const WIDTH: i32 = 500;
const BANNER: i32 = 64;
/// The button row's height, under the compact view or the tabs.
const BUTTONS: i32 = 52;
const COMPACT_BOTTOM: i32 = 184;
const OPTIONS_BOTTOM: i32 = 380;

const OPTIONS: i32 = 100;
const COMPUTER: [i32; 2] = [101, 102];
const USER_LABEL: i32 = 103;
const TABS: i32 = 110;
const USER: i32 = 111;
const IDENTITY: i32 = 112;
const BROWSE: i32 = 113;
const FULL_SCREEN: i32 = 120;
const WINDOW: i32 = 121;
const RESOLUTION: i32 = 122;
const SCALE: i32 = 125;
const BAR: i32 = 123;
const GLASS: i32 = 124;
const KEYS: i32 = 130;
const CLIPBOARD: i32 = 131;
const PROFILE: i32 = 140;
const VP8: i32 = 141;
const REMOTE_COMMAND: i32 = 151;
/// Grey notes; labels and groups have no id of their own.
const NOTE: i32 = 200;
const LABEL: i32 = 0xffff;

struct State {
    me: Weak<State>,
    hwnd: Cell<HWND>,
    fonts: RefCell<Option<Fonts>>,
    brushes: Brushes,
    logins: Logins,
    /// Every control with an id; the pages' aren't the dialog's children.
    items: RefCell<Vec<(i32, HWND)>>,
    /// The compact view's controls, and each tab's page.
    compact: RefCell<Vec<HWND>>,
    pages: RefCell<Vec<HWND>>,
    options: Cell<bool>,
    /// Set while fields are filled in, so they don't rewrite each other.
    syncing: Cell<bool>,
    connect: Box<dyn Fn(Connection)>,
    cancel: Box<dyn Fn()>,
}

impl State {
    fn item(&self, id: i32) -> HWND {
        self.items.borrow().iter().find(|(i, _)| *i == id).map(|(_, h)| *h).unwrap_or_default()
    }

    fn text(&self, id: i32) -> String {
        ui::text(self.item(id))
    }

    fn sync(&self, f: impl FnOnce()) {
        if !self.syncing.replace(true) {
            f();
            self.syncing.set(false);
        }
    }

    fn load(&self, c: &Connection) {
        self.sync(|| {
            let address = c.address();
            for id in COMPUTER {
                ui::set_text(self.item(id), &address);
            }
            let user = c.computer.rsplit_once('@').map_or("", |(user, _)| user);
            ui::set_text(self.item(USER), user);
            self.show_user(&address);
            ui::set_text(
                self.item(IDENTITY),
                &c.identity.as_ref().map_or(String::new(), |p| p.to_string_lossy().into()),
            );
            ui::set_checked(self.item(FULL_SCREEN), c.fullscreen);
            ui::set_checked(self.item(WINDOW), !c.fullscreen);
            let (resolution, scale) = c.display.indices();
            ui::send(self.item(RESOLUTION), CB_SETCURSEL, resolution, 0);
            ui::send(self.item(SCALE), CB_SETCURSEL, scale, 0);
            self.update_scale();
            ui::set_checked(self.item(GLASS), c.glass);
            ui::set_checked(self.item(VP8), c.vp8);
            ui::set_checked(self.item(BAR), c.connection_bar);
            let keys = Keys::ALL.iter().position(|k| k.0 == c.keys).unwrap_or(0);
            ui::send(self.item(KEYS), CB_SETCURSEL, keys, 0);
            ui::set_checked(self.item(CLIPBOARD), c.clipboard);
            self.update_profile(&address);
            ui::set_text(self.item(REMOTE_COMMAND), c.command_field());
        });
    }

    fn update_profile(&self, address: &str) {
        let index = self.logins.profile_index(address);
        ui::send(self.item(PROFILE), CB_SETCURSEL, index, 0);
    }

    fn update_scale(&self) {
        let auto = ui::send(self.item(RESOLUTION), CB_GETCURSEL, 0, 0).0 == 0;
        unsafe { let _ = EnableWindow(self.item(SCALE), auto); }
    }

    /// The same validation as the GTK dialog.
    fn connection(&self) -> Result<Connection, String> {
        let login = self.logins.destination(&self.text(COMPUTER[0]))?;
        let text = |id| Some(self.text(id).trim().to_owned()).filter(|t| !t.is_empty());
        let selected = |id| ui::send(self.item(id), CB_GETCURSEL, 0, 0).0.max(0) as usize;
        Ok(Connection {
            identity: text(IDENTITY).map(PathBuf::from),
            remote_command: Some(connections::remote_command(&self.text(REMOTE_COMMAND))),
            fullscreen: ui::checked(self.item(FULL_SCREEN)),
            display: Display::selected(selected(RESOLUTION), selected(SCALE)),
            glass: ui::checked(self.item(GLASS)),
            vp8: ui::checked(self.item(VP8)),
            connection_bar: ui::checked(self.item(BAR)),
            keys: Keys::ALL[selected(KEYS) % Keys::ALL.len()].0,
            clipboard: ui::checked(self.item(CLIPBOARD)),
            ..login
        })
    }

    fn show_user(&self, computer: &str) {
        let user = self.logins.user(computer).unwrap_or(login::USER_HINT);
        ui::set_text(self.item(USER_LABEL), user);
    }

    /// Keep both views of the destination in sync.
    fn computer_changed(&self, from: i32) {
        let computer = self.text(from);
        self.sync(|| {
            for id in COMPUTER.into_iter().filter(|&id| id != from) {
                ui::set_text(self.item(id), &computer);
            }
            let user = computer.rsplit_once('@').map_or("", |(user, _)| user);
            ui::set_text(self.item(USER), user);
        });
        self.show_user(&computer);
        self.update_profile(&computer);
    }

    /// The user name changed on the General tab: rewrite the computer.
    fn user_changed(&self) {
        let computer = self.text(COMPUTER[0]);
        let host = computer.rsplit_once('@').map_or(computer.as_str(), |(_, host)| host);
        let user = self.text(USER);
        let computer = if user.is_empty() { host.to_owned() } else { format!("{user}@{host}") };
        self.sync(|| {
            for id in COMPUTER {
                ui::set_text(self.item(id), &computer);
            }
        });
        self.show_user(&computer);
    }

    fn request_login(&self, connection: Connection) {
        if self.logins.user(&connection.computer).is_some() {
            return (self.connect)(connection);
        }
        let this = self.me.clone();
        super::dialog::show(
            Some(self.hwnd.get()), Some(&format!("Connect to {}", connection.address())),
            "Enter your SSH user name.", super::dialog::Extra::UserName,
            &["&Connect", "Cancel"], 0,
            move |answer| {
                if answer.button != Some(0) { return; }
                if let Some(this) = this.upgrade() {
                    let mut login = connection.clone();
                    login.computer = format!("{}@{}", answer.text.trim(), login.computer);
                    this.load(&login);
                    (this.connect)(login);
                }
            },
        );
    }

    fn set_options(&self, shown: bool) {
        self.options.set(shown);
        for &hwnd in self.compact.borrow().iter() {
            ui::show(hwnd, !shown);
        }
        ui::show(self.item(TABS), shown);
        self.show_page(if shown { self.page() } else { usize::MAX });
        let buttons = if shown { OPTIONS_BOTTOM } else { COMPACT_BOTTOM };
        let fonts = self.fonts.borrow();
        let fonts = fonts.as_ref().unwrap();
        for (id, x, w) in [(OPTIONS, 16, 132), (IDOK, WIDTH - 16 - 96, 96)] {
            unsafe {
                let _ = SetWindowPos(
                    self.item(id),
                    None,
                    fonts.px(x),
                    fonts.px(buttons + 12),
                    fonts.px(w),
                    fonts.px(28),
                    SWP_NOZORDER,
                );
            }
        }
        ui::set_text(self.item(OPTIONS), if shown { "Hide &Options" } else { "Show &Options" });
        ui::size_client(self.hwnd.get(), fonts, WIDTH, buttons + BUTTONS);
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd.get()), None, true);
        }
    }

    fn page(&self) -> usize {
        ui::send(self.item(TABS), TCM_GETCURSEL, 0, 0).0.max(0) as usize
    }

    /// Shows one tab's page (usize::MAX: none).
    fn show_page(&self, page: usize) {
        for (i, &hwnd) in self.pages.borrow().iter().enumerate() {
            ui::show(hwnd, i == page);
        }
    }

    fn browse(&self) {
        let mut file = vec![0u16; 1024];
        let start = std::env::var_os("USERPROFILE")
            .map(|home| PathBuf::from(home).join(".ssh"))
            .map(|dir| HSTRING::from(dir.as_os_str()));
        let mut dialog = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: self.hwnd.get(),
            lpstrFile: PWSTR(file.as_mut_ptr()),
            nMaxFile: file.len() as u32,
            lpstrTitle: w!("Identity file"),
            lpstrInitialDir: start.as_ref().map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr())),
            // Relative -F, -i and --ssh-program paths stay as they were.
            Flags: OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };
        if unsafe { GetOpenFileNameW(&mut dialog) }.as_bool() {
            let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
            ui::set_text(self.item(IDENTITY), &String::from_utf16_lossy(&file[..end]));
        }
    }

    fn command(&self, id: i32, code: u32) -> Option<isize> {
        match (id, code) {
            (IDOK, _) => {
                match self.connection() {
                    Ok(connection) => self.request_login(connection),
                    Err(message) => super::dialog::notice(self.hwnd.get(), &message),
                }
                Some(1)
            }
            (IDCANCEL, _) => {
                (self.cancel)();
                Some(1)
            }
            (OPTIONS, _) => {
                self.set_options(!self.options.get());
                Some(1)
            }
            (BROWSE, _) => {
                self.browse();
                Some(1)
            }
            (id, CBN_EDITCHANGE) if COMPUTER.contains(&id) => {
                if !self.syncing.get() {
                    self.computer_changed(id);
                }
                Some(1)
            }
            (PROFILE, CBN_SELCHANGE) if !self.syncing.get() => {
                let index = ui::send(self.item(PROFILE), CB_GETCURSEL, 0, 0).0 as usize;
                self.logins.select_profile(&self.text(COMPUTER[0]), index);
                Some(1)
            }
            (RESOLUTION, CBN_SELCHANGE) => {
                self.update_scale();
                Some(1)
            }
            (id, CBN_SELCHANGE) if COMPUTER.contains(&id) => {
                let i = ui::send(self.item(id), CB_GETCURSEL, 0, 0).0;
                if let Some(c) = usize::try_from(i).ok().and_then(|i| self.logins.entries.get(i)) {
                    self.load(c);
                }
                Some(1)
            }
            (USER, EN_CHANGE) => {
                if !self.syncing.get() {
                    self.user_changed();
                }
                Some(1)
            }
            _ => None,
        }
    }

    /// The banner, white ground, and the pale button row with its line.
    fn erase(&self, hdc: HDC) {
        let fonts = self.fonts.borrow();
        let Some(fonts) = fonts.as_ref() else {
            return;
        };
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd.get(), &mut client);
        }
        let buttons = fonts.px(if self.options.get() { OPTIONS_BOTTOM } else { COMPACT_BOTTOM });
        let banner = fonts.px(BANNER);
        ui::fill(hdc, RECT { bottom: banner, ..client }, self.brushes.get(ui::ACCENT));
        ui::fill(hdc, RECT { top: banner, bottom: buttons, ..client }, self.brushes.get(ui::WHITE));
        ui::fill(hdc, RECT { top: buttons, bottom: buttons + 1, ..client }, self.brushes.get(ui::LINE));
        ui::fill(hdc, RECT { top: buttons + 1, ..client }, self.brushes.get(ui::PANEL));
    }

    fn paint(&self) {
        let fonts = self.fonts.borrow();
        let Some(fonts) = fonts.as_ref() else {
            return;
        };
        let mut ps = PAINTSTRUCT::default();
        let hwnd = self.hwnd.get();
        let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
        let line = |text: &str, font, color, top, height| unsafe {
            SelectObject(hdc, HGDIOBJ(font));
            SetTextColor(hdc, color);
            SetBkMode(hdc, TRANSPARENT);
            let mut rect = RECT {
                left: fonts.px(16),
                top: fonts.px(top),
                right: fonts.px(WIDTH - 16),
                bottom: fonts.px(top + height),
            };
            let mut text: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(hdc, &mut text, &mut rect, DT_LEFT | DT_SINGLELINE | DT_NOPREFIX);
        };
        line("RMDE", fonts.title.0, ui::WHITE, 8, 32);
        line("Remote desktop over SSH", fonts.text.0, ui::BANNER_TEXT, 40, 20);
        unsafe {
            let _ = EndPaint(hwnd, &ps);
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<isize> {
        match msg {
            WM_INITDIALOG => {
                self.hwnd.set(hwnd);
                self.build();
                Some(0)
            }
            WM_ERASEBKGND => {
                self.erase(HDC(wparam.0 as *mut _));
                Some(1)
            }
            WM_PAINT => {
                self.paint();
                Some(1)
            }
            WM_CTLCOLORSTATIC => {
                let hdc = HDC(wparam.0 as *mut _);
                let id = unsafe { GetDlgCtrlID(HWND(lparam.0 as *mut _)) };
                unsafe {
                    SetBkColor(hdc, ui::WHITE);
                    if id == NOTE {
                        SetTextColor(hdc, ui::MUTED);
                    }
                }
                Some(self.brushes.get(ui::WHITE).0 as isize)
            }
            WM_CTLCOLORBTN => Some(self.brushes.get(ui::PANEL).0 as isize),
            WM_COMMAND => self.command((wparam.0 & 0xffff) as i32, (wparam.0 >> 16) as u32),
            WM_NOTIFY => {
                let header = unsafe { &*(lparam.0 as *const NMHDR) };
                if header.idFrom == TABS as usize && header.code == TCN_SELCHANGE {
                    self.show_page(self.page());
                }
                Some(0)
            }
            WM_CLOSE => {
                (self.cancel)();
                Some(1)
            }
            _ => None,
        }
    }

    /// Creates every control; the compact view shows first.
    fn build(&self) {
        let hwnd = self.hwnd.get();
        *self.fonts.borrow_mut() = Some(Fonts::new(hwnd));
        let fonts = self.fonts.borrow();
        let fonts = fonts.as_ref().unwrap();
        // Controls go on the dialog, or on the page being built, whose
        // origin is (18, 98) in the dialog: page coordinates below are
        // written in the dialog's and moved by `at`.
        let parent = Cell::new(hwnd);
        let origin = Cell::new((0, 0));
        let at = |(x, y, w, h): (i32, i32, i32, i32)| (x - origin.get().0, y - origin.get().1, w, h);
        let add_ex = |ex, class: PCWSTR, text: &str, style: u32, id: i32, rect| {
            let control = ui::control_ex(parent.get(), fonts, ex, class, text, style, id, at(rect));
            if id != LABEL && id != NOTE {
                self.items.borrow_mut().push((id, control));
            }
            control
        };
        let add = |class, text: &str, style, id, rect| add_ex(WINDOW_EX_STYLE(0), class, text, style, id, rect);
        let label = |text: &str, rect| add(w!("STATIC"), text, SS_LEFT.0, LABEL, rect);
        let note = |text: &str, rect| add(w!("STATIC"), text, SS_LEFT.0 | SS_NOPREFIX.0, NOTE, rect);
        let combo = |id, editable: bool, items: &[&str], rect| {
            let style = if editable { CBS_DROPDOWN | CBS_AUTOHSCROLL } else { CBS_DROPDOWNLIST };
            let combo = add(w!("COMBOBOX"), "", style as u32 | (WS_TABSTOP | WS_VSCROLL).0, id, rect);
            for item in items {
                let item = HSTRING::from(*item);
                ui::send(combo, CB_ADDSTRING, 0, item.as_ptr() as isize);
            }
            combo
        };
        let edit = |id, cue: &str, rect| {
            let style = ES_AUTOHSCROLL as u32 | (WS_TABSTOP | WS_BORDER).0;
            let edit = add_ex(WS_EX_CLIENTEDGE, w!("EDIT"), "", style, id, rect);
            let cue = HSTRING::from(cue);
            ui::send(edit, EM_SETCUEBANNER, 0, cue.as_ptr() as isize);
            edit
        };
        // The first of a radio group, and the control after it, start a group.
        let check = |id, text: &str, radio: bool, group: bool, rect| {
            let kind = if radio { BS_AUTORADIOBUTTON } else { BS_AUTOCHECKBOX };
            let group = if group { WS_GROUP.0 } else { 0 };
            add(w!("BUTTON"), text, kind as u32 | WS_TABSTOP.0 | group, id, rect)
        };
        let group = |text: &str, rect| add(w!("BUTTON"), text, BS_GROUPBOX as u32, LABEL, rect);
        let names: Vec<_> = self.logins.entries.iter().map(Connection::address).collect();
        let recent: Vec<_> = names.iter().map(String::as_str).collect();

        // The compact view.
        *self.compact.borrow_mut() = vec![
            label("Co&mputer:", (16, 84, 92, 20)),
            combo(COMPUTER[0], true, &recent, (112, 80, 372, 200)),
            label("User name:", (16, 116, 92, 20)),
            add(w!("STATIC"), "", SS_LEFT.0 | SS_NOPREFIX.0, USER_LABEL, (112, 116, 372, 20)),
            note(login::ADDRESS_HINT, (112, 140, 372, 36)),
        ];

        // Show Options: the tabs, at the bottom of the z-order as in a
        // property sheet (last in Tab order), and a page per tab above it.
        let tabs = add(WC_TABCONTROLW, "", (WS_TABSTOP | WS_CLIPSIBLINGS).0, TABS, (16, 76, 468, 292));
        for (i, name) in ["General", "Display", "Local Resources", "Experience", "Advanced"].iter().enumerate() {
            let mut name: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let item = TCITEMW { mask: TCIF_TEXT, pszText: PWSTR(name.as_mut_ptr()), ..Default::default() };
            ui::send(tabs, TCM_INSERTITEMW, i, &item as *const _ as isize);
        }
        let mut area = RECT::default();
        unsafe {
            let _ = GetClientRect(tabs, &mut area);
            ui::send(tabs, TCM_ADJUSTRECT, 0, &mut area as *mut _ as isize);
            let _ = SetWindowPos(tabs, Some(HWND_BOTTOM), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
        let state = self.me.upgrade().unwrap();
        let page = |build: &dyn Fn()| {
            let (main, state) = (hwnd, state.clone());
            let page = ui::child_dialog(hwnd, Rc::new(move |page, msg, wparam, lparam| match msg {
                WM_ERASEBKGND => {
                    let mut rect = RECT::default();
                    unsafe {
                        let _ = GetClientRect(page, &mut rect);
                    }
                    ui::fill(HDC(wparam.0 as *mut _), rect, state.brushes.get(ui::WHITE));
                    Some(1)
                }
                WM_COMMAND | WM_NOTIFY | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => state.message(main, msg, wparam, lparam),
                _ => None,
            }));
            // The tabs' display area, in the dialog.
            let (x, y) = (fonts.px(16) + area.left, fonts.px(76) + area.top);
            unsafe {
                let _ = SetWindowPos(page, Some(HWND_TOP), x, y, area.right - area.left, area.bottom - area.top, SWP_NOACTIVATE);
            }
            parent.set(page);
            origin.set((18, 98));
            build();
            parent.set(hwnd);
            origin.set((0, 0));
            page
        };
        let general = page(&|| {
            group("Logon settings", (28, 110, 444, 170));
            label("Computer:", (40, 138, 92, 20));
            combo(COMPUTER[1], true, &recent, (136, 134, 324, 200));
            label("&User name:", (40, 170, 92, 20));
            edit(USER, "From SSH config or ask when connecting", (136, 166, 324, 24));
            label("&Identity file:", (40, 202, 92, 20));
            edit(IDENTITY, "Your SSH keys and agent", (136, 198, 236, 24));
            add(w!("BUTTON"), "Bro&wse…", WS_TABSTOP.0, BROWSE, (380, 197, 80, 26));
            note(
                "Leave this blank to use your SSH keys and agent.\nSSH will ask for a password if needed.",
                (136, 230, 324, 36),
            );
        });
        let display = page(&|| {
            let resolutions = Display::resolution_names();
            let scales = Display::scale_names();
            let sizes: Vec<_> = resolutions.iter().map(String::as_str).collect();
            let factors: Vec<_> = scales.iter().map(String::as_str).collect();
            group("Remote desktop", (28, 110, 444, 100));
            label("&Resolution:", (44, 134, 120, 20));
            combo(RESOLUTION, false, &sizes, (176, 130, 280, 242));
            label("DPI &scaling:", (44, 168, 120, 20));
            combo(SCALE, false, &factors, (176, 164, 280, 210));
            group("View", (28, 220, 444, 126));
            check(FULL_SCREEN, "&Full screen (fit)", true, true, (44, 242, 200, 22));
            check(WINDOW, "&Window (1:1)", true, false, (250, 242, 190, 22));
            check(BAR, "Show the connection &bar in full screen", false, true, (44, 275, 412, 22));
            check(GLASS, "Enable glass effec&ts", false, false, (44, 306, 400, 22));
        });
        let key_names: Vec<&str> = Keys::ALL.iter().map(|k| k.2).collect();
        let resources = page(&|| {
            group("Keyboard", (28, 110, 444, 84));
            label("Apply &key combinations (Alt+Tab, Windows key):", (44, 134, 412, 20));
            combo(KEYS, false, &key_names, (44, 156, 300, 200));
            group("Local devices and resources", (28, 204, 444, 56));
            check(CLIPBOARD, "C&lipboard and files", false, false, (44, 228, 400, 22));
        });
        let profile_names: Vec<&str> = PROFILES.iter().map(|p| p.1).collect();
        let experience = page(&|| {
            group("Performance", (28, 110, 444, 190));
            label("Connection &speed:", (44, 138, 120, 20));
            combo(PROFILE, false, &profile_names, (168, 134, 288, 200));
            note("A setting is a ceiling; RMDE always adapts below it.", (44, 172, 412, 20));
            check(VP8, &connections::VP8_LABEL.replace("VP8", "&VP8"), false, false, (44, 206, 412, 22));
            note(connections::VP8_HELP, (64, 236, 392, 48));
        });
        let advanced = page(&|| {
            group("Connection", (28, 110, 444, 68));
            label("&Remote command:", (44, 138, 120, 20));
            edit(
                REMOTE_COMMAND,
                connections::DEFAULT_COMMAND,
                (168, 134, 288, 24),
            );
        });
        *self.pages.borrow_mut() = vec![general, display, resources, experience, advanced];

        // The buttons come after the pages in Tab order.
        add(w!("BUTTON"), "Show &Options", WS_TABSTOP.0, OPTIONS, (16, COMPACT_BOTTOM + 12, 132, 28));
        add(w!("BUTTON"), "&Connect", BS_DEFPUSHBUTTON as u32 | WS_TABSTOP.0, IDOK, (WIDTH - 112, COMPACT_BOTTOM + 12, 96, 28));
        self.load(&self.logins.initial);
        self.set_options(false);
        unsafe {
            let _ = SetFocus(Some(self.item(COMPUTER[0])));
        }
    }
}

/// Shows the dialog. Connect hands over the validated connection; closing
/// it calls `cancel`. The caller hides it while connecting and shows it
/// again after a failure.
pub fn show(logins: Logins, connect: impl Fn(Connection) + 'static, cancel: impl Fn() + 'static) -> HWND {
    let state = Rc::new_cyclic(|me| State {
        me: me.clone(),
        hwnd: Cell::new(HWND::default()),
        fonts: RefCell::new(None),
        brushes: Brushes::new(),
        logins,
        items: RefCell::new(Vec::new()),
        compact: RefCell::new(Vec::new()),
        pages: RefCell::new(Vec::new()),
        options: Cell::new(false),
        syncing: Cell::new(false),
        connect: Box::new(connect),
        cancel: Box::new(cancel),
    });
    let hwnd = ui::dialog(None, "RMDE Connection", Rc::new(move |hwnd, msg, wparam, lparam| {
        state.message(hwnd, msg, wparam, lparam)
    }));
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    hwnd
}
