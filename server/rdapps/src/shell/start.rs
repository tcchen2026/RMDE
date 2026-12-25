// SPDX-License-Identifier: Apache-2.0
use super::{category_icon, Launcher, Shared, ShellAction, BUILTIN_CATEGORY};
use rdui::widgets::{Column, Field, FieldAction, List, ListAction, MenuItem, Row, Toolbar, DARK, LARGE, ROW};
use rdui::{cell, theme, App, Button, Canvas, Context, Event, Glass, Icon, Key, MenuRequest, Purpose, Rect};

/// The Start menu: search across all apps, or browse them by category,
/// "RMDE Built-in Apps" first, with the account, Disconnect and Log off
/// along the bottom.
pub struct StartMenu {
    desktop: Shared,
    size: (i32, i32),
    search: Field,
    pub(super) categories: List,
    pub(super) apps: List,
    pub(super) session: Toolbar,
    /// The apps last loaded, so a Wake for another change keeps the lists.
    loaded: Vec<Launcher>,
    /// The category names, and the apps' ids in the right-hand list.
    pub(super) names: Vec<String>,
    pub(super) shown: Vec<String>,
    /// The right-hand list has the arrows.
    right: bool,
    /// The app whose menu is open.
    menu: Option<String>,
    full: bool,
}

/// The category list's width: "RMDE Built-in Apps" fits.
const CATEGORIES: i32 = 214;
/// Above the lists, and below them.
const HEAD: i32 = 58;
const FOOT: i32 = 50;
/// The first tool along the bottom; Log off follows.
const DISCONNECT: usize = 0;

impl StartMenu {
    pub fn new(desktop: Shared) -> Self {
        let mut search = Field::new("").with_hint(Icon::Search, "Type to search").on_frame(DARK);
        search.set_focused(true);
        let apps = vec![Column { title: String::new(), width: 0, right: false }, Column { title: String::new(), width: 20, right: false }];
        let mut menu = Self {
            desktop,
            size: (0, 0),
            search,
            categories: List::plain().on_shell(),
            apps: List::new(apps).on_shell().with_large_icons(),
            session: Toolbar::new().with_look(DARK).labelled(Icon::Disconnect, "Disconnect…", "").labelled(Icon::Power, "Log off…", ""),
            loaded: vec![],
            names: vec![],
            shown: vec![],
            right: false,
            menu: None,
            full: true,
        };
        menu.reload();
        menu
    }

    /// The window the host opens: 12 apps, or 15 categories.
    pub fn size() -> (i32, i32) {
        (CATEGORIES + 420, HEAD + (12 * LARGE).max(15 * ROW) + FOOT)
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
        self.categories.set_rows(names.iter().map(|n| Row::new(category_icon(n), vec![n.clone()])).collect());
        self.names = names;
        let at = category.and_then(|c| self.names.iter().position(|n| *n == c));
        self.categories.set_selected(at.unwrap_or(0));
        self.fill();
        if let Some(row) = app.and_then(|a| self.shown.iter().position(|s| *s == a)) {
            self.apps.set_selected(row);
        }
    }

    /// The right-hand list: the chosen category's apps, or every match, with
    /// names that start with the words first.
    fn fill(&mut self) {
        let desktop = self.desktop.borrow();
        let query = self.search.text().to_lowercase();
        let mut apps: Vec<&Launcher> = if query.is_empty() {
            let Some(name) = self.categories.selected().and_then(|i| self.names.get(i)) else {
                return;
            };
            desktop.apps.iter().filter(|a| &a.category == name).collect()
        } else {
            desktop.apps.iter()
                .filter(|a| [&a.name, &a.generic, &a.keywords, &a.id].iter().any(|t| t.to_lowercase().contains(&query)))
                .collect()
        };
        apps.sort_by_key(|a| {
            let name = a.name.to_lowercase();
            (!name.starts_with(&query), a.category != BUILTIN_CATEGORY, name)
        });
        let rows = apps.iter().map(|a| {
            let generic = if a.generic == a.name { String::new() } else { a.generic.clone() };
            Row::new(a.icon, vec![a.name.clone(), generic])
        }).collect();
        self.shown = apps.iter().map(|a| a.id.clone()).collect();
        drop(desktop);
        self.apps.set_rows(rows);
        self.apps.set_empty(if query.is_empty() { "No apps" } else { "No app matches" });
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        self.search.place(Rect::new(14, 14, w - 28, 32));
        let lists = (h - HEAD - FOOT).max(0);
        self.categories.place(Rect::new(6, HEAD, CATEGORIES - 6, lists));
        self.apps.place(Rect::new(CATEGORIES + 4, HEAD, w - CATEGORIES - 8, lists));
        let session = self.session.natural_width();
        self.session.place(Rect::new(w - 8 - session, h - FOOT + 6, session, FOOT - 12));
        self.set_side(self.right);
    }

    fn set_side(&mut self, right: bool) {
        self.right = right && !self.shown.is_empty();
        self.categories.set_focused(!self.right);
        self.apps.set_focused(self.right);
    }

    fn act(&self, action: ShellAction) {
        self.desktop.borrow_mut().actions.push(action);
    }

    fn launch(&mut self, row: usize, cx: &mut Context) {
        if let Some(id) = self.shown.get(row) {
            self.act(ShellAction::Launch(id.clone()));
            cx.close = true;
        }
    }

    /// An app's menu at the pointer: Open, and Pin or Unpin.
    fn open_menu(&mut self, row: usize, x: i32, y: i32, cx: &mut Context) {
        let Some(id) = self.shown.get(row).cloned() else {
            return;
        };
        let pinned = self.desktop.borrow().pinned(&id);
        let items = vec![
            MenuItem::new("Open").icon(Icon::Open),
            MenuItem::separator(),
            MenuItem::new(if pinned { "Unpin from taskbar" } else { "Pin to taskbar" }).icon(Icon::Pin),
        ];
        cx.menu = Some(MenuRequest { items, x, y });
        self.menu = Some(id);
    }
}

/// The account and the machine, "bear@debian".
fn account() -> String {
    let user = std::env::var("USER").or_else(|_| std::env::var("LOGNAME")).unwrap_or_default();
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    match (user.as_str(), host.trim()) {
        ("", host) => host.into(),
        (user, host) => format!("{user}@{host}"),
    }
}

impl App for StartMenu {
    fn title(&self) -> String {
        "Start".into()
    }

    fn glass(&self) -> Glass {
        Glass::Dark
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        match e {
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                self.full = true;
                self.layout();
            }
            // Like a menu, it goes when anything else is used.
            Event::Focus(false) => cx.close = true,
            Event::Wake if self.desktop.borrow().apps != self.loaded => self.reload(),
            Event::Menu(chosen) => {
                let Some(id) = self.menu.take() else { return };
                let pinned = self.desktop.borrow().pinned(&id);
                match chosen {
                    Some(0) => {
                        self.act(ShellAction::Launch(id));
                        cx.close = true;
                    }
                    Some(_) => self.act(ShellAction::Pin(id, !pinned)),
                    None => {}
                }
            }
            Event::Key { key: Key::Escape, .. } => cx.close = true,
            Event::Key { key: Key::Left, .. } => self.set_side(false),
            Event::Key { key: Key::Right, .. } => self.set_side(true),
            Event::Key { key: Key::Tab, .. } => self.set_side(!self.right),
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
            Event::Down { .. } | Event::Up { .. } | Event::Move { .. } | Event::Leave | Event::Wheel { .. } => {
                let session = match self.session.event(e) {
                    Some(DISCONNECT) => Some(ShellAction::Disconnect),
                    Some(_) => Some(ShellAction::LogOff),
                    None => None,
                };
                if let Some(action) = session {
                    self.act(action);
                    cx.close = true;
                    return;
                }
                self.search.event(e, cx);
                if let Some(ListAction::Select(_)) = self.categories.event(e) {
                    self.search.set_text("");
                    self.fill();
                    self.set_side(false);
                }
                match self.apps.event(e) {
                    Some(ListAction::Menu(Some(row))) => {
                        if let Event::Down { x, y, .. } = *e {
                            self.open_menu(row, x, y, cx);
                        }
                    }
                    // A menu: one click starts the app.
                    Some(ListAction::Select(row) | ListAction::Activate(row)) if matches!(e, Event::Down { button: Button::Left, .. }) => self.launch(row, cx),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        if std::mem::take(&mut self.full) {
            self.layout();
            let (w, h) = self.size;
            c.surface(Rect::new(0, 0, w, h), DARK.ground);
            c.fill(Rect::new(14, h - FOOT, w - 28, 1), theme::SHELL_LIT);
            let y = h - FOOT + (FOOT - cell().1) / 2;
            c.icon(16, y, 16, Icon::Network, theme::SHELL_MUTED);
            c.text(40, y, theme::SHELL_MUTED, &account());
        }
        self.search.paint(c);
        self.categories.paint(c);
        self.apps.paint(c);
        self.session.paint(c);
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        Some((self.search.ime_rect()?, Purpose::Text))
    }
}
