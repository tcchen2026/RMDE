// SPDX-License-Identifier: Apache-2.0
use super::*;
use rdui::Mods;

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
    let mut c = Canvas::new(w, h);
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
    bar.event(&Event::Down { x, y, button, clicks: 1 }, &mut Context::default());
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
    let mut menu = WindowMenu::new(d.clone(), 1).unwrap();
    let size = menu.size();
    open(&mut menu, size);
    for k in [Key::Down, Key::Down, Key::Down, Key::Enter] {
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
    let mut menu = StartMenu::new(d.clone());
    open(&mut menu, StartMenu::size());
    let off = menu.log_off();
    let mut cx = Context::default();
    menu.event(&Event::Down { x: off.x + 4, y: off.y + 4, button: Button::Left, clicks: 1 }, &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::LogOff]);
    let other = menu.disconnect();
    assert_eq!((off.x + off.w, off.y), (other.x, other.y));
    let mut cx = Context::default();
    menu.event(&Event::Down { x: other.x + 4, y: other.y + 4, button: Button::Left, clicks: 1 }, &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Disconnect]);
    let mut cx = Context::default();
    menu.event(&Event::Focus(false), &mut cx);
    assert!(cx.close);
    menu.paint(&mut c);
}

#[test]
fn an_apps_right_click_menu_in_start_opens_or_pins_it() {
    let d = desktop();
    let mut menu = StartMenu::new(d.clone());
    let mut c = open(&mut menu, StartMenu::size());
    let row = menu.apps.rect;
    let (x, y) = (row.x + 8, row.y + 4);
    let right = Event::Down { x, y, button: Button::Right, clicks: 1 };
    let mut cx = Context::default();
    menu.event(&right, &mut cx);
    assert!(menu.menu.is_some() && !cx.close, "a right click opens a menu, not the app");
    assert!(d.borrow().actions.is_empty());
    let id = menu.shown[0].clone();
    // Open, a rule, Pin to taskbar: Up from the end pins, and Start stays.
    for k in [Key::Up, Key::Enter] {
        menu.event(&key(k), &mut cx);
    }
    assert!(menu.menu.is_none() && !cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Pin(id.clone(), true)]);
    menu.paint(&mut c);
    d.borrow_mut().pinned.push(id.clone());
    menu.event(&right, &mut cx);
    assert_eq!(menu.menu.as_ref().unwrap().1, id);
    menu.paint(&mut c);
    menu.event(&key(Key::Escape), &mut cx);
    assert!(menu.menu.is_none() && !cx.close, "Escape closes only the menu");
    menu.event(&right, &mut cx);
    menu.event(&key(Key::Down), &mut cx);
    menu.event(&key(Key::Enter), &mut cx);
    assert!(cx.close);
    assert_eq!(d.borrow_mut().actions.drain(..).collect::<Vec<_>>(), [ShellAction::Launch(id)]);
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
    let row = cell().1 + 2 * PAD;
    assert_eq!(Switcher::size(2, 1000).1, 2 * row + 4 * PAD);
    assert_eq!(Switcher::size(40, 3 * row + 4 * PAD).1, 3 * row + 4 * PAD, "as many rows as fit");
    desktop.borrow_mut().switch = Some(1);
    let size = Switcher::size(2, 1000);
    let mut switcher = Switcher::new(desktop.clone());
    let mut canvas = open(&mut switcher, size);
    let lit = |canvas: &Canvas, row_index: i32| {
        let at = ((2 * PAD + row_index * row + 1) * size.0 + 2 * PAD + 4) as usize * 2;
        u16::from_le_bytes([canvas.raw()[at], canvas.raw()[at + 1]])
    };
    assert_eq!((lit(&canvas, 0), lit(&canvas, 1)), (theme::SHELL, theme::SHELL_LIT));
    canvas.take();
    switcher.paint(&mut canvas);
    assert!(canvas.take().0.is_empty(), "nothing changed, nothing drawn");
    desktop.borrow_mut().switch = Some(0);
    switcher.paint(&mut canvas);
    assert_eq!((lit(&canvas, 0), lit(&canvas, 1)), (theme::SHELL_LIT, theme::SHELL));
    // Two rows for two windows; the choice past them scrolls into view.
    let small = (size.0, row + 4 * PAD);
    let mut switcher = Switcher::new(desktop.clone());
    desktop.borrow_mut().switch = Some(1);
    let canvas = open(&mut switcher, small);
    let at = ((2 * PAD + 1) * small.0 + 2 * PAD + 4) as usize * 2;
    assert_eq!(u16::from_le_bytes([canvas.raw()[at], canvas.raw()[at + 1]]), theme::SHELL_LIT);
}
