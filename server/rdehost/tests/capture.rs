// SPDX-License-Identifier: Apache-2.0
mod support;
use rdproto::{color, tile::PixelFormat};
use calloop::{generic::Generic, EventLoop, Interest, Mode, PostAction};
use rdehost::{
    compositor::{ClientState, Compositor},
    window::{Rect, Window},
};
use smithay::reexports::wayland_server::{Display, ListeningSocket};
use std::{
    fs,
    io::Write,
    os::{fd::AsFd, unix::fs::PermissionsExt},
    path::Path,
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
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn stage(event_loop: &mut EventLoop<Native>, native: &mut Native, runtime: &Path, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        event_loop
            .dispatch(Duration::from_millis(5), native)
            .unwrap();
        native.display.flush_clients().unwrap();
        let log = fs::read_to_string(runtime.join("app.log")).unwrap();
        if log.lines().any(|l| l == name) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "capture client did not reach {name}: {log}"
        );
    }
}
fn next(app: &mut App) {
    app.0.stdin.as_mut().unwrap().write_all(b"\n").unwrap();
}
fn window(native: &Native) -> &Window {
    native
        .compositor
        .windows
        .iter()
        .find(|w| w.title == "capture-test")
        .unwrap()
}
fn pixels(window: &Window, rect: Rect) -> Vec<u8> {
    let high = window.cell(rect, PixelFormat::Rgb565).unwrap();
    let low = window.cell(rect, PixelFormat::Rgb332).unwrap();
    let expected: Vec<_> = high.chunks_exact(2 + usize::from(window.signature.alpha))
        .flat_map(|p| {
            let mut q = vec![color::rgb332(u16::from_le_bytes([p[0], p[1]]))];
            if window.signature.alpha { q.push(p[2]); }
            q
        }).collect();
    assert_eq!(low, expected, "low uses the shared perceptual table");
    high
}

fn alpha_pixels() -> Vec<u8> {
    let [lo, hi] = color::rgb(64, 32, 64).to_le_bytes();
    let mut pixels = [lo, hi, 128].repeat(24);
    pixels[2] = 255;
    pixels
}

#[test]
fn capture_releases_shm_preserves_partial_damage_and_flattens_subsurfaces() {
    let runtime = support::scratch().join(format!("capture-{}", std::process::id()));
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
    event_loop
        .handle()
        .insert_source(
            Generic::new(
                native.display.as_fd().try_clone_to_owned().unwrap(),
                Interest::READ,
                Mode::Level,
            ),
            |_, _, native| {
                native.display.dispatch_clients(&mut native.compositor)?;
                Ok(PostAction::Continue)
            },
        )
        .unwrap();
    let log = fs::File::create(runtime.join("app.log")).unwrap();
    let mut app = App(Command::new(support::fixture("capture-client"))
        .env_clear()
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("WAYLAND_DISPLAY", "wayland-0")
        .stdin(Stdio::piped())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap());
    let cropped = Rect::new(0, 0, 4, 2);
    stage(&mut event_loop, &mut native, &runtime, "initial");
    let w = window(&native);
    assert_eq!((w.signature.width, w.signature.height), (4, 2));
    assert!(!w.signature.alpha);
    assert_eq!(w.pixels.len(), 48);
    assert_eq!(
        Arc::strong_count(&w.pixels),
        2,
        "single-surface storage must be shared"
    );
    let address = w.pixels.as_ptr() as usize;
    let mut expected: Vec<u8> = (1..3)
        .flat_map(|y| (1..5).flat_map(move |x| color::rgb(x * 32, y * 32, 64).to_le_bytes()))
        .collect();
    assert_eq!(pixels(w, cropped), expected);

    next(&mut app);
    stage(&mut event_loop, &mut native, &runtime, "partial");
    let w = window(&native);
    expected[2..4].copy_from_slice(&color::rgb(96, 32, 224).to_le_bytes());
    assert_eq!(
        pixels(w, cropped),
        expected,
        "released SHM must never be read again"
    );
    assert_eq!(
        w.pixels.as_ptr() as usize,
        address,
        "partial damage must reuse the capture allocation"
    );

    native.compositor.set_pixel_budget(64);
    for name in ["budget-skipped", "budget-bufferless"] {
        next(&mut app);
        stage(&mut event_loop, &mut native, &runtime, name);
        assert_eq!(pixels(window(&native), cropped), expected);
        assert_eq!(window(&native).pixels.as_ptr() as usize, address);
    }
    native.compositor.set_pixel_budget(1024 * 1024);
    next(&mut app);
    stage(&mut event_loop, &mut native, &runtime, "budget-recovered");
    expected[2..4].copy_from_slice(&color::rgb(64, 32, 64).to_le_bytes());
    assert_eq!(
        pixels(window(&native), cropped),
        expected,
        "skipped damage must force a full capture"
    );
    next(&mut app);
    stage(&mut event_loop, &mut native, &runtime, "alpha");
    let full = Rect::new(0, 0, 6, 4);
    let w = window(&native);
    assert!(w.signature.alpha);
    assert_eq!(w.pixels.len(), 72);
    assert_eq!(pixels(w, full), alpha_pixels());

    native.compositor.set_pixel_budget(80); // Source pixels fit; the flattened copy does not.
    next(&mut app);
    stage(&mut event_loop, &mut native, &runtime, "subsurface");
    assert_eq!(pixels(window(&native), full), alpha_pixels());
    for name in ["tree-skipped", "tree-bufferless"] {
        next(&mut app);
        stage(&mut event_loop, &mut native, &runtime, name);
        assert_eq!(pixels(window(&native), full), alpha_pixels());
    }
    native.compositor.set_pixel_budget(1024 * 1024);
    for (name, x, y) in [("flatten-recovered", 2, 1), ("move", 4, 0)] {
        next(&mut app);
        stage(&mut event_loop, &mut native, &runtime, name);
        let mut expected = alpha_pixels();
        for row in y..y + 2 {
            for col in x..x + 2 {
                let [lo, hi] = color::rgb(0, 224, 0).to_le_bytes();
                expected[(row * 6 + col) * 3..][..3].copy_from_slice(&[lo, hi, 255]);
            }
        }
        assert_eq!(pixels(window(&native), full), expected, "{name}");
    }
    next(&mut app);
    stage(&mut event_loop, &mut native, &runtime, "remove");
    assert_eq!(pixels(window(&native), full), alpha_pixels());
    let key = window(&native).key;
    next(&mut app);
    stage(&mut event_loop, &mut native, &runtime, "unmap");
    // Unmapping resets xdg role attributes, including the title.
    let w = native
        .compositor
        .windows
        .iter()
        .find(|w| w.key == key)
        .unwrap();
    assert!(!w.mapped);
    assert!(!w.focused);
    assert!(w.pixels.is_empty());
    next(&mut app);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        event_loop
            .dispatch(Duration::from_millis(5), &mut native)
            .unwrap();
        native.display.flush_clients().unwrap();
        if let Some(status) = app.0.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(Instant::now() < deadline);
    }
    assert!(native.compositor.windows.is_empty());
    eprintln!("native capture evidence: {}", runtime.display());
}
