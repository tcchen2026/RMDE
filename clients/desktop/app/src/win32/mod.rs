// SPDX-License-Identifier: Apache-2.0
//! Windows UI (Win32): the connection dialog, the session window, their
//! dialogs, and the askpass mode, in the GTK client's flow.
//! `clients/desktop/docs/ARCHITECTURE.md`, "Windows UI", has the design.
mod connection_bar;
mod connection_dialog;
mod file_transfer;
mod dialog;
mod session_window;
mod ui;

use crate::connections::{self, Connection};
use crate::wake::Wake;
use rdcore::{Session, State, Target};
use session_window::SessionWindow;
use std::cell::{Cell, RefCell};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use windows::Win32::Foundation::{HWND, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{WaitForSingleObject, CREATE_NO_WINDOW, INFINITE};
use windows::Win32::UI::Controls::{
    InitCommonControlsEx, ICC_PROGRESS_CLASS, ICC_STANDARD_CLASSES, ICC_TAB_CLASSES, INITCOMMONCONTROLSEX,
};
use windows::Win32::UI::WindowsAndMessaging::*;

type Sessions = Arc<Mutex<Arc<Session>>>;
type ControlThread = (JoinHandle<std::io::Result<()>>, Arc<Wake>);

struct Connecting {
    connection: Connection,
    target: Target,
    size: (i32, i32),
    session: Arc<Session>,
    progress: dialog::Dialog,
}

struct App {
    /// The ssh program, config, keymap and askpass; the rest is per connection.
    ssh: Target,
    notify: Arc<dyn Fn() + Send + Sync>,
    ui_wake: Arc<Wake>,
    control: RefCell<Option<(crate::control::Server, Arc<Wake>)>>,
    control_thread: RefCell<Option<ControlThread>>,
    /// Shared with the control thread from the first connection on.
    sessions: RefCell<Option<Sessions>>,
    recent: Option<PathBuf>,
    /// The connection dialog, if the user started with it; failures return to it.
    dialog: Cell<Option<HWND>>,
    connecting: RefCell<Option<Connecting>>,
    window: RefCell<Option<Rc<SessionWindow>>>,
    failure: RefCell<Option<String>>,
    quitting: Cell<bool>,
    /// Typed passwords, kept for the lanes' logins (lanes-v1).
    secrets: RefCell<Option<crate::secrets::Broker>>,
    /// Lane logins seen; a new one confirms what its dialog was answered.
    lane_logins: Cell<u32>,
}

thread_local! {
    /// The wake event and its handler, for `poll_wake`.
    static WAKE: RefCell<Option<(Arc<Wake>, Rc<dyn Fn()>)>> = const { RefCell::new(None) };
}

pub fn run(options: crate::cli::Options) -> Result<(), Box<dyn std::error::Error>> {
    let controls = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_STANDARD_CLASSES | ICC_TAB_CLASSES | ICC_PROGRESS_CLASS,
    };
    unsafe {
        let _ = InitCommonControlsEx(&controls);
    }
    let mut ssh = options.ssh;
    ssh.keyboard = crate::windows_keys::local();
    ssh.askpass = Some(std::env::current_exe()?);
    let ui_wake = Arc::new(Wake::new()?);
    crate::termination::install(ui_wake.handle())?;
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
        ui_wake: ui_wake.clone(),
        control: RefCell::new(control),
        control_thread: RefCell::new(None),
        sessions: RefCell::new(None),
        recent: connections::path(),
        dialog: Cell::new(None),
        connecting: RefCell::new(None),
        window: RefCell::new(None),
        failure: RefCell::new(None),
        quitting: Cell::new(false),
        secrets: RefCell::new(None),
        lane_logins: Cell::new(0),
    });
    let woken = app.clone();
    WAKE.set(Some((ui_wake.clone(), Rc::new(move || woken.wake()))));
    app.begin(options.connection);
    message_loop(&ui_wake);
    // A signal or a control `close` ends without the advice.
    if !crate::termination::requested() {
        app.advise();
    }
    WAKE.set(None);
    crate::termination::request();
    let result = app.control_thread.take().map(|(thread, wake)| {
        wake.notify();
        thread.join().expect("control thread")
    });
    // Without a connection, the server never moved to its thread; dropping
    // it removes the control file.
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
    fn begin(self: &Rc<Self>, connection: Connection) {
        if crate::windows_platform::missing_system_ssh(&self.ssh.ssh_program) {
            let this = self.clone();
            dialog::missing_ssh(move |retry| {
                if retry {
                    this.begin(connection.clone());
                } else {
                    this.back(Some(crate::windows_platform::MISSING_SSH.into()));
                }
            });
        } else if connection.computer.is_empty() {
            self.show_dialog(connection);
        } else {
            self.connect(connection);
        }
    }

    fn show_dialog(self: &Rc<Self>, defaults: Connection) {
        let logins = crate::login::Logins::load(self.recent.as_deref(), self.ssh.ssh_config.as_deref(), defaults);
        let (this, quit) = (self.clone(), self.clone());
        let dialog = connection_dialog::show(
            logins,
            move |connection| {
                if let Some(dialog) = this.dialog.get() {
                    ui::show(dialog, false);
                }
                this.begin(connection);
            },
            move || quit.quit(),
        );
        self.dialog.set(Some(dialog));
    }

    /// Starts ssh and shows the progress dialog; `wake` opens the session
    /// window once WELCOME arrives.
    fn connect(self: &Rc<Self>, connection: Connection) {
        // Failed or cancelled logins must not supply answers to a new session.
        let secrets = crate::secrets::Broker::start()
            .inspect_err(|error| eprintln!("rdeclient: passwords won't be remembered: {error}"))
            .ok();
        let askpass_env = secrets.as_ref().map(|b| b.env()).unwrap_or_default();
        *self.secrets.borrow_mut() = secrets;
        let (size, desktop) = session_window::initial_size(&connection);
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
        let progress = dialog::progress(&connection.computer, move || this.cancel());
        *self.connecting.borrow_mut() = Some(Connecting { connection, target, size, session, progress });
        self.wake();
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

    /// Runs on the UI thread after core, control or signal wakes.
    fn wake(self: &Rc<Self>) {
        if crate::termination::requested() {
            if let Some(window) = self.window.borrow().clone() {
                window.quit();
            }
            return self.quit();
        }
        let window = self.window.borrow().clone();
        if let Some(window) = window {
            self.confirm_lanes();
            return window.wake();
        }
        let status = match self.connecting.borrow().as_ref() {
            Some(connecting) => {
                let this = self.clone();
                dialog::show_connect_prompt(connecting.progress.hwnd(), &connecting.connection,
                    &connecting.session, move || this.cancel());
                connecting.session.status()
            }
            None => return,
        };
        // A generation means WELCOME arrived, even if the session already
        // closed again (a takeover): the window shows why.
        if status.generation == 0 && status.state != State::Closed {
            return;
        }
        // The next window opens before the progress box closes, so Windows
        // doesn't give the foreground to another program in between.
        let connecting = self.connecting.take().unwrap();
        if status.generation == 0 {
            let log = connecting.session.ssh_log();
            self.failed(&connecting.connection, &status.reason, &log);
            return connecting.progress.close();
        }
        if let Some(secrets) = self.secrets.borrow().as_ref() {
            secrets.confirm();
        }
        if let Some(path) = &self.recent {
            if let Err(error) = connections::remember(path, &connecting.connection) {
                eprintln!("rdeclient: cannot save {}: {error}", path.display());
            }
        }
        let sessions = self.sessions.borrow().clone().expect("published");
        let window = SessionWindow::new(
            connecting.connection,
            connecting.target,
            sessions,
            self.notify.clone(),
            connecting.size,
        );
        *self.window.borrow_mut() = Some(window);
        connecting.progress.close();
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
        let (this, failure) = (self.clone(), format!("cannot connect to {}: {reason}", connection.host()));
        // A refused login may be a password this ssh couldn't ask for.
        let old = ssh_log.contains("Permission denied").then(|| old_ssh(&self.ssh.ssh_program)).flatten();
        dialog::error(connection.host(), reason, ssh_log, old.as_deref(), move || {
            this.back(Some(failure.clone()))
        });
    }

    /// Returns to the connection dialog, or ends when there is none.
    fn back(&self, failure: Option<String>) {
        match self.dialog.get() {
            Some(dialog) => unsafe {
                ui::show(dialog, true);
                let _ = SetForegroundWindow(dialog);
            },
            None => {
                *self.failure.borrow_mut() = failure;
                self.quit();
            }
        }
    }

    /// After the user closed the session window: detaches, then suggests
    /// BBR when the host doesn't use it (job B1) and runs until OK.
    fn advise(self: &Rc<Self>) {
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
        // ssh may take 2 s to stop; meanwhile Windows would give the
        // focus to another program, and the advice would open behind it.
        std::thread::spawn(move || session.close());
        let hidden = host.clone();
        dialog::advice(&host, &congestion, move |hide| {
            if hide {
                if let Err(error) = crate::bbr::hide(&path, &hidden, crate::bbr::now()) {
                    eprintln!("rdeclient: cannot save {}: {error}", path.display());
                }
            }
            unsafe { PostQuitMessage(0) };
        });
        message_loop(&self.ui_wake);
    }

    fn quit(&self) {
        if !self.quitting.replace(true) {
            unsafe { PostQuitMessage(0) };
        }
    }
}

/// The version of an OpenSSH older than 8.6, which can't ask for
/// passwords without a console. `ssh -V` prints it on stderr, as
/// "OpenSSH_for_Windows_8.1p1, LibreSSL 3.0.2".
fn old_ssh(program: &Path) -> Option<String> {
    let output = std::process::Command::new(program)
        .arg("-V")
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    let version = text.split([',', ' ']).next()?.trim();
    let (major, rest) = version.rsplit('_').next()?.split_once('.')?;
    let minor: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let (major, minor): (u32, u32) = (major.parse().ok()?, minor.parse().ok()?);
    ((major, minor) < (8, 6)).then(|| version.to_owned())
}

/// Runs messages until WM_QUIT, and the wake handler after each wake.
fn message_loop(wake: &Wake) {
    let mut msg = MSG::default();
    loop {
        let event = unsafe {
            MsgWaitForMultipleObjectsEx(Some(&[wake.handle()]), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if event == WAIT_OBJECT_0 {
            poll_wake();
        }
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == WM_QUIT {
                return;
            }
            // Tab, Enter and Escape work in every dialog-class window.
            let root = unsafe { GetAncestor(msg.hwnd, GA_ROOT) };
            if !root.is_invalid() && is_dialog(root) && unsafe { IsDialogMessageW(root, &msg) }.as_bool() {
                continue;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Runs the wake handler if the event is set. The loop above calls it,
/// and the session window's timer inside Windows' own modal loops
/// (moving, sizing, the window menu), which don't return to it.
fn poll_wake() {
    let Some((wake, on_wake)) = WAKE.with_borrow(|w| w.clone()) else {
        return;
    };
    if unsafe { WaitForSingleObject(wake.handle(), 0) } == WAIT_OBJECT_0 {
        // Drained before the state is read, so a later notify is never lost.
        wake.drain();
        on_wake();
    }
}

fn is_dialog(hwnd: HWND) -> bool {
    let mut class = [0u16; 8];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    String::from_utf16_lossy(&class[..n]) == "#32770"
}

/// The askpass mode: one dialog for ssh's prompt; prints the answer.
pub fn askpass(prompt: &str) -> i32 {
    // A remembered answer needs no dialog.
    let host_key = dialog::is_host_key(prompt);
    if !host_key {
        if let Some(text) = crate::secrets::recall(prompt) {
            println!("{text}");
            return 0;
        }
    }
    let controls = INITCOMMONCONTROLSEX {
        dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
        dwICC: ICC_STANDARD_CLASSES,
    };
    unsafe {
        let _ = InitCommonControlsEx(&controls);
    }
    let Ok(wake) = Wake::new() else {
        return 1;
    };
    let result = Rc::new(RefCell::new(None));
    let answer = result.clone();
    let respond = move |text: Option<String>| {
        *answer.borrow_mut() = text;
        unsafe { PostQuitMessage(0) };
    };
    if host_key {
        dialog::host_key(prompt, respond);
    } else {
        dialog::credential(prompt, respond);
    }
    message_loop(&wake);
    // The user just typed here; the client may take the foreground next.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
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
