// SPDX-License-Identifier: Apache-2.0
use super::*;

fn xwayland_pid(status: &Value) -> Option<u32> {
    status["app_pids"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_u64)
        .find_map(|pid| {
            fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .filter(|s| s.trim() == "Xwayland")
                .map(|_| pid as u32)
        })
}
fn launch_xterm(desktop: &Desktop) {
    let result = desktop
        .command("launch")
        .args([
            "/usr/bin/xterm",
            "-title",
            "H3 xterm",
            "-geometry",
            "40x8",
            "-e",
            "/bin/cat",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
fn xterm_window(status: &Value) -> Option<&Value> {
    status["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == "H3 xterm")
}

#[test]
fn h3_on_demand_xterm_crash_isolated_and_restart() {
    let desktop = Desktop::new(None);
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let initial = desktop.status();
    assert_eq!(xwayland_pid(&initial), None);
    assert!(!fs::read_to_string(desktop.path.join("apps.log"))
        .unwrap()
        .contains("Xwayland starting"));
    let mut bridge = desktop.bridge();
    bridge.hello();
    launch_xterm(&desktop);
    let mut mapped = wait_status(&desktop, |s| xterm_window(s).is_some());
    for _ in 0..4 {
        let server = xwayland_pid(&mapped).expect("Xwayland is now running");
        let window = xterm_window(&mapped).unwrap();
        let app_pid = window["pid"].as_u64().unwrap();
        assert_eq!(window["decoration"], "server-side");
        assert_ne!(window["pid"], server);
        assert!(window["pid"].as_u64().unwrap() > 1);
        let pidfd = rustix::process::pidfd_open(
            rustix::process::Pid::from_raw(server as i32).unwrap(),
            rustix::process::PidfdFlags::empty(),
        )
        .unwrap();
        rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL).unwrap();
        let after = wait_status(&desktop, |s| {
            xterm_window(s).is_none()
                && xwayland_pid(s).is_none()
                && !s["app_pids"].as_array().unwrap().contains(&json!(app_pid))
        });
        assert_eq!(after["pid"], initial["pid"]);
        assert!(healthy.child.try_wait().unwrap().is_none());
        bridge.command(json!({"op":"key","key":30,"state":1}));
        bridge.command(json!({"op":"key","key":30,"state":0}));
        bridge.barrier();
        healthy.wait_line("key");
        assert!(fs::read_to_string(desktop.path.join("apps.log"))
            .unwrap()
            .contains("Xwayland stopped unexpectedly"));
        launch_xterm(&desktop);
        let restarted = wait_status(&desktop, |s| xterm_window(s).is_some());
        assert_ne!(xwayland_pid(&restarted), Some(server));
        assert_eq!(restarted["pid"], initial["pid"]);
        mapped = restarted;
        bridge.barrier();
    }
}

#[test]
fn h3_missing_xwayland_names_the_app_and_preserves_wayland() {
    let desktop = Desktop::with_config(
        json!({"_test_xwayland":"/nonexistent/remotede-h3-Xwayland"}),
        |_, _| {},
    );
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let before = desktop.app_status();
    let mut bridge = desktop.bridge();
    bridge.hello();
    for count in 1..=6 {
        launch_xterm(&desktop);
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            let text = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
            assert!(!text.contains("Trying again in 30 seconds."), "{text}");
            assert!(!text.contains("Xwayland stopped unexpectedly"), "{text}");
            if text
                .matches("xterm needs X11 support. Install the xwayland package on this computer.")
                .count()
                == count
            {
                break;
            }
            assert!(Instant::now() < end, "missing X11 notice: {text}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let after = desktop.app_status();
    assert!(desktop.status()["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["app_id"] == "shell:toast"));
    assert_eq!(after["pid"], before["pid"]);
    assert_eq!(xwayland_pid(&after), None);
    assert!(xterm_window(&after).is_none());
    assert!(healthy.child.try_wait().unwrap().is_none());
    bridge.command(json!({"op":"key","key":30,"state":1}));
    bridge.command(json!({"op":"key","key":30,"state":0}));
    bridge.barrier();
    healthy.wait_line("key");
}

#[test]
fn h3_window_manager_start_failure_preserves_wayland() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let launcher = path.join("xwayland-without-xfixes");
        fs::write(
            &launcher,
            b"#!/bin/sh\nexec Xwayland -extension XFIXES \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let config = path.join("config.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        value["_test_xwayland"] = json!(launcher);
        fs::write(config, serde_json::to_vec(&value).unwrap()).unwrap();
    });
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    launch_xterm(&desktop);
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        bridge.barrier();
        let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
        if log.contains("Xwayland failed:") {
            assert!(
                log.contains("Xwayland failed: Unsupported extension"),
                "{log}"
            );
            assert!(!log.contains("Xwayland ready"), "{log}");
            break;
        }
        assert!(Instant::now() < end, "window manager did not fail: {log}");
        std::thread::sleep(Duration::from_millis(10));
    }
    wait_status(&desktop, |s| xwayland_pid(s).is_none());
    assert!(healthy.child.try_wait().unwrap().is_none());
    bridge.command(json!({"op":"key","key":30,"state":1}));
    bridge.command(json!({"op":"key","key":30,"state":0}));
    bridge.barrier();
    healthy.wait_line("key");
}

#[test]
fn h3_x11_click_uses_the_position_in_its_own_command() {
    let desktop = Desktop::new(None);
    let input = desktop.path.join("xterm-input.log");
    let script = "import os,sys,tty\ntty.setraw(0)\nos.write(1,b'\\x1b[?1003h\\x1b[?1006h')\nwith open(sys.argv[1],'wb',buffering=0) as f:\n while True:\n  f.write(os.read(0,1024))\n";
    let result = desktop
        .command("launch")
        .args([
            "/usr/bin/xterm",
            "-title",
            "H3 xterm",
            "-geometry",
            "40x8",
            "-xrm",
            "XTerm*internalBorder:0",
            "-e",
            "/usr/bin/python3",
            "-c",
            script,
        ])
        .arg(&input)
        .output()
        .unwrap();
    assert!(result.status.success());
    let mapped = wait_status(&desktop, |s| xterm_window(s).is_some() && input.exists());
    let rect = &xterm_window(&mapped).unwrap()["rect"];
    let (x, y, cw, ch) = (
        rect[0].as_i64().unwrap() as i32,
        rect[1].as_i64().unwrap() as i32,
        rect[2].as_i64().unwrap() as i32 / 40,
        rect[3].as_i64().unwrap() as i32 / 8,
    );
    let mut bridge = desktop.bridge();
    bridge.hello();
    for (col, row) in [(5, 1), (20, 4)] {
        let (px, py) = (x + col * cw + cw / 2, y + row * ch + ch / 2);
        click(&mut bridge, px, py, true);
        click(&mut bridge, px, py, false);
        let expected = format!("\x1b[<0;{};{}M", col + 1, row + 1);
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            let text = fs::read_to_string(&input).unwrap();
            if text.contains(&expected) {
                break;
            }
            assert!(
                Instant::now() < end,
                "click position missing: expected {expected:?}, received {text:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn h3_closed_x11_windows_release_the_capture_budget() {
    let desktop = Desktop::with_config(json!({"_test_pixel_budget_bytes":320_000}), |_, _| {});
    for _ in 0..16 {
        launch_xterm(&desktop);
        let mapped = wait_status(&desktop, |s| xterm_window(s).is_some());
        let pid = xterm_window(&mapped).unwrap()["pid"].as_u64().unwrap() as i32;
        let pidfd = rustix::process::pidfd_open(
            rustix::process::Pid::from_raw(pid).unwrap(),
            rustix::process::PidfdFlags::empty(),
        )
        .unwrap();
        rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::TERM).unwrap();
        wait_status(&desktop, |s| xterm_window(s).is_none());
    }
}

#[test]
#[ignore = "real X11 child launched by the H3 menu and health tests"]
fn h3_x11_menu_fixture() -> Result<(), Box<dyn std::error::Error>> {
    use smithay::reexports::x11rb::{
        connection::Connection,
        protocol::{xproto::*, Event},
        wrapper::ConnectionExt as _,
        COPY_DEPTH_FROM_PARENT,
    };
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    support::account::require_uid(unsafe { libc::getuid() }, unsafe { libc::geteuid() });
    let path = std::env::var_os("H3_X11_EVENT_LOG").expect("child fixture event log");
    let mode_path = PathBuf::from(&path).with_extension("mode");
    let keep_open = mode_path.exists();
    if keep_open {
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
    }
    let mut log = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    log.write_all(format!("{}\n", json!({"display":std::env::var("DISPLAY")?})).as_bytes())?;
    let (conn, screen) = smithay::reexports::x11rb::connect(None)?;
    let root = &conn.setup().roots[screen];
    let window = conn.generate_id()?;
    conn.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root.root,
        0,
        0,
        320,
        180,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .background_pixel(root.white_pixel)
            .event_mask(
                EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::FOCUS_CHANGE,
            ),
    )?;
    let protocols = conn.intern_atom(false, b"WM_PROTOCOLS")?.reply()?.atom;
    let delete = conn.intern_atom(false, b"WM_DELETE_WINDOW")?.reply()?.atom;
    let ping = conn.intern_atom(false, b"_NET_WM_PING")?.reply()?.atom;
    let pid = conn.intern_atom(false, b"_NET_WM_PID")?.reply()?.atom;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        b"H3 window menu",
    )?;
    conn.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_CLASS,
        AtomEnum::STRING,
        b"h3menu\0H3Menu\0",
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        pid,
        AtomEnum::CARDINAL,
        &[std::env::var("H3_X11_CLAIM_PID")
            .ok()
            .map(|p| p.parse().unwrap())
            .unwrap_or_else(std::process::id)],
    )?;
    let mut supported = vec![delete];
    if keep_open && fs::read_to_string(&mode_path)? != "unsupported" {
        supported.push(ping);
    }
    conn.change_property32(
        PropMode::REPLACE,
        window,
        protocols,
        AtomEnum::ATOM,
        &supported,
    )?;
    conn.map_window(window)?;
    conn.flush()?;
    let mut selection_requested = false;
    loop {
        match conn.wait_for_event()? {
            Event::Expose(_) => {
                conn.clear_area(false, window, 0, 0, 0, 0)?;
                conn.flush()?;
            }
            Event::ConfigureNotify(event) if event.window == window => {
                log.write_all(
                    format!("{}\n", json!({"configure":[event.width,event.height]})).as_bytes(),
                )?;
            }
            Event::FocusIn(event) if event.event == window => {
                log.write_all(b"{\"focus\":true}\n")?;
                if !selection_requested
                    && fs::read_to_string(&mode_path).ok().as_deref() == Some("clipboard")
                {
                    let selection = conn.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
                    let target = conn.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
                    let property = conn.intern_atom(false, b"H3_CLIPBOARD")?.reply()?.atom;
                    conn.convert_selection(window, selection, target, property, 0u32)?;
                    conn.flush()?;
                    selection_requested = true;
                }
            }
            Event::FocusOut(event) if event.event == window => {
                log.write_all(b"{\"focus\":false}\n")?;
            }
            Event::ClientMessage(event)
                if event.window == window
                    && event.type_ == protocols
                    && event.data.as_data32()[0] == ping =>
            {
                let mode = fs::read_to_string(&mode_path)?;
                if mode == "reply" || mode == "wrong" {
                    let mut reply = event;
                    reply.window = root.root;
                    if mode == "wrong" {
                        let mut data = reply.data.as_data32();
                        data[1] = data[1].wrapping_add(1);
                        reply.data = data.into();
                    }
                    conn.send_event(
                        false,
                        root.root,
                        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                        reply,
                    )?;
                    conn.flush()?;
                }
                log.write_all(
                    format!(
                        "{}\n",
                        json!({"ping":event.data.as_data32()[1],"pong":mode})
                    )
                    .as_bytes(),
                )?;
            }
            Event::ClientMessage(event)
                if event.window == window
                    && event.type_ == protocols
                    && event.data.as_data32()[0] == delete =>
            {
                log.write_all(b"{\"close\":\"WM_DELETE_WINDOW\"}\n")?;
                if !keep_open {
                    conn.destroy_window(window)?.check()?;
                    conn.flush()?;
                    return Ok(());
                }
            }
            _ => {}
        }
    }
}

fn launch_menu_fixture(desktop: &Desktop, mode: Option<&str>, claimed_pid: Option<u32>) -> PathBuf {
    let log = desktop.path.join("x11-menu-events.log");
    if let Some(mode) = mode {
        fs::write(log.with_extension("mode"), mode).unwrap();
    }
    let mut command = desktop.command("launch");
    command
        .arg("/usr/bin/env")
        .arg(format!("H3_X11_EVENT_LOG={}", log.display()));
    if let Some(pid) = claimed_pid {
        command.arg(format!("H3_X11_CLAIM_PID={pid}"));
    }
    let result = command
        .arg(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "h3::h3_x11_menu_fixture",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    log
}

fn menu_window(s: &Value) -> Option<Value> {
    s["scene"]["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == "H3 window menu" && w["app_id"] == "H3Menu")
        .cloned()
}

fn menu_events(log: &Path) -> Vec<Value> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn menu_wait(bridge: &mut Bridge, desktop: &Desktop, predicate: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(8);
    loop {
        bridge.barrier();
        let state = desktop.status();
        if predicate(&state) {
            return state;
        }
        assert!(
            Instant::now() < end,
            "X11 menu state did not converge: {state}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn window_menu(bridge: &mut Bridge, desktop: &Desktop, steps: usize) {
    let x = first_window_button();
    let y = desktop.status()["height"].as_i64().unwrap() as i32 - 10;
    for state in [1, 0] {
        bridge.command(
            json!({"op":"pointer","kind":"button","button":273,"state":state,"x":x,"y":y}),
        );
    }
    menu_wait(bridge, desktop, |s| {
        s["scene"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["app_id"] == "shell:popup")
    });
    for key in std::iter::repeat(108)
        .take(steps)
        .chain(std::iter::once(28))
    {
        for state in [1, 0] {
            bridge.command(json!({"op":"key","key":key,"state":state}));
        }
        bridge.barrier();
    }
}

#[test]
fn h3_x11_window_menu_commands() {
    let desktop = Desktop::new(None);
    let log = launch_menu_fixture(&desktop, None, None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    let initial = menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some() && menu_events(&log).iter().any(|e| e["focus"] == true)
    });
    let original = menu_window(&initial).unwrap();
    let pid = original["pid"].as_u64().unwrap();
    assert_eq!(original["decoration"], "server-side");
    let focus_count = menu_events(&log)
        .iter()
        .filter(|e| e["focus"] == true)
        .count();
    window_menu(&mut bridge, &desktop, 1); // Minimize.
    menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some_and(|w| w["minimized"] == true && w["focused"] == false)
    });
    window_menu(&mut bridge, &desktop, 1); // Restore activates the client.
    menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some_and(|w| w["minimized"] == false && w["focused"] == true)
            && menu_events(&log)
                .iter()
                .filter(|e| e["focus"] == true)
                .count()
                > focus_count
    });
    window_menu(&mut bridge, &desktop, 2); // Maximize.
    let maximized = menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some_and(|w| {
            w["maximized"] == true
                && w["rect"][2].as_u64().unwrap() > original["rect"][2].as_u64().unwrap()
                && menu_events(&log)
                    .iter()
                    .any(|e| e["configure"] == json!([w["rect"][2], w["rect"][3]]))
        })
    });
    assert_ne!(menu_window(&maximized).unwrap()["rect"], original["rect"]);
    window_menu(&mut bridge, &desktop, 2); // Restore Size.
    menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some_and(|w| w["maximized"] == false && w["rect"] == original["rect"])
    });
    window_menu(&mut bridge, &desktop, 3); // Close, skipping the separator.
    menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_none()
            && menu_events(&log)
                .iter()
                .any(|e| e["close"] == "WM_DELETE_WINDOW")
            && s["app_exit_codes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["pid"] == pid && e["exit_code"] == 0)
    });
}

#[test]
fn h3_x11_ping_recovery_and_guarded_force_quit() {
    let desktop = Desktop::new(None);
    let log = launch_menu_fixture(&desktop, Some("wrong"), None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    let initial = menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_some());
    let pid = menu_window(&initial).unwrap()["pid"].as_u64().unwrap();
    let server = xwayland_pid(&initial).unwrap();
    let hung = |s: &Value| menu_window(s).is_some_and(|w| w["responding"] == false);

    window_menu(&mut bridge, &desktop, 3); // Close starts a health check too.
    menu_wait(&mut bridge, &desktop, hung);
    assert!(menu_events(&log)
        .iter()
        .any(|e| e["close"] == "WM_DELETE_WINDOW"));
    assert!(menu_events(&log).iter().any(|e| e["pong"] == "wrong"));
    assert!(desktop.status()["app_exit_codes"]
        .as_array()
        .unwrap()
        .is_empty());

    fs::write(log.with_extension("mode"), "reply").unwrap();
    for state in [1, 0] {
        bridge.command(json!({"op":"key","key":30,"state":state}));
    }
    menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some_and(|w| w["responding"] == true)
    });
    assert!(menu_events(&log).iter().any(|e| e["pong"] == "reply"));

    fs::write(log.with_extension("mode"), "none").unwrap();
    window_menu(&mut bridge, &desktop, 3);
    menu_wait(&mut bridge, &desktop, hung);
    let start = Instant::now();
    window_menu(&mut bridge, &desktop, 3); // Force Quit, before Close when hung.
    menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_none()
            && s["app_exit_codes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["pid"] == pid && e["signal"] == 9)
    });
    assert!(
        start.elapsed() >= Duration::from_millis(2800),
        "SIGTERM must get its three seconds"
    );
    menu_wait(&mut bridge, &desktop, |s| xwayland_pid(s).is_none());
    assert!(!fs::read_to_string(desktop.path.join("apps.log"))
        .unwrap()
        .contains("Xwayland stopped unexpectedly"));

    // A client outside the desktop also claims the host's PID; neither may be killed.
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let display = menu_events(&log)
        .into_iter()
        .find_map(|e| e["display"].as_str().map(str::to_owned))
        .unwrap();
    let foreign_log = desktop.path.join("x11-foreign-events.log");
    fs::write(foreign_log.with_extension("mode"), "wrong").unwrap();
    let output = fs::File::create(desktop.path.join("x11-foreign.log")).unwrap();
    let mut foreign = ChildGuard(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "h3::h3_x11_menu_fixture",
                "--nocapture",
            ])
            .env("DISPLAY", display)
            .env("XAUTHORITY", desktop.path.join("Xauthority"))
            .env("H3_X11_EVENT_LOG", &foreign_log)
            .env("H3_X11_CLAIM_PID", desktop.child.id().to_string())
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .spawn()
            .unwrap(),
    );
    let mapped = menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_some());
    let restarted = xwayland_pid(&mapped).unwrap();
    assert_ne!(restarted, server);
    assert_eq!(menu_window(&mapped).unwrap()["pid"], foreign.0.id());
    window_menu(&mut bridge, &desktop, 3);
    menu_wait(&mut bridge, &desktop, hung);
    window_menu(&mut bridge, &desktop, 3);
    let after = menu_wait(&mut bridge, &desktop, |_| {
        fs::read_to_string(desktop.path.join("apps.log"))
            .unwrap()
            .contains("Cannot force quit a process outside this desktop")
    });
    assert!(foreign.0.try_wait().unwrap().is_none());
    assert!(menu_window(&after).is_some());
    assert_eq!(xwayland_pid(&after), Some(restarted));
    assert_eq!(after["pid"], desktop.child.id());
}

#[test]
fn h3_x11_without_ping_support_is_not_marked_hung() {
    let desktop = Desktop::new(None);
    let log = launch_menu_fixture(&desktop, Some("unsupported"), None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_some());
    window_menu(&mut bridge, &desktop, 3);
    menu_wait(&mut bridge, &desktop, |_| {
        menu_events(&log)
            .iter()
            .any(|e| e["close"] == "WM_DELETE_WINDOW")
    });
    let until = Instant::now() + Duration::from_millis(5300);
    while Instant::now() < until {
        bridge.barrier();
        assert_eq!(menu_window(&desktop.status()).unwrap()["responding"], true);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!menu_events(&log).iter().any(|e| e.get("ping").is_some()));
}

#[test]
fn h3_xwayland_crash_uses_verified_x11_owners() {
    let desktop = Desktop::new(Some(vec![
        support::fixture("wayland-client")
            .to_string_lossy()
            .into_owned(),
        "keyboard".into(),
    ]));
    let healthy = |s: &Value| {
        s["scene"]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["title"] == "keyboard")
            .cloned()
    };
    let initial = wait_status(&desktop, |s| healthy(s).is_some());
    let wayland_pid = healthy(&initial).unwrap()["pid"].as_u64().unwrap();
    launch_menu_fixture(&desktop, None, Some(wayland_pid as u32));
    let mut bridge = desktop.bridge();
    bridge.hello();
    let mapped = menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_some());
    assert_ne!(menu_window(&mapped).unwrap()["pid"], wayland_pid);
    let server = xwayland_pid(&mapped).unwrap();
    let fd = rustix::process::pidfd_open(
        rustix::process::Pid::from_raw(server as i32).unwrap(),
        rustix::process::PidfdFlags::empty(),
    )
    .unwrap();
    rustix::process::pidfd_send_signal(&fd, rustix::process::Signal::KILL).unwrap();
    menu_wait(&mut bridge, &desktop, |s| {
        xwayland_pid(s).is_none() && menu_window(s).is_none()
    });
    for state in [1, 0] {
        bridge.command(json!({"op":"key","key":30,"state":state}));
    }
    let after = menu_wait(&mut bridge, &desktop, |_| {
        fs::read_to_string(desktop.path.join("apps.log"))
            .unwrap()
            .contains("key-state 30 1")
    });
    assert_eq!(healthy(&after).unwrap()["pid"], wayland_pid);
    assert_eq!(after["pid"], initial["pid"]);
    assert!(!after["app_exit_codes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["pid"] == wayland_pid));
}

#[test]
fn h3_clipboard_transfer_is_removed_before_xwm_drop() {
    let desktop = Desktop::new(None);
    let mut owner = WaylandApp::new(&desktop, "delayedsource", 1);
    owner.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    owner.wait_line("selection-held");
    launch_menu_fixture(&desktop, Some("clipboard"), None);
    let ready = menu_wait(&mut bridge, &desktop, |s| {
        menu_window(s).is_some() && owner.text().matches("selection-held").count() >= 2
    });
    let server = xwayland_pid(&ready).unwrap();
    let fd = rustix::process::pidfd_open(
        rustix::process::Pid::from_raw(server as i32).unwrap(),
        rustix::process::PidfdFlags::empty(),
    )
    .unwrap();
    rustix::process::pidfd_send_signal(&fd, rustix::process::Signal::KILL).unwrap();
    menu_wait(&mut bridge, &desktop, |s| {
        xwayland_pid(s).is_none() && menu_window(s).is_none()
    });
    owner.child.stdin.as_mut().unwrap().write_all(b"w").unwrap();
    owner.wait_line("selection-written");
    bridge.barrier();
    for state in [1, 0] {
        bridge.command(json!({"op":"key","key":30,"state":state}));
    }
    bridge.barrier();
    owner.wait_line("key");
    assert_eq!(desktop.status()["pid"], ready["pid"]);
    assert!(owner.child.try_wait().unwrap().is_none());
}

#[test]
fn h3_idle_xwayland_exits_normally_and_restarts() {
    let desktop = Desktop::new(None);
    let mut bridge = desktop.bridge();
    bridge.hello();
    launch_menu_fixture(&desktop, None, None);
    let first = menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_some());
    let server = xwayland_pid(&first).unwrap();
    window_menu(&mut bridge, &desktop, 3);
    menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_none());
    menu_wait(&mut bridge, &desktop, |s| xwayland_pid(s).is_none());
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert!(!log.contains("Xwayland stopped unexpectedly"), "{log}");
    assert!(
        log.contains(&format!("\"exit_code\":0,\"pid\":{server}")),
        "{log}"
    );
    launch_xterm(&desktop);
    let after = menu_wait(&mut bridge, &desktop, |s| xterm_window(s).is_some());
    assert_eq!(after["pid"], first["pid"]);
    assert_ne!(xwayland_pid(&after), Some(server));
}

#[test]
fn h3_last_x11_client_can_exit_during_the_window_manager_handshake() {
    for code in [0, 1] {
        let desktop = Desktop::with_spawn(None, |_, path| {
            let launcher = path.join("probe-xwayland");
            // Accept a short-lived probe, announce the right display, then
            // close the WM socket before the first reply and report the exit.
            let script = r#"#!/usr/bin/python3
import os, socket, sys, time
def fd(flag):
    return int(sys.argv[sys.argv.index(flag) + 1])
listener = socket.socket(fileno=fd('-listenfd'))
listener.settimeout(3)
listener.accept()[0].close()
os.write(fd('-displayfd'), (sys.argv[1][1:] + '\n').encode())
wm = socket.socket(fileno=fd('-wm'))
wm.settimeout(3)
assert wm.recv(4096)
wm.close()
time.sleep(.1)
sys.exit(EXIT_CODE)
"#;
            fs::write(&launcher, script.replace("EXIT_CODE", &code.to_string())).unwrap();
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
            let config = path.join("config.json");
            let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
            value["_test_xwayland"] = json!(launcher);
            fs::write(config, serde_json::to_vec(&value).unwrap()).unwrap();
        });
        let mut bridge = desktop.bridge();
        bridge.hello();
        launch_xterm(&desktop);
        let log_path = desktop.path.join("apps.log");
        menu_wait(&mut bridge, &desktop, |s| {
            let log = fs::read_to_string(&log_path).unwrap();
            log.lines().find_map(|line| line.strip_prefix("Xwayland starting: ")?.split(',').next())
                .and_then(|pid| pid.parse::<u32>().ok()).is_some_and(|pid| {
                    s["app_exit_codes"].as_array().unwrap().iter().any(|exit| exit["pid"] == pid && exit["exit_code"] == code)
                })
        });
        let log = fs::read_to_string(&log_path).unwrap();
        assert_eq!(log.contains("Xwayland stopped unexpectedly"), code != 0, "{log}");
        fs::write(desktop.path.join("probe-xwayland"), b"#!/bin/sh\nexec Xwayland \"$@\"\n").unwrap();
        launch_xterm(&desktop);
        menu_wait(&mut bridge, &desktop, |s| xterm_window(s).is_some());
    }
}

#[test]
fn h3_failed_starts_pause_then_retry_while_wayland_works() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let launcher = path.join("retry-xwayland");
        fs::write(&launcher, b"#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let config = path.join("config.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        value["_test_xwayland"] = json!(launcher);
        fs::write(config, serde_json::to_vec(&value).unwrap()).unwrap();
    });
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    for count in 1..=3 {
        launch_xterm(&desktop);
        menu_wait(&mut bridge, &desktop, |_| {
            let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
            log.matches("Xwayland failed:").count() == count
        });
    }
    let paused = Instant::now();
    fs::write(
        desktop.path.join("retry-xwayland"),
        b"#!/bin/sh\nexec Xwayland \"$@\"\n",
    )
    .unwrap();
    launch_xterm(&desktop);
    while paused.elapsed() < Duration::from_secs(29) {
        bridge.command(json!({"op":"key","key":30,"state":1}));
        bridge.command(json!({"op":"key","key":30,"state":0}));
        bridge.barrier();
        healthy.wait_line("key");
        assert!(healthy.child.try_wait().unwrap().is_none());
        let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
        assert_eq!(log.matches("Xwayland starting:").count(), 3, "{log}");
        assert_eq!(
            log.matches("Trying again in 30 seconds.").count(),
            1,
            "{log}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    menu_wait(&mut bridge, &desktop, |s| xterm_window(s).is_some());
    assert!(paused.elapsed() >= Duration::from_secs(29));
    assert!(healthy.child.try_wait().unwrap().is_none());
}

#[test]
fn h3_unavailable_x11_resources_leave_display_unset() {
    let desktop = Desktop::with_spawn(None, |command, path| {
        fs::create_dir(path.join("Xauthority")).unwrap();
        command
            .env("DISPLAY", ":12345")
            .env("XAUTHORITY", "/nonexistent");
    });
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let before = desktop.status();
    let mut bridge = desktop.bridge();
    bridge.hello();
    assert!(desktop.command("launch").args([
        "/usr/bin/python3", "-c",
        "import os; assert 'DISPLAY' not in os.environ and 'XAUTHORITY' not in os.environ; print('no-x11-environment')",
    ]).output().unwrap().status.success());
    menu_wait(&mut bridge, &desktop, |_| {
        fs::read_to_string(desktop.path.join("apps.log"))
            .unwrap()
            .contains("no-x11-environment")
    });
    bridge.command(json!({"op":"key","key":30,"state":1}));
    bridge.command(json!({"op":"key","key":30,"state":0}));
    bridge.barrier();
    healthy.wait_line("key");
    let after = desktop.status();
    assert_eq!(before["pid"], after["pid"]);
    assert_eq!(xwayland_pid(&after), None);
    assert!(healthy.child.try_wait().unwrap().is_none());
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert_eq!(
        log.matches("X11 unavailable; continuing without DISPLAY:")
            .count(),
        1,
        "{log}"
    );
}

#[test]
fn h3_xwayland_connection_pool_limit() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let launcher = path.join("xwayland-pool-fixture");
        fs::write(
            &launcher,
            format!(
                "#!/bin/sh\nexec '{}' xwayland-pools\n",
                support::fixture("wayland-client").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let config = path.join("config.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        value["_test_xwayland"] = json!(launcher);
        fs::write(config, serde_json::to_vec(&value).unwrap()).unwrap();
    });
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    let mut bridge = desktop.bridge();
    bridge.hello();
    launch_xterm(&desktop);
    menu_wait(&mut bridge, &desktop, |_| {
        fs::read_to_string(desktop.path.join("apps.log"))
            .unwrap()
            .contains("xwayland-pools-limited")
    });
    let log = fs::read_to_string(desktop.path.join("apps.log")).unwrap();
    assert!(log.contains("xwayland-pools-held"), "{log}");
    assert!(log.contains("SHM pool limit exceeded"), "{log}");
    bridge.command(json!({"op":"key","key":30,"state":1}));
    bridge.command(json!({"op":"key","key":30,"state":0}));
    bridge.barrier();
    healthy.wait_line("key");
    assert!(healthy.child.try_wait().unwrap().is_none());
}

#[test]
fn h3_idle_disconnect_waits_for_the_process_exit_status() {
    let desktop = Desktop::with_spawn(None, |_, path| {
        let launcher = path.join("delayed-xwayland-exit");
        fs::write(
            &launcher,
            r#"#!/usr/bin/python3
import os, subprocess, sys, time
args = sys.argv[1:]
i = args.index('-terminate')
assert i + 1 == len(args) or args[i + 1].startswith('-'), 'old Xwayland rejects a terminate delay'
child = subprocess.Popen(['Xwayland', *args], close_fds=False)
for entry in os.listdir('/proc/self/fd'):
    fd = int(entry)
    if fd > 2:
        try:
            os.close(fd)
        except OSError:
            pass
status = child.wait()
print('h3-xwayland-result', status, 'waiting', flush=True)
time.sleep(2.5)
print('h3-xwayland-result', status, 'reported', flush=True)
sys.exit(status)
"#,
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let config = path.join("config.json");
        let mut value: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
        value["_test_xwayland"] = json!(launcher);
        fs::write(config, serde_json::to_vec(&value).unwrap()).unwrap();
    });
    let mut bridge = desktop.bridge();
    bridge.hello();
    launch_menu_fixture(&desktop, None, None);
    let before = menu_wait(&mut bridge, &desktop, |s| menu_window(s).is_some());
    let log_path = desktop.path.join("apps.log");
    let pid: u32 = fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .find_map(|line| {
            line.strip_prefix("Xwayland starting: ")?
                .split(',')
                .next()?
                .parse()
                .ok()
        })
        .unwrap();
    let mut healthy = WaylandApp::new(&desktop, "healthy", 1);
    healthy.wait_line("ready");
    window_menu(&mut bridge, &desktop, 3);
    let after = menu_wait(&mut bridge, &desktop, |s| {
        let log = fs::read_to_string(&log_path).unwrap();
        assert!(!log.contains("Xwayland failed:"), "{log}");
        assert!(!log.contains("Xwayland stopped unexpectedly"), "{log}");
        !s["app_pids"].as_array().unwrap().contains(&json!(pid))
    });
    let log = fs::read_to_string(log_path).unwrap();
    assert!(log.contains("h3-xwayland-result 0 waiting"), "{log}");
    assert!(log.contains("h3-xwayland-result 0 reported"), "{log}");
    assert!(
        log.contains(&format!("\"exit_code\":0,\"pid\":{pid}")),
        "{log}"
    );
    for state in [1, 0] {
        bridge.command(json!({"op":"key","key":30,"state":state}));
    }
    bridge.barrier();
    healthy.wait_line("key");
    assert_eq!(after["pid"], before["pid"]);
    assert!(healthy.child.try_wait().unwrap().is_none());
}
