// SPDX-License-Identifier: Apache-2.0
mod support;
use calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction};
use rdehost::compositor::{ClientState, Compositor};
use smithay::reexports::wayland_server::{Display, ListeningSocket};
use std::{
    fs,
    os::{
        fd::AsFd,
        unix::{fs::PermissionsExt, process::CommandExt},
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

struct Native {
    display: Display<Compositor>,
    compositor: Compositor,
}
struct App(Child);
impl Drop for App {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_some() {
            return;
        }
        let pid = rustix::process::Pid::from_raw(self.0.id() as i32).unwrap();
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::TERM);
        let end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < end {
            if self.0.try_wait().unwrap().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        let _ = self.0.wait();
    }
}

fn pump(event_loop: &mut EventLoop<Native>, native: &mut Native, ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        event_loop
            .dispatch(Duration::from_millis(5), native)
            .unwrap();
        native.compositor.frames(Instant::now());
        native.display.flush_clients().unwrap();
    }
}

#[test]
fn gtk_input_repeat_and_edge_popup_use_real_wayland() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    let runtime = support::scratch().join(format!("h1-native-{}", std::process::id()));
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let display = Display::<Compositor>::new().unwrap();
    let mut dh = display.handle();
    let compositor = Compositor::new(dh.clone(), 1920, 1080).unwrap();
    let mut native = Native {
        display,
        compositor,
    };
    let mut event_loop = EventLoop::<Native>::try_new().unwrap();
    let listener = ListeningSocket::bind_absolute(runtime.join("wayland-0")).unwrap();
    event_loop
        .handle()
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, _| {
                while let Some(stream) = listener.accept()? {
                    dh.insert_client(stream, Arc::new(ClientState::default()))?;
                }
                Ok(PostAction::Continue)
            },
        )
        .unwrap();
    let fd = native.display.as_fd().try_clone_to_owned().unwrap();
    event_loop
        .handle()
        .insert_source(
            Generic::new(fd, Interest::READ, Mode::Level),
            |_, _, native| {
                native.display.dispatch_clients(&mut native.compositor)?;
                Ok(PostAction::Continue)
            },
        )
        .unwrap();
    let log = fs::File::create(runtime.join("app.log")).unwrap();
    let mut app = App(Command::new("/usr/bin/dbus-run-session")
        .arg("--")
        .arg(repo.join("server/build/gtk-eight"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("HOME", &runtime)
        .env("TMPDIR", &runtime)
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("WAYLAND_DISPLAY", "wayland-0")
        .env("GDK_BACKEND", "wayland")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GTK_THEME", "RMDE")
        .env("NO_AT_BRIDGE", "1")
        .env(
            "XDG_DATA_DIRS",
            format!(
                "{}:/usr/local/share:/usr/share",
                repo.join("server/theme/share").display()
            ),
        )
        .env("LMS_GTK_SECONDS", "0")
        .env("LMS_TEST_INPUT_LOG", "1")
        .env("LMS_GTK_METRICS", runtime.join("metrics.json"))
        .stdin(Stdio::null())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .process_group(0)
        .spawn()
        .unwrap());
    let end = Instant::now() + Duration::from_secs(10);
    while !runtime.join("metrics.json").exists()
        || native
            .compositor
            .windows
            .iter()
            .filter(|w| w.mapped)
            .count()
            < 2
    {
        pump(&mut event_loop, &mut native, 10);
        assert!(
            app.0.try_wait().unwrap().is_none(),
            "{}",
            fs::read_to_string(runtime.join("app.log")).unwrap()
        );
        assert!(
            Instant::now() < end,
            "no GTK windows: {}",
            fs::read_to_string(runtime.join("app.log")).unwrap()
        );
    }
    pump(&mut event_loop, &mut native, 100);
    let metrics: serde_json::Value =
        serde_json::from_slice(&fs::read(runtime.join("metrics.json")).unwrap()).unwrap();
    let window = native
        .compositor
        .windows
        .iter()
        .find(|w| w.title == "Session properties")
        .unwrap();
    let key = window.key;
    let raise = (window.x + 20, window.y + 10);
    let x = window.x + metrics["entry"][0].as_i64().unwrap() as i32 + 20;
    let y = window.y + metrics["entry"][1].as_i64().unwrap() as i32 + 10;
    native
        .compositor
        .pointer(raise.0, raise.1, Some((272, true)));
    native
        .compositor
        .pointer(raise.0, raise.1, Some((272, false)));
    pump(&mut event_loop, &mut native, 40);
    native.compositor.pointer(x, y, Some((272, true)));
    native.compositor.pointer(x, y, Some((272, false)));
    for (key, pressed) in [
        (29, true),
        (30, true),
        (30, false),
        (29, false),
        (14, true),
        (14, false),
    ] {
        native.compositor.key(key, pressed);
    }
    pump(&mut event_loop, &mut native, 100);
    let before = native
        .compositor
        .windows
        .iter()
        .find(|w| w.key == key)
        .unwrap()
        .raster()
        .pixels
        .clone();
    let mut keyboard = rdproto::keyboard::Keyboard::default();
    keyboard.layout = "de".into();
    native.compositor.keyboard(&keyboard).unwrap();
    native.compositor.key(21, true);
    native.compositor.key(21, false);
    pump(&mut event_loop, &mut native, 200);
    let after = &native
        .compositor
        .windows
        .iter()
        .find(|w| w.key == key)
        .unwrap()
        .raster()
        .pixels;
    let changed = &before != after;
    let log = fs::read_to_string(runtime.join("app.log")).unwrap();
    assert!(changed, "entry pixels did not change: {log}");
    assert!(log.lines().any(|l| l == "ENTRY_CHANGED z"), "{log}");
    native.compositor.viewer_repeat(true);
    native.compositor.key(21, true);
    pump(&mut event_loop, &mut native, 1100);
    native.compositor.key(21, false);
    pump(&mut event_loop, &mut native, 100);
    let entry_text = || {
        fs::read_to_string(runtime.join("app.log"))
            .unwrap()
            .lines()
            .filter_map(|l| l.strip_prefix("ENTRY_CHANGED "))
            .last()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        entry_text(),
        "zz",
        "delayed release must not invent repeats"
    );
    native.compositor.repeat(21);
    native.compositor.key(21, true);
    native.compositor.repeat(21);
    native.compositor.key(21, false);
    pump(&mut event_loop, &mut native, 100);
    assert_eq!(
        entry_text(),
        "zzzz",
        "one held repeat must add one character"
    );
    native.compositor.key(42, true);
    native.compositor.repeat(42);
    native.compositor.repeat(42);
    assert!(native.compositor.keys.contains(&42));
    native.compositor.key(21, true);
    native.compositor.key(21, false);
    native.compositor.key(42, false);
    pump(&mut event_loop, &mut native, 100);
    assert_eq!(entry_text(), "zzzzZ");

    let window = native
        .compositor
        .windows
        .iter_mut()
        .find(|w| w.key == key)
        .unwrap();
    window.x += 1900 - x;
    window.y += 1060 - y;
    native.compositor.pointer(1900, 1060, Some((273, true)));
    native.compositor.pointer(1900, 1060, Some((273, false)));
    pump(&mut event_loop, &mut native, 500);
    let popup = native
        .compositor
        .windows
        .iter()
        .find(|w| w.mapped && w.parent == Some(key))
        .expect("GTK entry context menu did not map");
    assert!(
        native.compositor.viewport.contains(popup.bounds()),
        "popup {:?}",
        popup.bounds()
    );
    fs::write(runtime.join("result.json"), serde_json::to_vec_pretty(&serde_json::json!({
        "mapped_windows":native.compositor.windows.iter().filter(|w| w.mapped).count(),
        "entry_text":"z", "pixels_changed":true,
        "windows":native.compositor.windows.iter().map(|w| serde_json::json!({"title":w.title,"rect":w.bounds().tuple()})).collect::<Vec<_>>()
    })).unwrap()).unwrap();
    eprintln!("native GTK evidence: {}", runtime.display());
}
