// SPDX-License-Identifier: Apache-2.0
//! The mstsc-style message box the other dialogs are made of, as the GTK
//! client's `dialog()`: an optional bold heading, the text, one optional
//! extra below it, and right-aligned buttons on the pale row. Positions
//! are 96-DPI pixels; the box is 420 wide.
use super::ui::{self, Brushes, Fonts, IDCANCEL};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    DrawTextW, GetDC, InvalidateRect, ReleaseDC, SelectObject, SetBkColor, DT_CALCRECT,
    DT_EDITCONTROL, DT_NOPREFIX, DT_WORDBREAK, HDC, HFONT, HGDIOBJ,
};
use windows::Win32::System::SystemServices::{SS_EDITCONTROL, SS_LEFT, SS_NOPREFIX};
use windows::Win32::UI::Controls::{PBM_SETMARQUEE, PBS_MARQUEE, PROGRESS_CLASSW};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

const WIDTH: i32 = 420;
const MARGIN: i32 = 16;
const SPACING: i32 = 10;
const BUTTONS: i32 = 52;
const BUTTON_WIDTH: i32 = 88;
/// The Details field, as tall as the GTK client's.
const DETAILS: i32 = 140;

thread_local! {
    /// Owners disabled by open boxes, once per box: a takeover box can
    /// open over the close question, and the owner comes back with the last.
    static DISABLED: std::cell::RefCell<Vec<HWND>> = const { std::cell::RefCell::new(Vec::new()) };
}

const LABEL: i32 = 0xffff;
const EXTRA: i32 = 100;
const DETAILS_BUTTON: i32 = 101;
/// Button n has id FIRST_BUTTON + n; Escape sends IDCANCEL.
const FIRST_BUTTON: i32 = 1000;

pub enum Extra {
    None,
    /// The Settings button opens Windows Settings without closing this box.
    OptionalFeatures,
    /// A check box, such as "Don't show this again".
    Check(&'static str),
    /// ssh's messages, behind Show Details.
    Details(String),
    /// A read-only list visible when the dialog opens.
    FileList(String),
    /// A masked field for a password or passphrase.
    Password,
    UserName,
    /// A moving bar, until the box is closed.
    Progress,
}

pub struct Answer {
    /// The button's index; None when the box was closed another way.
    pub button: Option<usize>,
    pub checked: bool,
    /// The text entered by the user.
    pub text: String,
}

struct State {
    hwnd: Cell<HWND>,
    owner: Option<HWND>,
    fonts: RefCell<Option<Fonts>>,
    brushes: Brushes,
    heading: Option<String>,
    text: String,
    extra: Extra,
    buttons: Vec<String>,
    default: usize,
    extra_hwnd: Cell<HWND>,
    /// Where the Details field goes, and where the button row starts
    /// while it is hidden.
    details_top: Cell<i32>,
    body: Cell<i32>,
    details: Cell<bool>,
    answered: ui::Once,
    respond: Box<dyn Fn(Answer)>,
}

/// An open box; `close` dismisses it without an answer.
pub struct Dialog(Rc<State>);

impl Dialog {
    pub fn hwnd(&self) -> HWND {
        self.0.hwnd.get()
    }

    /// Closes the box without calling `respond`, as when the session attached.
    pub fn close(&self) {
        if self.0.answered.first() {
            self.0.destroy();
        }
    }
}

/// Shows a box; with an owner, the owner is disabled until it closes.
/// `respond` runs once, after the box has closed.
pub fn show(
    owner: Option<HWND>,
    heading: Option<&str>,
    text: &str,
    extra: Extra,
    buttons: &[&str],
    default: usize,
    respond: impl Fn(Answer) + 'static,
) -> Dialog {
    let state = Rc::new(State {
        hwnd: Cell::new(HWND::default()),
        owner,
        fonts: RefCell::new(None),
        brushes: Brushes::new(),
        heading: heading.map(str::to_owned),
        text: text.to_owned(),
        extra,
        buttons: buttons.iter().map(|b| b.to_string()).collect(),
        default,
        extra_hwnd: Cell::new(HWND::default()),
        details_top: Cell::new(0),
        body: Cell::new(0),
        details: Cell::new(false),
        answered: ui::Once::new(),
        respond: Box::new(respond),
    });
    let handler = state.clone();
    let hwnd = ui::dialog(owner, "RMDE", Rc::new(move |hwnd, msg, wparam, lparam| handler.message(hwnd, msg, wparam, lparam)));
    if let Some(owner) = owner {
        DISABLED.with_borrow_mut(|owners| owners.push(owner));
        unsafe {
            let _ = EnableWindow(owner, false);
        }
    }
    ui::show(hwnd, true);
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    // Text fields take the focus; otherwise the default button does.
    let focus = match state.extra {
        Extra::Password | Extra::UserName => state.extra_hwnd.get(),
        _ => unsafe { GetDlgItem(Some(hwnd), FIRST_BUTTON + default as i32) }.unwrap_or_default(),
    };
    ui::send(hwnd, WM_NEXTDLGCTL, focus.0 as usize, 1);
    Dialog(state)
}

impl State {
    fn answer(&self, button: Option<usize>) {
        if matches!(self.extra, Extra::UserName) && button == Some(0)
            && !crate::login::valid_user(ui::text(self.extra_hwnd.get()).trim())
        {
            notice(self.hwnd.get(), crate::login::USER_ERROR);
            return;
        }
        if !self.answered.first() {
            return;
        }
        let extra = self.extra_hwnd.get();
        let answer = Answer {
            button,
            checked: matches!(self.extra, Extra::Check(_)) && ui::checked(extra),
            text: if matches!(self.extra, Extra::Password | Extra::UserName) { ui::text(extra) } else { String::new() },
        };
        self.destroy();
        (self.respond)(answer);
    }

    /// The owner comes back first, so Windows activates it, not another
    /// program; unless another box still holds it.
    fn destroy(&self) {
        if let Some(owner) = self.owner {
            let last = DISABLED.with_borrow_mut(|owners| {
                if let Some(i) = owners.iter().position(|&o| o == owner) {
                    owners.remove(i);
                }
                !owners.contains(&owner)
            });
            if last {
                unsafe {
                    let _ = EnableWindow(owner, true);
                }
            }
        }
        unsafe {
            let _ = DestroyWindow(self.hwnd.get());
        }
    }

    fn message(&self, hwnd: HWND, msg: u32, wparam: WPARAM, _: LPARAM) -> Option<isize> {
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
            WM_CTLCOLORSTATIC => {
                unsafe {
                    SetBkColor(HDC(wparam.0 as *mut _), ui::WHITE);
                }
                Some(self.brushes.get(ui::WHITE).0 as isize)
            }
            WM_CTLCOLORBTN => Some(self.brushes.get(ui::PANEL).0 as isize),
            WM_COMMAND => {
                match (wparam.0 & 0xffff) as i32 {
                    IDCANCEL => self.answer(None),
                    DETAILS_BUTTON => self.toggle_details(),
                    FIRST_BUTTON if matches!(self.extra, Extra::OptionalFeatures) => unsafe {
                        let _ = windows::Win32::UI::Shell::ShellExecuteW(
                            Some(hwnd), w!("open"), w!("ms-settings:optionalfeatures"),
                            PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL,
                        );
                    },
                    id if id >= FIRST_BUTTON => self.answer(Some((id - FIRST_BUTTON) as usize)),
                    _ => return None,
                }
                Some(1)
            }
            WM_CLOSE => {
                self.answer(None);
                Some(1)
            }
            _ => None,
        }
    }

    fn build(&self) {
        let hwnd = self.hwnd.get();
        *self.fonts.borrow_mut() = Some(Fonts::new(hwnd));
        let fonts = self.fonts.borrow();
        let fonts = fonts.as_ref().unwrap();
        let add_ex = |ex, class: PCWSTR, text: &str, style: u32, id, rect| {
            ui::control_ex(hwnd, fonts, ex, class, text, style, id, rect)
        };
        let add = |class, text: &str, style, id, rect| add_ex(WINDOW_EX_STYLE(0), class, text, style, id, rect);
        let width = WIDTH - 2 * MARGIN;
        let mut y = MARGIN;
        let mut label = |font: HFONT, text: &str| {
            let height = measure(hwnd, fonts, font, text, width);
            let label = add(w!("STATIC"), text, SS_LEFT.0 | SS_NOPREFIX.0 | SS_EDITCONTROL.0, LABEL, (MARGIN, y, width, height));
            ui::set_font(label, font);
            y += height + SPACING;
        };
        if let Some(heading) = &self.heading {
            label(fonts.bold, heading);
        }
        label(fonts.text, &self.text);
        let extra = match &self.extra {
            Extra::None | Extra::OptionalFeatures => HWND::default(),
            Extra::Check(text) => {
                y += 20 + SPACING;
                add(w!("BUTTON"), text, BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0, EXTRA, (MARGIN, y - 20 - SPACING, width, 20))
            }
            Extra::Password | Extra::UserName => {
                y += 24 + SPACING;
                let mask = if matches!(self.extra, Extra::Password) { ES_PASSWORD as u32 } else { 0 };
                let style = mask | ES_AUTOHSCROLL as u32 | WS_TABSTOP.0;
                add_ex(WS_EX_CLIENTEDGE, w!("EDIT"), "", style, EXTRA, (MARGIN, y - 24 - SPACING, width, 24))
            }
            Extra::Progress => {
                y += 16 + SPACING;
                let bar = add(PROGRESS_CLASSW, "", PBS_MARQUEE, EXTRA, (MARGIN, y - 16 - SPACING, width, 16));
                ui::send(bar, PBM_SETMARQUEE, 1, 30);
                bar
            }
            Extra::Details(log) | Extra::FileList(log) => {
                // Edit controls break lines at CR LF only.
                let log = log.replace("\r\n", "\n").replace('\n', "\r\n");
                let style = (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32 | (WS_VSCROLL | WS_TABSTOP).0;
                let field = add_ex(WS_EX_CLIENTEDGE, w!("EDIT"), &log, style, EXTRA, (MARGIN, y, width, DETAILS));
                let list = matches!(self.extra, Extra::FileList(_));
                if !list {
                    ui::set_font(field, fonts.mono);
                }
                self.details.set(list);
                ui::show(field, list);
                field
            }
        };
        self.extra_hwnd.set(extra);
        self.details_top.set(y);
        for (index, name) in self.buttons.iter().enumerate() {
            let style = if index == self.default { BS_DEFPUSHBUTTON as u32 } else { 0 } | WS_TABSTOP.0;
            add(w!("BUTTON"), name, style, FIRST_BUTTON + index as i32, (0, 0, BUTTON_WIDTH, 28));
        }
        ui::send(hwnd, DM_SETDEFID, (FIRST_BUTTON + self.default as i32) as usize, 0);
        // Show Details comes after the answers in Tab order.
        if matches!(self.extra, Extra::Details(_)) {
            add(w!("BUTTON"), "Show &Details", WS_TABSTOP.0, DETAILS_BUTTON, (MARGIN, 0, 120, 28));
        }
        self.layout(fonts);
    }

    /// Places the button row under the body, with or without the details.
    fn layout(&self, fonts: &Fonts) {
        let hwnd = self.hwnd.get();
        let mut body = self.details_top.get() - SPACING + MARGIN;
        if self.details.get() {
            body += DETAILS + SPACING;
        }
        self.body.set(body);
        let place = |id, x| unsafe {
            if let Ok(button) = GetDlgItem(Some(hwnd), id) {
                let _ = SetWindowPos(button, None, fonts.px(x), fonts.px(body + 12), 0, 0, SWP_NOZORDER | SWP_NOSIZE);
            }
        };
        let count = self.buttons.len() as i32;
        for index in 0..count {
            place(FIRST_BUTTON + index, WIDTH - MARGIN - (count - index) * (BUTTON_WIDTH + 8) + 8);
        }
        place(DETAILS_BUTTON, MARGIN);
        ui::size_client(hwnd, fonts, WIDTH, body + BUTTONS);
        unsafe {
            let _ = InvalidateRect(Some(hwnd), None, true);
        }
    }

    fn toggle_details(&self) {
        let shown = !self.details.get();
        self.details.set(shown);
        ui::show(self.extra_hwnd.get(), shown);
        if let Ok(toggle) = unsafe { GetDlgItem(Some(self.hwnd.get()), DETAILS_BUTTON) } {
            ui::set_text(toggle, if shown { "Hide &Details" } else { "Show &Details" });
        }
        let fonts = self.fonts.borrow();
        self.layout(fonts.as_ref().unwrap());
    }

    /// White ground, and the pale button row with its line.
    fn erase(&self, hdc: HDC) {
        let fonts = self.fonts.borrow();
        let Some(fonts) = fonts.as_ref() else {
            return;
        };
        let mut client = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd.get(), &mut client);
        }
        let row = fonts.px(self.body.get());
        ui::fill(hdc, RECT { bottom: row, ..client }, self.brushes.get(ui::WHITE));
        ui::fill(hdc, RECT { top: row, bottom: row + 1, ..client }, self.brushes.get(ui::LINE));
        ui::fill(hdc, RECT { top: row + 1, ..client }, self.brushes.get(ui::PANEL));
    }
}

/// The height of `text` wrapped to `width`, in 96-DPI pixels, rounded up.
fn measure(hwnd: HWND, fonts: &Fonts, font: HFONT, text: &str, width: i32) -> i32 {
    let mut rect = RECT { right: fonts.px(width), ..Default::default() };
    let mut text: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let hdc = GetDC(Some(hwnd));
        let old = SelectObject(hdc, HGDIOBJ(font.0));
        DrawTextW(hdc, &mut text, &mut rect, DT_CALCRECT | DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX);
        SelectObject(hdc, old);
        ReleaseDC(Some(hwnd), hdc);
    }
    let dpi = fonts.dpi as i32;
    (rect.bottom * 96 + dpi - 1) / dpi
}

// The client's boxes, as the GTK client's modules of the same names.

pub fn show_connect_prompt(
    owner: HWND,
    connection: &crate::connections::Connection,
    session: &std::sync::Arc<rdcore::Session>,
    cancel: impl Fn() + 'static,
) {
    let Some(request) = session.take_connect_prompt() else { return };
    let prompt = crate::connections::connect_prompt(request, &connection.address());
    let labels: Vec<_> = prompt.actions.iter().map(|s| format!("&{s}")).collect();
    let mut buttons: Vec<_> = labels.iter().map(String::as_str).collect();
    buttons.push("Cancel");
    let session = session.clone();
    show(Some(owner), Some(&prompt.title), &prompt.message, Extra::None,
        &buttons, buttons.len() - 1, move |answer| {
            if !crate::connections::answer_prompt(request, &session, answer.button) {
                cancel();
            }
        },
    );
}

pub fn missing_ssh(done: impl Fn(bool) + 'static) {
    show(
        None,
        Some("Install OpenSSH Client"),
        &format!("{}\n\nWhen installation finishes, select Retry.", crate::windows_platform::MISSING_SSH),
        Extra::OptionalFeatures,
        &["&Settings", "&Retry", "Cancel"],
        1,
        move |answer| done(answer.button == Some(1)),
    );
}

/// Connecting: the computer, a moving bar and Cancel, as mstsc shows them
/// until the remote desktop appears. `cancel` runs on Cancel, Escape or
/// the close box, not on `Dialog::close`.
pub fn progress(computer: &str, cancel: impl Fn() + 'static) -> Dialog {
    show(
        None,
        Some(&format!("Connecting to {computer}…")),
        "Starting the remote session. ssh may ask for a passphrase or a password.",
        Extra::Progress,
        &["Cancel"],
        0,
        move |_| cancel(),
    )
}

/// The connection failed before the desktop appeared: the cause, with
/// ssh's messages under Show Details. `old_ssh` is the version of an ssh
/// too old to ask for passwords, when the login was refused.
pub fn error(host: &str, reason: &str, ssh_log: &str, old_ssh: Option<&str>, done: impl Fn() + 'static) {
    // ssh's last stderr line usually names the cause ("Connection refused").
    let cause = ssh_log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(reason);
    let mut text = cause.trim().to_owned();
    if let Some(version) = old_ssh {
        text += &format!(
            "\n\nThis computer's ssh ({version}) can't ask for passwords; that needs OpenSSH 8.6 \
             or later. Use an SSH key, or install a newer OpenSSH and choose it with --ssh-program."
        );
    }
    let details = format!("{reason}\n\n{}", ssh_log.trim_end()).trim_end().to_owned();
    show(
        None,
        Some(&format!("RMDE can't connect to {host}.")),
        &text,
        Extra::Details(details),
        &["OK"],
        0,
        move |_| done(),
    );
}

/// Closing the window asks first, as mstsc does; the desktop keeps running.
pub fn close(owner: HWND, disconnect: impl Fn() + 'static) {
    show(
        Some(owner),
        Some("Disconnect from RMDE?"),
        crate::connections::DISCONNECT_MESSAGE,
        Extra::None,
        &["&Disconnect", "Cancel"],
        0,
        move |answer| {
            if answer.button == Some(0) {
                disconnect();
            }
        },
    );
}

/// The session ended: another login took over, or the connection failed.
/// `respond` gets true for Reconnect; the client never reconnects on its own.
pub fn takeover(owner: HWND, host: &str, reason: &str, ssh_log: &str, respond: impl Fn(bool) + 'static) {
    let (heading, text) = if reason == "replaced_by_new_login" {
        crate::connections::takeover_notice(host)
    } else {
        // ssh's last stderr line usually names the cause ("Permission denied").
        let detail = ssh_log.lines().rev().find(|l| !l.trim().is_empty());
        (
            format!("The connection to {host} was closed."),
            [reason, detail.unwrap_or("")].join("\n").trim().to_owned(),
        )
    };
    show(Some(owner), Some(&heading), &text, Extra::None, &["&Reconnect", "Close"], 1, move |answer| {
        respond(answer.button == Some(0))
    });
}

/// Askpass: OpenSSH ends a host-key question with "(yes/no/[fingerprint])? ".
pub fn is_host_key(prompt: &str) -> bool {
    prompt.trim_end().ends_with("(yes/no/[fingerprint])?")
}

/// Shows ssh's message with its fingerprint; Connect answers "yes".
/// Cancel is the default, so Enter never trusts a key by accident.
pub fn host_key(prompt: &str, answer: impl Fn(Option<String>) + 'static) {
    // The buttons replace ssh's closing yes/no question.
    let message = prompt.trim_end().rsplit_once('\n').map_or(prompt, |(message, _)| message);
    show(
        None,
        Some("The identity of the remote computer cannot be verified."),
        message,
        Extra::None,
        &["Co&nnect", "Cancel"],
        1,
        move |reply| answer((reply.button == Some(0)).then(|| "yes".to_owned())),
    );
}

/// Askpass: a password or passphrase, typed into a masked field.
pub fn credential(prompt: &str, answer: impl Fn(Option<String>) + 'static) {
    show(None, None, &crate::secrets::prompt_text(prompt), Extra::Password, &["OK", "Cancel"], 0, move |reply| {
        answer((reply.button == Some(0)).then_some(reply.text))
    });
}

/// After the session window closes: the host could use BBR (job B1).
/// `done` gets whether the user hid the advice for 30 days.
pub fn advice(host: &str, congestion: &str, done: impl Fn(bool) + 'static) {
    let text = format!(
        "{host} uses TCP {congestion}; with BBR, typing stays quick while other \
         windows stream. Ask its administrator to turn it on: see the RMDE README."
    );
    show(
        None,
        Some("This connection can be faster."),
        &text,
        Extra::Check("&Don't show this again for 30 days"),
        &["OK"],
        0,
        move |answer| done(answer.checked),
    );
}

/// A plain notice, such as a field the connection dialog needs.
pub fn notice(owner: HWND, text: &str) {
    show(Some(owner), None, text, Extra::None, &["OK"], 0, |_| {});
}
