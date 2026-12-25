// SPDX-License-Identifier: Apache-2.0
use crate::{
    config::Config,
    lifecycle::{self, Identity, Result},
};
use rustix::process::{Pid, Signal};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::{fs::MetadataExt, net::UnixStream, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub struct Notice {
    pub level: String,
    pub text: String,
    pub app: Option<String>,
}

impl Notice {
    pub fn new(level: &str, text: &str, app: Option<&str>) -> Self {
        use crate::shell_catalog::capped;
        Self { level: level.into(), text: capped(text, 4096).into(),
            app: app.filter(|name| !name.is_empty()).map(|name| capped(name, 128).into()) }
    }

    pub fn display_text(&self) -> String {
        match &self.app {
            Some(app) => format!("{app}: {}", self.text),
            None => self.text.clone(),
        }
    }
}

pub struct Apps {
    runtime: PathBuf,
    home: PathBuf,
    x11: Option<(String, PathBuf)>,
    isolated: bool,
    schemas: Option<PathBuf>,
    log: File,
    log_needs_open: bool,
    log_input: UnixStream,
    log_output: UnixStream,
    log_error_at: Option<Instant>,
    pub bus: Option<u32>,
    bus_started: Option<Instant>,
    bus_retry: Option<Instant>,
    bus_failures: u8,
    pub launched: BTreeSet<u32>,
    pub exits: VecDeque<Value>,
    pub notices: VecDeque<Notice>,
    window_owners: BTreeMap<u32, (u64, String)>,
    force_quits: ForceQuits,
}

impl Apps {
    pub fn new(runtime: &Path, user: &Identity, config: &Config, isolated: bool, x11: Option<(String, PathBuf)>) -> Result<Self> {
        // Adopt double-forked helpers so stop can reap them as well.
        if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        for name in ["xdg", "defaults", "share"] {
            lifecycle::directory(&runtime.join(name), user.uid, true)?;
        }
        let home = if isolated {
            let home = runtime.join("home");
            lifecycle::directory(&home, user.uid, true)?;
            home
        } else {
            user.home.clone()
        };
        let (log_input, log_output) = UnixStream::pair()?;
        log_input.set_nonblocking(true)?;
        let mut apps = Self {
            runtime: runtime.to_owned(),
            home,
            x11,
            isolated,
            schemas: None,
            log: lifecycle::private_file(&runtime.join("apps.log"), true)?,
            log_needs_open: false,
            log_input,
            log_output,
            log_error_at: None,
            bus: None,
            bus_started: None,
            bus_retry: None,
            bus_failures: 0,
            launched: BTreeSet::new(),
            exits: VecDeque::new(),
            notices: VecDeque::new(),
            window_owners: BTreeMap::new(),
            force_quits: BTreeMap::new(),
        };
        apps.defaults(config)?;
        apps.start_bus(user);
        Ok(apps)
    }
    pub fn note(&mut self, text: &str) {
        if let Err(error) = self.write_log(format!("{text}\n").as_bytes()) {
            self.log_error(error.as_ref());
        }
    }
    pub fn notice(&mut self, level: &str, text: &str, app: Option<&str>) {
        self.note(text);
        self.queue_notice(Notice::new(level, text, app));
    }
    pub fn queue_notice(&mut self, notice: Notice) {
        if self.notices.len() == 20 { self.notices.pop_front(); }
        self.notices.push_back(notice);
    }
    fn log_error(&mut self, error: &dyn std::error::Error) {
        let now = Instant::now();
        if self
            .log_error_at
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1))
        {
            eprintln!("apps.log: {error}");
            self.log_error_at = Some(now);
        }
    }
    fn write_log(&mut self, mut bytes: &[u8]) -> Result<()> {
        const LIMIT: u64 = 1024 * 1024;
        while !bytes.is_empty() {
            if self.log.metadata()?.nlink() == 0 {
                self.log_needs_open = true;
            }
            if self.log_needs_open {
                self.log = lifecycle::private_file(&self.runtime.join("apps.log"), true)?;
                self.log_needs_open = false;
            }
            let size = self.log.metadata()?.len();
            if size >= LIMIT {
                fs::rename(
                    self.runtime.join("apps.log"),
                    self.runtime.join("apps.log.1"),
                )?;
                self.log_needs_open = true;
                continue;
            }
            let n = bytes.len().min((LIMIT - size) as usize);
            self.log.write_all(&bytes[..n])?;
            bytes = &bytes[n..];
        }
        Ok(())
    }
    pub fn log_fd(&self) -> BorrowedFd<'_> {
        self.log_input.as_fd()
    }
    pub fn drain_log(&mut self) {
        let mut bytes = [0; 8192];
        // Bound each event so a noisy app cannot starve input or management.
        for _ in 0..8 {
            match self.log_input.read(&mut bytes) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(error) = self.write_log(&bytes[..n]) {
                        self.log_error(error.as_ref());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.log_error(&e);
                    break;
                }
            }
        }
    }
    fn defaults(&mut self, config: &Config) -> Result<()> {
        self.text_defaults(config.text_antialias)?;
        // KDE apps take the scheme from kdeglobals; the named copy lets
        // their colour scheme menus show it.
        let colors = kde_colors();
        fs::write(self.runtime.join("defaults/kdeglobals"), &colors)?;
        let schemes = self.runtime.join("share/color-schemes");
        fs::create_dir_all(&schemes)?;
        fs::write(schemes.join("RMDE.colors"), colors)?;
        let theme = self.runtime.join("share/themes/RMDE");
        for (name, bytes) in THEME {
            let path = theme.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, bytes)?;
        }
        Ok(())
    }
    /// Existing apps retain their loaded GSettings schemas.
    pub fn text_defaults(&mut self, enabled: bool) -> Result<()> {
        for version in ["gtk-3.0", "gtk-4.0"] {
            let dir = self.runtime.join("defaults").join(version);
            fs::create_dir_all(&dir)?;
            let mut text =
                "[Settings]\ngtk-cursor-blink=false\ngtk-enable-animations=false\n".to_owned();
            if version == "gtk-3.0" {
                text.push_str("gtk-theme-name=RMDE\n");
            }
            if version == "gtk-4.0" && !enabled {
                text.push_str("gtk-font-rendering=manual\n");
            }
            text.push_str(&format!("gtk-xft-antialias={}\n", u8::from(enabled)));
            fs::write(dir.join("settings.ini"), text)?;
        }
        crate::fonts::configure(&self.home, &self.runtime, enabled)?;
        match gsettings_defaults(&self.runtime, enabled) {
            Ok(path) => self.schemas = Some(path),
            Err(error) => {
                self.schemas = None;
                self.note(&format!("GSettings defaults skipped: {error}"));
            }
        }
        Ok(())
    }
    fn command(&self, argv: &[String], user: &Identity) -> Result<Command> {
        let mut command = Command::new(&argv[0]);
        command.args(&argv[1..]);
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"SSH_")
                || [
                    "LD_PRELOAD",
                    "LD_LIBRARY_PATH",
                    "DISPLAY",
                    "DBUS_SESSION_BUS_ADDRESS",
                    "WAYLAND_SOCKET",
                    "XAUTHORITY",
                ]
                .iter()
                .any(|s| key == OsStr::new(s))
            {
                command.env_remove(key);
            }
        }
        command
            .env("HOME", &self.home)
            .env("USER", &user.name)
            .env("LOGNAME", &user.name)
            .env("XDG_RUNTIME_DIR", self.runtime.join("xdg"))
            .env_remove("XDG_CACHE_HOME")
            // The SSH login may be a tty. Applications use the desktop's
            // session type to choose their own Wayland or Xwayland backend.
            .env("XDG_SESSION_TYPE", "wayland")
            .env("WAYLAND_DISPLAY", "wayland-0")
            // GTK applications can restrict their allowed backends to X11.
            // Prefer Wayland while leaving the private X display available.
            .env("GDK_BACKEND", if self.x11.is_some() { "wayland,x11" } else { "wayland" })
            .env("QT_QPA_PLATFORM", "wayland")
            .env("MOZ_ENABLE_WAYLAND", "1")
            // Firefox draws its tabs in a title bar of its own, whose border
            // falls outside the window and is lost. With "none" it draws no
            // title bar or buttons, and GTK asks the host for the frame
            // every window has (W8); "system" still put a close button in
            // the tab strip.
            .env(
                "MOZ_GTK_TITLEBAR_DECORATION",
                std::env::var_os("MOZ_GTK_TITLEBAR_DECORATION").unwrap_or_else(|| "none".into()),
            )
            .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("QT_QUICK_BACKEND", "software")
            // GTK 3 on Wayland takes its theme from GSettings, where the
            // user's local desktop chose one; the RMDE theme applies
            // unless the user's environment names another.
            .env("GTK_THEME", std::env::var_os("GTK_THEME").unwrap_or_else(|| "RMDE".into()))
            // GTK selects text-input-v3 on Wayland and a compatible module on X11.
            .env_remove("GTK_IM_MODULE")
            // Qt 6.7+ speaks text-input-v3; Qt 5's qtwayland composes instead.
            .env("QT_IM_MODULE", "compose")
            .env("QT_IM_MODULES", "wayland;compose")
            .env("XMODIFIERS", "@im=none")
            .env("GTK_OVERLAY_SCROLLING", "0")
            .env("NO_AT_BRIDGE", "1")
            .env("LMS_GTK_SECONDS", "0")
            .env("LMS_GTK_METRICS", self.runtime.join("gtk-metrics.json"))
            .env(
                "XDG_CONFIG_DIRS",
                format!(
                    "{}:{}",
                    self.runtime.join("defaults").display(),
                    std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into())
                ),
            )
            .env(
                "XDG_DATA_DIRS",
                format!(
                    "{}:/usr/local/share:/usr/share",
                    self.runtime.join("share").display()
                ),
            )
            .stdin(Stdio::null())
            .stdout(OwnedFd::from(self.log_output.try_clone()?))
            .stderr(OwnedFd::from(self.log_output.try_clone()?));
        if self.isolated {
            for name in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
                command.env_remove(name);
            }
        }
        if let Some((display, authority)) = &self.x11 {
            command.env("DISPLAY", display).env("XAUTHORITY", authority);
        }
        if let Some(schemas) = &self.schemas {
            command.env("GSETTINGS_SCHEMA_DIR", schemas);
        }
        let parent = std::process::id();
        // Only async-signal-safe syscalls execute between fork and exec.
        unsafe {
            command.pre_exec(move || {
                let mut mask = std::mem::zeroed::<libc::sigset_t>();
                libc::sigemptyset(&mut mask);
                if libc::sigprocmask(libc::SIG_SETMASK, &mask, std::ptr::null_mut()) != 0
                    || libc::setsid() < 0
                    || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0
                {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() as u32 != parent {
                    return Err(io::Error::other("daemon exited before app exec"));
                }
                let mut limit = std::mem::zeroed::<libc::rlimit>();
                if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                limit.rlim_cur = limit.rlim_max.min(1024);
                if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(command)
    }
    pub fn xwayland_command(&self, path: &Path, user: &Identity) -> Result<Command> {
        self.command(&[path.to_str().ok_or("invalid Xwayland path")?.into()], user)
    }
    pub fn bus_deadline(&self) -> Option<Instant> {
        self.bus_retry
    }
    fn bus_failed(&mut self, now: Instant) {
        if self
            .bus_started
            .is_some_and(|at| now.duration_since(at) >= Duration::from_secs(10))
        {
            self.bus_failures = 0;
        }
        self.bus_failures += 1;
        self.bus_retry = if self.bus_failures < 3 {
            Some(
                self.bus_started
                    .map_or(now, |at| at + Duration::from_secs(10))
                    .max(now),
            )
        } else {
            self.note("D-Bus disabled after three consecutive failures");
            None
        };
    }
    pub fn start_bus(&mut self, user: &Identity) {
        self.bus_retry = None;
        if !Path::new("/usr/bin/dbus-daemon").is_file() {
            self.note("D-Bus unavailable; continuing without a session bus");
            return;
        }
        self.bus_started = Some(Instant::now());
        if let Err(error) = self.spawn_bus(user) {
            self.note(&format!("D-Bus could not start: {error}"));
            self.bus_failed(Instant::now());
        }
    }
    fn spawn_bus(&mut self, user: &Identity) -> Result<()> {
        let socket = self.runtime.join("xdg/bus");
        if socket.exists() {
            fs::remove_file(&socket)?;
        }
        let argv = vec![
            "/usr/bin/dbus-daemon".into(),
            "--session".into(),
            "--nofork".into(),
            "--nopidfile".into(),
            format!("--address=unix:path={}", socket.display()),
        ];
        let child = self.command(&argv, user)?.spawn()?;
        self.bus = Some(child.id());
        self.note(&format!("D-Bus started: {}", child.id()));
        Ok(())
    }
    /// Starts the configured apps; returns the built-in ones, which the
    /// compositor starts.
    pub fn launch(&mut self, user: &Identity, config: &Config) -> Vec<Vec<String>> {
        let (builtins, apps): (Vec<_>, Vec<_>) = config
            .applications()
            .into_iter()
            .partition(|argv| argv[0].starts_with(crate::builtin::PREFIX));
        for argv in apps {
            self.spawn(argv, user, config);
        }
        builtins
    }
    /// Starts one app with the session's environment.
    pub fn spawn(&mut self, argv: Vec<String>, user: &Identity, config: &Config) {
        self.spawn_in(argv, user, config, None);
    }
    pub fn spawn_in(&mut self, mut argv: Vec<String>, user: &Identity, config: &Config, directory: Option<&Path>) {
        browser_defaults(&mut argv);
        let mut command = match self.app_command(&argv, user, config) {
            Ok(command) => command,
            Err(error) => {
                self.notice("error", &format!("App could not start: {:?}: {error}", argv), argv.first().map(String::as_str));
                return;
            }
        };
        if let Some(directory) = directory { command.current_dir(directory); }
        match command.spawn() {
            Ok(child) => {
                self.launched.insert(child.id());
                self.note(&format!("app started: {} {:?}", child.id(), argv));
            }
            Err(error) => self.notice("error", &format!("App could not start: {:?}: {error}", argv), argv.first().map(String::as_str)),
        }
    }
    fn app_command(&self, argv: &[String], user: &Identity, _config: &Config) -> Result<Command> {
        let mut command = self.command(argv, user)?;
        if self.bus.is_some() {
            command.env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", self.runtime.join("xdg/bus").display()),
            );
        }
        command.env("FONTCONFIG_FILE", self.runtime.join("fonts.conf"));
        Ok(command)
    }
    /// The complete environment apps get, for the built-in terminal's shell.
    pub fn environment(&self, user: &Identity, config: &Config) -> Result<Vec<(OsString, OsString)>> {
        let command = self.app_command(&["sh".into()], user, config)?;
        let mut env: BTreeMap<OsString, OsString> = std::env::vars_os().collect();
        for (key, value) in command.get_envs() {
            match value {
                Some(value) => env.insert(key.into(), value.into()),
                None => env.remove(key),
            };
        }
        Ok(env.into_iter().collect())
    }
    pub fn home(&self) -> &Path {
        &self.home
    }
    pub fn track_windows(&mut self, windows: &[crate::window::Window]) {
        self.force_quits.retain(|pid, (stamp, _)| process(*pid).is_some_and(|p| p.0 == *stamp));
        self.window_owners.retain(|pid, (stamp, _)| {
            windows.iter().any(|w| w.pid == Some(*pid))
                || process(*pid).is_some_and(|p| p.0 == *stamp)
        });
        for w in windows {
            let Some(pid) = w.pid else { continue };
            let Some(stamp) = self
                .window_owners
                .get(&pid)
                .map(|p| p.0)
                .or_else(|| process(pid).map(|p| p.0))
            else {
                continue;
            };
            let name = if w.app_id.is_empty() {
                &w.title
            } else {
                &w.app_id
            };
            self.window_owners
                .insert(pid, (stamp, lifecycle::label(name, 256).into()));
        }
    }
    pub fn reap(&mut self) -> Vec<(u32, bool)> {
        let mut exited = vec![];
        loop {
            let mut status = 0;
            let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
            if pid <= 0 {
                break;
            }
            self.launched.remove(&(pid as u32));
            exited.push((pid as u32, libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0));
            let forced = self.force_quits.remove(&(pid as u32)).is_some();
            if self.bus == Some(pid as u32) {
                self.bus = None;
                self.note("session D-Bus died");
                self.bus_failed(Instant::now());
            }
            let mut exit = if libc::WIFEXITED(status) {
                json!({"pid":pid,"exit_code":libc::WEXITSTATUS(status)})
            } else {
                json!({"pid":pid,"signal":libc::WTERMSIG(status)})
            };
            if let Some((_, name)) = self.window_owners.remove(&(pid as u32)) {
                exit["app"] = json!(name);
                if !forced && libc::WIFSIGNALED(status) {
                    let signal = libc::WTERMSIG(status);
                    self.notice("error", &format!("{name} quit unexpectedly (signal {signal})."), None);
                } else if !forced && libc::WIFEXITED(status) && libc::WEXITSTATUS(status) != 0 {
                    // Some tools use a nonzero exit status for a cancelled dialog.
                    let code = libc::WEXITSTATUS(status);
                    self.notice("warning", &format!("{name} exited with status {code}."), None);
                }
            }
            self.note(&format!("process exited: {exit}"));
            self.exits.push_back(exit);
            if self.exits.len() > 128 {
                self.exits.pop_front();
            }
        }
        exited
    }
    pub fn pids(&self) -> Vec<u32> {
        self.launched.iter().copied().collect()
    }
    pub fn force_quit(&mut self, pid: u32, now: Instant) -> Result<()> {
        let stamp = self.window_owners.get(&pid).ok_or("Window owner is no longer available")?.0;
        begin_force_quit(&mut self.force_quits, pid, stamp, now)
    }
    pub fn stop_child(&mut self, pid: u32, now: Instant) -> Result<()> {
        if !self.launched.contains(&pid) { return Err("Child was already reaped".into()); }
        let stamp = descendants().get(&pid).ok_or("Child is outside this desktop")?.0;
        begin_force_quit(&mut self.force_quits, pid, stamp, now)
    }
    pub fn force_quit_deadline(&mut self, now: Instant) -> Option<Instant> {
        expire_force_quits(&mut self.force_quits, now)
    }
    pub fn stop(&mut self) {
        let start = Instant::now();
        let mut signalled = BTreeSet::new();
        loop {
            self.drain_log();
            self.reap();
            let alive = descendants();
            let mut remaining = 0;
            for (pid, (stamp, _)) in alive.iter().filter(|(p, _)| Some(**p) != self.bus) {
                remaining += 1;
                let force = start.elapsed() >= Duration::from_secs(5);
                if force || signalled.insert((*pid, *stamp)) {
                    signal_owned(
                        *pid,
                        *stamp,
                        if force { Signal::KILL } else { Signal::TERM },
                    );
                }
            }
            if remaining == 0 || start.elapsed() > Duration::from_secs(7) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if let Some(bus) = self.bus {
            if let Some((stamp, _)) = descendants().get(&bus) {
                signal_owned(bus, *stamp, Signal::TERM);
            }
        }
        let end = Instant::now() + Duration::from_secs(2);
        while !descendants().is_empty() && Instant::now() < end {
            self.drain_log();
            self.reap();
            std::thread::sleep(Duration::from_millis(20));
        }
        for (pid, (stamp, _)) in descendants() {
            signal_owned(pid, stamp, Signal::KILL);
        }
        for _ in 0..100 {
            self.drain_log();
            self.reap();
            if descendants().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.drain_log();
    }
}

impl Drop for Apps {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Chromium's X11 backend bypasses the compositor's text-input protocol.
fn browser_defaults(argv: &mut Vec<String>) {
    let executable = Path::new(&argv[0]).file_name().and_then(OsStr::to_str).unwrap_or("");
    if !matches!(executable, "chromium" | "chromium-browser" | "google-chrome" | "code" | "code-insiders" | "electron") {
        return;
    }
    let end = argv.iter().position(|arg| arg == "--").unwrap_or(argv.len());
    let mut defaults = vec!["--disable-gpu".into(), "--disable-smooth-scrolling".into()];
    if !argv[..end].iter().any(|arg| matches!(arg.split('=').next(), Some("--ozone-platform" | "--ozone-platform-hint"))) {
        defaults.push("--ozone-platform=wayland".into());
    }
    argv.splice(end..end, defaults);
}

fn gsettings_defaults(runtime: &Path, antialias: bool) -> Result<PathBuf> {
    let schemas = runtime.join("defaults/schemas");
    fs::create_dir_all(&schemas)?;
    for name in [
        "org.gnome.desktop.interface.gschema.xml",
        "org.gnome.desktop.wm.preferences.gschema.xml",
        "org.gnome.desktop.enums.xml",
    ] {
        let source = Path::new("/usr/share/glib-2.0/schemas").join(name);
        fs::copy(&source, schemas.join(name))
            .map_err(|error| format!("{}: {error}", source.display()))?;
    }
    // Defaults leave the user's dconf values in charge.
    let mut text = String::from(concat!(
        "[org.gnome.desktop.interface]\n",
        "cursor-blink=false\nenable-animations=false\ngtk-theme='RMDE'\n",
    ));
    if !antialias {
        text.push_str("font-antialiasing='none'\nfont-hinting='full'\nfont-rendering='manual'\n");
    }
    text.push_str("\n[org.gnome.desktop.wm.preferences]\nbutton-layout=':minimize,maximize,close'\n");
    fs::write(schemas.join("50-remotede.gschema.override"), text)?;
    // Not --strict: schemas before gsettings-desktop-schemas 46 (Debian
    // 12, Ubuntu 22.04) lack font-rendering, and the compiler then skips
    // that key instead of every default.
    let output = Command::new("glib-compile-schemas")
        .arg(&schemas)
        .output()
        .map_err(|error| format!("glib-compile-schemas: {error}"))?;
    if !output.status.success() {
        return Err(format!("glib-compile-schemas: {}: {}",
            output.status, String::from_utf8_lossy(&output.stderr).trim()).into());
    }
    Ok(schemas)
}

fn process(pid: u32) -> Option<(u64, u32)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fields: Vec<_> = stat.rsplit_once(") ")?.1.split_whitespace().collect();
    Some((fields.get(19)?.parse().ok()?, fields.get(1)?.parse().ok()?))
}
fn descendants() -> BTreeMap<u32, (u64, u32)> {
    let mut all = BTreeMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            {
                if let Some(info) = process(pid) {
                    all.insert(pid, info);
                }
            }
        }
    }
    let mut owned = BTreeSet::from([std::process::id()]);
    loop {
        let old = owned.len();
        for (&pid, &(_, parent)) in &all {
            if owned.contains(&parent) {
                owned.insert(pid);
            }
        }
        if owned.len() == old {
            break;
        }
    }
    owned.remove(&std::process::id());
    all.retain(|pid, _| owned.contains(pid));
    all
}
fn signal_owned(pid: u32, stamp: u64, signal: Signal) {
    let Some(pid_value) = Pid::from_raw(pid as i32) else {
        return;
    };
    let Ok(fd): std::result::Result<OwnedFd, _> =
        rustix::process::pidfd_open(pid_value, rustix::process::PidfdFlags::empty())
    else {
        return;
    };
    if process(pid).is_some_and(|p| p.0 == stamp) {
        let _ = rustix::process::pidfd_send_signal(fd, signal);
    }
}

type ForceQuits = BTreeMap<u32, (u64, Option<Instant>)>;

fn begin_force_quit(pending: &mut ForceQuits, pid: u32, stamp: u64, now: Instant) -> Result<()> {
    if !descendants().get(&pid).is_some_and(|p| p.0 == stamp) {
        return Err("Cannot force quit a process outside this desktop".into());
    }
    if !pending.contains_key(&pid) {
        signal_owned(pid, stamp, Signal::TERM);
        pending.insert(pid, (stamp, Some(now + Duration::from_secs(3))));
    }
    Ok(())
}

fn expire_force_quits(pending: &mut ForceQuits, now: Instant) -> Option<Instant> {
    if pending.values().any(|(_, at)| at.is_some_and(|at| now >= at)) {
        let owned = descendants();
        for (&pid, (stamp, at)) in pending.iter_mut() {
            if at.is_some_and(|at| now >= at) {
                if owned.get(&pid).is_some_and(|p| p.0 == *stamp) { signal_owned(pid, *stamp, Signal::KILL); }
                *at = None;
            }
        }
    }
    pending.values().filter_map(|(_, at)| *at).min()
}

/// The kit's colours as a KDE colour scheme, exact in RGB565 like the GTK theme:
/// a pale frame, white views and buttons, and one blue accent.
/// Fusion is Qt's own style, so it is always there.
fn kde_colors() -> String {
    let mut text = String::from(concat!(
        "[General]\nColorScheme=RMDE\nName=RMDE\n\n",
        "[KDE]\nwidgetStyle=Fusion\nAnimationDurationFactor=0\n\n",
        "[WM]\nactiveBackground=239,243,247\nactiveBlend=49,109,239\nactiveForeground=24,28,33\n",
        "inactiveBackground=239,243,247\ninactiveBlend=189,199,206\ninactiveForeground=99,109,123\n",
    ));
    for (group, background, foreground) in [
        ("Window", "239,243,247", "24,28,33"),
        ("View", "255,255,255", "24,28,33"),
        ("Button", "255,255,255", "24,28,33"),
        ("Header", "239,243,247", "24,28,33"),
        ("Selection", "206,227,255", "24,28,33"),
        ("Tooltip", "255,255,255", "24,28,33"),
        ("Complementary", "24,28,41", "255,255,255"),
    ] {
        text += &format!(
            "\n[Colors:{group}]\nBackgroundNormal={background}\nBackgroundAlternate={background}\n\
             ForegroundNormal={foreground}\nForegroundInactive=99,109,123\nForegroundActive=49,109,239\n\
             ForegroundLink=49,109,239\nForegroundVisited=107,65,165\nForegroundNegative=214,48,49\n\
             ForegroundNeutral=231,154,33\nForegroundPositive=74,190,107\n\
             DecorationFocus=49,109,239\nDecorationHover=189,199,206\n"
        );
    }
    text
}

/// The RMDE GTK theme, written into the runtime for every app (`GTK_THEME`).
macro_rules! theme {
    ($($name:literal,)*) => {
        &[$(($name, include_bytes!(concat!("../../theme/share/themes/RMDE/", $name)))),*]
    };
}

const THEME: &[(&str, &[u8])] = theme![
    "LICENSE",
    "NOTICE",
    "index.theme",
    "gtk-3.0/gtk.css",
    "gtk-3.0/settings.ini",
    "gtk-3.0/assets/check.svg",
    "gtk-3.0/assets/close.svg",
    "gtk-3.0/assets/close-backdrop.svg",
    "gtk-3.0/assets/close-hover.svg",
    "gtk-3.0/assets/down.svg",
    "gtk-3.0/assets/left.svg",
    "gtk-3.0/assets/maximize.svg",
    "gtk-3.0/assets/maximize-backdrop.svg",
    "gtk-3.0/assets/minimize.svg",
    "gtk-3.0/assets/minimize-backdrop.svg",
    "gtk-3.0/assets/mixed.svg",
    "gtk-3.0/assets/radio.svg",
    "gtk-3.0/assets/right.svg",
    "gtk-3.0/assets/up.svg",
    "gtk-4.0/gtk.css",
];

#[cfg(test)]
mod shell_tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    struct Child(std::process::Child);
    impl Drop for Child { fn drop(&mut self) { let _ = self.0.kill(); let _ = self.0.wait(); } }
    #[test]
    fn native_input_respects_the_selected_backend_and_literal_arguments() {
        for args in [
            vec!["/opt/bin/code", "file", "--", "--ozone-platform=x11"],
            vec!["chromium", "--ozone-platform=x11"],
            vec!["electron", "--ozone-platform-hint", "auto"],
            vec!["other", "file"],
        ] {
            let mut argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            browser_defaults(&mut argv);
            if args[0] == "/opt/bin/code" {
                assert_eq!(argv[4..], ["--ozone-platform=wayland", "--", "--ozone-platform=x11"]);
            } else {
                assert!(!argv.iter().any(|s| s == "--ozone-platform=wayland"));
            }
            if args[0] == "other" { assert_eq!(argv, args); }
        }
    }

    #[test]
    fn force_quit_rejects_parent_and_wrong_start_time_then_escalates_owned_child() {
        let mut child = Child(Command::new("sh").args(["-c", "trap '' TERM; echo ready; exec sleep 60"])
            .stdout(Stdio::piped()).spawn().unwrap());
        let mut ready = String::new();
        BufReader::new(child.0.stdout.take().unwrap()).read_line(&mut ready).unwrap();
        assert_eq!(ready, "ready\n");
        let now = Instant::now();
        let mut pending = BTreeMap::new();
        let parent = unsafe { libc::getppid() } as u32;
        assert!(begin_force_quit(&mut pending, parent, process(parent).unwrap().0, now).is_err());
        let pid = child.0.id();
        let stamp = process(pid).unwrap().0;
        assert!(begin_force_quit(&mut pending, pid, stamp + 1, now).is_err());
        begin_force_quit(&mut pending, pid, stamp, now).unwrap();
        assert_eq!(expire_force_quits(&mut pending, now), Some(now + Duration::from_secs(3)));
        assert!(child.0.try_wait().unwrap().is_none());
        assert_eq!(expire_force_quits(&mut pending, now + Duration::from_secs(3)), None);
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.0.wait().unwrap().signal(), Some(libc::SIGKILL));
    }
}
