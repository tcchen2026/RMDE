// SPDX-License-Identifier: Apache-2.0
//! The shell, drawn by the host like any built-in app (`docs/DESKTOP.md`):
//! the taskbar, the Start menu, window menus, toasts, Alt+Tab's switcher
//! and the log-off question, as Windows 10 draws them: charcoal, flat and
//! few colours. The host feeds them through
//! `Desktop`, sends `Event::Wake` after a change, and runs their actions.
//! A window may also get Wake from its own timer, so each one checks
//! what changed.
use rdproto::color::rgb;
use rdui::widgets::{bar_height, centred, frame, Column, Dialog, DialogAction, Field, FieldAction, Icon, List, ListAction, Menu, MenuAction, PAD};
use rdui::{cell, fit, theme, width, App, Button, Canvas, Color, Context, Event, Key, Purpose, Rect};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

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
    const KINDS: [(&str, Icon); 14] = [
        ("TerminalEmulator", Icon::Terminal),
        ("FileManager", Icon::Folder),
        ("WebBrowser", Icon::Browser),
        ("IDE", Icon::Code),
        ("TextEditor", Icon::Notepad),
        ("Development", Icon::Code),
        ("Office", Icon::Document),
        ("Graphics", Icon::Picture),
        ("AudioVideo", Icon::Media),
        ("Audio", Icon::Media),
        ("Video", Icon::Media),
        ("Settings", Icon::Settings),
        ("DesktopSettings", Icon::Settings),
        ("HardwareSettings", Icon::Settings),
    ];
    let named: Vec<&str> = categories.split(';').collect();
    KINDS.iter().find(|(kind, _)| named.contains(kind)).map_or(Icon::App, |&(_, icon)| icon)
}

/// The Start menu's name for a desktop entry's `Categories`, by its first
/// main category, as GNOME and Xfce name them.
pub fn category(categories: &str) -> &'static str {
    const MAIN: [(&str, &str); 11] = [
        ("AudioVideo", "Sound & Video"),
        ("Development", "Development"),
        ("Education", "Education"),
        ("Game", "Games"),
        ("Graphics", "Graphics"),
        ("Network", "Internet"),
        ("Office", "Office"),
        ("Science", "Science"),
        ("Settings", "Settings"),
        ("System", "System"),
        ("Utility", "Accessories"),
    ];
    categories
        .split(';')
        .find_map(|c| MAIN.iter().find(|(k, _)| *k == c).map(|(_, name)| *name))
        .unwrap_or("Other")
}

/// The local time over the date, "HH:MM" and "YYYY-MM-DD", and how long
/// until the minute changes.
fn clock() -> ([String; 2], Duration) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let t = now.as_secs() as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call; localtime_r is reentrant.
    let text = if unsafe { libc::localtime_r(&t, &mut tm) }.is_null() {
        Default::default()
    } else {
        [
            format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
            format!("{}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday),
        ]
    };
    (text, Duration::from_secs(60 - (now.as_secs() % 60)))
}


/// A taskbar button: a window's, or that of a pinned app with none open.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Window(u64),
    Pin(String),
}

/// The dark taskbar: Start, the pinned apps, a button per
/// window in the order they first appeared, each with its icon and title,
/// and the tray with the round trip and the time over the date. A pinned
/// app's windows take its place while it has any. The active window's
/// button is lit and underlined in the accent; the others are underlined
/// in grey.
pub struct Taskbar {
    desktop: Shared,
    size: (i32, i32),
    /// Window keys in first-seen order, so buttons don't jump.
    order: Vec<u64>,
    windows: Vec<ShellWindow>,
    slots: Vec<Slot>,
    /// What the left button went down on; `Some(None)` is Start.
    pressed: Option<Option<Slot>>,
    clock: [String; 2],
    rtt: Option<u32>,
    dirty: bool,
    tray_dirty: bool,
}

fn rtt_color(ms: u32) -> Color {
    match ms {
        0..150 => rgb(76, 194, 100),
        150..400 => rgb(230, 160, 30),
        _ => theme::DANGER,
    }
}

/// Whether the tray shows a new round trip: only when its colour changes
/// or it moves by a quarter and by 5 ms. Each redraw is acknowledged and
/// gives a new sample, so redrawing every change would never let the
/// desktop idle; on a fast link, 1 and 2 ms are a quarter apart.
fn rtt_moved(shown: Option<u32>, new: Option<u32>) -> bool {
    match (shown, new) {
        (Some(a), Some(b)) => {
            rtt_color(a) != rtt_color(b) || (a.abs_diff(b) * 4 >= a && a.abs_diff(b) >= 5)
        }
        (a, b) => a != b,
    }
}

/// The tray's width in cells: the round trip, and the date under the time.
const TRAY: i32 = 21;
/// A window button's widest, in cells.
const BUTTON: i32 = 22;

impl Taskbar {
    pub fn new(desktop: Shared) -> Self {
        Self {
            desktop,
            size: (0, 0),
            order: vec![],
            windows: vec![],
            slots: vec![],
            pressed: None,
            clock: Default::default(),
            rtt: None,
            dirty: true,
            tray_dirty: true,
        }
    }

    /// The docked height: two lines of text, for the time over the date.
    pub fn height() -> i32 {
        2 * cell().1 + 2 * PAD
    }

    fn start(&self) -> Rect {
        Rect::new(0, 0, 48, self.size.1)
    }

    /// The RMDE mark, fitted to 22 pixels. The strokes travel as fills.
    fn paint_start(&self, c: &mut Canvas) {
        let r = self.start();
        if self.pressed == Some(None) {
            c.fill(r, theme::SHELL_LIT);
        }
        let (x, y) = (r.x + (r.w - 22) / 2, r.y + (r.h - 22) / 2);
        let mut stroke = |dx, dy, w, h, ink| c.fill(Rect::new(x + dx, y + dy, w, h), ink);
        let ink = theme::LIGHT;
        // R
        stroke(0, 0, 2, 10, ink);
        stroke(2, 0, 6, 2, ink);
        stroke(7, 1, 2, 5, ink);
        stroke(2, 5, 6, 2, ink);
        for i in 0..3 {
            stroke(5 + i, 7 + i, 3, 1, ink);
        }
        // M
        for dx in [12, 20] {
            stroke(dx, 0, 2, 10, ink);
        }
        for i in 0..4 {
            stroke(13 + i, i, 2, 3, ink);
            stroke(19 - i, i, 2, 3, ink);
        }
        // D
        stroke(0, 12, 2, 10, ink);
        stroke(2, 12, 5, 2, ink);
        stroke(2, 20, 5, 2, ink);
        stroke(6, 13, 2, 2, ink);
        stroke(6, 19, 2, 2, ink);
        stroke(7, 14, 2, 6, ink);
        stroke(9, 15, 1, 4, ink);
        // E
        let mint = rgb(105, 241, 223);
        stroke(12, 12, 2, 10, mint);
        stroke(14, 12, 8, 2, mint);
        stroke(14, 16, 6, 2, mint);
        stroke(14, 20, 8, 2, mint);
    }

    fn tray(&self) -> Rect {
        let w = TRAY * cell().0;
        Rect::new(self.peek().x - w, 0, w, self.size.1)
    }

    /// The thin strip at the right end that shows the desktop, as Windows 10's.
    fn peek(&self) -> Rect {
        Rect::new(self.size.0 - 6, 0, 6, self.size.1)
    }

    fn buttons(&self) -> Vec<(Slot, Rect)> {
        let start = self.start();
        let mut x = start.x + start.w;
        let pins = self.slots.iter().filter(|s| matches!(s, Slot::Pin(_))).count() as i32;
        let windows = self.slots.len() as i32 - pins;
        let room = self.tray().x - x - pins * start.w;
        if self.slots.is_empty() || room < 0 {
            return vec![];
        }
        let w = if windows > 0 { (room / windows).min(BUTTON * cell().0) } else { 0 };
        self.slots.iter().map(|slot| {
            let width = if matches!(slot, Slot::Pin(_)) { start.w } else { w };
            x += width;
            (slot.clone(), Rect::new(x - width, 0, width, self.size.1))
        }).collect()
    }

    fn slot_at(&self, x: i32, y: i32) -> Option<(Slot, Rect)> {
        self.buttons().into_iter().find(|(_, r)| r.contains(x, y))
    }

    fn window(&self, key: u64) -> Option<&ShellWindow> {
        self.windows.iter().find(|w| w.key == key)
    }

    /// Takes the host's changes and the time.
    fn refresh(&mut self, cx: &mut Context) {
        let desktop = self.desktop.borrow();
        if desktop.windows != self.windows {
            self.order.retain(|k| desktop.windows.iter().any(|w| w.key == *k));
            for w in desktop.windows.iter().rev() {
                if !self.order.contains(&w.key) {
                    self.order.push(w.key);
                }
            }
            self.windows = desktop.windows.clone();
            self.dirty = true;
        }
        // The pinned apps that are installed, each in place of its windows,
        // then the other windows.
        let owner = |key: u64| {
            let window = self.windows.iter().find(|w| w.key == key)?;
            desktop.launcher(&window.app_id).filter(|l| desktop.pinned(&l.id)).map(|l| l.id.as_str())
        };
        let mut slots = vec![];
        for id in desktop.pinned.iter().filter(|id| desktop.apps.iter().any(|a| a.id == **id)) {
            let open = slots.len();
            slots.extend(self.order.iter().filter(|&&k| owner(k) == Some(id)).map(|&k| Slot::Window(k)));
            if slots.len() == open {
                slots.push(Slot::Pin(id.clone()));
            }
        }
        slots.extend(self.order.iter().filter(|&&k| owner(k).is_none()).map(|&k| Slot::Window(k)));
        if slots != self.slots {
            self.slots = slots;
            self.dirty = true;
        }
        if rtt_moved(self.rtt, desktop.rtt_ms) {
            self.rtt = desktop.rtt_ms;
            self.tray_dirty = true;
        }
        let (clock, next) = clock();
        if clock != self.clock {
            self.clock = clock;
            self.tray_dirty = true;
        }
        cx.wake_after = Some(next);
    }

    fn act(&self, action: ShellAction) {
        self.desktop.borrow_mut().actions.push(action);
    }

    fn paint_tray(&self, c: &mut Canvas) {
        let r = self.tray();
        c.fill(r, theme::SHELL);
        let (cw, ch) = cell();
        // The link: three bars in the round trip's colour, then milliseconds.
        let (color, text) = match self.rtt {
            None => (theme::SHELL_MUTED, "-".to_string()),
            Some(ms) => (rtt_color(ms), format!("{ms} ms")),
        };
        let base = r.y + (r.h + 10) / 2;
        for (i, bar) in [4, 7, 10].into_iter().enumerate() {
            c.fill(Rect::new(r.x + cw + i as i32 * 4, base - bar, 3, bar), color);
        }
        c.text(r.x + 3 * cw, r.y + (r.h - ch) / 2, theme::LIGHT, fit(&text, 7).0);
        // The time over the date, centred in the last eleven cells.
        let column = Rect::new(r.x + r.w - 11 * cw, r.y + PAD, 11 * cw, ch);
        centred(c, column, theme::LIGHT, &self.clock[0]);
        centred(c, Rect::new(column.x, column.y + ch, column.w, ch), theme::LIGHT, &self.clock[1]);
    }
}

impl App for Taskbar {
    fn title(&self) -> String {
        "Taskbar".into()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match *e {
            Event::Resize { width, height } => {
                self.size = (width, height);
                self.dirty = true;
                self.refresh(cx);
            }
            Event::Wake => self.refresh(cx),
            Event::Down { x, y, button: Button::Left, .. } => {
                if self.start().contains(x, y) {
                    self.pressed = Some(None);
                    self.dirty = true;
                    self.act(ShellAction::StartMenu);
                } else if let Some((slot, _)) = self.slot_at(x, y) {
                    self.pressed = Some(Some(slot));
                    self.dirty = true;
                } else if self.peek().contains(x, y) {
                    self.act(ShellAction::ShowDesktop);
                }
            }
            Event::Up { x, y, button: Button::Left } => {
                let pressed = self.pressed.take();
                self.dirty |= pressed.is_some();
                let Some(Some(slot)) = pressed else {
                    return;
                };
                if self.slot_at(x, y).is_none_or(|(s, _)| s != slot) {
                    return;
                }
                match slot {
                    Slot::Pin(id) => self.act(ShellAction::Launch(id)),
                    Slot::Window(key) => match self.window(key) {
                        // The focused window's button minimizes it, as Windows' does.
                        Some(w) if w.focused && !w.minimized => self.act(ShellAction::Minimize(key)),
                        Some(_) => self.act(ShellAction::Activate(key)),
                        None => {}
                    },
                }
            }
            Event::Down { x, y, button: Button::Right, .. } => match self.slot_at(x, y) {
                Some((Slot::Window(window), r)) => self.act(ShellAction::WindowMenu { window, x: r.x }),
                Some((Slot::Pin(app), r)) => self.act(ShellAction::AppMenu { app, x: r.x }),
                None => {}
            },
            _ => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::take(&mut self.dirty) {
            let (w, h) = self.size;
            c.fill(Rect::new(0, 0, w, h), theme::SHELL);
            // The show-desktop strip is set off by a faint line.
            let peek = self.peek();
            c.fill(Rect::new(peek.x, 0, 1, h), theme::SHELL_LIT);
            self.paint_start(c);
            let (cw, ch) = cell();
            for (slot, r) in self.buttons() {
                let pressed = self.pressed.as_ref() == Some(&Some(slot.clone()));
                let key = match slot {
                    Slot::Pin(id) => {
                        // A pinned app with no window: its icon alone, not underlined.
                        if pressed {
                            c.fill(r, theme::SHELL_LIT);
                        }
                        let icon = self.desktop.borrow().apps.iter().find(|a| a.id == id).map_or(Icon::App, |a| a.icon);
                        icon.paint(c, r.x + (r.w - 16) / 2, r.y + (r.h - 16) / 2, 16);
                        continue;
                    }
                    Slot::Window(key) => key,
                };
                let Some(window) = self.window(key) else {
                    continue;
                };
                let active = window.focused && !window.minimized;
                if active || pressed {
                    c.fill(r, theme::SHELL_LIT);
                }
                // Running windows are underlined, the active one across.
                let line = if active { Rect::new(r.x, r.y + r.h - 2, r.w, 2) } else { Rect::new(r.x + 2 * PAD, r.y + r.h - 2, r.w - 4 * PAD, 2) };
                c.fill(line, if active { theme::ACCENT } else { theme::SHELL_MUTED });
                self.desktop.borrow().icon(&window.app_id).paint(c, r.x + 3 * PAD, r.y + (r.h - 16) / 2, 16);
                let title = if window.title.is_empty() { &window.app_id } else { &window.title };
                let label = if window.responding { title.clone() } else { format!("{title} (Not Responding)") };
                let x = r.x + 5 * PAD + 16;
                let ink = if window.responding { theme::LIGHT } else { theme::SHELL_MUTED };
                c.text(x, r.y + (r.h - ch) / 2, ink, fit(&label, (r.x + r.w - x) / cw - 1).0);
            }
            self.tray_dirty = true;
        }
        if std::mem::take(&mut self.tray_dirty) {
            self.paint_tray(c);
        }
    }
}

/// The Start menu: search across all apps, or browse them by category,
/// "RMDE Built-in Apps" first, with Log Off and Disconnect at the bottom.
pub struct StartMenu {
    desktop: Shared,
    size: (i32, i32),
    search: Field,
    categories: List,
    apps: List,
    /// The apps last loaded, so a Wake for another change keeps the lists.
    loaded: Vec<Launcher>,
    /// The category names, and the apps' ids in the right-hand list.
    names: Vec<String>,
    shown: Vec<String>,
    /// The right-hand list has the arrows.
    right: bool,
    /// An app's right-click menu, and the app.
    menu: Option<(Menu, String)>,
    dirty: bool,
}

/// The category list's width, in cells: "RMDE Built-in Apps" fits.
const CATEGORIES: i32 = 26;

impl StartMenu {
    pub fn new(desktop: Shared) -> Self {
        let mut search = Field::new("");
        search.hint = "Type to search".into();
        search.set_focused(true);
        let list = || {
            let mut list = List::new(vec![Column { title: "".into(), width: 0, right: false }]);
            list.set_dark();
            list
        };
        let mut menu = Self {
            desktop,
            size: (0, 0),
            search,
            categories: list(),
            apps: list(),
            loaded: vec![],
            names: vec![],
            shown: vec![],
            right: false,
            menu: None,
            dirty: true,
        };
        menu.reload();
        menu
    }

    /// The window the host opens: wide enough for both lists, tall enough
    /// for 14 rows.
    pub fn size() -> (i32, i32) {
        let (cw, _) = cell();
        let bar = bar_height();
        ((CATEGORIES + 34) * cw + 3 * PAD + 2, 2 * bar + 5 * PAD + 15 * (cell().1 + PAD) + 2)
    }

    /// Loads the apps again, keeping the chosen category and app.
    fn reload(&mut self) {
        let category = self.categories.selected().and_then(|i| self.names.get(i)).cloned();
        let app = self.apps.selected().and_then(|i| self.shown.get(i)).cloned();
        let desktop = self.desktop.borrow();
        self.loaded = desktop.apps.clone();
        let mut names: Vec<String> = vec![BUILTIN_CATEGORY.into()];
        let mut rest: Vec<String> = desktop.apps.iter().map(|a| a.category.clone()).filter(|c| c != BUILTIN_CATEGORY).collect();
        rest.sort();
        rest.dedup();
        names.extend(rest);
        drop(desktop);
        self.categories.set_rows(names.iter().map(|n| vec![n.clone()]).collect());
        self.names = names;
        let at = category.and_then(|c| self.names.iter().position(|n| *n == c));
        self.categories.set_selected(at.unwrap_or(0));
        self.fill();
        if let Some(row) = app.and_then(|a| self.shown.iter().position(|s| *s == a)) {
            self.apps.set_selected(row);
        }
    }

    /// The right-hand list: the chosen category's apps, or every match.
    fn fill(&mut self) {
        let desktop = self.desktop.borrow();
        let query = self.search.text().to_lowercase();
        let mut apps: Vec<&Launcher> = if query.is_empty() {
            let Some(name) = self.categories.selected().and_then(|i| self.names.get(i)) else {
                return;
            };
            desktop.apps.iter().filter(|a| &a.category == name).collect()
        } else {
            desktop
                .apps
                .iter()
                .filter(|a| [&a.name, &a.generic, &a.keywords, &a.id].iter().any(|t| t.to_lowercase().contains(&query)))
                .collect()
        };
        // Built-in apps first, then by name.
        apps.sort_by_key(|a| (a.category != BUILTIN_CATEGORY, a.name.to_lowercase()));
        let rows = apps
            .iter()
            .map(|a| {
                let generic = if a.generic.is_empty() || a.generic == a.name { String::new() } else { format!("  {}", a.generic) };
                vec![format!("{}{generic}", a.name)]
            })
            .collect();
        self.shown = apps.iter().map(|a| a.id.clone()).collect();
        let icons = apps.iter().map(|a| a.icon).collect();
        drop(desktop);
        self.apps.set_rows(rows);
        self.apps.set_icons(icons);
        if !self.shown.is_empty() {
            self.apps.set_selected(0);
        }
        self.dirty = true;
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        let bar = bar_height();
        let (x, right) = (1 + PAD, w - 1 - PAD);
        self.search.place(Rect::new(x, 1 + PAD, right - x, bar));
        let top = 1 + 2 * PAD + bar;
        let bottom = h - 1 - bar - 2 * PAD;
        let split = x + CATEGORIES * cell().0;
        self.categories.place(Rect::new(x, top, split - x, bottom - top));
        self.apps.place(Rect::new(split + PAD, top, right - split - PAD, bottom - top));
        self.set_side(self.right);
        self.dirty = true;
    }

    fn log_off(&self) -> Rect {
        let (w, h) = self.size;
        Rect::new(1, h - 1 - bar_height() - PAD, (w - 2) / 2, bar_height())
    }

    fn disconnect(&self) -> Rect {
        let left = self.log_off();
        Rect::new(1 + left.w, left.y, self.size.0 - 2 - left.w, left.h)
    }

    fn set_side(&mut self, right: bool) {
        self.right = right && !self.shown.is_empty();
        self.categories.set_focused(!self.right);
        self.apps.set_focused(self.right);
    }

    fn launch(&mut self, row: usize, cx: &mut Context) {
        if let Some(id) = self.shown.get(row) {
            self.desktop.borrow_mut().actions.push(ShellAction::Launch(id.clone()));
            cx.close = true;
        }
    }

    /// An app's menu at the pointer: Open, and Pin or Unpin.
    fn open_menu(&mut self, row: usize, x: i32, y: i32) {
        let Some(id) = self.shown.get(row).cloned() else {
            return;
        };
        let pin = if self.desktop.borrow().pinned(&id) { "Unpin from taskbar" } else { "Pin to taskbar" };
        let mut menu = Menu::new(&[("Open", ""), ("-", ""), (pin, "")]);
        menu.set_dark();
        menu.open_at(x, y, Rect::new(0, 0, self.size.0, self.size.1));
        self.menu = Some((menu, id));
    }

    /// The open menu takes every event; true while it is open.
    fn menu_event(&mut self, e: &Event, cx: &mut Context) -> bool {
        let Some((mut menu, id)) = self.menu.take() else {
            return false;
        };
        match menu.event(e) {
            None => self.menu = Some((menu, id)),
            Some(action) => {
                // The lists repaint where the menu was.
                self.dirty = true;
                let pinned = self.desktop.borrow().pinned(&id);
                match action {
                    MenuAction::Chosen(0) => {
                        self.desktop.borrow_mut().actions.push(ShellAction::Launch(id));
                        cx.close = true;
                    }
                    MenuAction::Chosen(_) => self.desktop.borrow_mut().actions.push(ShellAction::Pin(id, !pinned)),
                    MenuAction::Dismiss => {}
                }
            }
        }
        true
    }
}

impl App for StartMenu {
    fn title(&self) -> String {
        "Start".into()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match e {
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                self.layout();
            }
            // Like a menu, it goes when anything else is used.
            Event::Focus(false) => cx.close = true,
            Event::Wake if self.desktop.borrow().apps != self.loaded => self.reload(),
            _ if self.menu_event(e, cx) => {}
            Event::Key { key: Key::Escape, .. } => cx.close = true,
            Event::Key { key: Key::Left, .. } => self.set_side(false),
            Event::Key { key: Key::Right, .. } => self.set_side(true),
            Event::Key { key: Key::Enter, .. } => {
                if self.right || !self.search.text().is_empty() {
                    if let Some(row) = self.apps.selected() {
                        self.launch(row, cx);
                    }
                } else {
                    self.set_side(true);
                }
            }
            Event::Key { key: Key::Up | Key::Down | Key::PageUp | Key::PageDown, .. } => {
                let searching = !self.search.text().is_empty();
                if self.right || searching {
                    self.apps.event(e);
                } else if let Some(ListAction::Select(_)) = self.categories.event(e) {
                    self.fill();
                }
            }
            Event::Key { .. } | Event::Input(_) => {
                if let Some(FieldAction::Changed) = self.search.event(e, cx) {
                    self.fill();
                    self.set_side(!self.search.text().is_empty());
                }
            }
            Event::Down { x, y, button: Button::Left, .. } if self.log_off().contains(*x, *y) => {
                self.desktop.borrow_mut().actions.push(ShellAction::LogOff);
                cx.close = true;
            }
            Event::Down { x, y, button: Button::Left, .. } if self.disconnect().contains(*x, *y) => {
                self.desktop.borrow_mut().actions.push(ShellAction::Disconnect);
                cx.close = true;
            }
            Event::Down { .. } | Event::Wheel { .. } => {
                if let Some(ListAction::Select(_)) = self.categories.event(e) {
                    self.search.set_text("");
                    self.fill();
                    self.set_side(false);
                }
                match self.apps.event(e) {
                    Some(ListAction::Menu(Some(row))) => {
                        if let Event::Down { x, y, .. } = *e {
                            self.open_menu(row, x, y);
                        }
                    }
                    Some(ListAction::Menu(None)) => {}
                    // A menu: one click starts the app.
                    Some(ListAction::Select(row) | ListAction::Activate(row)) => self.launch(row, cx),
                    _ if matches!(e, Event::Down { x, y, .. } if self.apps.rect.contains(*x, *y)) => {
                        if let Some(row) = self.apps.selected() {
                            self.launch(row, cx);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::take(&mut self.dirty) {
            let (w, h) = self.size;
            let r = Rect::new(0, 0, w, h);
            c.fill(r, theme::SHELL);
            frame(c, r, 1, theme::SHELL_LIT);
            let off = self.log_off();
            let disconnect = self.disconnect();
            c.fill(Rect::new(off.x + PAD, off.y - PAD, w - 2 - 2 * PAD, 1), theme::SHELL_LIT);
            c.fill(Rect::new(disconnect.x, off.y + PAD, 1, off.h - 2 * PAD), theme::SHELL_LIT);
            centred(c, off, theme::LIGHT, "Log off…");
            centred(c, disconnect, theme::LIGHT, "Disconnect…");
            self.search.place(self.search.rect);
            self.categories.place(self.categories.rect);
            self.apps.place(self.apps.rect);
        }
        self.search.paint(c);
        self.categories.paint(c);
        self.apps.paint(c);
        if let Some((menu, _)) = &mut self.menu {
            menu.paint(c);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        if self.menu.is_some() {
            return None;
        }
        Some((self.search.ime_rect()?, Purpose::Text))
    }
}

/// A window's menu from its taskbar button, or a pinned app's.
pub struct WindowMenu {
    desktop: Shared,
    title: String,
    menu: Menu,
    actions: Vec<ShellAction>,
}

impl WindowMenu {
    /// None if the window is gone.
    pub fn new(desktop: Shared, key: u64) -> Option<Self> {
        let d = desktop.borrow();
        let window = d.windows.iter().find(|w| w.key == key)?.clone();
        let app = d.launcher(&window.app_id).map(|l| (l.id.clone(), d.pinned(&l.id)));
        drop(d);
        let mut items = vec![];
        let mut actions = vec![];
        if window.minimized {
            items.push(("Restore", ""));
            actions.push(ShellAction::Activate(key));
        } else {
            items.push(("Minimize", ""));
            actions.push(ShellAction::Minimize(key));
        }
        items.push((if window.maximized { "Restore Size" } else { "Maximize" }, ""));
        actions.push(ShellAction::Maximize(key, !window.maximized));
        items.push(("-", ""));
        actions.push(ShellAction::Activate(key));
        if let Some((id, pinned)) = app {
            items.push((if pinned { "Unpin from taskbar" } else { "Pin to taskbar" }, ""));
            actions.push(ShellAction::Pin(id, !pinned));
            items.push(("-", ""));
            actions.push(ShellAction::Activate(key));
        }
        if !window.responding {
            items.push(("Force Quit…", ""));
            actions.push(ShellAction::ForceQuit(key));
        }
        items.push(("Close", ""));
        actions.push(ShellAction::Close(key));
        Some(Self::open(desktop, window.title, &items, actions))
    }

    /// A pinned app's: open it, or unpin it. None if it isn't installed.
    pub fn app(desktop: Shared, id: &str) -> Option<Self> {
        let name = desktop.borrow().apps.iter().find(|a| a.id == id)?.name.clone();
        let items = [(name.as_str(), ""), ("-", ""), ("Unpin from taskbar", "")];
        let actions = vec![ShellAction::Launch(id.into()), ShellAction::Launch(id.into()), ShellAction::Pin(id.into(), false)];
        Some(Self::open(desktop, name.clone(), &items, actions))
    }

    fn open(desktop: Shared, title: String, items: &[(&str, &str)], actions: Vec<ShellAction>) -> Self {
        let mut menu = Menu::new(items);
        menu.set_dark();
        menu.open_at(0, 0, Rect::new(0, 0, i32::MAX / 2, i32::MAX / 2));
        Self { desktop, title, menu, actions }
    }

    /// The window the host opens, the menu's own size.
    pub fn size(&self) -> (i32, i32) {
        (self.menu.rect.w, self.menu.rect.h)
    }
}

impl App for WindowMenu {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match self.menu.event(e) {
            Some(MenuAction::Chosen(i)) => {
                if let Some(action) = self.actions.get(i) {
                    self.desktop.borrow_mut().actions.push(action.clone());
                }
                cx.close = true;
            }
            Some(MenuAction::Dismiss) => cx.close = true,
            None if matches!(e, Event::Focus(false)) => cx.close = true,
            None => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        self.menu.paint(c);
    }
}

/// A notice for 5 s, as Windows' toasts: dark, with the level's badge at
/// the left. A click closes it.
pub struct Toast {
    level: String,
    lines: Vec<String>,
    size: (i32, i32),
    painted: bool,
    /// When it closes; set once it is shown.
    until: Option<Instant>,
}

/// A toast's widest line, in cells.
const TOAST: i32 = 44;

impl Toast {
    pub fn new(level: &str, text: &str) -> Self {
        let lines = rdui::widgets::wrap(text, TOAST);
        let (cw, ch) = cell();
        let cells = lines.iter().map(|l| width(l)).max().unwrap_or(0);
        let size = ((cells + 8) * cw + 2, (lines.len() as i32 * ch).max(2 * ch) + 4 * PAD);
        Self { level: level.into(), lines, size, painted: false, until: None }
    }

    /// The window the host opens.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }
}

impl App for Toast {
    fn title(&self) -> String {
        "Notice".into()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match e {
            Event::Resize { .. } | Event::Wake => {
                let until = *self.until.get_or_insert_with(|| Instant::now() + Duration::from_secs(5));
                match until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
                    Some(left) => cx.wake_after = Some(left),
                    None => cx.close = true,
                }
            }
            Event::Down { .. } => cx.close = true,
            _ => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::replace(&mut self.painted, true) {
            return;
        }
        let (w, h) = self.size;
        let (cw, ch) = cell();
        c.fill(Rect::new(0, 0, w, h), theme::SHELL);
        frame(c, Rect::new(0, 0, w, h), 1, theme::SHELL_LIT);
        let (color, glyph) = match self.level.as_str() {
            "error" => (theme::DANGER, "×"),
            "warning" => (rgb(230, 160, 30), "!"),
            _ => (theme::ACCENT, "i"),
        };
        let side = 2 * ch;
        let t = Rect::new(2 * PAD, 2 * PAD, side, side);
        c.fill(t, color);
        centred(c, t, theme::LIGHT, glyph);
        for (i, line) in self.lines.iter().enumerate() {
            c.text(t.x + side + cw, 2 * PAD + i as i32 * ch, theme::LIGHT, line);
        }
    }
}

/// Where a dragged window will land, as Windows shows it before the drop:
/// a pane tinted with the accent, with a stronger edge, under the window;
/// it shows over the blue desktop and over white windows alike. Two fills,
/// so it costs a few bytes whatever its size.
#[derive(Default)]
pub struct SnapPreview {
    painted: bool,
}

impl App for SnapPreview {
    fn title(&self) -> String {
        "Snap".into()
    }

    fn alpha(&self) -> bool {
        true
    }

    fn event(&mut self, e: &Event, _: &mut Context) {
        if let Event::Resize { .. } = e {
            self.painted = false;
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::replace(&mut self.painted, true) {
            return;
        }
        let (w, h) = c.size();
        c.fill_alpha(Rect::new(0, 0, w, h), theme::ACCENT, 192);
        c.fill_alpha(Rect::new(1, 1, w - 2, h - 2), theme::ACCENT, 64);
    }
}

/// Alt+Tab's list: every window, most recent first, as Windows lists
/// them, with its tile and title; the host's choice (`Desktop::switch`)
/// is lit. The host steps it while Alt is held, so it never takes the
/// keyboard.
pub struct Switcher {
    desktop: Shared,
    size: (i32, i32),
    shown: Option<(Vec<ShellWindow>, usize)>,
}

/// The switcher's width, in cells.
const SWITCHER: i32 = 48;

impl Switcher {
    pub fn new(desktop: Shared) -> Self {
        Self { desktop, size: (0, 0), shown: None }
    }

    fn row() -> i32 {
        cell().1 + 2 * PAD
    }

    /// The window the host opens: a row per window, as many as `height`
    /// holds.
    pub fn size(windows: usize, height: i32) -> (i32, i32) {
        let rows = (windows as i32).clamp(1, ((height - 4 * PAD) / Self::row()).max(1));
        (SWITCHER * cell().0, rows * Self::row() + 4 * PAD)
    }
}

impl App for Switcher {
    fn title(&self) -> String {
        "Switch windows".into()
    }

    fn event(&mut self, e: &Event, _: &mut Context) {
        if let Event::Resize { width, height } = *e {
            self.size = (width, height);
            self.shown = None;
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        let desktop = self.desktop.borrow();
        let state = (desktop.windows.clone(), desktop.switch.unwrap_or(0));
        drop(desktop);
        if self.shown.as_ref() == Some(&state) {
            return;
        }
        let (w, h) = self.size;
        let (cw, ch) = cell();
        c.fill(Rect::new(0, 0, w, h), theme::SHELL);
        frame(c, Rect::new(0, 0, w, h), 1, theme::SHELL_LIT);
        // Rows scroll so the choice stays in view.
        let (windows, chosen) = &state;
        let rows = ((h - 4 * PAD) / Self::row()).max(1) as usize;
        let first = (chosen + 1).saturating_sub(rows);
        for (i, window) in windows.iter().enumerate().skip(first).take(rows) {
            let r = Rect::new(2 * PAD, 2 * PAD + (i - first) as i32 * Self::row(), w - 4 * PAD, Self::row());
            if i == *chosen {
                c.fill(r, theme::SHELL_LIT);
                c.fill(Rect::new(r.x, r.y, 2, r.h), theme::ACCENT);
            }
            self.desktop.borrow().icon(&window.app_id).paint(c, r.x + 3 * PAD, r.y + (r.h - 16) / 2, 16);
            let title = if window.title.is_empty() { &window.app_id } else { &window.title };
            let x = r.x + 5 * PAD + 16;
            c.text(x, r.y + (r.h - ch) / 2, theme::LIGHT, fit(title, (r.x + r.w - x) / cw - 1).0);
        }
        self.shown = Some(state);
    }
}

/// Confirm a session action without conflating disconnect and logoff.
pub struct Confirm {
    desktop: Shared,
    dialog: Dialog,
    title: &'static str,
    action: ShellAction,
}

impl Confirm {
    pub fn new(desktop: Shared) -> Self {
        Self::prompt(desktop, "Log Off RMDE", "Logging off closes all applications and ends your desktop. Unsaved work will be lost.",
                     "Log Off", ShellAction::LogOffConfirmed)
    }

    pub fn disconnect(desktop: Shared) -> Self {
        Self::prompt(desktop, "Disconnect from RMDE?", "Your desktop and applications will keep running in the background. Reconnect to continue where you left off.",
                     "Disconnect", ShellAction::DisconnectConfirmed)
    }

    fn prompt(desktop: Shared, title: &'static str, message: &str, button: &str, action: ShellAction) -> Self {
        let mut dialog = Dialog::new(title, message, None, &[button, "Cancel"]);
        dialog.layout(Rect::new(0, 0, 52 * cell().0, 1000));
        Self { desktop, dialog, title, action }
    }

    /// The window the host opens: the dialog's own size.
    pub fn size(&self) -> (i32, i32) {
        (self.dialog.rect.w, self.dialog.rect.h)
    }
}

impl App for Confirm {
    fn title(&self) -> String {
        self.title.into()
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        if let Event::Resize { width, height } = *e {
            // Layout keeps two cells free at each side; the window is the dialog.
            let cw = cell().0;
            self.dialog.layout(Rect::new(-2 * cw, 0, width + 4 * cw, height));
            return;
        }
        match self.dialog.event(e, cx) {
            Some(DialogAction::Answer(0, _)) => {
                self.desktop.borrow_mut().actions.push(self.action.clone());
                cx.close = true;
            }
            Some(_) => cx.close = true,
            None => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        self.dialog.paint(c);
    }
}

#[cfg(test)]
mod tests;
