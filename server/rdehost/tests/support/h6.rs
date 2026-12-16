// SPDX-License-Identifier: Apache-2.0
use super::*;

fn press(bridge: &mut Bridge, key: u16) {
    for state in [1, 0] { bridge.command(json!({"op":"key","key":key,"state":state})); }
    bridge.barrier();
}

fn wait(bridge: &mut Bridge, desktop: &Desktop, condition: impl Fn(&Value) -> bool) -> Value {
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        bridge.barrier();
        let status = desktop.status();
        if condition(&status) { return status; }
        assert!(Instant::now() < until, "missing host state: {status}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn has(status: &Value, app: &str) -> bool {
    status["scene"]["windows"].as_array().unwrap().iter().any(|w| w["app_id"] == app)
}

fn open_start(bridge: &mut Bridge, desktop: &Desktop) {
    let y = desktop.status()["height"].as_i64().unwrap() as i32 - 10;
    click(bridge, 20, y, true);
    click(bridge, 20, y, false);
    wait(bridge, desktop, |s| has(s, "shell:popup"));
}

fn ask_logoff(bridge: &mut Bridge, desktop: &Desktop) {
    open_start(bridge, desktop);
    let status = desktop.status();
    let popup = status["scene"]["windows"].as_array().unwrap().iter()
        .find(|w| w["app_id"] == "shell:popup").unwrap();
    let r = &popup["rect"];
    let (x, y) = (r[0].as_i64().unwrap() as i32 + 50,
        (r[1].as_i64().unwrap() + r[3].as_i64().unwrap()) as i32 - 15);
    click(bridge, x, y, true);
    click(bridge, x, y, false);
    wait(bridge, desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
        .any(|w| w["title"] == "Log Off RMDE"));
}

fn menu(bridge: &mut Bridge, desktop: &Desktop, steps: usize) {
    let x = first_window_button();
    let y = desktop.status()["height"].as_i64().unwrap() as i32 - 10;
    for state in [1, 0] {
        bridge.command(json!({"op":"pointer","kind":"button","button":273,"state":state,"x":x,"y":y}));
    }
    wait(bridge, desktop, |s| has(s, "shell:popup"));
    for _ in 0..steps { press(bridge, 108); }
    press(bridge, 28);
}

#[test]
fn h6_taskbar_minimizes_restores_maximizes_and_closes_an_app() {
    let desktop = Desktop::new(Some(vec!["builtin:notepad".into()]));
    let mut bridge = cursor_attach(&desktop);
    wait(&mut bridge, &desktop, |s| has(s, "builtin:notepad"));
    let x = first_window_button();
    let y = 1080 - 10;
    let minimized = |s: &Value| s["scene"]["windows"].as_array().unwrap().iter()
        .find(|w| w["app_id"] == "builtin:notepad").unwrap()["minimized"] == true;
    click(&mut bridge, x, y, true);
    click(&mut bridge, x, y, false);
    wait(&mut bridge, &desktop, minimized);
    click(&mut bridge, x, y, true);
    click(&mut bridge, x, y, false);
    wait(&mut bridge, &desktop, |s| !minimized(s));
    menu(&mut bridge, &desktop, 2);
    wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
        .any(|w| w["app_id"] == "builtin:notepad" && w["rect"] == json!([0,0,1920,1080-rdapps::shell::Taskbar::height()])));
    menu(&mut bridge, &desktop, 4); // Close, after Pin to taskbar; separators are skipped.
    wait(&mut bridge, &desktop, |s| !has(s, "builtin:notepad"));
}

#[test]
fn h6_start_searches_the_live_catalog_and_runs_terminal_entries() {
    let desktop = Desktop::new(None);
    let mut bridge = cursor_attach(&desktop);
    let directory = desktop.path.join("home/.local/share/applications");
    fs::create_dir_all(&directory).unwrap();
    let marker = desktop.path.join("program-cwd");
    fs::write(directory.join("h6probe.desktop"), format!(
        "[Desktop Entry]\nType=Application\nName=H6probe\nCategories=Development;\nTerminal=true\nExec=/bin/sh -c \"pwd > {}; sleep 1\"\n", marker.display())).unwrap();
    // Wait through the specified trailing one-second catalog debounce.
    std::thread::sleep(Duration::from_millis(1300));
    open_start(&mut bridge, &desktop);
    bridge.command(json!({"op":"text","text":"H6probe"}));
    bridge.barrier();
    press(&mut bridge, 28);
    wait(&mut bridge, &desktop, |_| marker.exists());
    assert_eq!(fs::read_to_string(marker).unwrap().trim(), desktop.path.join("home").to_str().unwrap());
    wait(&mut bridge, &desktop, |s| !has(s, "builtin:terminal") && !has(s, "shell:popup"));
}

#[test]
fn h6_force_quit_still_checks_ownership_and_waits_for_term() {
    let binary = support::fixture("wayland-client");
    let desktop = Desktop::new(Some(vec!["/bin/sh".into(),"-c".into(),
        format!("trap '' TERM; exec '{}' nopong",binary.display())]));
    let mut bridge = cursor_attach(&desktop);
    wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap().iter().any(|w| w["title"] == "nopong"));
    click(&mut bridge, 90, 90, true);
    click(&mut bridge, 90, 90, false);
    let hung = |s: &Value| s["scene"]["windows"].as_array().unwrap().iter().any(|w| w["title"] == "nopong" && w["responding"] == false);
    wait(&mut bridge, &desktop, hung);
    let start = Instant::now();
    menu(&mut bridge, &desktop, 3); // Force Quit appears only for a hung app.
    wait(&mut bridge, &desktop, |s| !s["scene"]["windows"].as_array().unwrap().iter().any(|w| w["title"] == "nopong"));
    assert!(start.elapsed() >= Duration::from_millis(2800));
    let mut foreign = WaylandApp::new(&desktop, "nopong", 1);
    foreign.wait_line("ready");
    click(&mut bridge, 90, 90, true);
    click(&mut bridge, 90, 90, false);
    wait(&mut bridge, &desktop, hung);
    menu(&mut bridge, &desktop, 3);
    wait(&mut bridge, &desktop, |s| has(s, "shell:toast"));
    assert!(foreign.child.try_wait().unwrap().is_none());
}

#[test]
fn h6_real_notification_waits_for_a_viewer_before_its_five_seconds() {
    let desktop = Desktop::new(None);
    let until = Instant::now() + Duration::from_secs(3);
    while !desktop.path.join("xdg/bus").exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = Command::new("notify-send")
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/xdg/bus", desktop.path.display()))
        .args(["--app-name=H6 probe", "Hello", "中文 <body>"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    std::thread::sleep(Duration::from_millis(5300));
    let state = desktop.status();
    assert_eq!(state["attached"], false);
    assert!(!has(&state, "shell:toast"), "detached notices must wait in the queue");
    let mut bridge = cursor_attach(&desktop);
    let state = wait(&mut bridge, &desktop, |s| has(s, "shell:toast"));
    let toast = state["scene"]["windows"].as_array().unwrap().iter().find(|w| w["app_id"] == "shell:toast").unwrap();
    assert_eq!(toast["focused"], false);
    let until = Instant::now() + Duration::from_secs(7);
    while has(&desktop.status(), "shell:toast") {
        bridge.barrier();
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn h6_logoff_stops_only_after_confirming() {
    let mut desktop = Desktop::new(Some(vec!["builtin:notepad".into()]));
    let mut bridge = cursor_attach(&desktop);
    ask_logoff(&mut bridge, &desktop);
    press(&mut bridge, 1);
    assert!(has(&desktop.status(), "builtin:notepad"));
    ask_logoff(&mut bridge, &desktop);
    bridge.command(json!({"op":"key","key":28,"state":1}));
    while bridge.recv().is_some() {}
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(code) = desktop.child.try_wait().unwrap() { assert!(code.success()); break; }
        assert!(Instant::now() < until, "confirmed logoff did not stop the desktop");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn h6_detach_and_takeover_close_logoff_before_the_next_enter() {
    let mut desktop = Desktop::new(Some(vec!["builtin:notepad".into()]));
    for takeover in [false, true] {
        let mut old = cursor_attach(&desktop);
        ask_logoff(&mut old, &desktop);
        if !takeover {
            old.close();
            let state = desktop.idle_status();
            assert!(!has(&state, "shell:popup"));
        }
        let mut next = cursor_attach(&desktop);
        wait(&mut next, &desktop, |s| !has(s, "shell:popup"));
        press(&mut next, 28);
        assert!(desktop.child.try_wait().unwrap().is_none(), "reattach must not confirm an old logoff");
        assert!(has(&desktop.status(), "builtin:notepad"));
        next.close();
    }
}

#[test]
fn h6_start_button_toggles_on_the_wire() {
    let desktop = Desktop::new(None);
    let mut bridge = cursor_attach(&desktop);
    open_start(&mut bridge, &desktop);
    let y = desktop.status()["height"].as_i64().unwrap() as i32 - 10;
    click(&mut bridge, 20, y, true);
    click(&mut bridge, 20, y, false);
    wait(&mut bridge, &desktop, |s| !has(s, "shell:popup"));
    open_start(&mut bridge, &desktop);
}

#[test]
fn h6_real_wayland_fullscreen_covers_the_bar_until_another_app_is_focused() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "fullscreen", 1);
    app.wait_line("ready");
    let mut bridge = cursor_attach(&desktop);
    let above_bar = |state: &Value| {
        let windows = state["scene"]["windows"].as_array().unwrap();
        let full = windows.iter().position(|w| w["title"] == "fullscreen").unwrap();
        let bar = windows.iter().position(|w| w["app_id"] == "shell:taskbar").unwrap();
        full < bar // Management status lists the topmost window first.
    };
    let state = wait(&mut bridge, &desktop, above_bar);
    let full = state["scene"]["windows"].as_array().unwrap().iter()
        .find(|w| w["title"] == "fullscreen").unwrap();
    assert_eq!(full["rect"], json!([0,0,1920,1080]));
    assert_eq!(full["fullscreen"], true);
    assert!(desktop.command("launch").arg("builtin:notepad").status().unwrap().success());
    wait(&mut bridge, &desktop, |s| has(s, "builtin:notepad") && !above_bar(s));
    click(&mut bridge, 1850, 900, true);
    click(&mut bridge, 1850, 900, false);
    wait(&mut bridge, &desktop, above_bar);
}

#[test]
fn h6_paced_acknowledgments_do_not_sustain_a_taskbar_redraw_loop() {
    let desktop = Desktop::new(None);
    let mut bridge = desktop.bridge();
    let mut request = hello();
    request["extensions"] = json!(["pacing-v1"]);
    attach_with(&mut bridge, request);
    // Small ACK jitter must not turn the tray's own updates into a redraw loop.
    let mut delay_ms = 40;
    let mut round = |bridge: &mut Bridge| {
        bridge.send(wire::PING, 991, json!({"generation":bridge.generation}));
        let mut applied = None;
        loop {
            let packet = bridge.recv().unwrap();
            if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE) {
                applied = Some(packet.seq);
            }
            if packet.kind == wire::PONG && packet.seq == 991 { break; }
        }
        if let Some(sequence) = applied {
            std::thread::sleep(Duration::from_millis(delay_ms));
            bridge.applied(sequence);
            delay_ms = if delay_ms == 40 { 44 } else { 40 };
        }
        std::thread::sleep(Duration::from_millis(50));
        applied.is_some()
    };
    let settle = Instant::now() + Duration::from_secs(3);
    while Instant::now() < settle { round(&mut bridge); }
    let until = Instant::now() + Duration::from_secs(3);
    let mut redraws = 0;
    while Instant::now() < until { redraws += usize::from(round(&mut bridge)); }
    // One minute-clock update and its RTT update may cross this interval.
    assert!(redraws <= 2, "idle taskbar kept redrawing: {redraws} batches");
}

#[test]
fn h6_shell_commands_are_no_longer_accepted_on_the_wire() {
    let desktop = Desktop::new(None);
    for operation in ["activate", "minimize", "maximize", "close", "launch", "get_icons", "force_quit", "logoff"] {
        let mut bridge = cursor_attach(&desktop);
        bridge.command(json!({"op":operation,"window":1,"on":true,"app":"builtin:notepad","hashes":[]}));
        while bridge.recv().is_some() {}
        assert!(has(&desktop.status(), "shell:taskbar"));
        assert!(!has(&desktop.status(), "builtin:notepad"));
    }
}

fn cursor_message(bridge: &mut Bridge, wanted: impl Fn(&Value) -> bool) -> Value {
    let until = Instant::now()+Duration::from_secs(8);
    loop {
        let packet = bridge.recv().expect("cursor attachment closed");
        if matches!(packet.kind, wire::SCENE | wire::WINDOW_TILE | rdproto::draw::KIND) {
            bridge.applied(packet.seq);
        }
        if packet.kind == wire::SCENE {
            bridge.scene = rdproto::scene::decode(&packet.payload,wire::CACHE_BYTES,rdproto::tile::PixelFormat::Rgb332).unwrap().1;
        }
        if packet.kind == rdproto::cursor::KIND {
            let value = wire::object(&packet.payload).unwrap();
            if wanted(&value) { return value; }
        }
        assert!(Instant::now()<until,"missing cursor update");
    }
}

fn cursor_attach(desktop: &Desktop) -> Bridge {
    let mut bridge = desktop.bridge();
    let mut request = hello();
    request["extensions"] = json!(["cursor-v1", "ime-v1"]);
    let welcome = attach_with(&mut bridge,request);
    assert!(welcome["extensions"].as_array().unwrap().contains(&json!("cursor-v1")));
    bridge
}

#[test]
fn h6_copies_cursor_pixels_and_sends_each_image_once() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop,"cursor",1);
    app.wait_line("ready");
    let mut bridge = cursor_attach(&desktop);
    bridge.command(json!({"op":"pointer","kind":"move","x":50,"y":50}));
    let cursor = cursor_message(&mut bridge,|v| v["image"].is_object());
    assert_eq!(cursor["image"]["w"],64);
    assert_eq!(cursor["image"]["h"],48);
    let bytes = cursor["image"]["rgba"].as_str().unwrap();
    assert_eq!(bytes.len(),64*48*4/3*4);
    // The fixture's first RGB is 88 59 6c, before RGB332 quantization.
    assert!(bytes.starts_with("iFls"),"{cursor}");
    bridge.command(json!({"op":"pointer","kind":"move","x":1000,"y":900}));
    cursor_message(&mut bridge,|v| v["shape"]=="default");
    bridge.command(json!({"op":"pointer","kind":"move","x":50,"y":50}));
    let again = cursor_message(&mut bridge,|v| v["image"].is_object());
    assert_eq!(again["image"]["hash"],cursor["image"]["hash"]);
    assert!(again["image"].get("rgba").is_none());
    bridge.close();
    let mut legacy = desktop.bridge();
    legacy.hello();
    legacy.send(wire::PING,991,json!({"generation":legacy.generation}));
    loop {
        let packet = legacy.recv().unwrap();
        assert_ne!(packet.kind,rdproto::cursor::KIND,"cursor is opt-in");
        if matches!(packet.kind,wire::SCENE|wire::WINDOW_TILE) { legacy.applied(packet.seq); }
        if packet.kind == wire::PONG { break; }
    }
}

#[test]
fn h6_named_hidden_and_argb_cursors_survive_buffer_release() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop,"shell-cursor",1);
    app.wait_line("ready");
    let mut bridge = cursor_attach(&desktop);
    bridge.command(json!({"op":"pointer","kind":"move","x":50,"y":50}));
    cursor_message(&mut bridge,|v|v["shape"]=="text");
    let key = |bridge: &mut Bridge,code| {
        for state in [1,0] { bridge.command(json!({"op":"key","key":code,"state":state})); }
    };
    key(&mut bridge,35);
    cursor_message(&mut bridge,|v|v["hidden"]==true);
    key(&mut bridge,23);
    cursor_message(&mut bridge,|v|v["shape"]=="pointer");
    key(&mut bridge,46);
    let image = cursor_message(&mut bridge,|v|v["image"].is_object());
    assert_eq!(image["image"]["w"],32);
    assert_eq!(image["image"]["h"],16);
    assert_eq!(image["image"]["hot_x"],2);
    assert_eq!(image["image"]["hot_y"],3);
    assert!(image["image"]["rgba"].as_str().unwrap().starts_with("FCg8g"));
    app.wait_line("cursor-buffer-released");
    key(&mut bridge,32);
    cursor_message(&mut bridge,|v|v["shape"]=="default");
    key(&mut bridge,47);
    let again = cursor_message(&mut bridge,|v|v["image"].is_object());
    assert_eq!(again["image"]["hash"],image["image"]["hash"],"the app overwrote its released SHM");
    assert!(again["image"].get("rgba").is_none());
}
