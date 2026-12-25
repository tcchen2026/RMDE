// SPDX-License-Identifier: Apache-2.0
//! The shell, drawn by the host like any built-in app (`docs/DESKTOP.md`):
//! the taskbar, the Start menu, menus, toasts, Alt+Tab's switcher and the
//! log-off question, on one deep slate. The host feeds them through
//! `Desktop`, sends `Event::Wake` after a change, and runs their actions.
//! A window may also get Wake from its own timer, so each one checks
//! what changed.
mod menus;
mod notices;
mod start;
mod taskbar;
#[cfg(test)]
mod tests;

pub use menus::{AppMenu, WindowMenu};
pub use notices::{Confirm, SnapPreview, Switcher, Toast};
pub use start::StartMenu;
pub use taskbar::Taskbar;

use rdui::{theme, Icon};
use std::cell::RefCell;
use std::rc::Rc;

/// The Start menu's first category.
pub const BUILTIN_CATEGORY: &str = "RMDE Built-in Apps";

/// A toplevel window, as the taskbar lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellWindow {
    pub key: u64,
    pub title: String,
    pub app_id: String,
    pub focused: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub responding: bool,
}

impl ShellWindow {
    fn name(&self) -> String {
        let title = if self.title.is_empty() { &self.app_id } else { &self.title };
        if self.responding { title.clone() } else { format!("{title} (Not Responding)") }
    }
}

/// An app the Start menu offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launcher {
    /// `builtin:<name>` or a desktop file ID.
    pub id: String,
    pub name: String,
    pub generic: String,
    pub keywords: String,
    /// One of the names `category` gives, or `BUILTIN_CATEGORY`.
    pub category: String,
    /// `icon` of its categories.
    pub icon: Icon,
    /// Its `StartupWMClass`: some apps' windows carry that, not its ID.
    pub class: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellAction {
    Activate(u64),
    Minimize(u64),
    Maximize(u64, bool),
    Close(u64),
    ForceQuit(u64),
    Launch(String),
    /// Open the Start menu above the taskbar's Start button.
    StartMenu,
    /// Open a window's menu above its taskbar button, at `x`.
    WindowMenu { window: u64, x: i32 },
    /// Open a pinned app's menu above its taskbar button, at `x`.
    AppMenu { app: String, x: i32 },
    /// Pin an app to the taskbar, or unpin it.
    Pin(String, bool),
    /// The answer to a menu that a built-in app opened; None if dismissed.
    Chosen { window: u64, item: Option<usize> },
    /// Minimize every window, or bring them back (Windows+D).
    ShowDesktop,
    /// Ask before logging off (the host opens `Confirm`).
    LogOff,
    LogOffConfirmed,
    Disconnect,
    DisconnectConfirmed,
}

/// What the host and the shell's windows share.
#[derive(Default)]
pub struct Desktop {
    /// Toplevels, topmost first; not the shell's own windows.
    pub windows: Vec<ShellWindow>,
    pub apps: Vec<Launcher>,
    /// The active attachment's round trip; none while detached.
    pub rtt_ms: Option<u32>,
    /// The shell's requests, drained by the host after each event.
    pub actions: Vec<ShellAction>,
    /// Alt+Tab's choice in `windows`, while the switcher is open.
    pub switch: Option<usize>,
    /// The apps pinned to the taskbar, by launcher ID, in order.
    pub pinned: Vec<String>,
}

pub type Shared = Rc<RefCell<Desktop>>;

impl Desktop {
    /// A window's app: the one whose desktop file ID (without `.desktop`)
    /// or `StartupWMClass` its app ID is.
    pub fn launcher(&self, app_id: &str) -> Option<&Launcher> {
        self.apps.iter().find(|l| {
            let stem = l.id.strip_suffix(".desktop").unwrap_or(&l.id);
            stem.eq_ignore_ascii_case(app_id) || (!l.class.is_empty() && l.class.eq_ignore_ascii_case(app_id))
        })
    }

    /// A window's icon: its app's, or a plain window.
    pub fn icon(&self, app_id: &str) -> Icon {
        self.launcher(app_id).map_or(Icon::App, |l| l.icon)
    }

    fn pinned(&self, id: &str) -> bool {
        self.pinned.iter().any(|p| p == id)
    }
}

/// The icon for a desktop entry's `Categories`: by its kind of app where
/// it names one, else by its main category.
pub fn icon(categories: &str) -> Icon {
    const KINDS: [(&str, Icon); 17] = [
        ("TerminalEmulator", Icon::Terminal),
        ("FileManager", Icon::Folder),
        ("WebBrowser", Icon::Browser),
        ("IDE", Icon::Code),
        ("TextEditor", Icon::Notepad),
        ("Development", Icon::Code),
        ("Spreadsheet", Icon::Office),
        ("Office", Icon::Office),
        ("Graphics", Icon::Picture),
        ("AudioVideo", Icon::Media),
        ("Audio", Icon::Media),
        ("Video", Icon::Media),
        ("Monitor", Icon::Monitor),
        ("Settings", Icon::Options),
        ("DesktopSettings", Icon::Options),
        ("HardwareSettings", Icon::Options),
        ("System", Icon::Monitor),
    ];
    let named: Vec<&str> = categories.split(';').collect();
    KINDS.iter().find(|(kind, _)| named.contains(kind)).map_or(Icon::App, |&(_, icon)| icon)
}

/// The main categories, with their names as GNOME and Xfce give them.
const MAIN: [(&str, &str, Icon); 11] = [
    ("AudioVideo", "Sound & Video", Icon::Media),
    ("Development", "Development", Icon::Code),
    ("Education", "Education", Icon::Office),
    ("Game", "Games", Icon::App),
    ("Graphics", "Graphics", Icon::Picture),
    ("Network", "Internet", Icon::Browser),
    ("Office", "Office", Icon::Office),
    ("Science", "Science", Icon::App),
    ("Settings", "Settings", Icon::Options),
    ("System", "System", Icon::Monitor),
    ("Utility", "Accessories", Icon::Notepad),
];

/// The Start menu's name for a desktop entry's `Categories`, by its first
/// main category.
pub fn category(categories: &str) -> &'static str {
    categories.split(';').find_map(|c| MAIN.iter().find(|(k, ..)| *k == c).map(|(_, name, _)| *name)).unwrap_or("Other")
}

fn category_icon(name: &str) -> Icon {
    if name == BUILTIN_CATEGORY {
        return Icon::Mark;
    }
    MAIN.iter().find(|(_, n, _)| *n == name).map_or(Icon::App, |&(.., icon)| icon)
}

fn rtt_color(ms: u32) -> rdui::Color {
    match ms {
        0..150 => theme::SUCCESS,
        150..400 => theme::WARNING,
        _ => theme::DANGER,
    }
}
