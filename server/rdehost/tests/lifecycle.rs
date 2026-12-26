// SPDX-License-Identifier: Apache-2.0
mod support;
#[path = "support/h3.rs"]
mod h3;
use rdproto::wire::{self, Packet, Parser};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    fs,
    io::{Read, Write},
    os::{fd::AsFd, unix::fs::PermissionsExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn host_binary() -> std::ffi::OsString {
    support::scratch();
    std::env::var_os("RDEHOST_TEST_BINARY").unwrap_or_else(|| env!("CARGO_BIN_EXE_rdehost").into())
}
static SERIAL: AtomicUsize = AtomicUsize::new(0);
// Keep throughput sampling separate from sustained churn.
static LOAD_TEST_LOCK: Mutex<()> = Mutex::new(());
struct Desktop {
    path: PathBuf,
    child: Child,
}
impl Desktop {
    fn new(app: Option<Vec<String>>) -> Self {
        Self::with_spawn(app, |_, _| {})
    }
    fn with_spawn(app: Option<Vec<String>>, setup: impl FnOnce(&mut Command, &Path)) -> Self {
        Self::with_config(json!({ "app_argv": app }), setup)
    }
    fn with_config(apps: Value, setup: impl FnOnce(&mut Command, &Path)) -> Self {
        let scratch = support::scratch();
        let path = scratch.join(format!(
            "lifecycle-{}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let config = path.join("config.json");
        let mut value = json!({"demo":false,"width":1920,"height":1080,"server_max_bps":10000000});
        value
            .as_object_mut()
            .unwrap()
            .extend(apps.as_object().unwrap().clone());
        fs::write(&config, serde_json::to_vec(&value).unwrap()).unwrap();
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        let log = fs::File::create(path.join("daemon.log")).unwrap();
        let mut command = Command::new(host_binary());
        command
            .args(["daemon", "--runtime"])
            .arg(&path)
            .arg("--config")
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        setup(&mut command, &path);
        let child = command.spawn().unwrap();
        let mut result = Self { path, child };
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let status = result.command("status").output().unwrap();
            if status.status.success() {
                break;
            }
            assert!(
                result.child.try_wait().unwrap().is_none(),
                "{}",
                fs::read_to_string(result.path.join("daemon.log")).unwrap()
            );
            assert!(
                Instant::now() < end,
                "{}",
                String::from_utf8_lossy(&status.stderr)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        result
    }
    fn command(&self, action: &str) -> Command {
        let mut c = Command::new(host_binary());
        c.args([action, "--runtime"]).arg(&self.path);
        c
    }
    fn status(&self) -> Value {
        let out = self.command("status").output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
    // App lifecycle checks omit the shell; support/h6.rs checks the complete scene.
    fn app_status(&self) -> Value {
        let mut status = self.status();
        let windows = status["scene"]["windows"].as_array_mut().unwrap();
        let before = windows.len();
        windows.retain(|w| !(w["pid"].is_null()
            && w["app_id"].as_str().is_some_and(|id| id.starts_with("shell:"))));
        let omitted = before - windows.len();
        status["scene"]["window_count"] = (status["scene"]["window_count"].as_u64().unwrap() - omitted as u64).into();
        status
    }
    fn bridge(&self) -> Bridge {
        self.bridge_with_env(|_| {})
    }
    fn bridge_with_env(&self, setup: impl FnOnce(&mut Command)) -> Bridge {
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path.join("bridges.log"))
            .unwrap();
        let mut command = self.command("serve-stdio");
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log);
        setup(&mut command);
        let mut child = command.spawn().unwrap();
        let output = child.stdout.as_mut().unwrap();
        rustix::fs::fcntl_setfl(
            &output,
            rustix::fs::fcntl_getfl(&output).unwrap() | rustix::fs::OFlags::NONBLOCK,
        )
        .unwrap();
        Bridge {
            child,
            parser: Parser::default(),
            pending: VecDeque::new(),
            generation: 0,
            scene: vec![],
        }
    }
    fn idle_status(&self) -> Value {
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let status = self.status();
            if status["attached"] == false {
                return status;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_some() {
            return;
        }
        let _ = self.command("stop").output();
        let end = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().ok().flatten().is_none() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
struct Bridge {
    child: Child,
    parser: Parser,
    pending: VecDeque<Packet>,
    generation: u64,
    /// The last SCENE a barrier passed.
    scene: Vec<rdproto::scene::Entry>,
}
impl Bridge {
    fn send(&mut self, kind: u8, seq: u32, value: Value) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(&wire::message(kind, seq, value).unwrap())
            .unwrap();
    }
    fn recv(&mut self) -> Option<Packet> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0u8; 8192];
        loop {
            if let Some(packet) = self.pending.pop_front() {
                return Some(packet);
            }
            match self.child.stdout.as_mut().unwrap().read(&mut buf) {
                Ok(0) => return None,
                Ok(n) => {
                    let mut bytes = &buf[..n];
                    while !bytes.is_empty() {
                        if let Some(packet) = self.parser.feed(&mut bytes).unwrap() {
                            self.pending.push_back(packet);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "no host response");
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("bridge read: {e}"),
            }
        }
    }
    fn hello(&mut self) {
        attach_with(self, hello());
    }
    fn key(&mut self) {
        self.send(
            wire::COMMAND,
            0,
            json!({"generation":self.generation,"op":"key","key":42,"state":1}),
        );
    }
    fn close(&mut self) {
        self.child.stdin.take();
        while self.recv().is_some() {}
        assert!(self.child.wait().unwrap().success());
    }
    fn applied(&mut self, seq: u32) {
        self.send(wire::APPLIED, seq, json!({"generation":self.generation}));
    }
}
impl Drop for Bridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn hello() -> Value {
    json!({"version":1,"action":"attach","render_mode":"windows-v1","max_bps":10000000,"credit_bytes":65536,"window_cache_bytes":wire::CACHE_BYTES,"extensions":["wheel-v1","keymap-v1"],"keyboard":{"layout":"de"}})
}

#[test]
fn profile_v1_negotiates_colour_and_bounds_initial_and_later_budgets() {
    let desktop = Desktop::with_config(json!({"server_max_bps":2_000_000}), |_, _| {});
    for (name, echoed, format, ceiling) in [
        ("low", "low", "RGB332", 250_000),
        ("medium", "medium", "RGB565", 1_250_000),
        ("high", "high", "RGB565", 2_000_000),
        ("huge-latency", "huge-latency", "RGB565", 1_250_000),
        ("unknown", "low", "RGB332", 250_000),
    ] {
        for client_cap in [64_000, 10_000_000] {
            let mut bridge = desktop.bridge();
            let mut request = hello();
            request["extensions"] = json!([wire::PROFILE_EXTENSION]);
            request["profile"] = json!(name);
            request["max_bps"] = json!(client_cap);
            let welcome = attach_with(&mut bridge, request);
            assert_eq!(welcome["profile"], echoed);
            assert_eq!(welcome["pixel_format"], format);
            assert_eq!(welcome["extensions"], json!([wire::PROFILE_EXTENSION]));
            assert_eq!(welcome["max_bps"], client_cap.min(ceiling));
            bridge.send(wire::COMMAND, 701, json!({
                "generation":bridge.generation,"op":"budget","max_bps":10_000_000
            }));
            loop {
                let packet = bridge.recv().expect("profile attachment closed");
                if packet.kind == wire::REPLY && packet.seq == 701 {
                    assert_eq!(wire::object(&packet.payload).unwrap()["max_bps"], ceiling);
                    break;
                }
                if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE | rdproto::draw::KIND) {
                    bridge.applied(packet.seq);
                }
            }
            let antialias = echoed == "high";
            let fonts = fs::read_to_string(desktop.path.join("fonts.conf")).unwrap();
            assert!(fonts.contains(&format!("<bool>{antialias}</bool>")));
            for gtk in ["gtk-3.0", "gtk-4.0"] {
                let settings = fs::read_to_string(
                    desktop.path.join("defaults").join(gtk).join("settings.ini"),
                ).unwrap();
                assert!(settings.contains(&format!("gtk-xft-antialias={}\n", u8::from(antialias))));
                assert_eq!(settings.contains("gtk-font-rendering=manual"), gtk == "gtk-4.0" && !antialias);
            }
            let read = |schemas: &Path| {
                let out = Command::new("gsettings")
                    .args(["get", "org.gnome.desktop.interface", "font-antialiasing"])
                    .env("GSETTINGS_BACKEND", "memory")
                    .env("GSETTINGS_SCHEMA_DIR", schemas)
                    .env("HOME", desktop.path.join("home"))
                    .output().unwrap();
                assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
                String::from_utf8(out.stdout).unwrap()
            };
            let expected = if antialias {
                read(Path::new("/usr/share/glib-2.0/schemas"))
            } else { "'none'\n".into() };
            assert_eq!(read(&desktop.path.join("defaults/schemas")), expected);
            bridge.close();
        }
    }
}

#[test]
fn pacing_v1_negotiation_is_validated_before_takeover_and_reports_estimates() {
    let desktop = Desktop::with_config(json!({"server_max_bps":256000}), |_, _| {});
    let mut original = desktop.bridge();
    let welcome = attach_with(&mut original, hello());
    assert_eq!(welcome["credit_bytes"], 65536);
    assert_eq!(welcome["max_bps"], 256000);
    assert_eq!(desktop.app_status()["rate"].as_f64(), Some(256000.0));
    for (extensions, credit) in [
        (json!([]), json!(65537)),
        (json!(["unknown"]), json!(4194304)),
        (json!(["pacing-v1"]), json!(4194305)),
        (json!(["pacing-v1"]), json!(8191)),
        (json!(["pacing-v1"]), json!(true)),
    ] {
        let mut rejected = desktop.bridge();
        let mut request = hello();
        request["extensions"] = extensions;
        request["credit_bytes"] = credit;
        rejected.send(wire::HELLO, 0, request);
        assert!(rejected.recv().is_none());
        let status = desktop.app_status();
        assert_eq!(status["generation"], original.generation);
        assert_eq!(status["attached"], true);
    }
    original.barrier();
    assert!(desktop.app_status()["min_rtt_ms"].is_null());

    for (credit, ceiling, initial) in [
        (8192, 64000, 64000.0),
        (32768, 10000000, 128000.0),
        (4194304, 10000000, 128000.0),
    ] {
        let mut bridge = desktop.bridge();
        let mut request = hello();
        request["extensions"] = json!(["pacing-v1", "unknown", "pacing-v1"]);
        request["credit_bytes"] = json!(credit);
        request["max_bps"] = json!(ceiling);
        let welcome = attach_with(&mut bridge, request);
        assert_eq!(welcome["extensions"], json!(["pacing-v1"]));
        assert_eq!(welcome["credit_bytes"], credit);
        assert_eq!(welcome["max_bps"], ceiling.min(256000));
        let status = desktop.app_status();
        assert_eq!(status["rate"].as_f64(), Some(initial));
        assert!(status["in_flight"].as_u64().unwrap() <= 16384);
        let scene = bridge.recv().unwrap();
        assert_eq!(scene.kind, wire::SCENE);
        bridge.applied(scene.seq);
        bridge.barrier();
        let status = desktop.app_status();
        assert!(status["min_rtt_ms"].as_f64().unwrap() >= 0.0);
        assert_eq!(status["in_flight"], 0);
        bridge.close();
    }
}

#[test]
fn review_long_titles_cannot_lock_out_status_attach_or_stop() {
    let mut desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "titles", 64);
    app.wait_line("ready");
    let status = wait_status(&desktop, |s| {
        s["scene"]["windows"].as_array().unwrap().len() == 64
    });
    assert!(serde_json::to_vec(&status).unwrap().len() > 16384);
    for window in status["scene"]["windows"].as_array().unwrap() {
        let title = window["title"].as_str().unwrap();
        assert_eq!(title.len(), 255);
        assert!(title.chars().all(|c| c == '€'));
        let app_id = window["app_id"].as_str().unwrap();
        assert_eq!(app_id.len(), 126);
        assert!(app_id.chars().all(|c| c == '€'));
    }
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.barrier();
    let stop = desktop.command("stop").output().unwrap();
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&stop.stdout).unwrap()["backend"],
        "smithay-shm"
    );
    assert!(desktop.child.wait().unwrap().success());
}

#[test]
fn review_status_bounds_escaped_metadata_and_lists_topmost_windows() {
    let mut desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "metadata", 256);
    app.wait_line("ready");
    let status = wait_status(&desktop, |s| s["scene"]["window_count"] == 256);
    let windows = status["scene"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 127); // The dock also occupies a status slot.
    assert_eq!(windows[0]["id"], 257);
    assert_eq!(windows[126]["id"], 131);
    for window in windows {
        for (key, limit) in [("title", 256), ("app_id", 128)] {
            assert!(window[key].as_str().unwrap().len() <= limit);
            assert!(serde_json::to_vec(&window[key]).unwrap().len() <= limit + 2);
        }
    }
    // Reserve the worst allowed exit list and input state as well as all windows.
    let mut worst = status.clone();
    worst["app_exit_codes"] = json!(vec![
        json!({"pid":u32::MAX,"exit_code":255,"app":"x".repeat(256)});
        128
    ]);
    worst["input_keys"] = json!((0..768).collect::<Vec<_>>());
    worst["input_buttons"] = json!([272, 273, 274]);
    worst["app_pids"] = json!(vec![u32::MAX; 128]);
    let size = serde_json::to_vec(&worst).unwrap().len();
    assert!(
        size <= wire::MAX_PAYLOAD,
        "worst management payload: {size}"
    );
    eprintln!("worst management payload: {size} bytes");
    let stop = desktop.command("stop").output().unwrap();
    assert!(
        stop.status.success(),
        "{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    assert!(desktop.child.wait().unwrap().success());
}

#[test]
fn logout_ends_only_the_selected_desktop_and_never_starts_one() {
    let other = Desktop::new(None);
    let mut viewer = other.bridge();
    viewer.hello();
    let mut desktop = Desktop::new(Some(vec!["builtin:notepad".into()]));
    let mut client = desktop.bridge();
    client.hello();
    client.barrier();
    let logout = desktop.command("--logout").output().unwrap();
    assert!(logout.status.success(), "{}", String::from_utf8_lossy(&logout.stderr));
    assert_eq!(logout.stdout, b"Logged out of RMDE.\n");
    assert!(!desktop.path.join("attach.sock").exists());
    assert!(desktop.child.wait().unwrap().success());
    while client.recv().is_some() {}
    let again = desktop.command("--logout").output().unwrap();
    assert!(again.status.success());
    assert_eq!(again.stdout, b"No RMDE desktop is running for this user.\n");
    assert!(!desktop.path.join("attach.sock").exists());
    viewer.barrier();
}

#[test]
fn startup_waits_for_the_previous_daemon_to_release_its_runtime() {
    let path = support::scratch().join("logout-handoff");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let config = path.join("config.json");
    fs::write(&config, br#"{"demo":false,"app_argv":["builtin:notepad"]}"#).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();

    // The old daemon has unlinked attach.sock but still owns the compositor.
    let owner = rdehost::lifecycle::lock(&path, "daemon.lock").unwrap();
    let mut start = Command::new(host_binary())
        .args(["start", "--runtime"])
        .arg(&path)
        .arg("--config")
        .arg(&config)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !path.join("startup.lock").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(120));
    let waiting = path.join("startup.lock").exists()
        && start.try_wait().unwrap().is_none()
        && !path.join("daemon.log").exists();
    drop(owner);
    let started = start.wait_with_output().unwrap();
    let logout = Command::new(host_binary())
        .args(["--logout", "--runtime"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        waiting,
        "attempted to start while the previous daemon held the lock"
    );
    assert!(
        started.status.success(),
        "{}",
        String::from_utf8_lossy(&started.stderr)
    );
    assert!(
        logout.status.success(),
        "{}",
        String::from_utf8_lossy(&logout.stderr)
    );
    assert_eq!(logout.stdout, b"Logged out of RMDE.\n");
    assert!(!path.join("attach.sock").exists());
}

#[test]
fn review_stop_refuses_a_python_host_standin() {
    use std::os::unix::net::UnixListener;
    let path = support::scratch().join("python-host-standin");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(path.join("attach.sock")).unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..4 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut parser = Parser::default();
            let mut buffer = [0; 1024];
            let request = loop {
                let n = socket.read(&mut buffer).unwrap();
                assert!(n > 0);
                if let Some(packet) = parser.feed(&mut &buffer[..n]).unwrap() {
                    break packet;
                }
            };
            assert_eq!(wire::object(&request.payload).unwrap()["action"], "status");
            socket
                .write_all(&wire::message(wire::REPLY, 0, json!({"backend":"python"})).unwrap())
                .unwrap();
            drop(socket);
        }
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
    for action in ["stop", "--logout", "start", "serve-stdio"] {
        let result = Command::new(host_binary())
            .args([action, "--runtime"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert_eq!(
            String::from_utf8_lossy(&result.stderr).trim(),
            "rdehost: another desktop host owns this runtime"
        );
    }
    server.join().unwrap();
}

#[test]
fn review_save_failure_preserves_the_desktop_and_later_updates_session_json() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "healthy", 1);
    app.wait_line("ready");
    let blocked = desktop.path.join("session.json.tmp");
    fs::create_dir(&blocked).unwrap();
    let mut first = desktop.bridge();
    first.hello();
    first.key();
    first.barrier();
    app.wait_line("key");
    assert!(fs::read_to_string(desktop.path.join("apps.log"))
        .unwrap()
        .contains("session.json:"));
    fs::remove_dir(blocked).unwrap();
    let mut second = desktop.bridge();
    second.hello();
    second.barrier();
    let saved: Value =
        serde_json::from_slice(&fs::read(desktop.path.join("session.json")).unwrap()).unwrap();
    assert_eq!(saved["generation"], second.generation);
    assert_eq!(saved["attached"], true);
}

#[test]
fn review_fd_exhaustion_backs_off_and_recovers_after_pools_close() {
    use std::os::unix::{net::UnixStream, process::CommandExt};
    for hard in [false, true] {
        let desktop = Desktop::with_spawn(None, |command, _| unsafe {
            command.pre_exec(move || {
                let mut limit = std::mem::zeroed::<libc::rlimit>();
                if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                limit.rlim_cur = 64;
                if hard {
                    limit.rlim_max = 64;
                }
                if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        });
        let limits = fs::read_to_string(format!("/proc/{}/limits", desktop.child.id())).unwrap();
        let fields: Vec<_> = limits
            .lines()
            .find(|l| l.starts_with("Max open files"))
            .unwrap()
            .split_whitespace()
            .collect();
        assert_eq!(fields[3], fields[4]);
        let mut pools = WaylandApp::new(&desktop, "hold-pools", 1);
        pools.wait_line("pool-ready");
        let count = if hard {
            64 - resources(desktop.child.id()).1
        } else {
            45
        };
        writeln!(pools.child.stdin.as_mut().unwrap(), "{count}").unwrap();
        pools.wait_line("held");
        if hard {
            let socket = UnixStream::connect(desktop.path.join("attach.sock")).unwrap();
            let wayland = UnixStream::connect(desktop.path.join("xdg/wayland-0")).unwrap();
            let ticks = |pid| {
                let text = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
                let fields: Vec<_> = text
                    .rsplit_once(") ")
                    .unwrap()
                    .1
                    .split_whitespace()
                    .collect();
                fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
            };
            let before = ticks(desktop.child.id());
            std::thread::sleep(Duration::from_secs(2));
            assert!(
                ticks(desktop.child.id()) - before < 30,
                "fd exhaustion spun the daemon"
            );
            let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
            assert!(log.contains("accept failed"), "{log}");
            assert!(log.matches("accept failed").count() <= 6, "{log}");
            assert!(log.len() < 8192);
            drop((socket, wayland));
        }
        pools
            .child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"\n")
            .unwrap();
        pools.exit();
        let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
        healthy.wait_line("ready");
        let mut bridge = desktop.bridge();
        bridge.hello();
        bridge.key();
        bridge.barrier();
        healthy.wait_line("key");
        let saved: Value =
            serde_json::from_slice(&fs::read(desktop.path.join("session.json")).unwrap()).unwrap();
        assert_eq!(saved["generation"], bridge.generation);
        eprintln!("fd exhaustion evidence: {}", desktop.path.display());
    }
}

#[test]
fn review_roleless_sparse_buffers_do_not_allocate_pixels() {
    let desktop = Desktop::new(None);
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let before = resources(desktop.child.id()).0;
    let mut small = WaylandApp::new(&desktop, "roleless", 1);
    small.wait_line("uncaptured");
    assert_eq!(
        desktop.app_status()["scene"]["windows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    small
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    small.exit();
    let mut attack = WaylandApp::new(&desktop, "huge-roleless", 1);
    attack.wait_line("uncaptured");
    let peak = resources(desktop.child.id()).0;
    assert!(peak < 40_000_000, "host RSS {before} -> {peak}");
    attack
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    attack.exit();
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.key();
    bridge.barrier();
    healthy.wait_line("key");
    eprintln!(
        "sparse roleless buffers: peak RSS {peak}; {}",
        desktop.path.display()
    );
}

#[test]
fn h1b_default_speed_negotiates_the_client_ceiling_and_honors_admin_limits() {
    for admin_limit in [None, Some(128000)] {
        let desktop = Desktop::with_spawn(None, |_, path| {
            let config = path.join("config.json");
            let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
            value.as_object_mut().unwrap().remove("server_max_bps");
            if let Some(limit) = admin_limit {
                value["server_max_bps"] = json!(limit);
            }
            fs::write(config, serde_json::to_vec(&value).unwrap()).unwrap();
        });
        for client_limit in [128000, 1000000, 10000000] {
            let mut bridge = desktop.bridge();
            let mut request = hello();
            request["max_bps"] = json!(client_limit);
            bridge.send(wire::HELLO, 0, request);
            let welcome = bridge.recv().unwrap();
            assert_eq!(welcome.kind, wire::WELCOME);
            assert_eq!(
                wire::object(&welcome.payload).unwrap()["max_bps"],
                admin_limit.unwrap_or(10000000).min(client_limit)
            );
            bridge.close();
        }
    }
}

#[test]
fn h1b_start_reuses_a_valid_desktop_without_taking_over() {
    let desktop = Desktop::new(None);
    let mut viewer = desktop.bridge();
    viewer.hello();
    let before = desktop.app_status();
    let result = desktop.command("start").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let after: Value = serde_json::from_slice(&result.stdout).unwrap();
    for field in ["pid", "session_id", "generation", "attached"] {
        assert_eq!(before[field], after[field]);
    }
    viewer.barrier();
}

#[test]
fn h1b_buffer_limit_bounds_scans_and_releases_destroyed_objects() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "buffer-limit", 1);
    app.wait_line("held");
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    app.child.stdin.as_mut().unwrap().write_all(b"d").unwrap();
    app.wait_line("reused");
    app.child.stdin.as_mut().unwrap().write_all(b"a").unwrap();
    app.exit();
    assert!(
        app.text().contains("SHM buffer limit exceeded"),
        "{}",
        app.text()
    );
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.key();
    bridge.barrier();
    healthy.wait_line("key");
}

#[test]
fn h1b_roleless_root_subsurfaces_do_not_capture_pixels() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let config_path = path.join("config.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config["_test_pixel_budget_bytes"] = json!(40 * 1024 * 1024);
        fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    });
    let before = resources(desktop.child.id()).0;
    let mut hidden = WaylandApp::new(&desktop, "roleless-tree", 1);
    hidden.wait_line("uncaptured");
    let after = resources(desktop.child.id()).0;
    assert!(
        after < before + 2 * 1024 * 1024,
        "hidden tree RSS: {before} -> {after}"
    );
    assert_eq!(desktop.app_status()["scene"]["window_count"], 0);
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    assert_eq!(desktop.app_status()["scene"]["window_count"], 1);
    assert!(!fs::read_to_string(desktop.path.join("apps.log"))
        .unwrap()
        .contains("Not enough memory"));
}

#[test]
fn h1b_freed_memory_configures_deferred_windows_to_repaint() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let config_path = path.join("config.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config["width"] = json!(640);
        config["height"] = json!(480);
        config["_test_pixel_budget_bytes"] = json!(640 * 480 * 3);
        fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    });
    let mut app = WaylandApp::new(&desktop, "memory-recovery", 2);
    app.wait_line("ready");
    assert_eq!(desktop.app_status()["scene"]["window_count"], 1);
    app.child.stdin.as_mut().unwrap().write_all(b"c\n").unwrap();
    app.wait_line("repaint 1");
    wait_status(&desktop, |s| {
        s["scene"]["windows"][0]["title"] == "window-001"
    });
    let mut other = WaylandApp::new(&desktop, "memory-recovery", 1);
    other.wait_line("ready");
    app.child.stdin.as_mut().unwrap().write_all(b"q").unwrap();
    app.exit();
    other.wait_line("repaint 0");
    wait_status(&desktop, |s| {
        s["scene"]["windows"][0]["pid"] == other.child.id()
    });
    assert!(other.child.try_wait().unwrap().is_none());
}

#[test]
fn round2_host_pixel_budget_defers_windows_and_recovers_without_disconnect() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let config_path = path.join("config.json");
        let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        config["width"] = json!(640);
        config["height"] = json!(480);
        config["_test_pixel_budget_bytes"] = json!(4 * 640 * 480 * 3);
        fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
    });
    let mut app = WaylandApp::new(&desktop, "memory-windows", 40);
    app.wait_line("ready");
    let status = wait_status(&desktop, |s| s["scene"]["window_count"] == 4);
    let pid = status["pid"].clone();
    assert!(status["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|w| w["maximized"] == true));
    let mut bridge = desktop.bridge();
    bridge.hello();
    let scene: Vec<_> = next_scene(&mut bridge).into_iter().filter(|w| w.alpha).collect();
    assert_eq!(scene.len(), 4);
    assert!(scene
        .iter()
        .all(|w| w.alpha && w.width == 640 && w.height == 480));
    // A second app shares the exhausted host budget.
    let mut other = WaylandApp::new(&desktop, "memory-windows", 1);
    other.wait_line("ready");
    assert_eq!(desktop.app_status()["scene"]["window_count"], 4);
    app.child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"ccr\n")
        .unwrap();
    app.wait_line("updated");
    let status = wait_status(&desktop, |s| {
        s["scene"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["title"] == "window-005")
    });
    assert_eq!(status["scene"]["window_count"], 4);
    assert_eq!(status["pid"], pid);
    assert!(app.child.try_wait().unwrap().is_none());
    assert!(other.child.try_wait().unwrap().is_none());
    loop {
        let updated: Vec<_> = next_scene(&mut bridge).into_iter().filter(|w| w.alpha).collect();
        if updated.len() == 4
            && updated
                .iter()
                .filter(|w| !scene.iter().any(|old| old.id == w.id))
                .count()
                == 2
        {
            break;
        }
    }
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert_eq!(
        log.matches("Not enough memory to show more windows. Close some windows.")
            .count(),
        1,
        "{log}"
    );
    app.child.stdin.as_mut().unwrap().write_all(b"q").unwrap();
    app.exit();
    wait_status(&desktop, |s| s["scene"]["window_count"] == 0);
    other
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"r\n")
        .unwrap();
    other.wait_line("updated");
    wait_status(&desktop, |s| s["scene"]["window_count"] == 1);
}

fn next_scene(bridge: &mut Bridge) -> Vec<rdproto::scene::Entry> {
    loop {
        let packet = bridge.recv().expect("controller detached");
        if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE) {
            bridge.applied(packet.seq);
        }
        if packet.kind == wire::SCENE {
            return rdproto::scene::decode(&packet.payload, wire::CACHE_BYTES, rdproto::tile::PixelFormat::Rgb332)
                .unwrap()
                .1;
        }
    }
}

#[test]
fn round2_topmost_128_windows_attach_and_reveal_hidden_windows() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "many-windows", 130);
    app.wait_line("ready");
    assert_eq!(desktop.app_status()["scene"]["window_count"], 130);
    let mut bridge = desktop.bridge();
    bridge.hello();
    let scene = next_scene(&mut bridge);
    assert_eq!(scene.len(), 128);
    app.child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"ccc\n")
        .unwrap();
    app.wait_line("updated");
    let status = wait_status(&desktop, |s| s["scene"]["window_count"] == 127);
    for title in ["window-000", "window-001", "window-002"] {
        assert!(status["scene"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["title"] == title));
    }
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let updated = next_scene(&mut bridge);
        if updated
            .iter()
            .filter(|w| !scene.iter().any(|old| old.id == w.id))
            .count()
            == 3
        {
            assert_eq!(updated.len(), 128);
            break;
        }
        assert!(Instant::now() < end);
    }
    bridge.barrier();
}

#[test]
fn round2_pool_limits_count_destroyed_pools_retained_by_buffers_and_release_on_disconnect() {
    let desktop = Desktop::new(None);
    for mode in ["pool-limit", "buffer-pools", "committed-pools"] {
        let mut app = WaylandApp::new(&desktop, mode, 256);
        app.wait_line("held");
        if mode == "buffer-pools" {
            app.child.stdin.as_mut().unwrap().write_all(b"h").unwrap();
            app.wait_line("half-cleared");
        }
        app.child.stdin.as_mut().unwrap().write_all(b"a").unwrap();
        app.exit();
        assert!(
            app.text().contains("SHM pool limit exceeded"),
            "{}",
            app.text()
        );
        assert!(app.text().contains("disconnected"));
        let mut reuse = WaylandApp::new(&desktop, mode, 256);
        reuse.wait_line("held");
        reuse.child.stdin.as_mut().unwrap().write_all(b"d").unwrap();
        reuse.wait_line("cleared");
        reuse
            .child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"aq")
            .unwrap();
        reuse.exit();
        assert!(!reuse.text().contains("disconnected"), "{}", reuse.text());
    }
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.barrier();
}

#[test]
fn round2_global_pool_limit_recovers_after_one_client_exits() {
    let desktop = Desktop::new(None);
    let mut apps = vec![];
    for _ in 0..16 {
        let mut app = WaylandApp::new(&desktop, "pool-limit", 256);
        app.wait_line("held");
        apps.push(app);
    }
    let mut excess = WaylandApp::new(&desktop, "pool-limit", 1);
    excess.exit();
    assert!(
        excess.text().contains("SHM pool limit exceeded"),
        "{}",
        excess.text()
    );
    let fds = resources(desktop.child.id()).1;
    apps[0]
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"q")
        .unwrap();
    apps[0].exit();
    wait_status(&desktop, |_| resources(desktop.child.id()).1 + 256 <= fds);
    let mut replacement = WaylandApp::new(&desktop, "buffer-pools", 256);
    replacement.wait_line("held");
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.barrier();
}

#[test]
fn round2_repeat_negotiation_controls_wayland_events_and_filters_modifiers() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "keyboard", 1);
    app.wait_line("ready");
    app.wait_line("repeat 25 600");
    let mut bridge = desktop.bridge();
    let mut request = hello();
    request["extensions"] = json!(["keymap-v1", "repeat-v1"]);
    bridge.send(wire::HELLO, 0, request);
    let welcome = wire::object(&bridge.recv().unwrap().payload).unwrap();
    assert_eq!(welcome["extensions"], json!(["keymap-v1", "repeat-v1"]));
    bridge.generation = welcome["generation"].as_u64().unwrap();
    app.wait_line("repeat 0 600");
    for (key, state) in [
        (21, 2),
        (21, 1),
        (21, 2),
        (21, 0),
        (42, 1),
        (42, 2),
        (42, 0),
    ] {
        bridge.command(json!({"op":"key", "key":key, "state":state}));
    }
    bridge.barrier();
    app.wait_line("key-state 42 0");
    let log = app.text();
    assert_eq!(
        log.lines()
            .filter(|l| l.starts_with("key-state "))
            .collect::<Vec<_>>(),
        [
            "key-state 21 1",
            "key-state 21 0",
            "key-state 21 1",
            "key-state 21 0",
            "key-state 42 1",
            "key-state 42 0"
        ]
    );
    bridge.close();
    let mut legacy = desktop.bridge();
    legacy.hello();
    legacy.barrier();
    wait_status(&desktop, |_| {
        app.text().matches("repeat 25 600").count() == 2
    });
    legacy.command(json!({"op":"key", "key":21, "state":2}));
    while legacy.recv().is_some() {}
    assert_eq!(desktop.idle_status()["attached"], false);
}

#[test]
fn round2_cursor_callbacks_arrive_at_most_ten_hertz() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "cursor", 1);
    app.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.command(json!({"op":"pointer","kind":"move","x":50,"y":50}));
    bridge.barrier();
    app.wait_line("cursor-finished");
    let times: Vec<u32> = app
        .text()
        .lines()
        .filter_map(|s| s.strip_prefix("cursor-frame ").map(|n| n.parse().unwrap()))
        .collect();
    assert_eq!(times.len(), 4);
    assert!(times.windows(2).all(|t| t[1] - t[0] >= 99), "{times:?}");
}

#[test]
fn review_isolated_apps_and_bus_share_a_private_home() {
    let desktop = Desktop::with_spawn(Some(vec!["/bin/sh".into(), "-c".into(),
        "mkdir -p \"$HOME/.config\"; printf private > \"$HOME/.config/review-isolation\"; env > \"$XDG_RUNTIME_DIR/app-env.partial\"; mv \"$XDG_RUNTIME_DIR/app-env.partial\" \"$XDG_RUNTIME_DIR/app-env\"; exec sleep 30".into()]), |command, path| {
        command.env("XDG_SESSION_TYPE", "tty");
        // Inherited XDG paths must not escape the isolated HOME either.
        command.env("XDG_CONFIG_HOME", path.join("must-not-use-config"));
        command.env("XDG_CACHE_HOME", path.join("must-not-use-cache"));
        command.env("XDG_DATA_HOME", path.join("must-not-use-data"));
        command.env("XDG_STATE_HOME", path.join("must-not-use-state"));
    });
    wait_status(&desktop, |_| desktop.path.join("xdg/app-env").exists());
    let home = desktop.path.join("home");
    assert_eq!(
        fs::metadata(&home).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::read(home.join(".config/review-isolation")).unwrap(),
        b"private"
    );
    let app = fs::read_to_string(desktop.path.join("xdg/app-env")).unwrap();
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    let bus = log
        .lines()
        .find_map(|s| s.strip_prefix("D-Bus started: "))
        .unwrap();
    let bus_env = fs::read(format!("/proc/{bus}/environ")).unwrap();
    let home = format!("HOME={}", home.display());
    let backend = if app.lines().any(|s| s.starts_with("DISPLAY=")) {
        "GDK_BACKEND=wayland,x11"
    } else {
        "GDK_BACKEND=wayland"
    };
    for expected in [home.as_str(), "XDG_SESSION_TYPE=wayland", "WAYLAND_DISPLAY=wayland-0", backend] {
        assert!(app.lines().any(|s| s == expected), "app missing {expected}");
        assert!(bus_env.split(|b| *b == 0).any(|s| s == expected.as_bytes()), "bus missing {expected}");
    }
    for key in [
        "XDG_CONFIG_HOME=",
        "XDG_CACHE_HOME=",
        "XDG_DATA_HOME=",
        "XDG_STATE_HOME=",
    ] {
        assert!(!app.lines().any(|s| s.starts_with(key)));
        assert!(!bus_env
            .split(|b| *b == 0)
            .any(|s| s.starts_with(key.as_bytes())));
    }
}

#[test]
fn h2_gsettings_defaults_leave_user_preferences_in_charge() {
    let script = r#"
import json, os, subprocess
interface = 'org.gnome.desktop.interface'
keys = ['cursor-blink', 'enable-animations', 'gtk-theme',
        'font-antialiasing', 'font-hinting', 'font-rendering']
def read(schema, key, env=None):
    return subprocess.check_output(['gsettings', 'get', schema, key],
                                   env=env, text=True).strip()
values = {key: read(interface, key) for key in keys}
values['button-layout'] = read('org.gnome.desktop.wm.preferences', 'button-layout')
original = dict(os.environ, GSETTINGS_BACKEND='memory',
                GSETTINGS_SCHEMA_DIR='/usr/share/glib-2.0/schemas')
values['original-fonts'] = [read(interface, key, original) for key in keys[3:]]
subprocess.check_call(['gsettings', 'set', interface, 'cursor-blink', 'true'])
subprocess.check_call(['gsettings', 'set', interface, 'gtk-theme', 'UserTheme'])
values['user-blink'] = read(interface, 'cursor-blink')
values['user-theme'] = read(interface, 'gtk-theme')
print('H2_GSETTINGS ' + json.dumps(values), flush=True)
"#;
    for antialias in [false, true] {
        let desktop = Desktop::with_config(json!({
            "text_antialias": antialias,
            "app_argv": ["/usr/bin/python3", "-c", script],
        }), |command, _| {
            command.env("GSETTINGS_BACKEND", "dconf");
        });
        wait_log(&desktop, "\nH2_GSETTINGS ");
        let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
        let result: Value = serde_json::from_str(log.lines().find_map(|line|
            line.strip_prefix("H2_GSETTINGS ")).unwrap()).unwrap();
        assert_eq!(result["cursor-blink"], "false");
        assert_eq!(result["enable-animations"], "false");
        assert_eq!(result["gtk-theme"], "'RMDE'");
        assert_eq!(result["button-layout"], "':minimize,maximize,close'");
        let fonts = json!([result["font-antialiasing"], result["font-hinting"],
                           result["font-rendering"]]);
        assert_eq!(fonts, if antialias { result["original-fonts"].clone() }
            else { json!(["'none'", "'full'", "'manual'"]) });
        assert_eq!(result["user-blink"], "true");
        assert_eq!(result["user-theme"], "'UserTheme'");
        assert!(desktop.path.join("home/.config/dconf/user").is_file());
    }
}

#[test]
fn h2_missing_schema_compiler_keeps_the_ini_defaults() {
    let desktop = Desktop::with_spawn(Some(vec!["/bin/sh".into(), "-c".into(),
        "printf 'H2_SCHEMA_DIR=<%s>\\n' \"${GSETTINGS_SCHEMA_DIR-}\"".into()]), |command, path| {
        let empty = path.join("empty-bin");
        fs::create_dir(&empty).unwrap();
        command.env("PATH", empty).env_remove("GSETTINGS_SCHEMA_DIR");
    });
    wait_log(&desktop, "H2_SCHEMA_DIR=<>");
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert!(log.contains("GSettings defaults skipped: glib-compile-schemas:"), "{log}");
    for version in ["gtk-3.0", "gtk-4.0"] {
        let ini = fs::read_to_string(desktop.path.join("defaults").join(version)
            .join("settings.ini")).unwrap();
        assert!(ini.contains("gtk-cursor-blink=false"));
        assert!(ini.contains("gtk-enable-animations=false"));
    }
}

#[test]
fn h2_gtk_consumes_the_session_defaults() {
    let desktop = Desktop::with_spawn(Some(vec![
        support::fixture("gtk-churn").to_string_lossy().into_owned(),
        "defaults".into(), "1".into(),
    ]), |command, _| {
        command.env("GSETTINGS_BACKEND", "memory");
    });
    wait_log(&desktop, "H2_GTK_DEFAULTS ");
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert!(log.lines().any(|line|
        line == "H2_GTK_DEFAULTS 0 0 :minimize,maximize,close"), "{log}");
}

#[test]
fn review_app_stdout_and_stderr_rotate_without_an_unbounded_old_file() {
    let desktop = Desktop::new(Some(vec![
        "/bin/sh".into(),
        "-c".into(),
        "head -c 3145728 /dev/zero; head -c 3145728 /dev/zero >&2; printf '\\nLOG-TAIL\\n'; exec sleep 60"
            .into(),
    ]));
    wait_status(&desktop, |_| {
        fs::read(desktop.path.join("apps.log"))
            .unwrap_or_default()
            .windows(10)
            .any(|s| s == b"\nLOG-TAIL\n")
    });
    for name in ["apps.log", "apps.log.1"] {
        let meta = fs::metadata(desktop.path.join(name)).unwrap();
        assert!(meta.len() <= 1024 * 1024, "{name}: {}", meta.len());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.barrier();
}

#[test]
fn round2_deleted_app_log_is_reopened_on_the_next_write() {
    let desktop = Desktop::new(None);
    let log = desktop.path.join("apps.log");
    fs::remove_file(&log).unwrap();
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.close();
    wait_status(&desktop, |_| {
        fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("ended:")
    });
    assert_eq!(
        fs::metadata(&log).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn review_dbus_failures_retry_at_ten_seconds_and_stop_after_three() {
    let desktop = Desktop::new(None);
    let log_path = desktop.path.join("apps.log");
    let log = fs::read_to_string(&log_path).unwrap();
    let bus: i32 = log
        .lines()
        .find_map(|s| s.strip_prefix("D-Bus started: "))
        .unwrap()
        .parse()
        .unwrap();
    wait_status(&desktop, |_| desktop.path.join("xdg/bus").exists());
    // A directory at the bus socket simulates a restart failure without replacing the executable.
    fs::remove_file(desktop.path.join("xdg/bus")).unwrap();
    fs::create_dir(desktop.path.join("xdg/bus")).unwrap();
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(bus).unwrap(),
        rustix::process::Signal::KILL,
    )
    .unwrap();
    let start = Instant::now();
    let mut attempts = vec![];
    while start.elapsed() < Duration::from_secs(24) {
        let log = fs::read_to_string(&log_path).unwrap();
        let count = log.matches("D-Bus could not start:").count();
        if count > attempts.len() {
            attempts.push(start.elapsed());
        }
        if log.contains("D-Bus disabled after three consecutive failures") {
            break;
        }
        desktop.app_status();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        attempts.len(),
        2,
        "{}",
        fs::read_to_string(&log_path).unwrap()
    );
    assert!(attempts[0] >= Duration::from_secs(9));
    assert!(attempts[1] - attempts[0] >= Duration::from_secs(9));
    std::thread::sleep(Duration::from_secs(11));
    assert_eq!(
        fs::read_to_string(&log_path)
            .unwrap()
            .matches("D-Bus could not start:")
            .count(),
        2
    );
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.barrier();
}

#[test]
fn review_stream_fills_negotiated_caps_and_idle_host_sleeps() {
    let _guard = LOAD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let storm = Path::new(env!("CARGO_MANIFEST_DIR")).join("../build/storm");
    for cap in [128_000u64, 1_000_000] {
        let desktop = Desktop::with_spawn(
            Some(vec![storm.to_string_lossy().into_owned()]),
            |_, path| {
                let config_path = path.join("config.json");
                let mut config: Value =
                    serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
                config["server_max_bps"] = json!(cap);
                fs::write(config_path, serde_json::to_vec(&config).unwrap()).unwrap();
            },
        );
        let mut bridge = desktop.bridge();
        bridge.hello();
        let pump = |bridge: &mut Bridge, seconds| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(seconds) {
                let packet = bridge.recv().expect("stream closed");
                if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE) {
                    bridge.applied(packet.seq);
                }
            }
        };
        pump(&mut bridge, 4);
        let before = desktop.app_status()["bytes_sent"].as_u64().unwrap();
        let start = Instant::now();
        pump(&mut bridge, 5);
        let status = desktop.app_status();
        let rate = (status["bytes_sent"].as_u64().unwrap() - before) as f64
            / start.elapsed().as_secs_f64();
        eprintln!("cap {cap}: {rate:.0} bytes/s; {}", desktop.path.display());
        assert!(
            rate >= cap as f64 * 0.85 && rate <= cap as f64 * 1.1,
            "cap {cap}: {rate} B/s"
        );
        assert!(status["max_queue"].as_u64().unwrap() <= (cap * 64).div_ceil(1000).max(8192) * 2);
        assert!(status["max_unapplied_bytes"].as_u64().unwrap() <= 65536);
    }
    let desktop = Desktop::new(None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    // Keep the idle sample between scheduled taskbar clock updates.
    let second = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() % 60;
    if second >= 56 {
        std::thread::sleep(Duration::from_secs(61 - second));
    }
    bridge.barrier();
    std::thread::sleep(Duration::from_millis(300));
    let switches = || {
        fs::read_to_string(format!("/proc/{}/status", desktop.child.id()))
            .unwrap()
            .lines()
            .filter(|line| line.contains("ctxt_switches:"))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let before = switches();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(before, switches());
}

#[test]
fn takeover_requires_consent_for_the_current_viewer_on_the_same_connection() {
    let desktop = Desktop::new(None);
    let mut first = desktop.bridge();
    first.hello();
    let challenge = |bridge: &mut Bridge, mut request: Value, generation: u64| {
        bridge.send(wire::HELLO, 0, request.clone());
        let reply = bridge.recv().unwrap();
        assert_eq!((reply.kind, reply.seq), (wire::REPLY, 0));
        assert_eq!(wire::object(&reply.payload).unwrap(), json!({"takeover": generation,"attached":true}));
        request["takeover"] = json!(generation);
        request
    };
    let mut cancelled = desktop.bridge();
    let approval = challenge(&mut cancelled, hello(), first.generation);
    first.key();
    first.barrier();
    cancelled.close();
    let mut unrelated = desktop.bridge();
    unrelated.send(wire::HELLO, 0, approval);
    assert!(unrelated.recv().is_none());

    let mut invalid = desktop.bridge();
    let mut approval = challenge(&mut invalid, hello(), first.generation);
    approval["credit_bytes"] = json!(1);
    invalid.send(wire::HELLO, 0, approval);
    assert!(invalid.recv().is_none());
    first.barrier();
    assert_eq!(desktop.status()["input_keys"], json!([42]));

    let mut pending = desktop.bridge();
    let approval = challenge(&mut pending, hello(), first.generation);
    let mut second = desktop.bridge();
    second.hello();
    let current = challenge(&mut pending, approval, second.generation);
    second.barrier();
    assert_eq!(desktop.status()["generation"], second.generation);
    pending.send(wire::HELLO, 0, current);
    assert_eq!(pending.recv().unwrap().kind, wire::WELCOME);
    assert_eq!(desktop.status()["generation"], second.generation + 1);
}

#[test]
fn disconnect_keeps_the_wayland_application_and_desktop_alive() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "healthy", 1);
    app.wait_line("ready");
    let mut viewer = desktop.bridge();
    viewer.hello();
    let before = desktop.status();
    let y = before["height"].as_i64().unwrap() as i32 - rdapps::shell::Taskbar::height() / 2;
    for key in [1, 28] {
        for down in [true, false] {
            click(&mut viewer, 20, y, down);
        }
        let status = desktop.status();
        let menu = status["scene"]["windows"].as_array().unwrap().iter()
            .find(|w| w["app_id"] == "shell:popup").unwrap();
        let [x, y, w, h]: [i32; 4] = serde_json::from_value(menu["rect"].clone()).unwrap();
        for down in [true, false] {
            click(&mut viewer, x + 3 * w / 4, y + h - 18, down);
        }
        assert!(desktop.status()["scene"]["windows"].as_array().unwrap().iter()
            .any(|w| w["title"] == "Disconnect from RMDE?"));
        viewer.command(json!({"op":"key","key":key,"state":1}));
        if key == 1 {
            viewer.command(json!({"op":"key","key":key,"state":0}));
            viewer.barrier();
            assert_eq!(desktop.status()["attached"], true);
        }
    }
    let mut notices = vec![];
    while let Some(packet) = viewer.recv() {
        if packet.kind == wire::REVOKED {
            notices.push(wire::object(&packet.payload).unwrap());
        }
    }
    assert_eq!(notices, [json!({"generation": viewer.generation, "reason":"user_disconnect"})]);
    let after = desktop.idle_status();
    assert_eq!(after["session_id"], before["session_id"]);
    assert_eq!(after["pid"], before["pid"]);
    assert_eq!(after["input_keys"], json!([]));
    let mut resumed = desktop.bridge();
    resumed.hello();
    resumed.key();
    resumed.barrier();
    app.wait_line("key");
}

#[test]
fn attachment_validation_precedes_takeover_and_bridge_death_releases_input() {
    let desktop = Desktop::new(None);
    let baseline = desktop.app_status();
    let mut first = desktop.bridge();
    first.hello();
    first.key();
    // PONG is a barrier after the key command on this attachment.
    first.send(wire::PING, 17, json!({"generation":first.generation}));
    loop {
        if first.recv().unwrap().kind == wire::PONG {
            break;
        }
    }
    assert_eq!(desktop.app_status()["input_keys"], json!([42]));
    for (field, value) in [
        ("render_mode", json!("windows-v2")),
        ("credit_bytes", json!(true)),
        ("window_cache_bytes", json!(3)),
        ("keyboard", json!({"layout":"../bad"})),
    ] {
        let mut invalid = desktop.bridge();
        let mut request = hello();
        request[field] = value;
        invalid.send(wire::HELLO, 0, request);
        assert!(invalid.recv().is_none());
        let status = desktop.app_status();
        assert_eq!(status["generation"], first.generation);
        assert_eq!(status["input_keys"], json!([42]));
    }
    let mut second = desktop.bridge();
    second.hello();
    let mut revoked = false;
    while let Some(packet) = first.recv() {
        if packet.kind == wire::REVOKED {
            assert_eq!(
                wire::object(&packet.payload).unwrap()["reason"],
                "replaced_by_new_login"
            );
            revoked = true;
        }
    }
    assert!(revoked);
    assert_eq!(second.generation, first.generation + 1);
    assert_eq!(desktop.app_status()["input_keys"], json!([]));
    second.key();
    second.send(wire::PING, 18, json!({"generation":second.generation}));
    loop {
        if second.recv().unwrap().kind == wire::PONG {
            break;
        }
    }
    second.child.kill().unwrap();
    second.child.wait().unwrap();
    let status = desktop.idle_status();
    assert_eq!(status["input_keys"], json!([]));
    assert_eq!(status["synthetic_releases"], 2);
    assert_eq!(status["pid"], baseline["pid"]);
    assert_eq!(status["session_id"], baseline["session_id"]);
}

#[test]
fn runtime_config_lock_and_descriptor_checks_fail_without_replacing_the_desktop() {
    let desktop = Desktop::new(None);
    let output = Command::new(host_binary())
        .args(["daemon", "--config"])
        .arg(desktop.path.join("config.json"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--config requires --runtime"));
    let second = desktop.command("daemon").output().unwrap();
    assert!(!second.status.success());
    let target = desktop.path.join("linked");
    std::os::unix::fs::symlink(&desktop.path, &target).unwrap();
    assert!(!Command::new(host_binary())
        .args(["status", "--runtime"])
        .arg(&target)
        .output()
        .unwrap()
        .status
        .success());
    let config = desktop.path.join("unsafe.json");
    fs::write(&config, "{}").unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o666)).unwrap();
    let isolated = desktop.path.join("unsafe-runtime");
    let output = Command::new(host_binary())
        .args(["daemon", "--runtime"])
        .arg(&isolated)
        .arg("--config")
        .arg(&config)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsafe session config"));
    let mut current = desktop.bridge();
    current.hello();
    use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
    let socket = std::os::unix::net::UnixStream::connect(desktop.path.join("attach.sock")).unwrap();
    let file = fs::File::open("/dev/null").unwrap();
    let fds = [file.as_fd(), file.as_fd()];
    let mut space = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    assert!(ancillary.push(SendAncillaryMessage::ScmRights(&fds)));
    sendmsg(
        &socket,
        &[std::io::IoSlice::new(b"F")],
        &mut ancillary,
        SendFlags::NOSIGNAL,
    )
    .unwrap();
    let mut socket = socket;
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    assert_eq!(socket.read(&mut [0u8; 1]).unwrap(), 0);
    assert_eq!(desktop.app_status()["generation"], current.generation);
    current.close();
    assert_eq!(desktop.idle_status()["pid"], desktop.child.id());
}

fn resources(pid: u32) -> (u64, usize, usize, usize) {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let rss = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024;
    let fds = fs::read_dir(format!("/proc/{pid}/fd")).unwrap().count();
    let mappings = fs::read_to_string(format!("/proc/{pid}/maps"))
        .unwrap()
        .lines()
        .count();
    let threads = fs::read_dir(format!("/proc/{pid}/task")).unwrap().count();
    (rss, fds, mappings, threads)
}

fn fd_targets(pid: u32) -> std::collections::BTreeMap<u32, String> {
    fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let number = entry.file_name().to_str().unwrap().parse().unwrap();
            let target = fs::read_link(entry.path())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|e| format!("closed during sample: {e}"));
            (number, target)
        })
        .collect()
}

fn settled_resources(pid: u32) -> (u64, usize, usize, usize) {
    // SHM drops, management sockets and poller's output-fd clones are asynchronous.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut quiet = Instant::now();
    let mut last = resources(pid);
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let current = resources(pid);
        if current != last {
            quiet = Instant::now();
            last = current;
        }
        if quiet.elapsed() >= Duration::from_millis(100) {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "resources did not settle: {current:?}; fds: {:?}",
            fd_targets(pid)
        );
    }
}

fn mapping_usage(pid: u32) -> (usize, u64) {
    let mut files = 0;
    let mut anonymous = 0;
    for line in fs::read_to_string(format!("/proc/{pid}/maps"))
        .unwrap()
        .lines()
    {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields[4] != "0" {
            files += 1;
        } else {
            let (start, end) = fields[0].split_once('-').unwrap();
            anonymous +=
                u64::from_str_radix(end, 16).unwrap() - u64::from_str_radix(start, 16).unwrap();
        }
    }
    (files, anonymous)
}

#[test]
fn fifteen_hundred_attach_detach_and_takeover_cycles_keep_host_resources_flat() {
    let _guard = LOAD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let binary = support::fixture("capture-client");
    let desktop = Desktop::new(Some(vec![
        "/usr/bin/env".into(),
        "CAPTURE_STATIC=1".into(),
        binary.to_string_lossy().into_owned(),
    ]));
    let deadline = Instant::now() + Duration::from_secs(5);
    while desktop.app_status()["scene"]["windows"]
        .as_array()
        .unwrap()
        .is_empty()
    {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut current: Option<Bridge> = None;
    let mut baseline = None;
    let mut baseline_maps = None;
    for cycle in 0..1500 {
        let mut next = desktop.bridge();
        next.hello();
        loop {
            let packet = next.recv().unwrap();
            if packet.kind == wire::WINDOW_TILE {
                next.applied(packet.seq);
                break;
            }
        }
        if let Some(mut previous) = current.take() {
            while previous.recv().is_some() {}
            previous.child.wait().unwrap();
        }
        if cycle % 3 == 0 {
            next.close();
        } else if cycle % 3 == 1 {
            next.child.kill().unwrap();
            next.child.wait().unwrap();
        } else {
            current = Some(next);
        }
        if cycle == 99 {
            if let Some(mut c) = current.take() {
                c.close();
            }
            desktop.idle_status();
            std::thread::sleep(Duration::from_millis(30));
            baseline = Some(resources(desktop.child.id()));
            baseline_maps = Some(mapping_usage(desktop.child.id()));
        }
    }
    if let Some(mut c) = current.take() {
        c.close();
    }
    desktop.idle_status();
    std::thread::sleep(Duration::from_millis(30));
    let after = resources(desktop.child.id());
    let before = baseline.unwrap();
    let before_maps = baseline_maps.unwrap();
    let after_maps = mapping_usage(desktop.child.id());
    eprintln!(
        "1500 attachment cycles: after 100={before:?}, after 1500={after:?}; {}",
        desktop.path.display()
    );
    fs::write(
        desktop.path.join("resources.json"),
        serde_json::to_vec_pretty(&json!({"after_100":before,"after_1500":after, "before_file_maps_and_anon_bytes":before_maps, "after_file_maps_and_anon_bytes":after_maps})).unwrap(),
    )
    .unwrap();
    assert!(
        after.0 <= before.0 + 2 * 1024 * 1024,
        "RSS increased: {before:?} -> {after:?}"
    );
    assert_eq!(after.1, before.1, "fd leak");
    assert_eq!(after_maps.0, before_maps.0, "file/SHM mapping leak");
    assert!(
        after_maps.1 <= before_maps.1 + 2 * 1024 * 1024,
        "anonymous mapping growth: {before_maps:?} -> {after_maps:?}"
    );
}

struct WaylandApp {
    child: Child,
    log: PathBuf,
}
impl WaylandApp {
    fn new(desktop: &Desktop, mode: &str, cycles: usize) -> Self {
        let log = desktop.path.join(format!(
            "{mode}-{}.log",
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        let file = fs::File::create(&log).unwrap();
        let child = Command::new(support::fixture("wayland-client"))
            .arg(mode)
            .arg(cycles.to_string())
            .env("HOME", desktop.path.join("home"))
            .env("XDG_CONFIG_HOME", desktop.path.join("home/.config"))
            .env("XDG_RUNTIME_DIR", desktop.path.join("xdg"))
            .env("WAYLAND_DISPLAY", "wayland-0")
            .stdin(Stdio::piped())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        Self { child, log }
    }
    fn text(&self) -> String {
        fs::read_to_string(&self.log).unwrap()
    }
    fn wait_line(&mut self, line: &str) {
        let end = Instant::now() + Duration::from_secs(8);
        loop {
            if self.text().lines().any(|s| s == line) {
                return;
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "app exited: {}",
                self.text()
            );
            assert!(Instant::now() < end, "missing {line}: {}", self.text());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn exit(&mut self) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{}: {}", status, self.text());
                return;
            }
            assert!(Instant::now() < end, "app hung: {}", self.text());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for WaylandApp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Bridge {
    fn command(&mut self, mut value: Value) {
        value["generation"] = json!(self.generation);
        self.send(wire::COMMAND, 0, value);
    }
    fn barrier(&mut self) {
        self.send(wire::PING, 991, json!({"generation":self.generation}));
        loop {
            let p = self.recv().expect("controller detached");
            if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE) {
                self.applied(p.seq);
            }
            if p.kind == wire::SCENE {
                self.scene = rdproto::scene::decode(&p.payload, wire::CACHE_BYTES, rdproto::tile::PixelFormat::Rgb332)
                    .unwrap()
                    .1;
            }
            if p.kind == wire::PONG && p.seq == 991 {
                break;
            }
        }
    }
}
fn wait_status(desktop: &Desktop, condition: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let status = desktop.app_status();
        if condition(&status) {
            return status;
        }
        assert!(Instant::now() < end, "status did not converge: {status}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
/// Inside the first window's taskbar button, past Start and the two apps
/// pinned by default (Files, Terminal), each 48 pixels wide.
fn first_window_button() -> i32 {
    3 * 48 + 9 * rdui::cell().0 + 16
}

fn click(bridge: &mut Bridge, x: i32, y: i32, down: bool) {
    bridge.command(
        json!({"op":"pointer","kind":"button","x":x,"y":y,"button":272,"state":i32::from(down)}),
    );
    bridge.barrier();
}

#[test]
fn shm_sigbus_protocol_errors_and_dead_owner_leave_other_apps_usable() {
    let desktop = Desktop::new(None);
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    for mode in ["truncate", "bad-id", "bad-args"] {
        let mut app = WaylandApp::new(&desktop, mode, 1);
        app.wait_line("disconnected");
        app.exit();
        wait_status(&desktop, |s| {
            s["scene"]["windows"].as_array().unwrap().len() == 1
        });
        bridge.command(json!({"op":"key","key":21,"state":1}));
        bridge.command(json!({"op":"key","key":21,"state":0}));
        bridge.barrier();
        healthy.wait_line("key");
    }
    let mut owner = WaylandApp::new(&desktop, "owner", 1);
    owner.wait_line("copied");
    // The host fetched the selection before its owner died.
    std::thread::sleep(Duration::from_millis(30));
    owner.child.kill().unwrap();
    owner.child.wait().unwrap();
    wait_status(&desktop, |s| {
        s["scene"]["windows"].as_array().unwrap().len() == 1
    });
    healthy.wait_line("selection");
    healthy
        .child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"p")
        .unwrap();
    healthy.wait_line("pasted");
    let mut owner = WaylandApp::new(&desktop, "deadsource", 1);
    owner.wait_line("copied");
    std::thread::sleep(Duration::from_millis(50));
    let baseline = resources(desktop.child.id());
    for _ in 0..50 {
        bridge.command(json!({"op":"clipboard_get"}));
        loop {
            let p = bridge.recv().unwrap();
            if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE) {
                bridge.applied(p.seq);
            }
            if p.kind == wire::CLIPBOARD {
                let v = wire::object(&p.payload).unwrap();
                assert_eq!(v["total"], 18);
                assert_eq!(v["b64"], "cmV0YWluZWQgY2xpcGJvYXJk");
                break;
            }
        }
    }
    let after = resources(desktop.child.id());
    assert!(
        after.0 <= baseline.0 + 2 * 1024 * 1024,
        "{baseline:?} -> {after:?}"
    );
    assert_eq!((after.1, after.2), (baseline.1, baseline.2));
}

#[test]
fn clipboard_accepts_one_trailing_terminator_and_rejects_embedded_nuls() {
    let desktop = Desktop::new(None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    for (mode, expected) in [("terminated", "cmV0YWluZWQgY2xpcGJvYXJk"), ("embedded-null", "")] {
        let mut app = WaylandApp::new(&desktop, mode, 1);
        app.wait_line("copied");
        bridge.command(json!({"op":"clipboard_get"}));
        loop {
            let packet = bridge.recv().unwrap();
            if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE) {
                bridge.applied(packet.seq);
            }
            if packet.kind == wire::CLIPBOARD {
                assert_eq!(wire::object(&packet.payload).unwrap()["b64"], expected);
                break;
            }
        }
    }
}

#[test]
fn ungrabbed_popup_stays_above_the_taskbar_and_preserves_parent_focus() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "ungrabbed", 1);
    app.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    let status = desktop.app_status();
    let parent = status["scene"]["windows"].as_array().unwrap().iter()
        .find(|w| w["title"] == "ungrabbed").unwrap();
    let (x, y) = (parent["rect"][0].as_i64().unwrap() as i32 + 10, parent["rect"][1].as_i64().unwrap() as i32 + 10);
    click(&mut bridge, x, y, true);
    app.wait_line("popup");
    click(&mut bridge, x, y, false);
    let menu = |w: &Value| w["rect"][2] == 128 && w["rect"][3] == 96 && w["parent"] == parent["id"];
    wait_status(&desktop, |s| s["scene"]["windows"].as_array().unwrap().iter().any(menu));
    let status = desktop.status();
    let windows = status["scene"]["windows"].as_array().unwrap();
    let popup = windows.iter().find(|w| menu(w)).unwrap();
    let bar = windows.iter().find(|w| w["app_id"] == "shell:taskbar").unwrap();
    let x = popup["rect"][0].as_i64().unwrap() as i32;
    let y = popup["rect"][1].as_i64().unwrap() as i32;
    assert!(y + 96 <= bar["rect"][1].as_i64().unwrap() as i32);
    assert_eq!(popup["focused"], false);
    click(&mut bridge, x+2, y+2, true);
    click(&mut bridge, x+2, y+2, false);
    assert!(desktop.app_status()["scene"]["windows"].as_array().unwrap().iter()
        .any(|w| w["title"] == "ungrabbed" && w["focused"] == true));

    // A browser context menu has no keyboard grab. Alt+F4 must dismiss
    // that popup before a second Alt+F4 reaches its owner.
    let alt_f4 = |bridge: &mut Bridge| {
        for (key, state) in [(56, 1), (62, 1), (62, 0), (56, 0)] {
            bridge.command(json!({"op":"key","key":key,"state":state}));
        }
        bridge.barrier();
    };
    alt_f4(&mut bridge);
    app.wait_line("popup_done");
    assert!(!app.text().contains("top_close"));
    assert!(desktop.app_status()["scene"]["windows"].as_array().unwrap().iter()
        .any(|w| menu(w) && w["minimized"] == true));
    alt_f4(&mut bridge);
    app.wait_line("top_close");
}

#[test]
fn ping_timeout_breaks_a_popup_grab_and_marks_the_app_unresponsive() {
    let desktop = Desktop::new(None);
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let mut app = WaylandApp::new(&desktop, "nopong", 1);
    app.wait_line("ready");
    let status = desktop.app_status();
    let w = status["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == "nopong")
        .unwrap();
    let (x, y) = (
        w["rect"][0].as_i64().unwrap() as i32 + 10,
        w["rect"][1].as_i64().unwrap() as i32 + 10,
    );
    let mut bridge = desktop.bridge();
    bridge.hello();
    click(&mut bridge, x, y, true);
    app.wait_line("grab");
    wait_status(&desktop, |s| s["input_grab"] == true);
    wait_status(&desktop, |s| {
        s["scene"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["title"] == "nopong" && w["responding"] == false)
    });
    app.wait_line("popup_done");
    assert_eq!(desktop.app_status()["input_grab"], false);
    assert_eq!(desktop.app_status()["input_buttons"], json!([]));
    assert!(fs::read_to_string(desktop.path.join("apps.log"))
        .unwrap()
        .contains("app not responding"));
    app.child.kill().unwrap();
    app.child.wait().unwrap();
    wait_status(&desktop, |s| {
        s["scene"]["windows"].as_array().unwrap().len() == 1
    });
    bridge.command(json!({"op":"key","key":21,"state":1}));
    bridge.barrier();
    healthy.wait_line("key");
}

#[test]
fn pointer_lock_and_confinement_deliver_relative_motion_and_end_on_detach() {
    let desktop = Desktop::new(None);
    for mode in ["lock", "confine"] {
        let mut app = WaylandApp::new(&desktop, mode, 1);
        app.wait_line("ready");
        let s = desktop.app_status();
        let w = &s["scene"]["windows"][0];
        let x = w["rect"][0].as_i64().unwrap() as i32;
        let y = w["rect"][1].as_i64().unwrap() as i32;
        let mut bridge = desktop.bridge();
        bridge.hello();
        click(&mut bridge, x + 10, y + 10, true);
        app.wait_line(if mode == "lock" { "locked" } else { "confined" });
        click(&mut bridge, x + 10, y + 10, false);
        for (dx, dy) in [(20, 20), (80, 80)] {
            bridge.command(json!({"op":"pointer","kind":"move","x":x+dx,"y":y+dy}));
            bridge.barrier();
            app.wait_line(if dx == 20 {
                "relative 10 10"
            } else {
                "relative 60 60"
            });
        }
        assert!(!app.text().contains("motion 80 80"));
        if mode == "lock" {
            assert!(!app.text().contains("motion 20 20"));
        } else {
            app.wait_line("motion 20 20");
        }
        bridge.close();
        app.wait_line(if mode == "lock" {
            "unlocked"
        } else {
            "unconfined"
        });
        assert_eq!(desktop.idle_status()["input_grab"], false);
        app.child.kill().unwrap();
        app.child.wait().unwrap();
        wait_status(&desktop, |s| {
            s["scene"]["windows"].as_array().unwrap().is_empty()
        });
    }
}

#[test]
fn orphaned_app_is_reaped_and_stop_kills_its_detached_child() {
    let binary = support::fixture("wayland-client");
    let path = support::scratch().join("orphan.pid");
    let mut desktop = Desktop::new(Some(vec![
        binary.to_string_lossy().into_owned(),
        "orphan".into(),
        path.to_string_lossy().into_owned(),
    ]));
    let end = Instant::now() + Duration::from_secs(5);
    // The file can be there before the number is.
    let pid: u32 = loop {
        if let Ok(pid) = fs::read_to_string(&path).unwrap_or_default().trim().parse() {
            break pid;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(5));
    };
    wait_status(&desktop, |s| {
        !s["app_exit_codes"].as_array().unwrap().is_empty()
    });
    assert!(desktop.command("stop").status().unwrap().success());
    assert!(desktop.child.wait().unwrap().success());
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
}

#[test]
fn app_nonzero_status_is_reported_separately_from_a_crash() {
    let desktop = Desktop::new(Some(vec![
        support::fixture("wayland-client").to_string_lossy().into_owned(), "cancel".into(),
    ]));
    let mut bridge = desktop.bridge();
    bridge.hello();
    wait_status(&desktop, |s| !rect(s, "cancel").is_null());
    for (key, state) in [(56, 1), (62, 1), (62, 0), (56, 0)] {
        bridge.command(json!({"op":"key","key":key,"state":state}));
    }
    bridge.barrier();
    wait_status(&desktop, |s| s["app_exit_codes"].as_array().unwrap().iter()
        .any(|v| v["exit_code"] == 1 && v["app"] == "cancel"));
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert!(log.contains("cancel exited with status 1."), "{log}");
    assert!(!log.contains("cancel quit unexpectedly"), "{log}");
}

#[test]
fn app_crash_is_named_and_dbus_is_restarted_without_restarting_apps() {
    let desktop = Desktop::new(Some(vec![
        support::fixture("wayland-client").to_string_lossy().into_owned(),
        "healthy".into(),
    ]));
    let status = wait_status(&desktop, |s| {
        s["scene"]["windows"].as_array().unwrap().len() == 1
    });
    let pid = status["scene"]["windows"][0]["pid"].as_u64().unwrap() as i32;
    let mut survivor = WaylandApp::new(&desktop, "survivor", 1);
    survivor.wait_line("ready");
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid).unwrap(),
        rustix::process::Signal::KILL,
    )
    .unwrap();
    wait_status(&desktop, |s| {
        s["app_exit_codes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["pid"] == pid && v["signal"] == 9 && v["app"] == "healthy")
    });
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert!(log.contains("healthy quit unexpectedly"));
    if let Some(bus) = log.lines().find_map(|s| s.strip_prefix("D-Bus started: ")) {
        let bus: i32 = bus.parse().unwrap();
        let stat = fs::read_to_string(format!("/proc/{bus}/status")).unwrap();
        assert!(stat
            .lines()
            .any(|l| l == format!("PPid:\t{}", desktop.child.id())));
        rustix::process::kill_process(
            rustix::process::Pid::from_raw(bus).unwrap(),
            rustix::process::Signal::KILL,
        )
        .unwrap();
        wait_status(&desktop, |_| {
            fs::read_to_string(desktop.path.join("apps.log"))
                .unwrap()
                .matches("D-Bus started:")
                .count()
                == 2
        });
    }
    let status = wait_status(&desktop, |s| {
        s["scene"]["windows"].as_array().unwrap().len() == 1
    });
    assert_eq!(status["scene"]["windows"][0]["title"], "survivor");
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.command(json!({"op":"key","key":21,"state":1}));
    bridge.barrier();
    survivor.wait_line("key");
}

#[test]
fn pool_connection_and_mid_commit_crash_churn_release_host_resources() {
    let _guard = LOAD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let desktop = Desktop::new(None);
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    for mode in ["pools", "connect", "crash"] {
        let mut baseline = None;
        let mut halfway = None;
        let mut warm_mappings = None;
        let batches = if mode == "crash" { 20 } else { 40 };
        for batch in 0..batches {
            if mode == "crash" {
                for _ in 0..50 {
                    let mut app = WaylandApp::new(&desktop, mode, 1);
                    app.wait_line("ready");
                    app.child.kill().unwrap();
                    app.child.wait().unwrap();
                }
            } else {
                let mut app = WaylandApp::new(&desktop, mode, 50);
                app.exit();
            }
            wait_status(&desktop, |s| {
                s["scene"]["windows"].as_array().unwrap().len() == 1
            });
            if batch == 1 {
                baseline = Some(settled_resources(desktop.child.id()));
                fs::write(
                    desktop.path.join(format!("{mode}-100.maps")),
                    fs::read(format!("/proc/{}/maps", desktop.child.id())).unwrap(),
                )
                .unwrap();
            }
            if batch == batches / 2 {
                halfway = Some(settled_resources(desktop.child.id()));
                warm_mappings = Some(mapping_usage(desktop.child.id()));
            }
        }
        let before = baseline.unwrap();
        let after = settled_resources(desktop.child.id());
        let mappings = mapping_usage(desktop.child.id());
        fs::write(
            desktop.path.join(format!("{mode}-resources.json")),
            serde_json::to_vec(&json!({"after_100":before,"halfway":halfway,"after":after,
                "warm_file_maps_and_anon_bytes":warm_mappings,"final_file_maps_and_anon_bytes":mappings}))
                .unwrap(),
        )
        .unwrap();
        eprintln!(
            "{mode} churn: {before:?} -> {after:?}, {}",
            desktop.path.display()
        );
        assert!(after.0 <= before.0 + 256 * 1024, "{before:?} -> {after:?}");
        fs::write(
            desktop.path.join(format!("{mode}-final.maps")),
            fs::read(format!("/proc/{}/maps", desktop.child.id())).unwrap(),
        )
        .unwrap();
        assert_eq!(after.1, before.1);
        let warm_mappings = warm_mappings.unwrap();
        assert_eq!(
            mappings.0, warm_mappings.0,
            "file/SHM mappings grew after warmup"
        );
        // musl splits and coalesces allocator VMAs; bound their bytes as well as RSS.
        assert!(
            mappings.1 <= warm_mappings.1 + 256 * 1024,
            "anonymous mappings grew: {warm_mappings:?} -> {mappings:?}"
        );
        assert_eq!(after.3, before.3);
        assert!(after.3 <= 2, "only the event loop and SHM unmap helper");
    }
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.command(json!({"op":"key","key":21,"state":1}));
    bridge.barrier();
    healthy.wait_line("key");
}

#[test]
fn gtk_resize_and_window_churn_keep_host_memory_bounded() {
    let _guard = LOAD_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = support::fixture("gtk-churn");
    for mode in ["resize", "windows"] {
        let home = support::scratch().join(format!("gtk-{mode}-home"));
        fs::create_dir(&home).unwrap();
        let desktop = Desktop::new(Some(vec![
            "/usr/bin/env".into(),
            format!("HOME={}", home.display()),
            format!("XDG_CONFIG_HOME={}", home.display()),
            path.to_string_lossy().into_owned(),
            mode.into(),
            "1000".into(),
        ]));
        let mut bridge = desktop.bridge();
        bridge.hello();
        let mut baseline = None;
        let mut baseline_fds = None;
        let mut warm_maps = None;
        let mut samples = vec![];
        let end = Instant::now() + Duration::from_secs(420);
        let mut last = 0;
        loop {
            bridge.barrier();
            let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
            let cycle = log
                .lines()
                .filter_map(|s| serde_json::from_str::<Value>(s).ok())
                .filter_map(|v| v["cycle"].as_u64())
                .last()
                .unwrap_or(0);
            if cycle >= last + 50 {
                let sample = settled_resources(desktop.child.id());
                samples.push((cycle, sample));
                last = cycle;
                if baseline.is_none() && cycle >= 100 {
                    baseline = Some(sample);
                    baseline_fds = Some(fd_targets(desktop.child.id()));
                }
                if warm_maps.is_none() && cycle >= 500 {
                    warm_maps = Some(sample.2);
                }
            }
            if cycle == 1000 {
                break;
            }
            assert!(Instant::now() < end, "GTK {mode} stalled at {cycle}: {log}");
            std::thread::sleep(Duration::from_millis(10));
        }
        let before = baseline.unwrap();
        let after = settled_resources(desktop.child.id());
        fs::write(
            desktop.path.join("gtk-resources.json"),
            serde_json::to_vec_pretty(&json!({"mode":mode,"samples":samples,"final":after,
                "baseline_fds":baseline_fds,"final_fds":fd_targets(desktop.child.id())}))
            .unwrap(),
        )
        .unwrap();
        eprintln!(
            "GTK {mode}: {before:?} -> {after:?}, {}",
            desktop.path.display()
        );
        assert!(
            after.0 <= before.0 + 2 * 1024 * 1024,
            "{before:?} -> {after:?}"
        );
        assert!(
            after.1 <= before.1,
            "{before:?} -> {after:?}; see gtk-resources.json in {}",
            desktop.path.display()
        );
        assert!(after.2 <= warm_maps.unwrap() + 1);
    }
}

#[test]
fn vp8_playback_negotiates_and_repairs_on_idle_without_another_commit() {
    use rdproto::video;
    let desktop = Desktop::new(None);
    // Take over an existing repaint storm. At 64 KB/s a lossless refresh of
    // this surface takes longer than a sampling interval.
    let mut previous = desktop.bridge();
    previous.hello();
    let mut app = WaylandApp::new(&desktop, "storm", 1);
    app.wait_line("ready");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        previous.barrier();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(desktop.app_status()["scene"]["windows"].as_array().unwrap()
        .iter().any(|w| w["storm"] == true));
    let mut bridge = desktop.bridge();
    let mut request = hello();
    request["extensions"] = json!([wire::PROFILE_EXTENSION, video::EXTENSION]);
    request["profile"] = json!("medium");
    request["max_bps"] = json!(64_000);
    let welcome = attach_with(&mut bridge, request);
    previous.close();
    assert_eq!(welcome["extensions"], json!([wire::PROFILE_EXTENSION, video::EXTENSION]));
    let mut frame = Vec::new();
    let mut decoded = 0;
    let mut decoder = rdvp8::Decoder::new((128, 96)).unwrap();
    let mut finished = None;
    let mut repaired = std::collections::BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(12);
    while repaired.len() < 6 {
        assert!(Instant::now() < deadline, "{}", desktop.status()["window_stream"]);
        let packet = bridge.recv().expect("VP8 client detached");
        match packet.kind {
            video::DATA => {
                let f = video::Fragment::parse(&packet.payload).unwrap();
                assert_eq!(f.region.coded, (128, 96));
                assert_eq!(f.frame, decoded + 1);
                assert_eq!(f.offset, frame.len());
                frame.extend_from_slice(f.bytes);
                if frame.len() == f.total {
                    decoder.decode(&frame).unwrap();
                    decoded += 1;
                    frame.clear();
                    if decoded == 4 {
                        app.child.stdin.as_mut().unwrap().write_all(b"s").unwrap();
                        app.wait_line("paused");
                    }
                }
            }
            video::END => {
                assert!(decoded >= 4 && frame.is_empty());
                finished = Some(video::Stream::parse(&packet.payload).unwrap());
            }
            wire::WINDOW_TILE => {
                let p = &packet.payload;
                if finished.is_some_and(|s| s.window == wire::u32_at(p, 0) && s.epoch == wire::u32_at(p, 4)) {
                    assert_eq!(p[16] & 2, 0, "repair depends on the previous tile");
                    repaired.insert((wire::u16_at(p, 8), wire::u16_at(p, 10)));
                }
            }
            wire::SCENE => {}
            _ => continue,
        }
        bridge.applied(packet.seq);
    }
    let stats = desktop.status()["window_stream"].clone();
    assert_eq!(stats["vp8_frames"], decoded);
    assert_eq!(stats["vp8_keyframes"], 1);
    bridge.close();
    let mut next = desktop.bridge();
    let welcome = attach_with(&mut next, hello());
    assert!(!welcome["extensions"].as_array().unwrap().contains(&json!(video::EXTENSION)));
    assert_eq!(desktop.status()["window_stream"]["vp8"], false);
}

#[test]
fn storm_callbacks_wait_for_delivery_and_stay_below_ten_hertz() {
    let desktop = Desktop::new(None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    let mut app = WaylandApp::new(&desktop, "storm", 1);
    app.wait_line("ready");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        bridge.barrier();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(desktop.app_status()["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["storm"] == true));
    let before = app.text().lines().filter(|s| *s == "frame").count();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(2) {
        bridge.barrier();
        std::thread::sleep(Duration::from_millis(5));
    }
    let after = app.text().lines().filter(|s| *s == "frame").count();
    assert!(
        after > before && after - before <= 21,
        "{before} -> {after}"
    );
    // With no reads/credit returns, the current frame must finish before another callback.
    std::thread::sleep(Duration::from_millis(800));
    let blocked = app.text().lines().filter(|s| *s == "frame").count();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        blocked,
        app.text().lines().filter(|s| *s == "frame").count()
    );
    bridge.barrier();
}

#[test]
fn wayland_event_flood_disconnects_only_the_nonreading_client() {
    use rdehost::compositor::Compositor;
    use smithay::reexports::wayland_server::Display;
    use std::os::{
        fd::AsRawFd,
        unix::{net::UnixStream, process::CommandExt},
    };
    let path = support::scratch().join("flood.log");
    let log = fs::File::create(&path).unwrap();
    let mut display = Display::<Compositor>::new().unwrap();
    let mut handle = display.handle();
    handle.set_default_max_buffer_size(1024 * 1024);
    let mut compositor = Compositor::new(handle.clone(), 1920, 1080).unwrap();
    let (server, client) = UnixStream::pair().unwrap();
    handle
        .insert_client(server, compositor.client_state())
        .unwrap();
    let fd = client.as_raw_fd();
    let mut command = Command::new(support::fixture("wayland-client"));
    command
        .arg("hang")
        .env("WAYLAND_SOCKET", fd.to_string())
        .stdin(Stdio::piped())
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut app = WaylandApp {
        child: command.spawn().unwrap(),
        log: path,
    };
    drop(client);
    let end = Instant::now() + Duration::from_secs(5);
    while !app.text().lines().any(|s| s == "ready") {
        display.dispatch_clients(&mut compositor).unwrap();
        compositor.frames(Instant::now());
        display.flush_clients().unwrap();
        assert!(Instant::now() < end, "{}", app.text());
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(compositor.windows.len(), 1);
    for _ in 0..100 {
        for i in 0..2000 {
            compositor.pointer(40 + i % 100, 40 + (i / 100) % 70, None);
        }
        display.flush_clients().unwrap();
        compositor.cleanup_clients(&mut display);
        display.dispatch_clients(&mut compositor).unwrap();
        if compositor.windows.is_empty() {
            break;
        }
    }
    assert!(
        compositor.windows.is_empty(),
        "nonreading client retained an unbounded event queue"
    );
    // A fresh normal client can still configure, receive SHM releases and answer input.
    let (server, client) = UnixStream::pair().unwrap();
    handle
        .insert_client(server, compositor.client_state())
        .unwrap();
    let fd = client.as_raw_fd();
    let path = support::scratch().join("after-flood.log");
    let log = fs::File::create(&path).unwrap();
    let mut command = Command::new(support::fixture("wayland-client"));
    command
        .arg("healthy")
        .env("WAYLAND_SOCKET", fd.to_string())
        .stdin(Stdio::piped())
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let healthy = WaylandApp {
        child: command.spawn().unwrap(),
        log: path,
    };
    drop(client);
    let end = Instant::now() + Duration::from_secs(5);
    while !healthy.text().lines().any(|s| s == "ready") {
        display.dispatch_clients(&mut compositor).unwrap();
        compositor.frames(Instant::now());
        display.flush_clients().unwrap();
        assert!(Instant::now() < end, "{}", healthy.text());
        std::thread::sleep(Duration::from_millis(2));
    }
    compositor.key(21, true);
    display.flush_clients().unwrap();
    while !healthy.text().lines().any(|s| s == "key") {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    }
    app.child.kill().unwrap();
    app.child.wait().unwrap();
}

fn resize_hello(size: Option<(u32, u32, u32)>) -> Value {
    let mut value = hello();
    value["extensions"] = json!(["wheel-v1", "keymap-v1", "resize-v1"]);
    if let Some((width, height, scale)) = size {
        value["desktop_size"] = json!({"width":width,"height":height,"scale":scale});
    }
    value
}
fn attach_with(bridge: &mut Bridge, mut value: Value) -> Value {
    let lanes = value["extensions"].as_array().is_some_and(|e| e.contains(&json!("lanes-v1")));
    bridge.send(wire::HELLO, 0, value.clone());
    let mut welcome = bridge.recv().expect("no WELCOME");
    if welcome.kind == wire::REPLY {
        value["takeover"] = wire::object(&welcome.payload).unwrap()["takeover"].clone();
        bridge.send(wire::HELLO, 0, value);
        welcome = bridge.recv().expect("no WELCOME after confirmation");
    }
    assert_eq!(welcome.kind, wire::WELCOME);
    let welcome = wire::object(&welcome.payload).unwrap();
    assert_eq!(welcome["render_mode"], "windows-v1");
    assert_eq!(welcome.get("lane_token").is_some(), lanes);
    bridge.generation = welcome["generation"].as_u64().unwrap();
    welcome
}

fn attach_lanes(bridge: &mut Bridge) -> Value {
    let mut request = hello();
    request["extensions"] = json!(["lanes-v1"]);
    attach_with(bridge, request)
}

fn join_lane(desktop: &Desktop, token: &Value) -> (Bridge, u32) {
    let mut bridge = desktop.bridge();
    bridge.send(
        wire::HELLO,
        0,
        json!({"version":1,"action":"lane","token":token}),
    );
    let packet = bridge.recv().expect("lane WELCOME");
    assert_eq!(packet.kind, wire::WELCOME);
    let welcome = wire::object(&packet.payload).unwrap();
    bridge.generation = welcome["generation"].as_u64().unwrap();
    (bridge, welcome["lane"].as_u64().unwrap() as u32)
}

/// Reads control to a PONG: the tiles, and each LANE's lane in `closed`.
fn lane_barrier(bridge: &mut Bridge, closed: &mut Vec<u64>) -> usize {
    bridge.send(wire::PING, 993, json!({"generation":bridge.generation}));
    let mut tiles = 0;
    loop {
        let packet = bridge.recv().expect("control attachment closed");
        if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE) {
            bridge.applied(packet.seq);
            tiles += usize::from(packet.kind == wire::WINDOW_TILE);
        }
        if packet.kind == wire::LANE {
            closed.extend(wire::object(&packet.payload).unwrap()["closed"].as_u64());
        }
        if packet.kind == wire::PONG && packet.seq == 993 {
            return tiles;
        }
    }
}

fn ended_lane(bridge: &mut Bridge) {
    while bridge.recv().is_some() {}
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = bridge.child.try_wait().unwrap() {
            assert!(status.success(), "lane bridge: {status}");
            return;
        }
        assert!(Instant::now() < deadline, "lane bridge did not exit");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn lanes_control_timeout_closes_its_lanes_without_stopping_the_desktop() {
    let mut desktop = Desktop::new(None);
    let mut control = desktop.bridge();
    let welcome = attach_lanes(&mut control);
    let scene = control.recv().expect("initial SCENE");
    assert_eq!(scene.kind, wire::SCENE);
    let (mut active, _) = join_lane(&desktop, &welcome["lane_token"]);
    let (mut spare, _) = join_lane(&desktop, &welcome["lane_token"]);
    // Expiring control removes both lanes during the same timeout sweep.
    std::thread::sleep(Duration::from_secs(11));
    assert!(
        desktop.child.try_wait().unwrap().is_none(),
        "{}",
        fs::read_to_string(desktop.path.join("daemon.log")).unwrap()
    );
    assert_eq!(desktop.app_status()["attached"], false);
    ended_lane(&mut control);
    ended_lane(&mut active);
    ended_lane(&mut spare);
    let mut next = desktop.bridge();
    next.hello();
    next.barrier();
}

#[test]
fn lanes_bad_tokens_and_excess_connections_preserve_control_and_takeover_closes_all() {
    let desktop = Desktop::new(None);
    let mut control = desktop.bridge();
    let first = attach_lanes(&mut control);
    control.barrier();
    let (mut active, a) = join_lane(&desktop, &first["lane_token"]);
    let (mut spare, b) = join_lane(&desktop, &first["lane_token"]);
    assert_eq!((a, b), (1, 2));
    for token in [json!("bad"), first["lane_token"].clone()] {
        let mut rejected = desktop.bridge();
        rejected.send(
            wire::HELLO,
            0,
            json!({"version":1,"action":"lane","token":token}),
        );
        ended_lane(&mut rejected);
        control.barrier();
        assert_eq!(desktop.app_status()["generation"], control.generation);
    }
    let mut next = desktop.bridge();
    let second = attach_lanes(&mut next);
    assert_ne!(first["lane_token"], second["lane_token"]);
    ended_lane(&mut active);
    ended_lane(&mut spare);
    ended_lane(&mut control);
    let mut stale = desktop.bridge();
    stale.send(
        wire::HELLO,
        0,
        json!({"version":1,"action":"lane","token":first["lane_token"]}),
    );
    ended_lane(&mut stale);
    next.barrier();
    assert_eq!(desktop.app_status()["generation"], next.generation);
    next.close();
}

fn stalled_screen(has_spare: bool) {
    let desktop = Desktop::new(None);
    let mut control = desktop.bridge();
    let welcome = attach_lanes(&mut control);
    control.barrier();
    let (mut old, number) = join_lane(&desktop, &welcome["lane_token"]);
    let mut spare = has_spare.then(|| join_lane(&desktop, &welcome["lane_token"]).0);
    let mut app = WaylandApp::new(&desktop, "storm", 1);
    app.wait_line("ready");
    let packet = old.recv().expect("bulk pixels on the screen lane");
    assert_eq!(packet.kind, wire::WINDOW_TILE);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(15);
    let mut control_tiles = 0;
    let mut closed = vec![];
    let status = loop {
        control_tiles += lane_barrier(&mut control, &mut closed);
        let status = desktop.app_status();
        assert_eq!(status["attached"], true);
        if status["lanes"]["active"] != number {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "screen did not time out: {status}"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status["generation"], control.generation);
    if let Some(spare) = spare.as_mut() {
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(status["lanes"]["active"], 2);
        assert_eq!(status["lanes"]["switches"], 1);
        let repaired = spare.recv().expect("replacement on spare");
        assert_eq!(
            (repaired.kind, repaired.seq, repaired.payload[16] & 2),
            (wire::WINDOW_TILE, 1, 0)
        );
        control.send(
            wire::APPLIED,
            repaired.seq,
            json!({"generation":control.generation,"lane":2}),
        );
    } else {
        assert!(started.elapsed() >= Duration::from_secs(9));
        assert!(status["lanes"]["active"].is_null());
        while control_tiles == 0 {
            assert!(Instant::now() < deadline, "bulk did not resume on control");
            control_tiles += lane_barrier(&mut control, &mut closed);
        }
        let (mut replacement, n) = join_lane(&desktop, &welcome["lane_token"]);
        assert_eq!(n, 2);
        control.barrier();
        assert_eq!(replacement.recv().unwrap().kind, wire::WINDOW_TILE);
    }
    ended_lane(&mut old);
    lane_barrier(&mut control, &mut closed);
    // The stalled lane first; without a spare, the new lane's end follows.
    assert_eq!(closed[0], u64::from(number));
    control.barrier();
    control.close();
}

#[test]
fn lanes_stalled_screen_switches_to_spare_and_releases_its_bridge() {
    stalled_screen(true);
}

#[test]
fn lanes_no_spare_timeout_keeps_control_and_resumes_pixels_until_a_new_lane() {
    stalled_screen(false);
}
fn size(value: &Value) -> (Value, Value) {
    (value["width"].clone(), value["height"].clone())
}
fn rect(status: &Value, title: &str) -> Value {
    status["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == title)
        .map_or(Value::Null, |w| w["rect"].clone())
}
fn epoch_at(scene: &[rdproto::scene::Entry], rect: (i32, i32, u16, u16)) -> Option<u32> {
    scene
        .iter()
        .find(|e| (e.x, e.y, e.width, e.height) == rect)
        .map(|e| e.epoch)
}

#[test]
fn resize_v1_reconfigures_output_and_windows_and_desktop_precedes_scene() {
    let dock = rdapps::shell::Taskbar::height();
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "resize", 1);
    for line in [
        "mode 1920 1080",
        "logical 1920 1080",
        "ready",
    ] {
        app.wait_line(line);
    }
    app.wait_line(&format!("configure maximized 1920 {}", 1080 - dock));
    // HELLO's size applies before WELCOME; scale 2 is answered with scale 1.
    let mut bridge = desktop.bridge();
    let welcome = attach_with(&mut bridge, resize_hello(Some((1600, 900, 2))));
    assert_eq!(size(&welcome), (json!(1600), json!(900)));
    assert!(welcome["extensions"]
        .as_array()
        .unwrap()
        .contains(&json!("resize-v1")));
    for line in [
        "mode 1600 900",
        "logical 1600 900",
    ] {
        app.wait_line(line);
    }
    app.wait_line(&format!("configure maximized 1600 {}", 900 - dock));
    let status = wait_status(&desktop, |s| {
        rect(s, "maximized") == json!([0, 0, 1600, 900 - dock])
    });
    assert_eq!(size(&status), (json!(1600), json!(900)));
    // Drag the normal window into the bottom-right corner.
    let normal = rect(&status, "normal");
    let (x, y) = (
        normal[0].as_i64().unwrap() as i32,
        normal[1].as_i64().unwrap() as i32,
    );
    click(&mut bridge, x + 10, y + 10, true);
    app.wait_line("moving");
    // The app's log precedes the host processing its Wayland move request.
    wait_status(&desktop, |s| s["input_grab"] == true);
    bridge.command(json!({"op":"pointer","kind":"move","x":1500,"y":850}));
    click(&mut bridge, 1500, 850, false);
    wait_status(&desktop, |s| {
        rect(s, "normal") == json!([1490, 840, 128, 96])
    });
    bridge.barrier();
    // PONG orders commands, but the media pass can still be pending.
    while epoch_at(&bridge.scene, (1490, 840, 128, 96)).is_none() {
        bridge.scene = next_scene(&mut bridge);
    }
    let normal = epoch_at(&bridge.scene, (1490, 840, 128, 96)).expect("moved window");
    let maximized = epoch_at(&bridge.scene, (0, 0, 1600, (900 - dock) as u16)).expect("maximized window");

    // Shrink: DESKTOP comes before any SCENE. The normal window moves just
    // above the taskbar and keeps its epoch. The maximized one is configured to fit.
    bridge.command(json!({"op":"desktop_size","width":1280,"height":720,"scale":1}));
    let mut announced = false;
    loop {
        let p = bridge.recv().expect("controller detached");
        if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE) {
            bridge.applied(p.seq);
        }
        if p.kind == wire::DESKTOP {
            assert!(!announced);
            announced = true;
            assert_eq!(
                wire::object(&p.payload).unwrap(),
                json!({"generation":bridge.generation,"width":1280,"height":720,"scale":1})
            );
        }
        if p.kind == wire::SCENE {
            assert!(announced, "SCENE before DESKTOP");
            let scene = rdproto::scene::decode(&p.payload, wire::CACHE_BYTES, rdproto::tile::PixelFormat::Rgb332)
                .unwrap()
                .1;
            assert_eq!(epoch_at(&scene, (1152, 624 - dock, 128, 96)), Some(normal));
            if let Some(epoch) = epoch_at(&scene, (0, 0, 1280, (720 - dock) as u16)) {
                assert!(epoch > maximized);
                break;
            }
        }
    }
    for line in [
        "mode 1280 720",
        "logical 1280 720",
    ] {
        app.wait_line(line);
    }
    app.wait_line(&format!("configure maximized 1280 {}", 720 - dock));
    assert_eq!(size(&desktop.app_status()), (json!(1280), json!(720)));
    // A viewer that hasn't applied DESKTOP may point outside; the host clamps.
    bridge.command(json!({"op":"pointer","kind":"move","x":1599,"y":899}));
    bridge.barrier();
    // The same size changes nothing; scale 2 gets a REPLY with scale 1.
    bridge.command(json!({"op":"desktop_size","width":1280,"height":720,"scale":2}));
    loop {
        let p = bridge.recv().expect("controller detached");
        assert_ne!(p.kind, wire::DESKTOP);
        if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE) {
            bridge.applied(p.seq);
        }
        if p.kind == wire::REPLY {
            assert_eq!(
                wire::object(&p.payload).unwrap(),
                json!({"generation":bridge.generation,"width":1280,"height":720,"scale":1})
            );
            break;
        }
    }
    // The size stays after a detach.
    bridge.close();
    assert_eq!(size(&desktop.idle_status()), (json!(1280), json!(720)));

    // Odd or out-of-range sizes close the attachment and change nothing.
    for (width, height, scale) in [
        (1281, 720, 1),
        (1280, 721, 1),
        (638, 480, 1),
        (640, 478, 1),
        (3842, 2160, 1),
        (1280, 2162, 1),
        (1280, 720, 3),
    ] {
        let mut bridge = desktop.bridge();
        attach_with(&mut bridge, resize_hello(None));
        bridge.command(json!({"op":"desktop_size","width":width,"height":height,"scale":scale}));
        while let Some(p) = bridge.recv() {
            assert_ne!(p.kind, wire::DESKTOP);
        }
        assert_eq!(size(&desktop.idle_status()), (json!(1280), json!(720)));
    }
    let mut bridge = desktop.bridge();
    bridge.send(wire::HELLO, 0, resize_hello(Some((1279, 720, 1))));
    assert!(bridge.recv().is_none(), "invalid HELLO size was accepted");
    // Without resize-v1, HELLO's size is ignored and the command is unknown.
    let mut bridge = desktop.bridge();
    let mut value = hello();
    value["desktop_size"] = json!({"width":640,"height":480,"scale":1});
    assert_eq!(
        size(&attach_with(&mut bridge, value)),
        (json!(1280), json!(720))
    );
    bridge.command(json!({"op":"desktop_size","width":640,"height":480,"scale":1}));
    while bridge.recv().is_some() {}
    assert_eq!(size(&desktop.idle_status()), (json!(1280), json!(720)));
}

#[test]
fn fifty_resizes_with_a_maximized_terminal_keep_host_memory_flat() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let desktop = Desktop::with_config(
        json!({
            "app_argv": [repo.join("server/build/gtk-eight")],
            "autostart": [["/usr/bin/xfce4-terminal", "--disable-server", "--maximize",
                "--hide-menubar", "--title=resize terminal"]],
        }),
        |_, _| {},
    );
    let mut bridge = desktop.bridge();
    attach_with(&mut bridge, resize_hello(None));
    let settle = |bridge: &mut Bridge, width: u32, height: u32| {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            // One cumulative APPLIED per round trip, as real viewers send.
            bridge.send(wire::PING, 992, json!({"generation":bridge.generation}));
            let mut applied = 0;
            loop {
                let p = bridge.recv().expect("controller detached");
                if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE) {
                    applied = p.seq;
                }
                if p.kind == wire::PONG && p.seq == 992 {
                    break;
                }
            }
            if applied > 0 {
                bridge.applied(applied);
            }
            let status = desktop.status();
            let bar = rdapps::shell::Taskbar::height() as u32;
            // The host draws the terminal's frame (W8): maximized, it fills
            // the work area, and the terminal its inside.
            let top = rdui::widgets::title_height() as u32;
            if status["width"] == width && status["height"] == height
                && rect(&status, "resize terminal") == json!([0, top, width, height - bar - top])
                && rect(&status, "Taskbar") == json!([0, height - bar, width, bar])
                && rect(&status, "Session properties") != Value::Null
                && status["window_stream"]["pending_tiles"]
                    == status["window_stream"]["hidden_dirty_tiles"]
            {
                return resources(desktop.child.id()).0;
            }
            assert!(
                Instant::now() < end,
                "resize to {width}x{height} stalled: {status}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    settle(&mut bridge, 1920, 1080);
    let mut samples = vec![];
    for cycle in 0..25 {
        for (width, height) in [(3840, 2160), (640, 480)] {
            bridge.command(json!({"op":"desktop_size","width":width,"height":height,"scale":1}));
            samples.push((cycle, width, settle(&mut bridge, width, height)));
        }
    }
    fs::write(
        desktop.path.join("resize-resources.json"),
        serde_json::to_vec_pretty(&samples).unwrap(),
    )
    .unwrap();
    eprintln!("resize RSS: {samples:?}");
    // The first downsize must release the large surface just like later ones.
    // Up to the third, what packets teach and the digests of kept cells fill
    // their room. From then on nothing may stay, but a sample can catch the
    // host at coding, which takes 0.8 MB for that moment.
    for width in [3840, 640] {
        let sizes: Vec<u64> = samples.iter().filter(|s| s.1 == width).map(|s| s.2).collect();
        let least = |sizes: &[u64]| *sizes.iter().min().unwrap();
        let filled = least(&sizes[2..5]);
        assert!(filled <= sizes[0] + 3584 * 1024, "{samples:?}");
        assert!(sizes[5..].iter().all(|&rss| rss <= filled + 1536 * 1024), "{samples:?}");
        assert!(least(&sizes[20..]) <= filled + 512 * 1024, "{samples:?}");
    }
}

/// Reads to a PONG, acknowledging media; returns the DRAW frames seen.
fn draw_barrier(bridge: &mut Bridge) -> usize {
    bridge.send(wire::PING, 992, json!({"generation":bridge.generation}));
    let mut draws = 0;
    loop {
        let p = bridge.recv().expect("controller detached");
        if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE | rdproto::draw::KIND) {
            bridge.applied(p.seq);
        }
        draws += usize::from(p.kind == rdproto::draw::KIND);
        if p.kind == wire::PONG && p.seq == 992 {
            return draws;
        }
    }
}

#[test]
fn built_in_apps_launch_type_through_draw_and_copy_to_the_clipboard() {
    let desktop = Desktop::new(None);
    let launch = |argv: &str| -> Value {
        let out = desktop.command("launch").arg(argv).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    };
    assert!(launch("builtin:notepad")["window"].is_u64());
    assert_eq!(launch("builtin:nope")["error"], "no built-in app nope");
    let mut bridge = desktop.bridge();
    let mut request = hello();
    request["extensions"] = json!(["keymap-v1", "draw-v1"]);
    request["draw_font"] = json!(rddraw::ART_SHA256);
    request["keyboard"] = json!({"layout":"us"});
    let welcome = attach_with(&mut bridge, request);
    assert!(welcome["extensions"].as_array().unwrap().contains(&json!("draw-v1")));
    let ready = Instant::now() + Duration::from_secs(5);
    loop {
        draw_barrier(&mut bridge);
        let stats = desktop.status()["window_stream"].clone();
        // Even the first pixels of a built-in window come as commands.
        if stats["draws"].as_u64().unwrap() > 0
            && stats["pending_tiles"] == stats["hidden_dirty_tiles"]
        {
            break;
        }
        assert!(Instant::now() < ready, "initial pixels did not settle: {stats}");
        std::thread::sleep(Duration::from_millis(2));
    }
    let key = |bridge: &mut Bridge, code: u16, state: u8| {
        bridge.command(json!({"op":"key","key":code,"state":state}));
    };
    // h, i: the echo goes as DRAW once the window is in sync.
    for code in [35, 23] {
        key(&mut bridge, code, 1);
        key(&mut bridge, code, 0);
    }
    let end = Instant::now() + Duration::from_secs(5);
    let mut draws = 0;
    while draws == 0 {
        assert!(Instant::now() < end, "no DRAW for typing");
        draws += draw_barrier(&mut bridge);
    }
    let windows = desktop.app_status()["scene"]["windows"].clone();
    assert_eq!(windows[0]["title"], "*Untitled — Notepad", "{windows}");
    // Ctrl+A, Ctrl+C: the notepad's selection becomes the session's clipboard.
    key(&mut bridge, 29, 1);
    for code in [30, 46] {
        key(&mut bridge, code, 1);
        key(&mut bridge, code, 0);
    }
    key(&mut bridge, 29, 0);
    bridge.command(json!({"op":"clipboard_get"}));
    loop {
        let p = bridge.recv().unwrap();
        if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE | rdproto::draw::KIND) {
            bridge.applied(p.seq);
        }
        if p.kind == wire::CLIPBOARD {
            assert_eq!(wire::object(&p.payload).unwrap()["b64"], "aGk=");
            break;
        }
    }
    // Ctrl+N: another notepad, an instance in this process like the first.
    key(&mut bridge, 29, 1);
    key(&mut bridge, 49, 1);
    key(&mut bridge, 49, 0);
    key(&mut bridge, 29, 0);
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let windows = desktop.app_status()["scene"]["windows"].clone();
        let titles: Vec<_> = windows.as_array().unwrap().iter().map(|w| w["title"].clone()).collect();
        if titles == [json!("Untitled — Notepad"), json!("*Untitled — Notepad")] {
            break;
        }
        assert!(Instant::now() < end, "Ctrl+N opened no notepad: {titles:?}");
        draw_barrier(&mut bridge);
    }
    // The terminal reads its shell through the event loop; `exit` closes it.
    assert!(launch("builtin:terminal")["window"].is_u64());
    let terminals = || {
        desktop.app_status()["scene"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["app_id"] == "builtin:terminal")
            .count()
    };
    assert_eq!(terminals(), 1);
    draw_barrier(&mut bridge);
    for code in [18, 45, 23, 20, 28] {
        key(&mut bridge, code, 1);
        key(&mut bridge, code, 0);
    }
    let end = Instant::now() + Duration::from_secs(10);
    while terminals() == 1 {
        assert!(Instant::now() < end, "the terminal didn't close on exit");
        draw_barrier(&mut bridge);
    }
    bridge.close();
}

/// Reads until an IME message, acknowledging media.
fn next_ime(bridge: &mut Bridge) -> Value {
    loop {
        let p = bridge.recv().expect("controller detached");
        if matches!(p.kind, wire::SCENE | wire::WINDOW_TILE | rdproto::draw::KIND) {
            bridge.applied(p.seq);
        }
        if p.kind == wire::IME {
            return wire::object(&p.payload).unwrap();
        }
    }
}

/// Reads IME messages until one matches; earlier ones may be stale
/// (a cursor that moved after the text went in).
fn wait_ime(bridge: &mut Bridge, matches: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let ime = next_ime(bridge);
        if matches(&ime) {
            return ime;
        }
        assert!(Instant::now() < end, "no matching IME; last {ime}");
    }
}

fn wait_log(desktop: &Desktop, text: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while !fs::read_to_string(desktop.path.join("apps.log")).unwrap_or_default().contains(text) {
        assert!(Instant::now() < end, "apps.log lacks {text:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn h2b_gtk3_xwayland_uses_its_own_input_module() {
    let desktop = Desktop::with_spawn(None, |command, _| {
        // A local Wayland login must not force its module on an X11 app.
        command.env("GTK_IM_MODULE", "wayland");
    });
    let mut bridge = desktop.bridge();
    bridge.hello();
    let launched = desktop.command("launch")
        .args(["/usr/bin/env", "GDK_BACKEND=x11"])
        .arg(support::fixture("gtk-client"))
        .output().unwrap();
    assert!(launched.status.success(), "{}", String::from_utf8_lossy(&launched.stderr));
    let status = wait_status(&desktop, |s| s["scene"]["windows"].as_array().unwrap()
        .iter().any(|w| w["title"] == "GTK Controls"));
    let window = status["scene"]["windows"].as_array().unwrap().iter()
        .find(|w| w["title"] == "GTK Controls").unwrap();
    assert_eq!(window["decoration"], "server-side");
    let rect = &window["rect"];
    let (x, y) = (rect[0].as_i64().unwrap() as i32 + 100,
                  rect[1].as_i64().unwrap() as i32 + 60);
    click(&mut bridge, x, y, true);
    click(&mut bridge, x, y, false);
    for (key, state) in [(29, 1), (30, 1), (30, 0), (29, 0), (45, 1), (45, 0)] {
        bridge.command(json!({"op":"key", "key":key, "state":state}));
    }
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        bridge.barrier();
        let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
        assert!(!log.contains("GDK_IS_WAYLAND_DISPLAY") && !log.contains("assertion"), "{log}");
        if log.lines().any(|line| line.starts_with("GTK_ENTRY ") && line.ends_with(" x")) {
            break;
        }
        assert!(Instant::now() < end, "GTK X11 did not take the key: {log}");
        std::thread::sleep(Duration::from_millis(10));
    }
    bridge.close();
}

#[test]
fn ime_follows_the_focused_field_and_text_reaches_gtk_and_built_in_apps() {
    let build = Path::new(env!("CARGO_MANIFEST_DIR")).join("../build");
    for (app, marker) in [("gtk-client", "GTK_ENTRY"), ("gtk4-entry", "GTK4_ENTRY")] {
        let desktop = Desktop::with_spawn(Some(vec![build.join(app).to_string_lossy().into_owned()]), |command, _| {
            // A local X11 input module must not override the Wayland default.
            command.env("GTK_IM_MODULE", "xim");
        });
        let mut bridge = desktop.bridge();
        let mut request = hello();
        request["extensions"] = json!(["keymap-v1", "ime-v1"]);
        attach_with(&mut bridge, request);
        // The focused entry: its cursor in window coordinates.
        let ime = next_ime(&mut bridge);
        assert_eq!(ime["active"], true, "{app}: {ime}");
        assert_eq!(ime["purpose"], "text");
        let rect: Vec<i64> = serde_json::from_value(ime["rect"].clone()).unwrap();
        assert!(rect[2] > 0 && rect[3] > 0 && rect[0] >= 0 && rect[1] >= 0, "{app}: {ime}");
        bridge.command(json!({"op":"text","text":"中文"}));
        wait_log(&desktop, &format!("{marker} "));
        wait_log(&desktop, "中文");
        // The file list takes no text; the notepad does.
        desktop.command("launch").arg("builtin:files").output().unwrap();
        wait_ime(&mut bridge, |v| v["active"] == false);
        desktop.command("launch").arg("builtin:notepad").output().unwrap();
        let ime = wait_ime(&mut bridge, |v| v["active"] == true);
        assert_eq!(ime["purpose"], "text");
        bridge.command(json!({"op":"text","text":"中文"}));
        let end = Instant::now() + Duration::from_secs(5);
        while desktop.app_status()["scene"]["windows"][0]["title"] != "*Untitled — Notepad" {
            assert!(Instant::now() < end, "the notepad didn't take the text");
            std::thread::sleep(Duration::from_millis(20));
        }
        bridge.close();
    }
}

#[test]
fn wayland_pong_with_a_builtin_window_keeps_the_desktop_alive() {
    let desktop = Desktop::new(None);
    let launched = desktop
        .command("launch")
        .arg("builtin:notepad")
        .output()
        .unwrap();
    assert!(
        launched.status.success(),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    let mut app = WaylandApp::new(&desktop, "pong", 1);
    app.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    bridge.command(json!({"op":"key","key":30,"state":1}));
    bridge.command(json!({"op":"key","key":30,"state":0}));
    // The fixture's sync callback confirms that the host processed its pong.
    app.wait_line("pong");
    bridge.barrier();
    let status = desktop.app_status();
    let windows = status["scene"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2, "{status}");
    assert!(windows.iter().any(|w| w["app_id"] == "builtin:notepad"));
    assert!(windows.iter().all(|w| w["responding"] == true));
    bridge.close();
}

#[test]
fn gtk_popup_closes_when_a_click_targets_a_builtin_window() {
    let desktop = Desktop::new(None);
    let launched = desktop
        .command("launch")
        .arg("builtin:notepad")
        .output()
        .unwrap();
    assert!(
        launched.status.success(),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    let builtin = desktop.app_status()["scene"]["windows"][0].clone();
    let app = Path::new(env!("CARGO_MANIFEST_DIR")).join("../build/gtk4-entry");
    let launched = desktop.command("launch").arg(app).output().unwrap();
    assert!(
        launched.status.success(),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    let status = wait_status(&desktop, |s| {
        s["scene"]["windows"].as_array().unwrap().len() == 2
    });
    let gtk = status["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["pid"].is_number())
        .unwrap();
    let x = gtk["rect"][0].as_i64().unwrap() + 100;
    let y = gtk["rect"][1].as_i64().unwrap() + gtk["rect"][3].as_i64().unwrap() / 2;
    let mut bridge = desktop.bridge();
    bridge.hello();
    // Held until the menu is up, as a hand holds it: GTK grabs with the press.
    bridge.command(json!({"op":"pointer","kind":"button","x":x,"y":y,"button":273,"state":1}));
    bridge.barrier();
    wait_status(&desktop, |s| {
        s["input_grab"] == true
            && s["scene"]["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| !w["parent"].is_null())
    });
    bridge.command(json!({"op":"pointer","kind":"button","x":x,"y":y,"button":273,"state":0}));
    bridge.barrier();
    let x = builtin["rect"][0].as_i64().unwrap() as i32 + 12;
    let y = builtin["rect"][1].as_i64().unwrap() as i32 + 12;
    click(&mut bridge, x, y, true);
    click(&mut bridge, x, y, false);
    let status = wait_status(&desktop, |s| {
        s["input_grab"] == false && s["scene"]["windows"].as_array().unwrap().len() == 2
    });
    assert!(status["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["app_id"] == "builtin:notepad" && w["focused"] == true));
    bridge.barrier();
    bridge.close();
}

#[test]
fn builtin_terminal_shell_does_not_inherit_the_hosts_blocked_signals() {
    let desktop = Desktop::new(None);
    let launched = desktop
        .command("launch")
        .arg("builtin:terminal")
        .output()
        .unwrap();
    assert!(
        launched.status.success(),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let children =
            fs::read_to_string(format!("/proc/{0}/task/{0}/children", desktop.child.id())).unwrap();
        for pid in children.split_whitespace() {
            let proc = PathBuf::from(format!("/proc/{pid}"));
            if !fs::read_link(proc.join("fd/0")).is_ok_and(|p| p.starts_with("/dev/pts")) {
                continue;
            }
            let status = fs::read_to_string(proc.join("status")).unwrap();
            let mask = |name| {
                u64::from_str_radix(
                    status
                        .lines()
                        .find_map(|line| line.strip_prefix(name))
                        .unwrap()
                        .trim(),
                    16,
                )
                .unwrap()
            };
            // Inspect the interactive shell itself, after it installs its SIGINT handler.
            if mask("SigCgt:") & (1 << (libc::SIGINT - 1)) == 0 {
                continue;
            }
            let inherited = [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM]
                .into_iter()
                .fold(0, |bits, signal| bits | (1 << (signal - 1)));
            assert_eq!(mask("SigBlk:") & inherited, 0, "PTY shell {pid}: {status}");
            return;
        }
        assert!(Instant::now() < end, "no interactive PTY shell");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[path = "support/h6.rs"]
mod h6;

#[test]
fn b1_welcome_tcp_congestion_follows_each_bridge_ssh_address() {
    let desktop = Desktop::with_spawn(None, |command, _| {
        command.env("SSH_CONNECTION", "192.0.2.99 50222 192.0.2.1 22");
    });
    let expected = fs::read_to_string("/proc/sys/net/ipv4/tcp_congestion_control").unwrap();
    assert!(!expected.trim().is_empty());
    let host = desktop.status()["pid"].clone();
    for (connection, remote) in [
        (Some("127.0.0.1 50222 127.0.0.1 22"), false),
        (Some("192.0.2.2 50222 192.0.2.1 22"), true),
        (None, false),
        (Some("2001:db8::2 50222 2001:db8::1 22"), true),
        (Some("::1 50222 ::1 22"), false),
        (Some("::ffff:127.0.0.1 50222 ::1 22"), false),
    ] {
        // Each test bridge substitutes sshd's environment; no production override is needed.
        let mut bridge = desktop.bridge_with_env(|command| {
            if let Some(connection) = connection {
                command.env("SSH_CONNECTION", connection);
            } else {
                command.env_remove("SSH_CONNECTION");
            }
        });
        let mut request = hello();
        request["tcp_congestion"] = json!("client-supplied");
        bridge.send(wire::HELLO, 0, request);
        let packet = bridge.recv().unwrap();
        assert_eq!(packet.kind, wire::WELCOME);
        let welcome = wire::object(&packet.payload).unwrap();
        if remote {
            assert_eq!(welcome["tcp_congestion"], expected.trim());
        } else {
            assert!(welcome.get("tcp_congestion").is_none(), "{welcome}");
        }
        bridge.generation = welcome["generation"].as_u64().unwrap();
        bridge.close();
        assert_eq!(desktop.status()["pid"], host);
    }
}
