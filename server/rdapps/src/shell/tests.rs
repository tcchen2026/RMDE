// SPDX-License-Identifier: Apache-2.0
use super::notices::EDGE;
use super::taskbar::{rtt_moved, Slot};
use super::*;
use rdui::{App, Button, Canvas, Context, Event, Glass, Key, Mods, Rect};
use std::time::{Duration, Instant};

fn window(key: u64, title: &str, focused: bool) -> ShellWindow {
    ShellWindow { key, title: title.into(), app_id: String::new(), focused, minimized: false, maximized: false, responding: true }
}

fn app(id: &str, name: &str, category: &str) -> Launcher {
    Launcher { id: id.into(), name: name.into(), generic: String::new(), keywords: String::new(), category: category.into(), icon: Icon::App, class: String::new() }
}

#[test]
fn windows_find_their_apps_icon_by_desktop_id_or_window_class() {
    assert_eq!(icon("TextEditor;Development;IDE;"), Icon::Code, "the kind of app comes first");
    assert_eq!(icon("Network;WebBrowser;"), Icon::Browser);
    assert_eq!(icon("GTK;Utility;Calculator;"), Icon::App);
    let mut d = Desktop::default();
    d.apps.push(Launcher { icon: Icon::Browser, ..app("firefox-esr.desktop", "Firefox", "Internet") });
    d.apps.push(Launcher { icon: Icon::Code, class: "Code".into(), ..app("code.desktop", "Code", "Development") });
    d.apps.push(Launcher { icon: Icon::Terminal, ..app("builtin:terminal", "Terminal", BUILTIN_CATEGORY) });
    assert_eq!(d.icon("firefox-esr"), Icon::Browser);
    assert_eq!(d.icon("Code"), Icon::Code);
    assert_eq!(d.icon("builtin:terminal"), Icon::Terminal);
    assert_eq!(d.icon("org.example.Unknown"), Icon::App);
}

fn desktop() -> Shared {
    Rc::new(RefCell::new(Desktop {
        windows: vec![window(1, "Terminal", true), window(2, "Notes", false)],
        apps: vec![
            app("builtin:terminal", "Terminal", BUILTIN_CATEGORY),
            app("builtin:notepad", "Notepad", BUILTIN_CATEGORY),
            app("calc.desktop", "Calculator", category("GTK;Utility;")),
            app("firefox.desktop", "Firefox", category("Network;WebBrowser;")),
        ],
        rtt_ms: Some(40),
        actions: vec![],
        switch: None,
        pinned: vec![],
    }))
}

fn open(app: &mut dyn App, (w, h): (i32, i32)) -> Canvas {
    let mut c = if app.alpha() { Canvas::with_alpha(w, h) } else { Canvas::new(w, h) };
    app.event(&Event::Resize { width: w, height: h }, &mut Context::default());
    app.paint(&mut c);
    c
}

fn key(key: Key) -> Event {
    Event::Key { key, mods: Mods::default(), text: None }
}

fn typed(text: &str) -> Event {
    Event::Key { key: Key::Char(text.chars().next().unwrap()), mods: Mods::default(), text: Some(text.into()) }
}

#[test]
fn categories_name_the_first_main_category() {
    assert_eq!(category("GNOME;GTK;Utility;Calculator;"), "Accessories");
    assert_eq!(category("Network;WebBrowser;"), "Internet");
    assert_eq!(category("X-Custom;"), "Other");
}

fn slots(bar: &Taskbar) -> Vec<Slot> {
    bar.buttons().into_iter().map(|b| b.0).collect()
}

fn click(bar: &mut Taskbar, r: Rect, button: Button) {
    let (x, y) = (r.x + 4, r.y + 4);
    bar.event(&Event::Down { x, y, button, clicks: 1, mods: Mods::default() }, &mut Context::default());
    bar.event(&Event::Up { x, y, button }, &mut Context::default());
}

#[test]
fn pinned_apps_launch_from_the_taskbar_and_their_windows_take_their_place() {
    let d = desktop();
    {
        let mut d = d.borrow_mut();
        d.windows[0].app_id = "builtin:terminal".into();
        d.pinned = vec!["firefox.desktop".into(), "gone.desktop".into(), "builtin:terminal".into()];
    }
    let mut bar = Taskbar::new(d.clone());
    let mut c = open(&mut bar, (900, Taskbar::height()));
    // Firefox has no window: its icon alone, as wide as Start. An app no
    // longer installed has none. Terminal's window takes its pin's place.
    let buttons = bar.buttons();
    assert_eq!(slots(&bar), [Slot::Pin("firefox.desktop".into()), Slot::Window(1), Slot::Window(2)]);
    assert_eq!((buttons[0].1.x, buttons[0].1.w), (bar.start().w, bar.start().w));
    click(&mut bar, buttons[0].1, Button::Left);
    click(&mut bar, buttons[0].1, Button::Right);
    assert_eq!(
        std::mem::take(&mut d.borrow_mut().actions),
        [ShellAction::Launch("firefox.desktop".into()), ShellAction::AppMenu { app: "firefox.desktop".into(), x: buttons[0].1.x }]
    );
    // Its menu opens it or unpins it; a pinned window's menu unpins too.
    let mut menu = WindowMenu::app(d.clone(), "firefox.desktop").unwrap();
    assert!(WindowMenu::app(d.clone(), "gone.desktop").is_none());
    let size = menu.size();
    open(&mut menu, size);
    let mut cx = Context::default();
    menu.event(&key(Key::Up), &mut cx);
    menu.event(&key(Key::Enter), &mut cx);
    // Terminal, Unpin, a rule, Minimize…
    let mut menu = WindowMenu::new(d.clone(), 1).unwrap();
    let size = menu.size();
    open(&mut menu, size);
    for k in [Key::Down, Key::Down, Key::Enter] {
        menu.event(&key(k), &mut cx);
    }
    assert_eq!(
        std::mem::take(&mut d.borrow_mut().actions),
        [ShellAction::Pin("firefox.desktop".into(), false), ShellAction::Pin("builtin:terminal".into(), false)]
    );
    // Unpinned, the window keeps its button; the pin goes.
    d.borrow_mut().pinned = vec!["firefox.desktop".into()];
    bar.event(&Event::Wake, &mut Context::default());
    bar.paint(&mut c);
    assert_eq!(slots(&bar), [Slot::Pin("firefox.desktop".into()), Slot::Window(2), Slot::Window(1)]);
    // A window whose app has no launcher can't be pinned.
    let mut menu = WindowMenu::new(d.clone(), 2).unwrap();
    let size = menu.size();
    open(&mut menu, size);
    let mut cx = Context::default();
    for k in [Key::Down, Key::Down, Key::Down, Key::Enter] {
        menu.event(&key(k), &mut cx);
    }
    assert_eq!(std::mem::take(&mut d.borrow_mut().actions), [ShellAction::Close(2)]);
}

#[test]
fn taskbar_buttons_activate_or_minimize_and_open_menus() {
    let d = desktop();
    let mut bar = Taskbar::new(d.clone());
    let mut c = open(&mut bar, (900, Taskbar::height()));
    let buttons = bar.buttons();
    // First seen, bottom of the stack first: Notes, then Terminal.
    assert_eq!(slots(&bar), [Slot::Window(2), Slot::Window(1)]);
    click(&mut bar, buttons[0].1, Button::Left);
    click(&mut bar, buttons[1].1, Button::Left);
    let start = bar.start();
    click(&mut bar, start, Button::Left);
    click(&mut bar, buttons[0].1, Button::Right);
    let actions = std::mem::take(&mut d.borrow_mut().actions);
    assert_eq!(
        actions,
        [ShellAction::Activate(2), ShellAction::Minimize(1), ShellAction::StartMenu, ShellAction::WindowMenu { window: 2, x: buttons[0].1.x }]
    );
    // A closed window's button goes; a new one comes last.
    {
        let mut d = d.borrow_mut();
        d.windows = vec![window(3, "Files", true), window(1, "Terminal", false)];
    }
    bar.event(&Event::Wake, &mut Context::default());
    bar.paint(&mut c);
    assert_eq!(slots(&bar), [Slot::Window(1), Slot::Window(3)]);
    let _ = c.take();
    // A small change of the round trip draws nothing; a colour change does.
    d.borrow_mut().rtt_ms = Some(45);
    bar.event(&Event::Wake, &mut Context::default());
    bar.paint(&mut c);
    assert!(c.take().0.is_empty());
    d.borrow_mut().rtt_ms = Some(160);
    bar.event(&Event::Wake, &mut Context::default());
    bar.paint(&mut c);
    assert!(!c.take().0.is_empty());
}

#[test]
fn start_menu_browses_by_category_and_searches_everything() {
    let d = desktop();
    let mut menu = StartMenu::new(d.clone());
    let mut c = open(&mut menu, StartMenu::size());
    assert_eq!(menu.names, [BUILTIN_CATEGORY, "Accessories", "Internet"]);
    assert_eq!(menu.shown, ["builtin:notepad", "builtin:terminal"]);
    // Down to Accessories, Enter moves to its apps, Enter starts one.
    let mut cx = Context::default();
    menu.event(&key(Key::Down), &mut cx);
    assert_eq!(menu.shown, ["calc.desktop"]);
    menu.event(&key(Key::Enter), &mut cx);
    assert!(!cx.close);
    menu.event(&key(Key::Enter), &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Launch("calc.desktop".into())]);
    // Typing searches every category; Enter starts the first match.
    let mut menu = StartMenu::new(d.clone());
    open(&mut menu, StartMenu::size());
    let mut cx = Context::default();
    for ch in ["f", "i", "r"] {
        menu.event(&typed(ch), &mut cx);
    }
    assert_eq!(menu.shown, ["firefox.desktop"]);
    menu.event(&key(Key::Enter), &mut cx);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Launch("firefox.desktop".into())]);
    // A Wake keeps the choice: another change leaves the lists alone, and
    // new apps keep the chosen category and app.
    let mut menu = StartMenu::new(d.clone());
    open(&mut menu, StartMenu::size());
    let mut cx = Context::default();
    menu.event(&key(Key::Right), &mut cx);
    menu.event(&key(Key::Down), &mut cx);
    assert_eq!(menu.apps.selected(), Some(1));
    d.borrow_mut().rtt_ms = Some(90);
    menu.event(&Event::Wake, &mut cx);
    assert_eq!(menu.apps.selected(), Some(1));
    d.borrow_mut().apps.push(app("builtin:files", "Files", BUILTIN_CATEGORY));
    menu.event(&Event::Wake, &mut cx);
    assert_eq!(menu.shown, ["builtin:files", "builtin:notepad", "builtin:terminal"]);
    assert_eq!(menu.apps.selected(), Some(2));
    d.borrow_mut().apps.pop();
    // Log Off asks the host; losing the focus closes the menu.
    for (tool, action) in [(0, ShellAction::Disconnect), (1, ShellAction::LogOff)] {
        let mut menu = StartMenu::new(d.clone());
        open(&mut menu, StartMenu::size());
        let r = menu.session.place_of(tool);
        let mut cx = Context::default();
        menu.event(&Event::Down { x: r.x + 4, y: r.y + 4, button: Button::Left, clicks: 1, mods: Mods::default() }, &mut cx);
        assert!(!cx.close, "a press alone does nothing");
        menu.event(&Event::Up { x: r.x + 4, y: r.y + 4, button: Button::Left }, &mut cx);
        assert!(cx.close);
        assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [action]);
    }
    let mut cx = Context::default();
    menu.event(&Event::Focus(false), &mut cx);
    assert!(cx.close);
    menu.paint(&mut c);
}

#[test]
fn start_puts_names_that_begin_with_the_words_first() {
    let d = desktop();
    d.borrow_mut().apps.push(Launcher { keywords: "note".into(), ..app("a.desktop", "Aardvark", "Office") });
    let mut menu = StartMenu::new(d);
    open(&mut menu, StartMenu::size());
    menu.event(&Event::Input("note".into()), &mut Context::default());
    assert_eq!(menu.shown, ["builtin:notepad", "a.desktop"]);
}

#[test]
fn an_apps_right_click_menu_in_start_opens_or_pins_it() {
    let d = desktop();
    let mut menu = StartMenu::new(d.clone());
    let mut c = open(&mut menu, StartMenu::size());
    let row = menu.apps.rect;
    let right = Event::Down { x: row.x + 8, y: row.y + 4, button: Button::Right, clicks: 1, mods: Mods::default() };
    let mut cx = Context::default();
    menu.event(&right, &mut cx);
    assert!(!cx.close, "a right click opens a menu, not the app");
    let labels: Vec<String> = cx.menu.unwrap().items.into_iter().map(|i| i.label).collect();
    assert_eq!(labels, ["Open", "", "Pin to taskbar"]);
    assert!(d.borrow().actions.is_empty());
    let id = menu.shown[0].clone();
    // Pinning keeps Start open.
    let mut cx = Context::default();
    menu.event(&Event::Menu(Some(2)), &mut cx);
    assert!(!cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Pin(id.clone(), true)]);
    menu.paint(&mut c);
    d.borrow_mut().pinned.push(id.clone());
    let mut cx = Context::default();
    menu.event(&right, &mut cx);
    assert_eq!(cx.menu.unwrap().items[2].label, "Unpin from taskbar");
    let mut cx = Context::default();
    menu.event(&Event::Menu(None), &mut cx);
    assert!(!cx.close && d.borrow().actions.is_empty());
    menu.event(&right, &mut Context::default());
    menu.event(&Event::Menu(Some(0)), &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Launch(id)]);
}

#[test]
fn an_apps_menu_answers_once_however_it_ends() {
    let d = desktop();
    let items = || vec![rdui::widgets::MenuItem::new("One"), rdui::widgets::MenuItem::new("Two")];
    for (events, item) in [
        (vec![key(Key::Down), key(Key::Down), key(Key::Enter), Event::Focus(false)], Some(1)),
        (vec![key(Key::Escape), Event::Close], None),
        (vec![Event::Focus(false)], None),
    ] {
        let mut menu = AppMenu::new(d.clone(), 7, items(), Glass::Light);
        let size = menu.size();
        open(&mut menu, size);
        let mut cx = Context::default();
        events.iter().for_each(|e| menu.event(e, &mut cx));
        assert!(cx.close);
        assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Chosen { window: 7, item }]);
    }
}

#[test]
fn window_menus_toasts_and_log_off_answer_with_actions() {
    let d = desktop();
    d.borrow_mut().windows[1].responding = false;
    let mut menu = WindowMenu::new(d.clone(), 2).unwrap();
    assert!(WindowMenu::new(d.clone(), 9).is_none());
    let size = menu.size();
    open(&mut menu, size);
    // Minimize, Maximize, a rule, Force Quit…, Close: Up from the end picks Close.
    let mut cx = Context::default();
    menu.event(&key(Key::Up), &mut cx);
    menu.event(&key(Key::Enter), &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Close(2)]);

    let mut toast = Toast::new("error", "It didn't start.");
    let size = toast.size();
    let mut cx = Context::default();
    toast.event(&Event::Resize { width: size.0, height: size.1 }, &mut cx);
    assert!(cx.wake_after.is_some_and(|d| d > Duration::from_millis(4900)));
    // A Wake for a Desktop change keeps it; its own timer closes it.
    let mut cx = Context::default();
    toast.event(&Event::Wake, &mut cx);
    assert!(!cx.close && cx.wake_after.is_some());
    toast.until = Some(Instant::now());
    let mut cx = Context::default();
    toast.event(&Event::Wake, &mut cx);
    assert!(cx.close);

    let mut confirm = Confirm::new(d.clone());
    let size = confirm.size();
    open(&mut confirm, size);
    let mut cx = Context::default();
    confirm.event(&key(Key::Enter), &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::LogOffConfirmed]);
}

#[test]
fn the_tray_ignores_round_trip_noise_on_a_fast_link() {
    assert!(!rtt_moved(Some(1), Some(2)));
    assert!(!rtt_moved(Some(15), Some(19)));
    assert!(rtt_moved(Some(15), Some(20)));
    assert!(!rtt_moved(Some(100), Some(120)));
    assert!(rtt_moved(Some(100), Some(125)));
    assert!(rtt_moved(Some(140), Some(150)), "the colour changes");
    assert!(rtt_moved(None, Some(1)));
}

#[test]
fn the_switcher_lights_the_hosts_choice_and_scrolls_to_it() {
    let desktop = desktop();
    let row = Switcher::row(0).h;
    assert_eq!(Switcher::size(2, 1000).1, 2 * row + 2 * EDGE);
    assert_eq!(Switcher::size(40, 3 * row + 2 * EDGE).1, 3 * row + 2 * EDGE, "as many rows as fit");
    desktop.borrow_mut().switch = Some(1);
    let size = Switcher::size(2, 1000);
    let mut switcher = Switcher::new(desktop.clone());
    let mut canvas = open(&mut switcher, size);
    // A pixel of each row that only its light changes.
    let lit = |canvas: &Canvas, i: usize| {
        let r = Switcher::row(i);
        let at = ((r.y + 4) * size.0 + r.x + r.w - 10) as usize * 2;
        u16::from_le_bytes([canvas.raw()[at], canvas.raw()[at + 1]]) != theme::SHELL
    };
    assert_eq!((lit(&canvas, 0), lit(&canvas, 1)), (false, true));
    canvas.take();
    switcher.paint(&mut canvas);
    assert!(canvas.take().0.is_empty(), "nothing changed, nothing drawn");
    desktop.borrow_mut().switch = Some(0);
    switcher.paint(&mut canvas);
    assert_eq!((lit(&canvas, 0), lit(&canvas, 1)), (true, false));
    let fresh = open(&mut Switcher::new(desktop.clone()), size);
    assert!(canvas.raw() == fresh.raw());
    // Two windows and room for one; the choice past it scrolls into view.
    let mut switcher = Switcher::new(desktop.clone());
    desktop.borrow_mut().switch = Some(1);
    let canvas = open(&mut switcher, (size.0, row + 2 * EDGE));
    assert!(lit(&canvas, 0));
}

#[test]
fn hovering_repaints_only_the_buttons_it_leaves_and_enters() {
    let d = desktop();
    let mut bar = Taskbar::new(d.clone());
    let mut c = open(&mut bar, (900, Taskbar::height()));
    let plain = c.raw().to_vec();
    let _ = c.take();
    let at = bar.buttons()[0].1;
    bar.event(&Event::Move { x: at.x + 5, y: 9 }, &mut Context::default());
    bar.paint(&mut c);
    let (ops, _) = c.take();
    let bytes: usize = ops.iter().map(|op| rdproto::draw::size(op, rdproto::tile::PixelFormat::Rgb565)).sum();
    assert!((20..100).contains(&bytes), "{bytes}: {ops:?}");
    bar.event(&Event::Leave, &mut Context::default());
    bar.paint(&mut c);
    assert!(c.raw() == plain);
}
