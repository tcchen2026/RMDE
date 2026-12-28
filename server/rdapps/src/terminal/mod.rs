// SPDX-License-Identifier: Apache-2.0
//! The terminal: shells in tabs, driven by the host's descriptor and media
//! loops, with history, search, links and selection.
mod keys;
mod palette;
mod pty;
mod render;
mod strip;
mod tab;

use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    term::search::RegexSearch,
};
use rdui::widgets::{
    Dialog, DialogAction, Field, FieldAction, Look, MenuItem, Scrollbar, TitleAction, TitleBar, Toolbar, CONTROL, DARK, GAP, SCROLLBAR,
};
use rdui::{cell, App, Button, Canvas, Context, Event, Glass, Icon, Key, MenuRequest, Mods, Purpose, Rect};
use std::{ffi::OsString, io, os::fd::BorrowedFd, path::Path, time::Duration};
use strip::{Hit, Label, Strip};
use tab::{wake, News, Size, Tab};

const INLINE_PASTE_BYTES: usize = 4 * 1024;
/// The space under the grid.
const FOOT: i32 = 6;
/// The rows of the grid under the search bar.
const COVERED: usize = 2;
/// The grid's own colours, for what is around it.
const GRID: Look = Look { ground: palette::BACKGROUND, ..DARK };

/// What a dialog asks.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ask {
    Paste(String),
    /// End what still runs in one tab, or in the window.
    CloseTab(usize),
    CloseWindow,
    /// A new tab couldn't start.
    Message,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    NewTab,
    NewWindow,
    Copy,
    Paste,
    SelectAll,
    Find,
    ClearHistory,
    OpenLink(String),
    CopyLink(String),
    CloseTab,
}

struct Search {
    field: Field,
    tools: Toolbar,
    regex: Option<RegexSearch>,
}

pub struct Terminal {
    tabs: Vec<Tab>,
    active: usize,
    env: Vec<(OsString, OsString)>,
    painter: render::Painter,
    scrollbar: Scrollbar,
    bar: TitleBar,
    strip: Strip,
    search: Option<Search>,
    /// Clipboard replies still owed to the current tab or its search field.
    pending_pastes: usize,
    dialog: Option<(Dialog, Ask)>,
    menu: Vec<Option<Choice>>,
    /// The window's title, as the host has it.
    title: String,
    size: (i32, i32),
    focused: bool,
    /// Rows a selection is dragged past the edge, and where the pointer is.
    dragged: (i32, i32, i32),
    relayout: bool,
}

/// The window that shows this many cells.
pub fn window_size(cols: i32, rows: i32) -> (i32, i32) {
    let ((cw, ch), (ox, oy)) = (cell(), render::origin());
    (ox + cols * cw + SCROLLBAR, oy + rows * ch + FOOT)
}

fn grid_size(width: i32, height: i32) -> Size {
    let ((cw, ch), (ox, oy)) = (cell(), render::origin());
    Size {
        rows: ((height - oy - FOOT) / ch).clamp(1, u16::MAX as i32) as usize,
        cols: ((width - ox - SCROLLBAR) / cw).clamp(2, u16::MAX as i32) as usize,
    }
}

impl Terminal {
    /// `env` is the complete session environment, including TERM, COLORTERM
    /// and SHELL, which new tabs start.
    pub fn new(
        argv: &[OsString],
        env: &[(OsString, OsString)],
        cwd: &Path,
        width: i32,
        height: i32,
    ) -> io::Result<Self> {
        let mut app = Self::with(Tab::new(argv, env, cwd, grid_size(width, height))?, width, height);
        app.env = env.to_vec();
        Ok(app)
    }

    fn with(tab: Tab, width: i32, height: i32) -> Self {
        let mut app = Self {
            tabs: vec![tab],
            active: 0,
            env: Vec::new(),
            painter: render::Painter::default(),
            scrollbar: Scrollbar::default(),
            bar: TitleBar::new("").with_icon(Icon::Terminal).with_look(DARK),
            strip: Strip::default(),
            search: None,
            pending_pastes: 0,
            dialog: None,
            menu: Vec::new(),
            title: "Terminal".into(),
            size: (width, height),
            focused: true,
            dragged: (0, 0, 0),
            relayout: true,
        };
        app.layout();
        app
    }

    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        self.bar.layout(w, h);
        self.strip.place(self.bar.room());
        let (_, top) = render::origin();
        self.scrollbar.place(Rect::new(w - SCROLLBAR, top, SCROLLBAR, (h - top - FOOT).max(0)));
        if let Some(search) = &mut self.search {
            let r = Rect::new(render::origin().0, top, w - render::origin().0 - SCROLLBAR, COVERED as i32 * cell().1);
            let tools = search.tools.natural_width();
            let field = (r.w - tools - GAP).clamp(80, 360);
            search.field.place(Rect::new(r.x, r.y + (r.h - CONTROL) / 2, field, CONTROL));
            search.tools.place(Rect::new(r.x + field + GAP, r.y, tools, r.h));
        }
        let content = self.content();
        match &mut self.dialog {
            Some((dialog, Ask::Paste(text))) => dialog.layout_preview(content, text),
            Some((dialog, _)) => dialog.layout(content),
            None => {}
        }
    }

    /// The window under its title.
    fn content(&self) -> Rect {
        let top = self.bar.rect.h;
        Rect::new(0, top, self.size.0, self.size.1 - top)
    }

    fn show(&mut self, dialog: Dialog, ask: Ask) {
        self.dialog = Some((dialog, ask));
        self.dragged.0 = 0;
        self.layout();
        self.relayout = true;
    }

    fn select_tab(&mut self, index: usize) {
        if index != self.active && index < self.tabs.len() {
            self.cancel_paste();
            let focused = self.focused;
            self.tab_mut().focus(false);
            self.tab_mut().pack(true);
            self.active = index;
            self.tab_mut().focus(focused);
        }
    }

    fn step_tab(&mut self, back: bool) {
        let n = self.tabs.len();
        self.select_tab((self.active + if back { n - 1 } else { 1 }) % n);
    }

    /// Another login shell, in this one's folder.
    fn new_tab(&mut self) {
        let var = |name: &str| self.env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        let shell = var("SHELL").unwrap_or_else(|| "/bin/sh".into());
        let cwd = self.tab().cwd().or_else(|| var("HOME").map(Into::into)).unwrap_or_else(|| "/".into());
        match Tab::new(&[shell], &self.env, &cwd, grid_size(self.size.0, self.size.1)) {
            Ok(tab) => {
                self.tabs.insert(self.active + 1, tab);
                self.select_tab(self.active + 1);
            }
            Err(e) => self.show(Dialog::new("Terminal", &format!("Can't start a shell: {e}"), None, &["OK"]), Ask::Message),
        }
    }

    /// Drops a tab, ending what runs there; the last one takes the window.
    fn close_tab(&mut self, index: usize, cx: &mut Context) {
        if self.tabs.len() == 1 {
            cx.close = true;
            return;
        }
        if index >= self.tabs.len() {
            return;
        }
        if index == self.active {
            self.cancel_paste();
            // Flushing the PTY can end the tab during the requesting event.
            cx.paste = false;
        }
        self.tabs.remove(index);
        if index < self.active || self.active == self.tabs.len() {
            self.active -= 1;
        }
        let focused = self.focused;
        self.tab_mut().focus(focused);
        // A question about a tab may now be about another.
        if matches!(self.dialog, Some((_, Ask::CloseTab(_)))) {
            self.dialog = None;
            self.relayout = true;
        }
    }

    /// Closes one tab, or all, asking first when programs still run.
    fn ask_close(&mut self, one: Option<usize>, cx: &mut Context) {
        let tabs = match one {
            Some(index) => &self.tabs[index..=index],
            None => &self.tabs[..],
        };
        let running: Vec<String> = tabs.iter().filter_map(Tab::running).collect();
        let text = match &running[..] {
            [] => {
                return match one {
                    Some(index) => self.close_tab(index, cx),
                    None => cx.close = true,
                };
            }
            [one] => format!("{one} is still running. Closing ends it."),
            many => format!("{} programs are still running: {}. Closing ends them.", many.len(), many.join(", ")),
        };
        self.show(Dialog::new("Close the terminal?", &text, None, &["Close", "Cancel"]).with_danger(), one.map_or(Ask::CloseWindow, Ask::CloseTab));
    }

    fn request_paste(&mut self, text: &str) {
        if !self.focused || text.is_empty() {
            return;
        }
        let multiline = text.contains(['\r', '\n', '\u{85}', '\u{2028}', '\u{2029}']);
        if !multiline && text.len() <= INLINE_PASTE_BYTES {
            return self.tab_mut().paste(text);
        }
        let heading = if text.len() > INLINE_PASTE_BYTES {
            format!("Paste {} bytes?", text.len())
        } else {
            "Paste multiple lines?".into()
        };
        let message = if multiline { "Line breaks may run commands." } else { "Send all this text at once?" };
        self.show(Dialog::new(&heading, message, None, &["Cancel", "Paste"]), Ask::Paste(text.to_owned()));
    }

    fn cancel_paste(&mut self) {
        self.pending_pastes = 0;
        if matches!(self.dialog, Some((_, Ask::Paste(_)))) {
            self.dialog = None;
            self.relayout = true;
        }
    }

    fn answer(&mut self, ask: Ask, yes: usize, cx: &mut Context) {
        match (ask, yes) {
            (Ask::Paste(text), 1) => self.tab_mut().paste(&text),
            (Ask::CloseTab(index), 0) => self.close_tab(index, cx),
            (Ask::CloseWindow, 0) => cx.close = true,
            _ => {}
        }
    }

    fn open_search(&mut self) {
        let selected = self.tab_mut().selected().filter(|t| !t.contains('\n'));
        let search = self.search.get_or_insert_with(|| Search {
            field: Field::new("").with_hint(Icon::Search, "Find").on_frame(GRID),
            tools: Toolbar::new().with_look(GRID).icon(Icon::Up, "").icon(Icon::Down, "").icon(Icon::Close, ""),
            regex: None,
        });
        if let Some(text) = selected {
            search.field.set_text(&text);
        }
        search.field.select_all();
        search.field.set_focused(true);
        self.relayout = true;
        self.find(true, true);
    }

    fn close_search(&mut self) {
        self.search = None;
        self.relayout = true;
    }

    /// Goes to the next match, up the history or down; `here` stays on the
    /// one selected if it still matches.
    fn find(&mut self, older: bool, here: bool) {
        let Some(search) = &mut self.search else { return };
        let special = |c: char| c.is_ascii_punctuation();
        let pattern: String = search.field.text().chars().flat_map(|c| special(c).then_some('\\').into_iter().chain([c])).collect();
        search.regex = if pattern.is_empty() { None } else { RegexSearch::new(&pattern).ok() };
        if let Some(regex) = &mut search.regex {
            self.tabs[self.active].find(regex, older, here, COVERED);
        }
    }

    fn open_menu(&mut self, x: i32, y: i32, link: Option<String>, cx: &mut Context) {
        let copied = self.tab_mut().selected().is_some();
        let item = |label: &str, keys: &str, icon, choice| (MenuItem::new(label).keys(keys).icon(icon), Some(choice));
        let mut items = Vec::new();
        if let Some(link) = link {
            items.extend([item("Open link", "Ctrl+click", Icon::Link, Choice::OpenLink(link.clone())), item("Copy link", "", Icon::Copy, Choice::CopyLink(link)), (MenuItem::separator(), None)]);
        }
        items.extend([
            (MenuItem::new("Copy").keys("Ctrl+Shift+C").icon(Icon::Copy).enabled(copied), Some(Choice::Copy)),
            item("Paste", "Ctrl+Shift+V", Icon::Paste, Choice::Paste),
            (MenuItem::new("Select all").keys("Ctrl+Shift+A"), Some(Choice::SelectAll)),
            item("Find…", "Ctrl+Shift+F", Icon::Search, Choice::Find),
            (MenuItem::separator(), None),
            item("New tab", "Ctrl+Shift+T", Icon::Plus, Choice::NewTab),
            (MenuItem::new("New window").keys("Ctrl+Shift+N"), Some(Choice::NewWindow)),
            (MenuItem::separator(), None),
            (MenuItem::new("Clear history").keys("Ctrl+Shift+K"), Some(Choice::ClearHistory)),
            (MenuItem::new("Close tab").keys("Ctrl+Shift+W"), Some(Choice::CloseTab)),
        ]);
        let (items, choices) = items.into_iter().unzip();
        self.menu = choices;
        cx.menu = Some(MenuRequest { items, x, y });
    }

    fn choose(&mut self, choice: Choice, cx: &mut Context) {
        match choice {
            Choice::NewTab => self.new_tab(),
            Choice::NewWindow => {
                // In the shell's folder, in the same host process.
                let cwd = self.tab().cwd().unwrap_or_default();
                cx.open.push(("terminal".into(), cwd.to_string_lossy().into_owned()));
            }
            Choice::Copy => cx.copy = self.tab_mut().selected(),
            Choice::Paste => cx.paste = true,
            Choice::SelectAll => self.tab_mut().select_all(),
            Choice::Find => self.open_search(),
            Choice::ClearHistory => self.tab_mut().clear_history(),
            Choice::OpenLink(link) => open_link(link, cx),
            Choice::CopyLink(link) => cx.copy = Some(link),
            Choice::CloseTab => self.ask_close(Some(self.active), cx),
        }
    }

    fn key(&mut self, key: Key, mods: Mods, text: Option<&str>, cx: &mut Context) {
        let many = self.tabs.len() > 1;
        let Mods { ctrl, shift, alt } = mods;
        if ctrl && shift && !alt {
            if let Key::Char(c) = key {
                let choice = match c.to_ascii_lowercase() {
                    'c' => Choice::Copy,
                    'v' => Choice::Paste,
                    'a' => Choice::SelectAll,
                    'f' => Choice::Find,
                    'k' => Choice::ClearHistory,
                    'n' => Choice::NewWindow,
                    't' => Choice::NewTab,
                    'w' => Choice::CloseTab,
                    _ => return self.tab_mut().key(key, mods, text),
                };
                return self.choose(choice, cx);
            }
        }
        match (key, ctrl, shift, alt) {
            (Key::Tab, true, back, false) if many => self.step_tab(back),
            (Key::PageUp | Key::PageDown, true, false, false) if many => self.step_tab(key == Key::PageUp),
            (Key::PageUp, false, true, false) => self.tab_mut().scroll(Scroll::PageUp),
            (Key::PageDown, false, true, false) => self.tab_mut().scroll(Scroll::PageDown),
            (Key::Home, false, true, false) => self.tab_mut().scroll(Scroll::Top),
            (Key::End, false, true, false) => self.tab_mut().scroll(Scroll::Bottom),
            (Key::Up | Key::Down, true, true, false) => self.tab_mut().scroll(Scroll::Delta(if key == Key::Up { 1 } else { -1 })),
            (Key::Insert, false, true, false) => cx.paste = true,
            (Key::Insert, true, false, false) => self.choose(Choice::Copy, cx),
            _ => self.tab_mut().key(key, mods, text),
        }
    }

    /// The search bar's own events; true when it took this one.
    fn search_event(&mut self, e: &Event, cx: &mut Context) -> bool {
        let Some(search) = &mut self.search else { return false };
        match search.tools.event(e) {
            Some(2) => {
                self.close_search();
                return true;
            }
            Some(which) => {
                self.find(which == 0, false);
                return true;
            }
            None => {}
        }
        if let Event::Down { x, y, .. } = *e {
            let (_, top) = render::origin();
            let over = (top..top + COVERED as i32 * cell().1).contains(&y) && x < self.scrollbar.track.x;
            search.field.set_focused(over);
            search.field.event(e, cx);
            return over;
        }
        let keys = matches!(e, Event::Key { .. } | Event::Input(_) | Event::Paste(_));
        let taken = search.field.focused && keys;
        match search.field.event(e, cx) {
            Some(FieldAction::Changed) => self.find(true, true),
            Some(FieldAction::Enter) => self.find(!matches!(e, Event::Key { mods, .. } if mods.shift), false),
            Some(FieldAction::Escape) => self.close_search(),
            None => {}
        }
        taken
    }

    fn press(&mut self, x: i32, y: i32, button: Button, clicks: u8, mods: Mods, cx: &mut Context) {
        if y < render::origin().1 {
            return;
        }
        if self.tab().reports_mouse(mods) {
            return self.tab_mut().press(x, y, button, mods);
        }
        match button {
            Button::Left if mods.ctrl => {
                let at = self.tab().position(x, y).0;
                if let Some(link) = self.tab().link(at) {
                    open_link(link, cx);
                }
            }
            Button::Left => self.tab_mut().select(x, y, clicks, mods),
            Button::Middle => cx.paste = true,
            Button::Right if mods.ctrl || mods.shift => {
                let at = self.tab().position(x, y).0;
                self.open_menu(x, y, self.tab().link(at), cx);
            }
            Button::Right => {
                // A single left click can leave a zero-width selection.
                cx.copy = self.tab_mut().selected();
                cx.paste = cx.copy.is_none();
                self.tab_mut().term.selection = None;
            }
        }
    }

    /// Scrolls while a selection is dragged past the edge.
    fn drag(&mut self, x: i32, y: i32, cx: &mut Context) {
        let beyond = self.tab_mut().pointer(x, y);
        self.dragged = (beyond, x, y);
        if beyond != 0 {
            wake(cx, Duration::from_millis(50));
        }
    }

    fn pointer(&mut self, e: &Event, cx: &mut Context) {
        let (taken, hit) = self.strip.event(e);
        match hit {
            Some(Hit::Tab(i)) => self.select_tab(i),
            Some(Hit::Close(i)) => return self.ask_close(Some(i), cx),
            Some(Hit::New) => return self.new_tab(),
            Some(Hit::Menu) => {
                let (x, y) = self.strip.menu();
                return self.open_menu(x, y, None, cx);
            }
            None => {}
        }
        if taken {
            return;
        }
        match self.bar.event(e) {
            Some(TitleAction::Close) => return self.ask_close(None, cx),
            Some(TitleAction::Minimize) => return cx.minimize = true,
            Some(TitleAction::Maximize) => return cx.maximize = true,
            Some(TitleAction::Move) => return cx.start_move = true,
            None => {}
        }
        if self.search_event(e, cx) {
            return;
        }
        let grid = self.tab().term.grid();
        let (rows, history, offset) = (grid.screen_lines(), grid.history_size(), grid.display_offset());
        self.scrollbar.set(history - offset, rows, history + rows);
        let scrolled = self.scrollbar.event(e);
        if let Some(first) = scrolled {
            let delta = (history - offset) as i32 - first as i32;
            return self.tab_mut().scroll(Scroll::Delta(delta));
        }
        if self.scrollbar.grabbed() || matches!(e, Event::Down { x, y, .. } if self.scrollbar.track.contains(*x, *y)) {
            return;
        }
        match *e {
            Event::Down { x, y, button, clicks, mods } => self.press(x, y, button, clicks, mods, cx),
            Event::Move { x, y } => self.drag(x, y, cx),
            Event::Up { x, y, button } => {
                self.dragged.0 = 0;
                self.tab_mut().release(x, y, button);
            }
            Event::Wheel { x, y, lines, mods } => self.tab_mut().wheel(x, y, lines, mods),
            _ => {}
        }
    }

    /// Takes what the tabs' programs wrote.
    fn read(&mut self, cx: &mut Context) {
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            tab.read(cx);
            if i != self.active {
                tab.pack(true);
            }
        }
    }

    /// Applies what the tabs' programs did.
    fn settle(&mut self, cx: &mut Context) {
        for tab in &mut self.tabs {
            tab.notifications(cx);
            tab.flush(cx);
        }
        while let Some(ended) = self.tabs.iter().position(|t| t.ended) {
            if self.tabs.len() == 1 {
                cx.close = true;
                break;
            }
            self.close_tab(ended, cx);
        }
        self.tabs[self.active].news = News::None;
        let title = self.tab().title.clone();
        if title != self.title {
            cx.title = Some(title.clone());
            self.title = title;
        }
    }
}

/// Opens an address in the desktop's browser or mail program. A program
/// may mark any text as a link to anything, so other kinds stay closed.
fn open_link(link: String, cx: &mut Context) {
    if ["https://", "http://", "ftp://", "mailto:"].iter().any(|kind| link.starts_with(kind)) {
        cx.open.push(("url".into(), link));
    }
}

impl App for Terminal {
    fn title(&self) -> String {
        self.title.clone()
    }

    fn glass(&self) -> Glass {
        Glass::Dark
    }

    fn event(&mut self, event: &Event, cx: &mut Context) {
        if let Event::Paste(_) = event {
            // A reply can already be queued when its tab goes away.
            if self.pending_pastes == 0 {
                return;
            }
            self.pending_pastes -= 1;
        }
        let waiting = self.pending_pastes != 0;
        let searching = self.search.as_ref().is_some_and(|s| s.field.focused);
        match event {
            Event::Close => self.ask_close(None, cx),
            Event::Readable => self.read(cx),
            Event::Wake => {
                self.tabs.iter_mut().for_each(Tab::stop_waiting);
                self.read(cx);
                let (beyond, x, y) = self.dragged;
                if beyond != 0 {
                    self.tab_mut().scroll(Scroll::Delta(-beyond.clamp(-5, 5)));
                    self.drag(x, y, cx);
                }
            }
            Event::Resize { width, height } => {
                self.size = (*width, *height);
                let size = grid_size(*width, *height);
                cx.close |= self.tabs.iter_mut().any(|t| t.resize(size).is_err());
                self.layout();
                self.relayout = true;
            }
            Event::Focus(focused) => {
                self.focused = *focused;
                self.bar.event(event);
                if !focused {
                    self.cancel_paste();
                }
                self.tab_mut().focus(*focused);
            }
            Event::Maximized(_) => {
                self.bar.event(event);
            }
            Event::CancelPaste => self.cancel_paste(),
            Event::Menu(chosen) => {
                let choices = std::mem::take(&mut self.menu);
                if let Some(choice) = chosen.and_then(|i| choices.get(i).cloned()?) {
                    self.choose(choice, cx);
                }
            }
            _ if self.dialog.is_some() => {
                if matches!(event, Event::Down { .. } | Event::Move { .. } | Event::Leave) {
                    // The title bar still works behind it, except to close.
                    match self.bar.event(event) {
                        Some(TitleAction::Minimize) => cx.minimize = true,
                        Some(TitleAction::Maximize) => cx.maximize = true,
                        Some(TitleAction::Move) => cx.start_move = true,
                        _ => {}
                    }
                }
                let (mut dialog, ask) = self.dialog.take().unwrap();
                match dialog.event(event, cx) {
                    Some(action) => {
                        self.relayout = true;
                        if let DialogAction::Answer(button, _) = action {
                            self.answer(ask, button, cx);
                        }
                    }
                    None => self.dialog = Some((dialog, ask)),
                }
            }
            Event::Input(_) | Event::Paste(_) | Event::Key { .. } => {
                if !self.search_event(event, cx) {
                    match event {
                        Event::Input(text) => self.tab_mut().input(text.as_bytes()),
                        Event::Paste(text) => self.request_paste(text),
                        Event::Key { key, mods, text } => self.key(*key, *mods, text.as_deref(), cx),
                        _ => {}
                    }
                }
            }
            _ => self.pointer(event, cx),
        }
        if searching != self.search.as_ref().is_some_and(|s| s.field.focused) {
            self.cancel_paste();
        }
        self.settle(cx);
        // One click can leave the search field and request a new paste.
        // Withdraw the field's reads before queuing the tab's request.
        cx.cancel_paste = waiting && self.pending_pastes == 0;
        if cx.paste {
            self.pending_pastes = self.pending_pastes.saturating_add(1);
        }
    }

    fn paint(&mut self, canvas: &mut Canvas) {
        let fresh = std::mem::take(&mut self.relayout);
        // Keep draining the PTYs behind a dialog, but leave its pixels alone.
        if self.dialog.is_none() || fresh {
            if fresh {
                self.layout();
                self.painter.clear();
                let r = self.content();
                canvas.surface(r, palette::BACKGROUND);
            }
            let labels = self.tabs.iter().map(|t| Label { title: t.title.clone(), news: t.news }).collect();
            self.strip.set(labels, self.active, self.focused);
            if self.bar.paint(canvas) {
                self.strip.invalidate();
            }
            self.strip.paint(canvas);
            let tab = &self.tabs[self.active];
            let matches = self.search.as_mut().and_then(|s| s.regex.as_mut()).map_or(Vec::new(), |r| tab.matches(r));
            let typing = self.search.as_ref().is_some_and(|s| s.field.focused);
            let shown = render::Shown {
                focused: self.focused && !typing,
                first: if self.search.is_some() { COVERED.min(tab.term.screen_lines() - 1) } else { 0 },
                matches: &matches,
            };
            self.painter.paint(&tab.term, &shown, canvas);
            if let Some(search) = &mut self.search {
                search.field.paint(canvas);
                search.tools.paint(canvas);
            }
            let grid = self.tabs[self.active].term.grid();
            self.scrollbar.set(grid.history_size() - grid.display_offset(), grid.screen_lines(), grid.total_lines());
            self.scrollbar.paint(canvas, GRID, true);
        }
        if let Some((dialog, _)) = &mut self.dialog {
            dialog.paint(canvas);
        }
    }

    fn ime(&self) -> Option<(Rect, Purpose)> {
        if !self.focused || self.dialog.is_some() {
            return None;
        }
        if let Some(rect) = self.search.as_ref().and_then(|s| s.field.ime_rect()) {
            return Some((rect, Purpose::Text));
        }
        let term = &self.tab().term;
        if term.grid().display_offset() != 0 {
            return None;
        }
        let ((cw, ch), (ox, oy), p) = (cell(), render::origin(), term.renderable_content().cursor.point);
        Some((Rect::new(ox + p.column.0 as i32 * cw, oy + p.line.0 * ch, cw, ch), Purpose::Terminal))
    }

    fn fds(&self) -> Vec<BorrowedFd<'_>> {
        self.tabs.iter().filter_map(|t| t.pty.as_ref()).filter(|p| !p.eof).map(pty::Pty::fd).collect()
    }
}

#[cfg(test)]
mod tests;
