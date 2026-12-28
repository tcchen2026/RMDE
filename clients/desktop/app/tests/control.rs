// SPDX-License-Identifier: Apache-2.0
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::client::IntoClientRequest;
use tungstenite::{Message, WebSocket};

static SERIAL: AtomicUsize = AtomicUsize::new(0);
type Socket = WebSocket<TcpStream>;

struct App {
    child: Child,
    dir: PathBuf,
    info: Value,
}

impl App {
    fn start(mode: &str) -> Self {
        Self::launch(mode, Command::new(env!("CARGO_BIN_EXE_rdeclient")))
    }

    /// `command` runs rdeclient, possibly through a wrapper such as `nohup`.
    fn launch(mode: &str, mut command: Command) -> Self {
        // Cargo builds the workspace binaries side by side, but the test
        // executable can live in a separate build directory.
        let fake = PathBuf::from(env!("CARGO_BIN_EXE_rdeclient"))
            .with_file_name(format!("rdcore-fake-ssh{}", std::env::consts::EXE_SUFFIX));
        assert!(
            fake.is_file(),
            "missing {} (run cargo test --workspace to build the core's fake transport)",
            fake.display()
        );
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = root.join("tmp").join(format!(
            "r3-control-{}-{stamp}-{}",
            std::process::id(),
            SERIAL.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let child = command
            .args(["--headless", "--control-file"])
            .arg(dir.join("control.json"))
            .arg("--ssh-program")
            .arg(fake)
            .arg(mode)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(dir.join("stderr")).unwrap())
            .spawn()
            .unwrap();
        let mut app = Self {
            child,
            dir,
            info: Value::Null,
        };
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(bytes) = fs::read(app.dir.join("control.json")) {
                app.info = serde_json::from_slice(&bytes)
                    .expect("published control file must be complete");
                break;
            }
            assert!(
                app.child.try_wait().unwrap().is_none(),
                "{}",
                fs::read_to_string(app.dir.join("stderr")).unwrap()
            );
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
        app
    }

    fn url(&self, token: Option<&str>) -> String {
        let mut url = self.info["url"].as_str().unwrap().to_owned();
        if let Some(token) = token {
            url.push_str(&format!("?token={token}"));
        }
        url
    }

    fn connect(&self, token: Option<&str>) -> tungstenite::Result<Socket> {
        self.connect_url(&self.url(token))
    }

    fn connect_url(&self, url: &str) -> tungstenite::Result<Socket> {
        self.connect_with(url, |stream| stream)
    }

    fn connect_with<S: Read + Write>(
        &self,
        url: &str,
        wrap: impl FnOnce(TcpStream) -> S,
    ) -> tungstenite::Result<WebSocket<S>> {
        let mut request = url.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("Origin", "https://example.org".parse().unwrap());
        let address = self.info["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("ws://")
            .trim_end_matches('/');
        let stream = TcpStream::connect(address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.set_nodelay(true).unwrap();
        tungstenite::client(request, wrap(stream))
            .map(|(socket, _)| socket)
            .map_err(|e| match e {
                tungstenite::HandshakeError::Failure(e) => e,
                _ => panic!("handshake interrupted"),
            })
    }

    fn socket(&self) -> Socket {
        self.connect(self.info["token"].as_str()).unwrap()
    }

    fn exited(&mut self) {
        let end = Instant::now() + Duration::from_secs(4);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(Instant::now() < end, "client did not exit");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!self.dir.join("control.json").exists());
    }
}

impl Drop for App {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            #[cfg(unix)]
            {
                let _ = Command::new("kill")
                    .args(["-TERM", &self.child.id().to_string()])
                    .status();
                let end = Instant::now() + Duration::from_secs(4);
                while self.child.try_wait().unwrap().is_none() && Instant::now() < end {
                    thread::sleep(Duration::from_millis(10));
                }
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if !thread::panicking() {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
}

fn send(socket: &mut WebSocket<impl Read + Write>, value: Value) {
    socket.send(Message::text(value.to_string())).unwrap();
}
fn receive(socket: &mut WebSocket<impl Read + Write>) -> Value {
    loop {
        if let Message::Text(text) = socket.read().unwrap() {
            return serde_json::from_str(&text).unwrap();
        }
    }
}
fn response(socket: &mut WebSocket<impl Read + Write>, id: i64) -> Value {
    loop {
        let v = receive(socket);
        if v["id"] == id {
            return v;
        }
        assert_eq!(v["event"], "state");
    }
}
fn request(socket: &mut WebSocket<impl Read + Write>, mut v: Value) -> Value {
    v["id"] = 1.into();
    send(socket, v);
    response(socket, 1)
}
fn ok(socket: &mut WebSocket<impl Read + Write>, v: Value) -> Value {
    let reply = request(socket, v);
    assert_eq!(reply["ok"], true, "{reply}");
    reply
}
fn ready(socket: &mut Socket) {
    ok(socket, json!({"op":"wait", "media_frames":16}));
}
fn golden(socket: &mut Socket) {
    let snapshot = ok(socket, json!({"op":"snapshot"}));
    assert_eq!(snapshot["media_frames"], 16);
    assert_eq!(snapshot["media_sequences"], json!({"0":16}));
    assert_eq!(
        (snapshot["width"].as_u64(), snapshot["height"].as_u64()),
        (Some(320), Some(200))
    );
    let data = STANDARD.decode(snapshot["png"].as_str().unwrap()).unwrap();
    let mut reader = png::Decoder::new(Cursor::new(data)).read_info().unwrap();
    let mut rgba = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut rgba).unwrap();
    assert_eq!(frame.color_type, png::ColorType::Rgba);
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    assert_eq!(
        rgba,
        include_bytes!("../../core/tests/support/golden.bgra")
    );
}

#[test]
fn rectangle_wait_is_bounded_nonblocking_and_latches_the_first_matching_frame() {
    let mut app = App::start("observe");
    let mut socket = app.socket();
    ready(&mut socket);
    let wait = json!({"op":"rect_wait", "x":0, "y":0, "width":1, "height":1});
    for (field, value) in [
        ("width", json!(0)),
        ("width", json!(4097)),
        ("x", json!(320)),
        ("x", json!(-1)),
        ("hash", json!("abc")),
        ("hash", json!("0123456789abcdeg")),
    ] {
        let mut invalid = wait.clone();
        invalid[field] = value;
        assert_eq!(request(&mut socket, invalid)["ok"], false);
    }
    let mut pending = wait.clone();
    pending["id"] = 2.into();
    pending["timeout_ms"] = 200.into();
    send(&mut socket, pending);
    assert_eq!(
        request(&mut socket, wait.clone())["error"],
        "rectangle watch already pending"
    );
    assert_eq!(response(&mut socket, 2)["error"], "timed out");
    let hash = |bytes: &[u8]| {
        format!(
            "{:016x}",
            bytes.iter().fold(0xcbf29ce484222325u64, |hash, byte| (hash
                ^ u64::from(*byte))
            .wrapping_mul(0x100000001b3))
        )
    };
    let mut matched = wait.clone();
    matched["id"] = 3.into();
    matched["hash"] = hash(&[255; 3]).into();
    send(&mut socket, matched);
    send(
        &mut socket,
        json!({"id":4,"op":"key","key":45,"pressed":true}),
    );
    let mut replies = std::collections::BTreeMap::new();
    while replies.len() < 2 {
        let reply = receive(&mut socket);
        if let Some(id) = reply["id"].as_i64() {
            assert_eq!(reply["ok"], true, "{reply}");
            replies.insert(id, reply);
        }
    }
    assert_eq!(replies[&3]["media_frames"], 17);
    assert_eq!(replies[&3]["hash"], hash(&[255; 3]));
    assert!(
        replies[&3]["frame_ms"].as_f64().unwrap() >= replies[&4]["queued_ms"].as_f64().unwrap()
    );
    assert!(replies[&3].get("png").is_none());
    ok(&mut socket, json!({"op":"key","key":45,"pressed":false}));
    ok(&mut socket, json!({"op":"wait","media_frames":18}));
    let mut current = wait.clone();
    current["hash"] = hash(&[0; 3]).into();
    assert_eq!(ok(&mut socket, current)["media_frames"], 18);
    pending = wait;
    pending["id"] = 5.into();
    send(&mut socket, pending);
    send(
        &mut socket,
        json!({"id":6,"op":"key","key":45,"pressed":true}),
    );
    replies.clear();
    while replies.len() < 2 {
        let reply = receive(&mut socket);
        if let Some(id) = reply["id"].as_i64() {
            assert_eq!(reply["ok"], true, "{reply}");
            replies.insert(id, reply);
        }
    }
    assert_eq!(replies[&5]["media_frames"], 19);
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn control_snapshot_inputs_clipboard_and_nonblocking_waits() {
    let mut app = App::start("fixture");
    let mut socket = app.socket();
    ready(&mut socket);
    golden(&mut socket);
    let status = ok(&mut socket, json!({"op":"status"}));
    let lanes = ok(&mut socket, json!({"op":"lanes"}));
    assert!(lanes["active"].is_null());
    assert_eq!(lanes["connected"], json!([]));
    assert_eq!(
        (lanes["switches"].as_u64(), lanes["failures"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(status["state"], "attached");
    assert_eq!(status["generation"], 7);
    assert_eq!(
        status["bytes_received"],
        include_bytes!("../../../apple/Tests/RDCoreTests/Fixtures/golden.rdh").len()
    );
    ok(&mut socket, json!({"op":"pointer", "x":-50, "y":2000}));
    ok(
        &mut socket,
        json!({"op":"pointer", "x":10, "y":20, "button":272, "pressed":true}),
    );
    ok(&mut socket, json!({"op":"key", "key":29, "pressed":true}));
    ok(&mut socket, json!({"op":"release_all"}));
    ok(&mut socket, json!({"op":"type", "text":"xA!\n"}));
    ok(&mut socket, json!({"op":"clipboard_set", "text":"text ✓"}));
    assert_eq!(
        ok(&mut socket, json!({"op":"clipboard_get"}))["text"],
        "hello"
    );
    ok(&mut socket, json!({"op":"refresh"}));
    send(
        &mut socket,
        json!({"id":2,"op":"wait","media_frames":17,"timeout_ms":150}),
    );
    send(&mut socket, json!({"id":3,"op":"status"}));
    assert_eq!(response(&mut socket, 3)["ok"], true);
    assert_eq!(response(&mut socket, 2)["error"], "timed out");
    ok(&mut socket, json!({"op":"wait","idle_ms":50}));
    let status = ok(&mut socket, json!({"op":"status"}));
    let commands: Vec<Value> = status["ssh_log"]
        .as_str()
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("COMMAND "))
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(commands
        .iter()
        .any(|v| v["kind"] == "move" && v["x"] == 0 && v["y"] == 199));
    let keys: Vec<_> = commands
        .iter()
        .filter(|v| v["op"] == "key")
        .map(|v| (v["key"].as_u64().unwrap(), v["state"].as_u64().unwrap()))
        .collect();
    assert_eq!(
        keys,
        [
            (29, 1),
            (29, 0),
            (45, 1),
            (45, 0),
            (42, 1),
            (30, 1),
            (30, 0),
            (42, 0),
            (42, 1),
            (2, 1),
            (2, 0),
            (42, 0),
            (28, 1),
            (28, 0)
        ]
    );
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn malformed_requests_fail_without_closing_or_partial_typing() {
    let mut app = App::start("fixture");
    let mut socket = app.socket();
    ready(&mut socket);
    for value in [
        json!({"op":"unknown"}),
        json!({"op":"key","key":768,"pressed":true}),
        json!({"op":"key","key":12,"pressed":1}),
        json!({"op":"pointer","x":1,"y":2,"button":1,"pressed":true}),
        json!({"op":"pointer","x":1}),
        json!({"op":"type","text":"valid then é"}),
        json!({"op":"clipboard_set","text":"nul\0"}),
        json!({"op":"wait"}),
        json!({"op":"wait","idle_ms":0,"media_frames":0}),
        json!({"op":"wait","idle_ms":-1}),
        json!({"op":"wait","idle_ms":0,"timeout_ms":"1"}),
    ] {
        assert_eq!(request(&mut socket, value)["ok"], false);
    }
    socket.send(Message::text("{")).unwrap();
    assert_eq!(receive(&mut socket)["ok"], false);
    send(&mut socket, json!({"id":1.5,"op":"status"}));
    assert_eq!(receive(&mut socket)["ok"], false);
    let status = ok(&mut socket, json!({"op":"status"}));
    assert_eq!(status["state"], "attached");
    assert!(!status["ssh_log"].as_str().unwrap().contains("COMMAND"));
    golden(&mut socket);
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn control_authentication_exclusivity_reconnect_and_file_ownership() {
    let mut app = App::start("fixture");
    let token = app.info["token"].as_str().unwrap();
    assert_eq!(token.len(), 64);
    assert!(token
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert!(app.info["url"]
        .as_str()
        .unwrap()
        .starts_with("ws://127.0.0.1:"));
    assert_eq!(app.info["pid"], app.child.id());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(app.dir.join("control.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    for token in [None, Some("wrong")] {
        assert!(
            matches!(app.connect(token), Err(tungstenite::Error::Http(r)) if r.status() == 401)
        );
    }
    let mut wrong = token.as_bytes().to_vec();
    wrong[0] = if wrong[0] == b'0' { b'1' } else { b'0' };
    let wrong = String::from_utf8(wrong).unwrap();
    assert!(
        matches!(app.connect(Some(&wrong)),Err(tungstenite::Error::Http(r)) if r.status()==401)
    );
    let other_path = format!("{}x?token={token}", app.info["url"].as_str().unwrap());
    assert!(
        matches!(app.connect_url(&other_path),Err(tungstenite::Error::Http(r)) if r.status()==401)
    );
    let mut socket = app.socket();
    ready(&mut socket);
    assert!(
        matches!(app.connect(Some("wrong")), Err(tungstenite::Error::Http(r)) if r.status() == 401)
    );
    assert!(
        matches!(app.connect(Some(token)), Err(tungstenite::Error::Http(r)) if r.status() == 409)
    );
    let result = Command::new(env!("CARGO_BIN_EXE_rdeclient"))
        .args(["--headless", "--control-file"])
        .arg(app.dir.join("control.json"))
        .arg("unused")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(app.dir.join("control.json")).unwrap()).unwrap(),
        app.info
    );
    // A slow unauthenticated handshake leaves the established controller responsive.
    let address = app.info["url"]
        .as_str()
        .unwrap()
        .trim_start_matches("ws://")
        .trim_end_matches('/');
    let _slow = TcpStream::connect(address).unwrap();
    ok(&mut socket, json!({"op":"status"}));
    drop(socket);
    assert!(app.child.try_wait().unwrap().is_none());
    let mut socket = app.socket();
    golden(&mut socket);
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn headless_requires_explicit_consent_for_takeover_and_never_installs_the_server() {
    for mode in ["install-test", "install-arm64", "update-test", "occupied", "occupied-again"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rdeclient"));
        if mode == "occupied-again" {
            cmd.arg("--takeover");
        }
        let mut app = App::launch(mode, cmd);
        let mut socket = app.socket();
        loop {
            let event = receive(&mut socket);
            if event["state"] == "closed" {
                assert!(event["reason"].as_str().unwrap().contains("confirmation"));
                break;
            }
        }
        drop(socket);
        app.exited();
    }
}

#[test]
fn explicit_headless_takeover_confirms_one_generation() {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rdeclient"));
    cmd.arg("--takeover");
    let mut app = App::launch("occupied", cmd);
    let mut socket = app.socket();
    ready(&mut socket);
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn closed_session_keeps_last_frame_and_exits_on_control_drop() {
    let mut app = App::start("revoked");
    let mut socket = app.socket();
    loop {
        let event = receive(&mut socket);
        assert_eq!(event["event"], "state");
        if event["state"] == "closed" {
            assert_eq!(event["reason"], "replaced_by_new_login");
            break;
        }
    }
    assert_eq!(
        ok(&mut socket, json!({"op":"status"}))["reason"],
        "replaced_by_new_login"
    );
    golden(&mut socket);
    assert_eq!(
        request(&mut socket, json!({"op":"key","key":45,"pressed":true}))["ok"],
        false
    );
    assert_eq!(
        request(&mut socket, json!({"op":"wait","media_frames":16}))["ok"],
        false
    );
    assert!(app.child.try_wait().unwrap().is_none());
    drop(socket);
    app.exited();
}

#[test]
fn connecting_waits_timeout_and_close_cancels_pending_requests() {
    let mut app = App::start("silent");
    let mut socket = app.socket();
    assert_eq!(
        ok(&mut socket, json!({"op":"status"}))["state"],
        "connecting"
    );
    assert_eq!(request(&mut socket, json!({"op":"snapshot"}))["ok"], false);
    assert_eq!(
        request(&mut socket, json!({"op":"type","text":"x"}))["error"],
        "not attached"
    );
    assert_eq!(
        request(&mut socket, json!({"op":"clipboard_get"}))["error"],
        "not attached"
    );
    assert_eq!(
        request(
            &mut socket,
            json!({"op":"wait","idle_ms":0,"timeout_ms":30})
        )["error"],
        "timed out"
    );
    send(&mut socket, json!({"id":2,"op":"wait","media_frames":1}));
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
#[cfg(unix)]
fn termination_signals_remove_control_file_and_reap_ssh() {
    for signal in ["-HUP", "-INT", "-QUIT", "-TERM"] {
        let mut app = App::start("fixture");
        let mut socket = app.socket();
        ready(&mut socket);
        let address = app.info["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("ws://")
            .trim_end_matches('/');
        let mut slow = TcpStream::connect(address).unwrap();
        std::io::Write::write_all(&mut slow, b"GET /").unwrap();
        thread::sleep(Duration::from_millis(30));
        #[cfg(target_os = "linux")]
        let children =
            fs::read_to_string(format!("/proc/{0}/task/{0}/children", app.child.id())).unwrap();
        assert!(Command::new("kill")
            .args([signal, &app.child.id().to_string()])
            .status()
            .unwrap()
            .success());
        app.exited();
        #[cfg(target_os = "linux")]
        for child in children.split_whitespace() {
            assert!(!PathBuf::from(format!("/proc/{child}")).exists());
        }
    }
}

#[test]
#[cfg(windows)]
fn console_break_removes_control_file_and_exits() {
    use std::os::windows::process::CommandExt;
    use windows::Win32::System::{
        Console::{
            AllocConsole, GenerateConsoleCtrlEvent, GetConsoleProcessList, CTRL_BREAK_EVENT,
        },
        Threading::CREATE_NEW_PROCESS_GROUP,
    };
    // Target only this client's group, leaving parallel tests in their own groups.
    unsafe {
        if GetConsoleProcessList(&mut [0]) == 0 {
            AllocConsole().unwrap();
        }
    }
    let mut command = Command::new(env!("CARGO_BIN_EXE_rdeclient"));
    command.creation_flags(CREATE_NEW_PROCESS_GROUP.0);
    let mut app = App::launch("fixture", command);
    let mut socket = app.socket();
    ready(&mut socket);
    unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, app.child.id()).unwrap() };
    app.exited();
}

#[test]
fn idle_handshakes_do_not_lock_out_a_controller_and_reconnect_is_immediate() {
    let mut app = App::start("fixture");
    let address = app.info["url"]
        .as_str()
        .unwrap()
        .trim_start_matches("ws://")
        .trim_end_matches('/');
    let _idle: Vec<_> = (0..24)
        .map(|_| TcpStream::connect(address).unwrap())
        .collect();
    let started = Instant::now();
    let mut socket = app.socket();
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "slow unauthenticated connections blocked login"
    );
    ready(&mut socket);
    for _ in 0..10 {
        drop(socket);
        socket = app.socket();
        assert_eq!(ok(&mut socket, json!({"op":"status"}))["state"], "attached");
    }
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn oversized_typing_and_input_floods_are_nonfatal_and_atomic() {
    let mut app = App::start("fixture");
    let mut socket = app.socket();
    ready(&mut socket);
    assert_eq!(
        request(&mut socket, json!({"op":"type","text":"x".repeat(600)}))["error"],
        "input queue full"
    );
    thread::sleep(Duration::from_millis(100));
    let status = ok(&mut socket, json!({"op":"status"}));
    assert!(!status["ssh_log"].as_str().unwrap().contains("COMMAND"));
    // Buffer writes so the flood is independent of per-send overhead.
    socket.set_config(|config| config.write_buffer_size = 1024 * 1024);
    #[cfg(unix)]
    let count = 1100;
    #[cfg(windows)]
    let count = 8;
    for i in 0..count {
        #[cfg(unix)]
        let request = json!({"id":i+10,"op":"pointer","x":10,"y":20,"button":272,"pressed":i%2==0});
        #[cfg(windows)]
        let request = json!({"id":i+10,"op":"type","text":"x".repeat(256)});
        socket.write(Message::text(request.to_string())).unwrap();
    }
    socket.flush().unwrap();
    let mut full = 0;
    for i in 0..count {
        let result = response(&mut socket, i + 10);
        if result["ok"] == false {
            assert_eq!(result["error"], "input queue full");
            full += 1;
        }
    }
    assert!(full > 0);
    assert_eq!(ok(&mut socket, json!({"op":"status"}))["state"], "attached");
    golden(&mut socket);
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
fn wheel_control_requires_negotiation_and_validates_deltas() {
    for mode in ["fixture", "extensions"] {
        let mut app = App::start(mode);
        let mut ws = app.socket();
        ready(&mut ws);
        let reply = request(
            &mut ws,
            json!({"op":"wheel","x":10,"y":20,"dx":17,"dy":-120}),
        );
        assert_eq!(reply["ok"], mode == "extensions", "{reply}");
        for value in [json!(12001), json!(-12001), json!(1.5), json!(true)] {
            let reply = request(&mut ws, json!({"op":"wheel","x":0,"y":0,"dx":0,"dy":value}));
            assert_eq!(reply["ok"], false, "{reply}");
        }
        assert_eq!(
            request(&mut ws, json!({"op":"status"}))["state"],
            "attached"
        );
        request(&mut ws, json!({"op":"close"}));
        app.exited();
    }
}

#[test]
fn desktop_size_control_requires_resize_v1_and_valid_sizes() {
    for mode in ["fixture", "resize"] {
        let mut app = App::start(mode);
        let mut ws = app.socket();
        ready(&mut ws);
        let reply = request(
            &mut ws,
            json!({"op":"desktop_size","width":1280,"height":720}),
        );
        assert_eq!(reply["ok"], mode == "resize", "{reply}");
        for (width, height) in [
            (json!(1281), json!(720)),
            (json!(-2), json!(720)),
            (json!(1280), json!(null)),
        ] {
            let reply = request(
                &mut ws,
                json!({"op":"desktop_size","width":width,"height":height}),
            );
            assert_eq!(reply["ok"], false, "{reply}");
        }
        if mode == "resize" {
            let end = Instant::now() + Duration::from_secs(5);
            while request(&mut ws, json!({"op":"status"}))["width"] != 1280 {
                assert!(Instant::now() < end, "no DESKTOP");
            }
            let snapshot = ok(&mut ws, json!({"op":"snapshot"}));
            assert_eq!(
                (snapshot["width"].clone(), snapshot["height"].clone()),
                (json!(1280), json!(720))
            );
        }
        assert_eq!(
            request(&mut ws, json!({"op":"status"}))["state"],
            "attached"
        );
        request(&mut ws, json!({"op":"close"}));
        app.exited();
    }
}

#[test]
fn connect_flood_does_not_evict_the_controller() {
    struct Controller {
        stream: TcpStream,
        idle: Vec<TcpStream>,
    }

    impl Read for Controller {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.stream.read(buf)
        }
    }

    impl Write for Controller {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if !self.idle.is_empty() || buf.is_empty() {
                return self.stream.write(buf);
            }
            // Until the first byte arrives the controller is itself idle.
            // Hold its upgrade open while filling all 16 pending slots.
            self.stream.write_all(&buf[..1])?;
            let address = self.stream.peer_addr()?;
            for _ in 0..16 {
                self.idle.push(TcpStream::connect(address)?);
            }
            // The listener must evict the first silent peer before we
            // let tungstenite finish the controller's handshake.
            self.idle[0].set_read_timeout(Some(Duration::from_secs(2)))?;
            assert_eq!(self.idle[0].read(&mut [0])?, 0);
            Ok(1)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.stream.flush()
        }
    }

    let mut app = App::start("fixture");
    ready(&mut app.socket());
    let url = app.url(app.info["token"].as_str());
    for _ in 0..30 {
        let mut socket = app
            .connect_with(&url, |stream| Controller {
                stream,
                idle: Vec::new(),
            })
            .unwrap();
        assert_eq!(ok(&mut socket, json!({"op":"status"}))["state"], "attached");
    }
    ok(&mut app.socket(), json!({"op":"close"}));
    app.exited();
}

#[test]
#[cfg(unix)]
fn signals_ignored_at_start_stay_ignored() {
    let mut command = Command::new("nohup");
    command.arg(env!("CARGO_BIN_EXE_rdeclient"));
    let mut app = App::launch("fixture", command);
    let mut socket = app.socket();
    ready(&mut socket);
    let pid = app.child.id().to_string();
    let kill = |signal: &str| {
        let status = Command::new("kill").args([signal, &pid]).status();
        assert!(status.unwrap().success());
    };
    kill("-HUP");
    thread::sleep(Duration::from_millis(300));
    assert!(
        app.child.try_wait().unwrap().is_none(),
        "SIGHUP ended a nohup client"
    );
    assert_eq!(ok(&mut socket, json!({"op":"status"}))["state"], "attached");
    kill("-TERM");
    app.exited();
}

#[test]
#[cfg(target_os = "linux")]
fn a_connected_idle_controller_costs_no_timer_wakeups() {
    let mut app = App::start("fixture");
    let mut socket = app.socket();
    ready(&mut socket);
    let switches = || -> u64 {
        let tasks = fs::read_dir(format!("/proc/{}/task", app.child.id())).unwrap();
        tasks
            .flat_map(|task| fs::read_to_string(task.unwrap().path().join("status")))
            .flat_map(|status| {
                status
                    .lines()
                    .filter_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
                    .map(|n| n.trim().parse::<u64>().unwrap())
                    .collect::<Vec<_>>()
            })
            .sum()
    };
    thread::sleep(Duration::from_millis(200));
    let before = switches();
    thread::sleep(Duration::from_secs(1));
    let wakeups = switches() - before;
    // Only the writer's 5 s PING may wake a thread (the old loop: about 95/s).
    assert!(wakeups < 10, "{wakeups} wakeups in 1 s");
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}

#[test]
#[cfg(windows)]
fn a_connected_idle_controller_does_not_spin() {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::{FILETIME, HANDLE},
        System::Threading::GetProcessTimes,
    };
    let mut app = App::start("fixture");
    let mut socket = app.socket();
    ready(&mut socket);
    let cpu = || {
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe {
            GetProcessTimes(
                HANDLE(app.child.as_raw_handle()),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
            .unwrap();
        }
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    };
    thread::sleep(Duration::from_millis(200));
    let before = cpu();
    thread::sleep(Duration::from_secs(1));
    let used = cpu() - before;
    assert!(
        used < Duration::from_millis(50),
        "idle client used {used:?} CPU in 1 s"
    );
    ok(&mut socket, json!({"op":"close"}));
    app.exited();
}
