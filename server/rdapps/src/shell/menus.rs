// SPDX-License-Identifier: Apache-2.0
//! Menus in windows of their own.
use super::{Shared, ShellAction};
use rdui::widgets::{Menu, MenuAction, MenuItem};
use rdui::{App, Canvas, Context, Event, Glass, Icon, Rect};

/// A window's menu from its taskbar button, or a pinned app's.
pub struct WindowMenu {
    desktop: Shared,
    title: String,
    menu: Menu,
    /// What each item does; separators have nothing.
    actions: Vec<Option<ShellAction>>,
}

type Item = (MenuItem, Option<ShellAction>);

impl WindowMenu {
    /// None if the window is gone.
    pub fn new(desktop: Shared, key: u64) -> Option<Self> {
        let d = desktop.borrow();
        let window = d.windows.iter().find(|w| w.key == key)?.clone();
        let app = d.launcher(&window.app_id).map(|l| (l.id.clone(), l.name.clone(), l.icon, d.pinned(&l.id)));
        drop(d);
        let rule = || (MenuItem::separator(), None);
        let mut items: Vec<Item> = vec![];
        if let Some((id, name, icon, pinned)) = app {
            let pin = MenuItem::new(if pinned { "Unpin from taskbar" } else { "Pin to taskbar" }).icon(Icon::Pin);
            items.extend([(MenuItem::new(&name).icon(icon), Some(ShellAction::Launch(id.clone()))), (pin, Some(ShellAction::Pin(id, !pinned))), rule()]);
        }
        items.push(if window.minimized {
            (MenuItem::new("Restore").icon(Icon::Restore), Some(ShellAction::Activate(key)))
        } else {
            (MenuItem::new("Minimize").icon(Icon::Minimize), Some(ShellAction::Minimize(key)))
        });
        let size = if window.maximized { MenuItem::new("Restore Size").icon(Icon::Restore) } else { MenuItem::new("Maximize").icon(Icon::Maximize) };
        items.extend([(size, Some(ShellAction::Maximize(key, !window.maximized))), rule()]);
        if !window.responding {
            items.push((MenuItem::new("Force Quit…").icon(Icon::Warning), Some(ShellAction::ForceQuit(key))));
        }
        items.push((MenuItem::new("Close").icon(Icon::Close), Some(ShellAction::Close(key))));
        Some(Self::open(desktop, window.title, items))
    }

    /// A pinned app's: open it, or unpin it. None if it isn't installed.
    pub fn app(desktop: Shared, id: &str) -> Option<Self> {
        let (name, icon) = desktop.borrow().apps.iter().find(|a| a.id == id).map(|a| (a.name.clone(), a.icon))?;
        let items = vec![
            (MenuItem::new(&name).icon(icon), Some(ShellAction::Launch(id.into()))),
            (MenuItem::separator(), None),
            (MenuItem::new("Unpin from taskbar").icon(Icon::Pin), Some(ShellAction::Pin(id.into(), false))),
        ];
        Some(Self::open(desktop, name, items))
    }

    fn open(desktop: Shared, title: String, items: Vec<Item>) -> Self {
        let (items, actions) = items.into_iter().unzip();
        let mut menu = Menu::new(items);
        menu.set_dark();
        Self { desktop, title, menu, actions }
    }

    /// The window the host opens, the menu's own size.
    pub fn size(&self) -> (i32, i32) {
        self.menu.natural_size()
    }
}

impl App for WindowMenu {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn glass(&self) -> Glass {
        Glass::Dark
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        if let Event::Resize { width, height } = *e {
            self.menu.place(Rect::new(0, 0, width, height));
        }
        match self.menu.event(e) {
            Some(MenuAction::Chosen(i)) => {
                if let Some(action) = self.actions[i].clone() {
                    self.desktop.borrow_mut().actions.push(action);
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

/// The menu a built-in app asked for with `Context::menu`, in its own look.
/// However it ends, the app hears of it once.
pub struct AppMenu {
    desktop: Shared,
    window: u64,
    menu: Menu,
    glass: Glass,
    answered: bool,
}

impl AppMenu {
    pub fn new(desktop: Shared, window: u64, items: Vec<MenuItem>, glass: Glass) -> Self {
        let mut menu = Menu::new(items);
        if glass == Glass::Dark {
            menu.set_dark();
        }
        Self { desktop, window, menu, glass, answered: false }
    }

    pub fn size(&self) -> (i32, i32) {
        self.menu.natural_size()
    }

    fn answer(&mut self, item: Option<usize>) {
        if !std::mem::replace(&mut self.answered, true) {
            self.desktop.borrow_mut().actions.push(ShellAction::Chosen { window: self.window, item });
        }
    }
}

impl App for AppMenu {
    fn title(&self) -> String {
        "Menu".into()
    }

    fn glass(&self) -> Glass {
        self.glass
    }

    fn event(&mut self, e: &Event, cx: &mut Context) {
        if let Event::Resize { width, height } = *e {
            self.menu.place(Rect::new(0, 0, width, height));
        }
        let ended = match self.menu.event(e) {
            Some(MenuAction::Chosen(i)) => Some(Some(i)),
            Some(MenuAction::Dismiss) => Some(None),
            None if matches!(e, Event::Focus(false) | Event::Close) => Some(None),
            None => None,
        };
        if let Some(item) = ended {
            self.answer(item);
            cx.close = true;
        }
    }

    fn paint(&mut self, c: &mut Canvas) {
        self.menu.paint(c);
    }
}
