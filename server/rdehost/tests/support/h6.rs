// SPDX-License-Identifier: Apache-2.0
use super::*;

fn press(bridge: &mut Bridge, key: u16) {
    for state in [1, 0] { bridge.command(json!({"op":"key","key":key,"state":state})); }
    bridge.barrier();
}

fn chord(bridge: &mut Bridge, modifier: u16, key: u16) {
    bridge.command(json!({"op":"key","key":modifier,"state":1}));
    press(bridge, key);
    bridge.command(json!({"op":"key","key":modifier,"state":0}));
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

#[test]
fn h6_files_keeps_paths_private_and_a_local_file_copy_supersedes_a_cut() {
    // These commands need their own replies, which a normal barrier would eat.
    fn ctrl(bridge: &mut Bridge, code: u16) {
        for (key, state) in [(29, 1), (code, 1), (code, 0), (29, 0)] {
            bridge.command(json!({"op":"key","key":key,"state":state}));
        }
    }
    fn next(bridge: &mut Bridge) -> Packet {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            let p = bridge.recv().unwrap();
            match p.kind {
                wire::SCENE | wire::WINDOW_TILE => bridge.applied(p.seq),
                wire::CLIPBOARD | wire::FILE => return p,
                _ => {}
            }
            assert!(Instant::now() < until, "no clipboard or file reply");
        }
    }
    let root = support::scratch().join("files-clipboard");
    let from = root.join("source");
    let to = root.join("destination");
    fs::create_dir_all(&from).unwrap();
    fs::create_dir_all(&to).unwrap();
    for name in ["first.txt", "second.txt"] {
        fs::write(from.join(name), name).unwrap();
    }
    let desktop = Desktop::new(Some(vec!["builtin:files".into(), from.to_string_lossy().into_owned()]));
    let mut bridge = desktop.bridge();
    let mut request = hello();
    request["extensions"] = json!(["keymap-v1", "ime-v1", wire::CLIPBOARD_EXTENSION, rdproto::files::EXTENSION]);
    attach_with(&mut bridge, request);
    let at = |s: &Value, name: &str| s["scene"]["windows"].as_array().unwrap().iter()
        .any(|w| w["app_id"] == "builtin:files" && w["title"] == name && w["focused"] == true);
    wait(&mut bridge, &desktop, |s| at(s, "source"));
    bridge.command(json!({"op":"clipboard_set","text":"hi"}));
    ctrl(&mut bridge, 30); // Select all.
    for code in [46, 45] { // Copy, then cut. Only the explicit text query should get a reply.
        ctrl(&mut bridge, code);
        bridge.command(json!({"op":"clipboard_get"}));
        let p = next(&mut bridge);
        assert_eq!((p.kind, p.seq), (wire::CLIPBOARD, 0));
        assert_eq!(wire::object(&p.payload).unwrap()["b64"], "aGk=");
    }
    bridge.command(json!({"op":"clipboard_offer","version":1,"available":false}));
    chord(&mut bridge, 29, 38); // Location.
    bridge.command(json!({"op":"text","text":to}));
    press(&mut bridge, 28);
    wait(&mut bridge, &desktop, |s| at(s, "destination"));
    ctrl(&mut bridge, 47); // Paste must ask the viewer for an upload.
    let p = next(&mut bridge);
    assert_eq!(p.kind, wire::FILE);
    let offer = rdproto::files::Offer::parse(p.seq, &wire::object(&p.payload).unwrap(), bridge.generation).unwrap();
    assert_eq!(offer.request, rdproto::files::Request::Upload { folder: to.to_string_lossy().into_owned() });
    assert_eq!(fs::read_dir(from).unwrap().count(), 2);
    assert_eq!(fs::read_dir(to).unwrap().count(), 0);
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
    // Log off is the last tool along the bottom.
    let (x, y) = ((r[0].as_i64().unwrap() + r[2].as_i64().unwrap()) as i32 - 40,
        (r[1].as_i64().unwrap() + r[3].as_i64().unwrap()) as i32 - 25);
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
fn h6_drag_ending_over_the_taskbar_releases_the_original_client() {
    let desktop = Desktop::new(None);
    let mut bridge = cursor_attach(&desktop);
    let mut app = WaylandApp::new(&desktop, "drag", 1);
    app.wait_line("ready");
    let window = rect(&desktop.status(), "drag");
    let x = window[0].as_i64().unwrap() as i32 + 25;
    let y = window[1].as_i64().unwrap() as i32 + 25;
    click(&mut bridge, x, y, true);
    app.wait_line("button 272 1");
    let dock = first_window_button();
    bridge.command(json!({"op":"pointer","kind":"move","x":dock,"y":1070}));
    click(&mut bridge, dock, 1070, false);
    let released = desktop.status();
    assert_eq!(released["input_buttons"], json!([]));
    assert_eq!(released["input_grab"], false);
    app.wait_line("button 272 0");
    // Only a fresh click on the task button may minimize the window.
    assert_eq!(desktop.app_status()["scene"]["windows"][0]["focused"], true);
    click(&mut bridge, dock, 1070, true);
    click(&mut bridge, dock, 1070, false);
    assert_eq!(desktop.app_status()["scene"]["windows"][0]["minimized"], true);
    bridge.close();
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
    // Notepad, Pin to taskbar, Minimize, Maximize, Close; separators are skipped.
    menu(&mut bridge, &desktop, 4);
    wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
        .any(|w| w["app_id"] == "builtin:notepad" && w["rect"] == json!([0,0,1920,1080-rdapps::shell::Taskbar::height()])));
    menu(&mut bridge, &desktop, 5);
    wait(&mut bridge, &desktop, |s| !has(s, "builtin:notepad"));
}

fn with_dialog(backend: &str) -> (Desktop, Bridge, Value, Value) {
    let desktop = Desktop::new(Some(vec![
        support::fixture("gtk-churn").to_string_lossy().into_owned(),
        "dialog".into(), backend.into(),
    ]));
    let mut bridge = desktop.bridge();
    attach_with(&mut bridge, resize_hello(None));
    let status = wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap()
        .iter().any(|w| w["title"] == "Startup wizard" && w["focused"] == true
            && w["parent"].is_number() && w["rect"][1].as_i64().unwrap()
                >= i64::from(rdui::widgets::title_height())));
    let windows = status["scene"]["windows"].as_array().unwrap();
    let dialog = windows.iter().find(|w| w["title"] == "Startup wizard").unwrap();
    let parent = windows.iter().find(|w| w["id"] == dialog["parent"]).unwrap();
    assert_eq!(parent["title"], "Main window");
    assert_eq!(dialog["decoration"], "server-side", "{backend}: {dialog}");
    (desktop, bridge, parent.clone(), dialog.clone())
}

fn caption(bridge: &mut Bridge, window: &Value, from_right: i32) {
    let [left, top, width, _]: [i32; 4] = serde_json::from_value(window["rect"].clone()).unwrap();
    let x = left + width - (2 * from_right + 1) * rdui::widgets::CAPTION / 2;
    let y = top - rdui::widgets::title_height() / 2;
    assert!(x >= 0 && y >= 0, "{window}");
    click(bridge, x, y, true);
    click(bridge, x, y, false);
}

#[test]
fn h6_close_button_and_alt_f4_target_the_dialog_and_keep_its_parent() {
    for backend in ["wayland", "x11"] {
        for keyboard in [false, true] {
            let (desktop, mut bridge, parent, dialog) = with_dialog(backend);
            if keyboard {
                // A press on the exposed parent caption must not strand
                // keyboard focus behind the confirmation dialog.
                let [x, y, width, _]: [i32; 4] = serde_json::from_value(parent["rect"].clone()).unwrap();
                for down in [true, false] {
                    click(&mut bridge, x + width - 180, y - 15, down);
                }
                bridge.barrier();
                assert!(desktop.app_status()["scene"]["windows"].as_array().unwrap().iter()
                    .any(|w| w["id"] == dialog["id"] && w["focused"] == true), "{backend}");
                chord(&mut bridge, 56, 62);
            } else {
                caption(&mut bridge, &dialog, 0);
            }
            wait(&mut bridge, &desktop, |s| {
                assert!(!has(s, "shell:popup") && !has(s, "shell:toast"), "{backend}: {s}");
                let windows = s["scene"]["windows"].as_array().unwrap();
                windows.iter().all(|w| w["id"] != dialog["id"])
                    && windows.iter().any(|w| w["id"] == parent["id"] && w["focused"] == true)
            });
            bridge.close();
        }
    }
}

#[test]
fn h6_fullscreen_preserves_maximization_and_a_growing_window_keeps_its_caption() {
    use rdui::widgets::title_height;
    for backend in ["wayland", "x11"] {
        let desktop = Desktop::new(None);
        let mut bridge = desktop.bridge();
        attach_with(&mut bridge, resize_hello(Some((1024, 768, 1))));
        assert!(desktop.command("launch").arg(support::fixture("gtk-churn"))
            .args(["states", backend]).output().unwrap().status.success());
        let title = "Window states";
        let initial = wait(&mut bridge, &desktop, |s| rect(s, title)[2].is_number());
        let normal = rect(&initial, title);
        let maximized = |width, height| json!([0, title_height(),
            width, height - rdapps::shell::Taskbar::height() - title_height()]);
        let next = |bridge: &mut Bridge| {
            for down in [true, false] { click(bridge, 200, 150, down); }
        };
        chord(&mut bridge, 125, 103);
        wait(&mut bridge, &desktop, |s| rect(s, title) == maximized(1024, 768));
        next(&mut bridge);
        wait(&mut bridge, &desktop, |s| rect(s, title) == json!([0, 0, 1024, 768]));
        bridge.command(json!({"op":"desktop_size","width":960,"height":720,"scale":1}));
        wait(&mut bridge, &desktop, |s| rect(s, title) == json!([0, 0, 960, 720]));
        next(&mut bridge);
        wait(&mut bridge, &desktop, |s| rect(s, title) == maximized(960, 720));
        chord(&mut bridge, 125, 108);
        wait(&mut bridge, &desktop, |s| rect(s, title) == normal);
        // The client can increase its minimum width after accepting a resize.
        next(&mut bridge);
        let grown = wait(&mut bridge, &desktop, |s| {
            let r = rect(s, title);
            r[2].as_i64().is_some_and(|width| width >= 1100
                && r[0].as_i64().unwrap() + width == 960)
        });
        let window = grown["scene"]["windows"].as_array().unwrap().iter()
            .find(|w| w["title"] == title).unwrap();
        caption(&mut bridge, window, 0);
        wait(&mut bridge, &desktop, |s| rect(s, title).is_null());
        bridge.close();
    }
}

#[test]
fn h6_dialog_fits_the_work_area_after_maximize_resize_and_restore() {
    use rdui::widgets::title_height;
    for backend in ["wayland", "x11"] {
        let (desktop, mut bridge, parent, dialog) = with_dialog(backend);
        let room = |width, height| json!([0, title_height(),
            width, height - rdapps::shell::Taskbar::height() - title_height()]);
        caption(&mut bridge, &dialog, 1);
        let large = wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard") == room(1920, 1080));
        assert_eq!(rect(&large, "Main window"), parent["rect"]);
        bridge.command(json!({"op":"desktop_size","width":640,"height":480,"scale":1}));
        let small = wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard") == room(640, 480));
        let maximized = small["scene"]["windows"].as_array().unwrap().iter()
            .find(|w| w["id"] == dialog["id"]).unwrap();
        assert_eq!(maximized["maximized"], true);
        caption(&mut bridge, maximized, 1);
        let state = wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
            .any(|w| w["id"] == dialog["id"] && w["maximized"] == false));
        assert_eq!(rect(&state, "Startup wizard"), room(640, 480));
        chord(&mut bridge, 125, 106); // Win+Right
        wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard")[0] == 320);
        chord(&mut bridge, 125, 108); // Win+Down restores the fitted size.
        wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard") == room(640, 480));
        chord(&mut bridge, 125, 103); // Win+Up, then click the very last pixel.
        wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
            .any(|w| w["id"] == dialog["id"] && w["maximized"] == true));
        for down in [true, false] { click(&mut bridge, 639, 0, down); }
        wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard").is_null()
            && !rect(s, "Main window").is_null());
        bridge.close();
    }
}

#[test]
fn h6_client_drawn_dialog_stays_above_the_taskbar_on_map_and_resize() {
    for start_small in [false, true] {
        let desktop = Desktop::new(None);
        let mut bridge = desktop.bridge();
        attach_with(&mut bridge, resize_hello(start_small.then_some((640, 480, 1))));
        assert!(desktop.command("launch").arg(support::fixture("gtk-churn"))
            .args(["dialog", "wayland", "header"]).output().unwrap().status.success());
        let state = wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap()
            .iter().any(|w| w["title"] == "Startup wizard" && w["focused"] == true));
        let wizard = state["scene"]["windows"].as_array().unwrap().iter()
            .find(|w| w["title"] == "Startup wizard").unwrap();
        assert_eq!(wizard["decoration"], "client-side");
        if !start_small {
            assert!(wizard["rect"][3].as_i64().unwrap() > 480);
            bridge.command(json!({"op":"desktop_size","width":640,"height":480,"scale":1}));
        }
        let bottom = 480 - rdapps::shell::Taskbar::height();
        wait(&mut bridge, &desktop, |s| {
            let [x, y, w, h]: [i32; 4] = serde_json::from_value(rect(s, "Startup wizard")).unwrap();
            x >= 0 && y >= 0 && x + w <= 640 && y + h <= bottom
        });
        chord(&mut bridge, 56, 62);
        wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard").is_null()
            && s["scene"]["windows"].as_array().unwrap().iter()
                .any(|w| w["title"] == "Main window" && w["focused"] == true));
        bridge.close();
    }
}

#[test]
fn h6_switching_and_minimizing_keep_the_dialog_above_its_parent() {
    for backend in ["wayland", "x11"] {
        let (desktop, mut bridge, parent, dialog) = with_dialog(backend);
        let check = |hidden: bool| {
            let status = desktop.app_status();
            let windows = status["scene"]["windows"].as_array().unwrap();
            let index = |id: &Value| windows.iter().position(|w| w["id"] == *id).unwrap();
            let (d, p) = (index(&dialog["id"]), index(&parent["id"]));
            assert!(d < p, "{backend}: {windows:?}");
            assert_eq!(windows[d]["focused"], !hidden, "{backend}: {windows:?}");
            assert_eq!(windows[p]["focused"], false);
            for w in [&windows[d], &windows[p]] {
                assert_eq!(w["minimized"], hidden, "{backend}: {w}");
            }
        };
        caption(&mut bridge, &dialog, 2);
        check(true);
        for hidden in [false, true, false] {
            click(&mut bridge, first_window_button(), 1070, true);
            click(&mut bridge, first_window_button(), 1070, false);
            check(hidden);
        }
        for hidden in [true, false] {
            chord(&mut bridge, 125, 32); // Win+D
            check(hidden);
        }
        assert!(desktop.command("launch").arg("builtin:notepad").output().unwrap().status.success());
        wait(&mut bridge, &desktop, |s| has(s, "builtin:notepad"));
        chord(&mut bridge, 56, 15); // Alt+Tab
        check(false);
        chord(&mut bridge, 56, 62); // Alt+F4
        wait(&mut bridge, &desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
            .any(|w| w["id"] == parent["id"] && w["focused"] == true));
        assert!(has(&desktop.status(), "builtin:notepad"));
        bridge.close();
    }
}

#[test]
fn h6_nested_dialog_keeps_a_taskbar_entry_when_its_owners_go_away() {
    let desktop = Desktop::new(None);
    let mut bridge = cursor_attach(&desktop);
    let mut app = WaylandApp::new(&desktop, "dialogs", 3);
    app.wait_line("ready");
    let status = desktop.app_status();
    let windows = status["scene"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0]["parent"], windows[1]["id"]);
    assert_eq!(windows[1]["parent"], windows[2]["id"]);
    let task = |bridge: &mut Bridge| {
        click(bridge, first_window_button(), 1070, true);
        click(bridge, first_window_button(), 1070, false);
    };
    app.child.stdin.as_mut().unwrap().write_all(b"m").unwrap();
    wait_status(&desktop, |s| s["scene"]["windows"].as_array().unwrap().iter()
        .all(|w| w["minimized"] == true && w["focused"] == false));
    task(&mut bridge);
    wait_status(&desktop, |s| s["scene"]["windows"][0]["focused"] == true);
    app.child.stdin.as_mut().unwrap().write_all(b"u\n").unwrap();
    app.wait_line("updated");
    let status = desktop.app_status();
    assert_eq!(status["scene"]["windows"][0]["id"], windows[0]["id"]);
    assert_eq!(status["scene"]["windows"][0]["parent"], windows[2]["id"]);
    app.child.stdin.as_mut().unwrap().write_all(b"c").unwrap();
    let status = wait_status(&desktop, |s| s["scene"]["window_count"] == 1);
    assert!(status["scene"]["windows"][0]["parent"].is_null());
    task(&mut bridge);
    assert_eq!(desktop.app_status()["scene"]["windows"][0]["minimized"], true);
    task(&mut bridge);
    assert_eq!(desktop.app_status()["scene"]["windows"][0]["focused"], true);
    bridge.close();
}

#[test]
fn h6_destroying_the_dialog_role_alone_returns_focus_to_its_owner() {
    let desktop = Desktop::new(None);
    let mut app = WaylandApp::new(&desktop, "dialogs", 3);
    app.wait_line("ready");
    app.child.stdin.as_mut().unwrap().write_all(b"d\n").unwrap();
    app.wait_line("updated");
    let status = desktop.app_status();
    let windows = status["scene"]["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["title"], "window-001");
    assert_eq!(windows[0]["focused"], true);
}

#[test]
fn h6_alt_f4_dismisses_a_grabbed_wayland_menu_before_its_owner() {
    let desktop = Desktop::new(Some(vec![support::fixture("gtk4-entry").to_string_lossy().into_owned()]));
    let mut bridge = cursor_attach(&desktop);
    let status = wait(&mut bridge, &desktop, |s| !rect(s, "GTK4 Entry").is_null());
    let [x, y, _, h]: [i32; 4] = serde_json::from_value(rect(&status, "GTK4 Entry")).unwrap();
    let button = |state| json!({"op":"pointer","kind":"button","x":x+100,"y":y+h/2,"button":273,"state":state});
    bridge.command(button(1));
    wait(&mut bridge, &desktop, |s| s["input_grab"] == true
        && s["scene"]["windows"].as_array().unwrap().iter().any(|w| w["parent"].is_number()));
    bridge.command(button(0));
    chord(&mut bridge, 56, 62);
    wait(&mut bridge, &desktop, |s| {
        assert!(!rect(s, "GTK4 Entry").is_null(), "Alt+F4 closed the menu's owner");
        s["input_grab"] == false && s["scene"]["windows"].as_array().unwrap().iter()
            .any(|w| w["title"] == "GTK4 Entry" && w["focused"] == true)
    });
    chord(&mut bridge, 56, 62);
    wait(&mut bridge, &desktop, |s| rect(s, "GTK4 Entry").is_null());
    bridge.close();
}

#[test]
fn h6_alt_f4_preserves_the_owner_when_alt_already_dismissed_its_menu() {
    let desktop = Desktop::new(None);
    let mut bridge = cursor_attach(&desktop);
    let mut app = WaylandApp::new(&desktop, "alt-menu", 1);
    app.wait_line("ready");
    let [x, y, _, _]: [i32; 4] = serde_json::from_value(rect(&desktop.status(), "alt-menu")).unwrap();
    click(&mut bridge, x + 10, y + 10, true);
    click(&mut bridge, x + 10, y + 10, false);
    wait_status(&desktop, |s| s["scene"]["window_count"] == 2);
    bridge.command(json!({"op":"key","key":56,"state":1}));
    app.wait_line("menu_closed_by_alt");
    wait_status(&desktop, |s| s["scene"]["window_count"] == 1);
    press(&mut bridge, 62);
    bridge.command(json!({"op":"key","key":56,"state":0}));
    app.wait_line("alt_released");
    assert!(!app.text().contains("top_close"));
    chord(&mut bridge, 56, 62);
    app.wait_line("top_close");
    bridge.close();
}

#[test]
fn h6_x11_context_menu_keeps_focus_on_the_owner_and_handles_alt_f4_first() {
    let desktop = Desktop::new(None);
    let mut bridge = cursor_attach(&desktop);
    assert!(desktop.command("launch").args(["/usr/bin/env", "GDK_BACKEND=x11"])
        .arg(support::fixture("gtk-client")).output().unwrap().status.success());
    wait(&mut bridge, &desktop, |s| !rect(s, "GTK Controls").is_null());
    chord(&mut bridge, 42, 68); // Shift+F10 opens the focused entry's menu.
    let status = wait_status(&desktop, |s| s["scene"]["window_count"] == 2);
    let windows = status["scene"]["windows"].as_array().unwrap();
    assert_eq!(windows[0]["parent"], windows[1]["id"]);
    assert_eq!(windows[0]["focused"], false);
    assert_eq!(windows[1]["focused"], true);
    chord(&mut bridge, 56, 62);
    wait_status(&desktop, |s| s["scene"]["window_count"] == 1
        && s["scene"]["windows"][0]["id"] == windows[1]["id"]
        && s["scene"]["windows"][0]["focused"] == true && s["input_keys"] == json!([]));
    chord(&mut bridge, 56, 62);
    wait_status(&desktop, |s| s["scene"]["window_count"] == 0);
    bridge.close();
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
fn h6_a_notification_does_not_intercept_the_active_dialog_close_button() {
    let (desktop, mut bridge, parent, dialog) = with_dialog("wayland");
    bridge.command(json!({"op":"desktop_size","width":640,"height":480,"scale":1}));
    wait(&mut bridge, &desktop, |s| rect(s, "Startup wizard")[2] == 640);
    let result = Command::new("notify-send")
        .env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}/xdg/bus", desktop.path.display()))
        .args(["--app-name=H6 probe", "New notification"]).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let state = wait(&mut bridge, &desktop, |s| has(s, "shell:toast"));
    let windows = state["scene"]["windows"].as_array().unwrap();
    let target = windows.iter().find(|w| w["id"] == dialog["id"]).unwrap();
    caption(&mut bridge, target, 0);
    wait(&mut bridge, &desktop, |s| {
        let windows = s["scene"]["windows"].as_array().unwrap();
        has(s, "shell:toast") && windows.iter().all(|w| w["id"] != dialog["id"])
            && windows.iter().any(|w| w["id"] == parent["id"] && w["focused"] == true)
    });
    bridge.close();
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
