// SPDX-License-Identifier: Apache-2.0
//! Linux UI (GTK 4): the connection dialog, the session window, their
//! dialogs, and the askpass mode.
mod advice;
mod canvas;
mod close;
mod connection_bar;
mod connection_dialog;
mod file_transfer;
mod credential;
mod error;
mod host_key;
mod keyboard;
mod progress;
mod session_window;
mod takeover;

use crate::connections::{self, Connection};
use crate::wake::Wake;
use gtk::{gio, glib, prelude::*};
use gtk4 as gtk;
use rdcore::{Session, State, Target};
use session_window::SessionWindow;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// The desktop's colours (`rdui::theme`), so the client and the desktop
/// match: the shell's slate for the banner and the connection bar, a pale
/// button row, and the accent for the default button.
const STYLE: &str = "
.rde-banner { background: #181c29; color: white; padding: 12px 16px; }
.rde-banner .rde-title { font-size: 20px; font-weight: bold; }
.rde-banner .rde-subtitle { color: #9caabd; }
.rde-buttons { background: #eff3f7; border-top: 1px solid #dee3e7; padding: 10px 16px; }
.rde-buttons button.suggested-action { background: #316def; color: white; }
.rde-buttons button.suggested-action:hover { background: #2155ce; }
.rde-group > label { font-weight: bold; }
.rde-note { color: #636d7b; font-size: 12px; }
.rde-viewport { background: black; }
.rde-status button { min-height: 0; padding: 0 6px; }
.rde-bar { background: #181c29; color: white; min-height: 24px; padding: 0 6px; }
.rde-bar button { color: white; background: none; border: none; box-shadow: none; min-height: 0; min-width: 0; padding: 2px 4px; }
.rde-bar button:hover { background: #394152; }
.rde-bar button:active, .rde-bar button:checked { background: #4a5368; }
";

type Sessions = Arc<Mutex<Arc<Session>>>;
type ControlThread = (JoinHandle<std::io::Result<()>>, Arc<Wake>);

struct Connecting {
    connection: Connection,
    target: Target,
    monitor: Option<gtk::gdk::Monitor>,
    session: Arc<Session>,
    progress: progress::Progress,
}

struct App {
    /// The ssh program, config, keymap and askpass; the rest is per connection.
    ssh: Target,
    notify: Arc<dyn Fn() + Send + Sync>,
    main_loop: glib::MainLoop,
    ui_wake: Arc<Wake>,
    control: RefCell<Option<(crate::control::Server, Arc<Wake>)>>,
    control_thread: RefCell<Option<ControlThread>>,
    /// Shared with the control thread from the first connection on.
    sessions: RefCell<Option<Sessions>>,
    recent: Option<PathBuf>,
    /// The connection dialog, if the user started with it; failures return to it.
    dialog: RefCell<Option<gtk::Window>>,
    connecting: RefCell<Option<Connecting>>,
    window: RefCell<Option<Rc<SessionWindow>>>,
    failure: RefCell<Option<String>>,
    quitting: Cell<bool>,
    /// Typed passwords, kept for the lanes' logins (lanes-v1).
    secrets: RefCell<Option<crate::secrets::Broker>>,
    /// Lane logins seen; a new one confirms what its dialog was answered.
    lane_logins: Cell<u32>,
}

fn init() -> Result<(), glib::BoolError> {
    glib::set_prgname(Some("rmde-client"));
    glib::set_application_name("RMDE");
    gtk::init()?;
    gtk::Window::set_default_icon_name("rmde-client");
    Ok(())
}

pub fn run(options: crate::cli::Options) -> Result<(), Box<dyn std::error::Error>> {
    init()?;
    let display = gtk::gdk::Display::default().ok_or("no display")?;
    let style = gtk::CssProvider::new();
    style.load_from_data(STYLE);
    gtk::style_context_add_provider_for_display(
        &display,
        &style,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let mut ssh = options.ssh;
    ssh.keyboard = keyboard::local(&display);
    ssh.askpass = Some(std::env::current_exe()?);
    let ui_wake = Arc::new(Wake::new()?);
    crate::termination::install(ui_wake.notify_fd())?;
    let mut control = None;
    if let Some(path) = &options.control_file {
        let wake = Arc::new(Wake::new()?);
        control = Some((crate::control::Server::create(path, wake.clone())?, wake));
    }
    let (ui, controller) = (ui_wake.clone(), control.as_ref().map(|(_, w)| w.clone()));
    let notify = Arc::new(move || {
        ui.notify();
        if let Some(controller) = &controller {
            controller.notify();
        }
    });
    let app = Rc::new(App {
        ssh,
        notify,
        main_loop: glib::MainLoop::new(None, false),
        ui_wake: ui_wake.clone(),
        control: RefCell::new(control),
        control_thread: RefCell::new(None),
        sessions: RefCell::new(None),
        recent: connections::path(),
        dialog: RefCell::new(None),
        connecting: RefCell::new(None),
        window: RefCell::new(None),
        failure: RefCell::new(None),
        quitting: Cell::new(false),
        secrets: RefCell::new(None),
        lane_logins: Cell::new(0),
    });
    let woken = app.clone();
    watch(&ui_wake, move || woken.wake())?;
    if options.connection.computer.is_empty() {
        app.show_dialog(options.connection);
    } else {
        app.connect(options.connection);
    }
    app.main_loop.run();
    // A signal or a control `close` ends without the advice.
    if !crate::termination::requested() {
        app.advise();
    }
    crate::termination::request();
    let result = app.control_thread.take().map(|(thread, wake)| {
        wake.notify();
        thread.join().expect("control thread")
    });
    // Without a connection, the server never moved to its thread; dropping
    // it removes the control file. (The dialogs' closures keep `app` alive.)
    drop(app.control.take());
    // Detach; the desktop and its programs keep running.
    if let Some(sessions) = app.sessions.take() {
        let session = sessions.lock().unwrap().clone();
        session.close();
    }
    result.transpose()?;
    match app.failure.take() {
        Some(failure) => Err(failure.into()),
        None => Ok(()),
    }
}

impl App {
    fn show_dialog(self: &Rc<Self>, defaults: Connection) {
        let logins = crate::login::Logins::load(
            self.recent.as_deref(),
            self.ssh.ssh_config.as_deref(),
            defaults,
        );
        let (this, quit) = (self.clone(), self.clone());
        let dialog = connection_dialog::show(
            logins,
            move |connection| {
                if let Some(dialog) = this.dialog.borrow().as_ref() {
                    dialog.set_visible(false);
                }
                this.connect(connection);
            },
            move || quit.quit(),
        );
        *self.dialog.borrow_mut() = Some(dialog);
    }

    /// Starts ssh and shows the progress dialog; `wake` opens the session
    /// window once WELCOME arrives.
    fn connect(self: &Rc<Self>, connection: Connection) {
        // Failed or cancelled logins must not supply answers to a new session.
        let secrets = crate::secrets::Broker::start()
            .inspect_err(|error| eprintln!("RMDE: passwords won't be remembered: {error}"))
            .ok();
        let askpass_env = secrets.as_ref().map(|b| b.env()).unwrap_or_default();
        *self.secrets.borrow_mut() = secrets;
        let monitor = session_window::monitor_for(self.dialog.borrow().as_ref());
        let desktop = session_window::desktop_size(&connection, monitor.as_ref());
        let target = connection.target(&self.ssh).and_then(|mut target| {
            target.desktop_size = Some(desktop);
            target.askpass_env = askpass_env;
            Session::connect(target.clone(), self.notify.clone())
                .map(|session| (target, session))
                .map_err(|e| e.to_string())
        });
        let (target, session) = match target {
            Ok((target, session)) => (target, Arc::new(session)),
            Err(error) => return self.failed(&connection, &error, ""),
        };
        self.publish(session.clone());
        let this = self.clone();
        let progress = progress::show(&connection.computer, move || this.cancel());
        *self.connecting.borrow_mut() = Some(Connecting {
            connection,
            target,
            monitor,
            session,
            progress,
        });
        // Process even an immediate disconnect inside the running GTK loop.
        self.ui_wake.notify();
    }

    /// Hands the session to the control channel, which starts serving
    /// with the first one.
    fn publish(&self, session: Arc<Session>) {
        if let Some(sessions) = self.sessions.borrow().as_ref() {
            *sessions.lock().unwrap() = session;
            (self.notify)();
            return;
        }
        let sessions = Arc::new(Mutex::new(session));
        *self.sessions.borrow_mut() = Some(sessions.clone());
        if let Some((server, wake)) = self.control.take() {
            let ui = self.ui_wake.clone();
            let thread = std::thread::spawn(move || {
                let result = server.run(&sessions, false);
                // A control `close` ends the GUI as well.
                crate::termination::request();
                ui.notify();
                result
            });
            *self.control_thread.borrow_mut() = Some((thread, wake));
        }
    }

    /// Runs on the main loop after core, control or signal wakes.
    fn wake(self: &Rc<Self>) {
        if crate::termination::requested() {
            self.quit();
            return;
        }
        let window = self.window.borrow().clone();
        if let Some(window) = window {
            self.confirm_lanes();
            return window.wake();
        }
        let status = match self.connecting.borrow().as_ref() {
            Some(connecting) => {
                let this = self.clone();
                show_connect_prompt(
                    &connecting.progress.window,
                    &connecting.connection,
                    &connecting.session,
                    move || this.cancel(),
                );
                connecting.session.status()
            }
            None => return,
        };
        // A generation means WELCOME arrived, even if the session already
        // closed again (a takeover): the window shows why.
        if status.generation == 0 && status.state != State::Closed {
            return;
        }
        let connecting = self.connecting.take().unwrap();
        connecting.progress.close();
        if status.generation == 0 {
            let log = connecting.session.ssh_log();
            return self.failed(&connecting.connection, &status.reason, &log);
        }
        if let Some(secrets) = self.secrets.borrow().as_ref() {
            secrets.confirm();
        }
        if let Some(path) = &self.recent {
            if let Err(error) = connections::remember(path, &connecting.connection) {
                eprintln!("RMDE: cannot save {}: {error}", path.display());
            }
        }
        let sessions = self.sessions.borrow().clone().expect("published");
        let window = SessionWindow::new(
            connecting.connection,
            connecting.target,
            sessions,
            self.notify.clone(),
            &self.main_loop,
            connecting.monitor,
        );
        *self.window.borrow_mut() = Some(window);
    }

    /// A lane logged in: an answer typed for it (a changed password) is
    /// kept, so the next lane doesn't ask again. Lanes log in one at a time.
    fn confirm_lanes(&self) {
        let Some(sessions) = self.sessions.borrow().clone() else {
            return;
        };
        let logins = sessions.lock().unwrap().lanes().logins;
        // A new session counts from zero again; only an increase confirms.
        if logins > self.lane_logins.replace(logins) {
            if let Some(secrets) = self.secrets.borrow().as_ref() {
                secrets.confirm();
            }
        }
    }

    fn cancel(self: &Rc<Self>) {
        let Some(connecting) = self.connecting.take() else {
            return;
        };
        connecting.progress.close();
        // ssh may take 2 s to stop; the UI doesn't wait.
        let session = connecting.session.clone();
        std::thread::spawn(move || session.close());
        self.back(None);
    }

    fn failed(self: &Rc<Self>, connection: &Connection, reason: &str, ssh_log: &str) {
        let (this, failure) = (
            self.clone(),
            format!("cannot connect to {}: {reason}", connection.host()),
        );
        error::show(connection.host(), reason, ssh_log, move || {
            this.back(Some(failure.clone()))
        });
    }

    /// Returns to the connection dialog, or ends when there is none.
    fn back(&self, failure: Option<String>) {
        match self.dialog.borrow().as_ref() {
            Some(dialog) => dialog.present(),
            None => {
                *self.failure.borrow_mut() = failure;
                self.quit();
            }
        }
    }

    /// After the user closed the session window: detaches, then suggests
    /// BBR when the host doesn't use it (job B1) and runs until OK.
    fn advise(self: &Rc<Self>) {
        // Without the window, wakes from the closing session do nothing.
        let Some(window) = self.window.take() else {
            return;
        };
        let Some(sessions) = self.sessions.borrow().clone() else {
            return;
        };
        let session = sessions.lock().unwrap().clone();
        if matches!(session.status().reason.as_str(), "user_disconnect" | "replaced_by_new_login") {
            return;
        }
        let (Some(congestion), Some(path)) = (session.tcp_congestion(), crate::bbr::path()) else {
            return;
        };
        let host = window.host().to_owned();
        if !crate::bbr::due(&path, &host, &congestion, crate::bbr::now()) {
            return;
        }
        session.close();
        let (main_loop, hidden) = (self.main_loop.clone(), host.clone());
        advice::show(&host, &congestion, move |hide| {
            if hide {
                if let Err(error) = crate::bbr::hide(&path, &hidden, crate::bbr::now()) {
                    eprintln!("RMDE: cannot save {}: {error}", path.display());
                }
            }
            main_loop.quit();
        });
        self.main_loop.run();
    }

    fn quit(&self) {
        if !self.quitting.replace(true) {
            self.main_loop.quit();
        }
    }
}

/// Runs `wake` on the main loop after each notify of `source`.
fn watch(source: &Arc<Wake>, wake: impl Fn() + 'static) -> std::io::Result<()> {
    let socket = gio::Socket::from_fd(source.reader()?).map_err(std::io::Error::other)?;
    let source = source.clone();
    let watch = gio::prelude::SocketExtManual::create_source(
        &socket,
        glib::IOCondition::IN,
        None::<&gio::Cancellable>,
        None,
        glib::Priority::DEFAULT,
        move |_, _| {
            source.drain();
            wake();
            glib::ControlFlow::Continue
        },
    );
    watch.attach(None);
    Ok(())
}

/// The askpass mode: one dialog for ssh's prompt; prints the answer.
pub fn askpass(prompt: &str) -> i32 {
    // A remembered answer needs no display.
    let host_key = host_key::matches(prompt);
    if !host_key {
        if let Some(text) = crate::secrets::recall(prompt) {
            println!("{text}");
            return 0;
        }
    }
    if let Err(error) = init() {
        eprintln!("RMDE: {error}");
        return 1;
    }
    let main_loop = glib::MainLoop::new(None, false);
    let result = Rc::new(RefCell::new(None));
    let (done, answer) = (main_loop.clone(), result.clone());
    let respond = move |text: Option<String>| {
        *answer.borrow_mut() = text;
        done.quit();
    };
    if host_key {
        host_key::show(prompt, respond);
    } else {
        credential::show(prompt, respond);
    }
    main_loop.run();
    match result.take() {
        Some(text) => {
            if !host_key {
                crate::secrets::remember(prompt, &text);
            }
            println!("{text}");
            0
        }
        None => 1,
    }
}

fn show_connect_prompt(
    parent: &gtk::Window,
    connection: &Connection,
    session: &Arc<Session>,
    cancel: impl Fn() + 'static,
) {
    let Some(request) = session.take_connect_prompt() else {
        return;
    };
    let prompt = connections::connect_prompt(request, &connection.address());
    let labels: Vec<_> = prompt.actions.iter().map(|s| format!("_{s}")).collect();
    let mut buttons: Vec<_> = labels.iter().map(String::as_str).collect();
    buttons.push("Cancel");
    let session = session.clone();
    dialog(Some(parent), Some(&prompt.title), &prompt.message, None,
        &buttons, buttons.len() - 1, move |answer| {
            if !connections::answer_prompt(request, &session, answer) {
                cancel();
            }
        },
    );
}

/// An mstsc-style message box: an optional bold heading, the text, an
/// optional widget below it, and right-aligned buttons. `respond` gets the
/// button's index, or None when the box is closed another way.
fn dialog(
    parent: Option<&gtk::Window>,
    heading: Option<&str>,
    text: &str,
    extra: Option<&gtk::Widget>,
    buttons: &[&str],
    default: usize,
    respond: impl Fn(Option<usize>) + 'static,
) {
    let window = gtk::Window::builder()
        .title("RMDE")
        .modal(parent.is_some())
        .destroy_with_parent(true)
        .resizable(false)
        .build();
    window.set_transient_for(parent);
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(10)
        .margin_top(16)
        .margin_bottom(16)
        .margin_start(16)
        .margin_end(16)
        .width_request(388) // 420 px including margins
        .build();
    let label = |markup: String| {
        let label = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .width_chars(52)
            .max_width_chars(52)
            .build();
        label.set_markup(&markup);
        content.append(&label);
    };
    if let Some(heading) = heading {
        label(format!("<b>{}</b>", glib::markup_escape_text(heading)));
    }
    label(glib::markup_escape_text(text).into());
    if let Some(extra) = extra {
        content.append(extra);
    }
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_halign(gtk::Align::End);
    row.set_margin_top(8);
    let respond = Rc::new(respond);
    let answered = Rc::new(Cell::new(false));
    let mut focus = None;
    for (index, name) in buttons.iter().enumerate() {
        let button = gtk::Button::with_mnemonic(name);
        button.set_size_request(88, -1);
        if index == default {
            button.add_css_class("suggested-action");
            window.set_default_widget(Some(&button));
            focus = Some(button.clone().upcast::<gtk::Widget>());
        }
        let (respond, answered, window) = (respond.clone(), answered.clone(), window.clone());
        button.connect_clicked(move |_| {
            answered.set(true);
            window.close();
            respond(Some(index));
        });
        row.append(&button);
    }
    content.append(&row);
    window.set_child(Some(&content));
    window.connect_close_request(move |_| {
        if !answered.replace(true) {
            respond(None);
        }
        glib::Propagation::Proceed
    });
    let escape = gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Escape"),
        Some(gtk::NamedAction::new("window.close")),
    );
    let shortcuts = gtk::ShortcutController::new();
    shortcuts.add_shortcut(escape);
    window.add_controller(shortcuts);
    // Text fields take the focus; otherwise the default button does.
    let field = extra.filter(|w| w.is::<gtk::Editable>()).cloned();
    GtkWindowExt::set_focus(&window, field.or(focus).as_ref());
    window.present();
}
