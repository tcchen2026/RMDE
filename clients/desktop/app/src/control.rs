// SPDX-License-Identifier: Apache-2.0
use crate::wake::Wake;
use base64::{engine::general_purpose::STANDARD, Engine};
use rdcore::{Input, Session, State, Status};
use serde_json::{json, Value};
use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

type Socket = WebSocket<TcpStream>;

struct ControlFile(PathBuf);
impl Drop for ControlFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub struct Server {
    _file: ControlFile,
    incoming: mpsc::Receiver<Socket>,
    occupied: Arc<AtomicBool>,
    wake: Arc<Wake>,
    _listener: crate::handshake::Listener,
}

pub(crate) fn token_matches(supplied: &[u8], expected: &[u8]) -> bool {
    let mut difference = supplied.len() ^ expected.len();
    for (i, expected) in expected.iter().enumerate() {
        difference |= (std::hint::black_box(supplied.get(i).copied().unwrap_or(0))
            ^ std::hint::black_box(*expected)) as usize;
    }
    std::hint::black_box(difference) == 0
}

impl Server {
    /// `wake` must be notified whenever the session changes.
    pub fn create(path: &Path, wake: Arc<Wake>) -> io::Result<Self> {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(|e| io::Error::other(e.to_string()))?;
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let secret: [u8; 64] = token.as_bytes().try_into().unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        #[cfg(unix)]
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::other("invalid control file path"))?;
        let mut temporary_name = name.to_os_string();
        temporary_name.push(format!(".{}.tmp", std::process::id()));
        let temporary = path.with_file_name(temporary_name);
        #[cfg(unix)]
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        let mut file = crate::windows_platform::private_file(&temporary)?;
        let temporary_guard = ControlFile(temporary.clone());
        // Explicit permissions also handle a restrictive inherited umask.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        serde_json::to_writer(
            &mut file,
            &json!({
                "url":format!("ws://{}/", listener.local_addr()?),
                "token":token, "pid":std::process::id()
            }),
        )?;
        file.write_all(b"\n")?;
        drop(file);
        fs::hard_link(&temporary, path)?;
        let guard = ControlFile(path.into());
        drop(temporary_guard);
        let occupied = Arc::new(AtomicBool::new(false));
        let (send, incoming) = mpsc::sync_channel(1);
        let listener = crate::handshake::Listener::start(
            listener,
            secret,
            occupied.clone(),
            send,
            wake.clone(),
        )?;
        Ok(Self {
            _file: guard,
            incoming,
            occupied,
            wake,
            _listener: listener,
        })
    }

    /// Serves the session in `sessions` (the GUI may replace it) until a `close`
    /// request or termination. Headless, it also ends when the controller
    /// disconnects after the session closed.
    pub fn run(&self, sessions: &Mutex<Arc<Session>>, headless: bool) -> io::Result<()> {
        self.run_until(sessions, headless, crate::termination::requested)
    }

    pub fn run_until(
        &self,
        sessions: &Mutex<Arc<Session>>,
        headless: bool,
        stopped: impl Fn() -> bool,
    ) -> io::Result<()> {
        let mut client: Option<Connection> = None;
        let mut current: Option<Arc<Session>> = None;
        let mut media_frames = 0;
        let mut last_media = Instant::now();
        let mut state = State::Connecting;
        loop {
            self.wake.drain();
            if stopped() {
                return Ok(());
            }
            let session = sessions.lock().unwrap().clone();
            if !current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &session)) {
                (media_frames, state) = (0, State::Connecting);
                current = Some(session.clone());
            }
            let status = session.status();
            if status.media_frames != media_frames
                || (state != status.state && status.state == State::Attached)
            {
                media_frames = status.media_frames;
                last_media = Instant::now();
            }
            state = status.state;
            if client.is_none() {
                match self.incoming.try_recv() {
                    Ok(socket) => client = Some(Connection::new(socket)),
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(io::Error::other("control listener stopped"))
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            let mut socket = None;
            let mut deadline = None;
            if let Some(connection) = &mut client {
                match connection.tick(&session, &status, last_media) {
                    Ok(true) => return Ok(()),
                    Ok(false) => {
                        deadline = connection.deadline(last_media);
                        socket = Some((connection.socket.get_ref(), connection.write_blocked));
                    }
                    Err(_) => {
                        let closing = connection.closing.is_some();
                        client = None;
                        self.occupied.store(false, Ordering::Release);
                        if closing || (headless && session.status().state == State::Closed) {
                            return Ok(());
                        }
                        continue;
                    }
                }
            }
            let timeout = deadline.map(|d| d.saturating_duration_since(Instant::now()));
            self.wake.wait(socket, timeout)?;
        }
    }
}

enum Condition {
    Idle(Duration),
    Media(u64),
    Clipboard,
    Rect(rdcore::RectWatch),
}
struct Pending {
    id: Value,
    started: Instant,
    deadline: Instant,
    condition: Condition,
}

struct Connection {
    socket: Socket,
    state: Option<State>,
    pending: Vec<Pending>,
    closing: Option<Instant>,
    write_blocked: bool,
    /// Messages may remain in tungstenite's buffer, which `poll` cannot see.
    more: bool,
}

fn would_block(error: &tungstenite::Error) -> bool {
    matches!(error, tungstenite::Error::Io(e) if e.kind() == io::ErrorKind::WouldBlock)
}

impl Connection {
    fn new(socket: Socket) -> Self {
        Self {
            socket,
            state: None,
            pending: Vec::new(),
            closing: None,
            write_blocked: false,
            more: false,
        }
    }

    fn send(&mut self, value: Value) -> tungstenite::Result<()> {
        match self.socket.send(Message::text(value.to_string())) {
            Err(e) if would_block(&e) => {
                // Tungstenite retains this write until flush.
                self.write_blocked = true;
                Ok(())
            }
            result => result,
        }
    }

    /// When the loop must run again without a wake or socket event.
    fn deadline(&self, last_media: Instant) -> Option<Instant> {
        if self.more || (self.closing.is_some() && !self.write_blocked) {
            return Some(Instant::now());
        }
        let waits = self.pending.iter().map(|wait| match wait.condition {
            Condition::Idle(duration) => wait.deadline.min(last_media.max(wait.started) + duration),
            _ => wait.deadline,
        });
        waits.chain(self.closing).min()
    }

    fn reply(&mut self, id: Value, value: Result<Value, String>) -> tungstenite::Result<()> {
        let mut response = match value {
            Ok(mut value) => {
                value["ok"] = true.into();
                value
            }
            Err(error) => json!({"ok":false, "error":error}),
        };
        response["id"] = id;
        self.send(response)
    }

    fn tick(
        &mut self,
        session: &Session,
        status: &Status,
        last_media: Instant,
    ) -> tungstenite::Result<bool> {
        self.write_blocked = false;
        self.more = false;
        match self.socket.flush() {
            Ok(()) if self.closing.is_some() => return Ok(true),
            Err(e) if would_block(&e) => {
                self.write_blocked = true;
                return Ok(self.closing.is_some_and(|end| Instant::now() >= end));
            }
            Err(e) => return Err(e),
            _ => {}
        }
        if self.state != Some(status.state) {
            self.send(
                json!({"event":"state", "state":status.state.as_str(), "reason":status.reason}),
            )?;
            self.state = Some(status.state);
        }
        self.more = true;
        for _ in 0..32 {
            let message = match self.socket.read() {
                Err(e) if would_block(&e) => {
                    self.more = false;
                    break;
                }
                result => result?,
            };
            match message {
                Message::Text(text) => {
                    let request = serde_json::from_str::<Value>(&text);
                    let id = request
                        .as_ref()
                        .ok()
                        .map(|v| v["id"].clone())
                        .unwrap_or(Value::Null);
                    let result = request
                        .map_err(|e| format!("invalid JSON: {e}"))
                        .and_then(|request| self.request(session, request));
                    match result {
                        Ok(Some(value)) => self.reply(id, Ok(value))?,
                        Err(error) => self.reply(id, Err(error))?,
                        Ok(None) => {}
                    }
                    if self.closing.is_some() {
                        self.more = false;
                        break;
                    }
                }
                Message::Close(_) => {
                    let _ = self.socket.flush();
                    return Err(tungstenite::Error::ConnectionClosed);
                }
                Message::Binary(_) => {
                    self.reply(Value::Null, Err("expected JSON text frame".into()))?
                }
                _ => {}
            }
        }
        if self.closing.is_some() {
            return Ok(false);
        }
        // After the requests, so a new wait that is already satisfied replies now.
        let mut i = 0;
        while i < self.pending.len() {
            let wait = &self.pending[i];
            let observed = if let Condition::Rect(ref watch) = wait.condition {
                watch.result().map(|result| {
                    result.map(|r| {
                        json!({
                            "frame_ms":r.frame_ms, "media_frames":r.media_frames,
                            "bytes_received":r.bytes_received, "hash":format!("{:016x}", r.hash)
                        })
                    })
                })
            } else {
                None
            };
            let result = if observed.is_some() {
                observed
            } else if status.state == State::Closed {
                Some(Err(format!("closed: {}", status.reason)))
            } else {
                match wait.condition {
                    Condition::Idle(duration)
                        if status.state == State::Attached
                            && last_media.max(wait.started).elapsed() >= duration =>
                    {
                        Some(Ok(json!({})))
                    }
                    Condition::Media(count)
                        if status.state == State::Attached && status.media_frames >= count =>
                    {
                        Some(Ok(json!({})))
                    }
                    Condition::Clipboard => session
                        .clipboard_take()
                        .map(|text| Ok(json!({"text":text}))),
                    _ => None,
                }
                .or_else(|| (Instant::now() >= wait.deadline).then(|| Err("timed out".into())))
            };
            if let Some(result) = result {
                let wait = self.pending.remove(i);
                self.reply(wait.id, result)?;
            } else {
                i += 1;
            }
        }
        Ok(false)
    }

    fn request(&mut self, session: &Session, v: Value) -> Result<Option<Value>, String> {
        if !(v["id"].is_i64() || v["id"].is_u64()) {
            return Err("id must be an integer".into());
        }
        match string(&v, "op")? {
            "status" => {
                let s = session.status();
                return Ok(Some(
                    json!({"state":s.state.as_str(), "width":s.width, "height":s.height,
                    "generation":s.generation, "media_frames":s.media_frames, "bytes_received":s.bytes_received,
                    "reason":s.reason, "ssh_log":session.ssh_log(),
                    "field":session.field().map(|f| json!({"rect":[f.rect.0, f.rect.1, f.rect.2, f.rect.3],
                    "purpose":f.purpose.name()}))}),
                ));
            }
            "snapshot" => return snapshot(session).map(Some),
            "lanes" => {
                let lanes = session.lanes();
                return Ok(Some(
                    json!({"active":lanes.active,"connected":lanes.connected,
                    "switches":lanes.switches,"failures":lanes.failures}),
                ));
            }
            "pointer" => {
                let x = coordinate(&v, "x")?;
                let y = coordinate(&v, "y")?;
                if v.get("button").is_some() {
                    session.input_batch(&[Input::PointerButton(
                        x,
                        y,
                        code(&v, "button")?,
                        boolean(&v, "pressed")?,
                    )])?;
                } else {
                    session.input_batch(&[Input::PointerMove(x, y)])?;
                }
            }
            "wheel" => {
                session.wheel(
                    coordinate(&v, "x")?,
                    coordinate(&v, "y")?,
                    coordinate(&v, "dx")?,
                    coordinate(&v, "dy")?,
                )?;
            }
            "key" => {
                let queued = session
                    .input_batch_timed(&[Input::Key(code(&v, "key")?, boolean(&v, "pressed")?)])?;
                return Ok(Some(json!({"queued_ms":queued})));
            }
            "type" => {
                let events = crate::input::typing(string(&v, "text")?)?;
                session.input_batch(
                    &events
                        .into_iter()
                        .map(|(key, pressed)| Input::Key(key, pressed))
                        .collect::<Vec<_>>(),
                )?;
            }
            "desktop_size" => session.desktop_size(rdcore::DesktopSize {
                width: dimension(&v, "width")?,
                height: dimension(&v, "height")?,
                scale: 1,
            })?,
            "release_all" => session.input_batch(&[Input::ReleaseAll])?,
            "refresh" => session.input_batch(&[Input::Refresh])?,
            "text" => session.input_batch(&[Input::Text(string(&v, "text")?.into())])?,
            "clipboard_set" => {
                session.input_batch(&[Input::ClipboardSet(string(&v, "text")?.into())])?
            }
            "clipboard_get" | "wait" | "rect_wait" => {
                if self.pending.len() == 128 {
                    return Err("too many pending requests".into());
                }
                let clipboard = v["op"] == "clipboard_get";
                let timeout =
                    optional_number(&v, "timeout_ms", if clipboard { 5000 } else { 30000 })?;
                let deadline = Instant::now()
                    .checked_add(Duration::from_millis(timeout))
                    .ok_or("timeout_ms out of range")?;
                let condition = if v["op"] == "rect_wait" {
                    let hash = if v.get("hash").is_some() {
                        let hash = string(&v, "hash")?;
                        if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err("hash must contain 16 hexadecimal digits".into());
                        }
                        Some(u64::from_str_radix(hash, 16).map_err(|_| "invalid hash")?)
                    } else {
                        None
                    };
                    Condition::Rect(session.watch_rect(
                        rdcore::Rect {
                            x: dimension(&v, "x")?,
                            y: dimension(&v, "y")?,
                            width: dimension(&v, "width")?,
                            height: dimension(&v, "height")?,
                        },
                        hash,
                    )?)
                } else if clipboard {
                    if self
                        .pending
                        .iter()
                        .any(|p| matches!(p.condition, Condition::Clipboard))
                    {
                        return Err("clipboard_get already pending".into());
                    }
                    session.clipboard_take();
                    session.input_batch(&[Input::ClipboardRequest])?;
                    Condition::Clipboard
                } else {
                    if v.get("idle_ms").is_some() == v.get("media_frames").is_some() {
                        return Err("wait requires idle_ms or media_frames".into());
                    }
                    if v.get("idle_ms").is_some() {
                        Condition::Idle(Duration::from_millis(number(&v, "idle_ms")?))
                    } else {
                        Condition::Media(number(&v, "media_frames")?)
                    }
                };
                self.pending.push(Pending {
                    id: v["id"].clone(),
                    started: Instant::now(),
                    deadline,
                    condition,
                });
                return Ok(None);
            }
            "close" => self.closing = Some(Instant::now() + Duration::from_secs(2)),
            _ => return Err("unknown operation".into()),
        }
        Ok(Some(json!({})))
    }
}

fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str, String> {
    v[key].as_str().ok_or_else(|| format!("invalid {key}"))
}
fn number(v: &Value, key: &str) -> Result<u64, String> {
    v[key].as_u64().ok_or_else(|| format!("invalid {key}"))
}
fn optional_number(v: &Value, key: &str, default: u64) -> Result<u64, String> {
    if v.get(key).is_some() {
        number(v, key)
    } else {
        Ok(default)
    }
}
fn dimension(v: &Value, key: &str) -> Result<u32, String> {
    u32::try_from(number(v, key)?).map_err(|_| format!("invalid {key}"))
}
fn code(v: &Value, key: &str) -> Result<u16, String> {
    u16::try_from(number(v, key)?).map_err(|_| format!("invalid {key}"))
}
fn coordinate(v: &Value, key: &str) -> Result<i32, String> {
    v[key]
        .as_i64()
        .and_then(|n| n.try_into().ok())
        .ok_or_else(|| format!("invalid {key}"))
}
fn boolean(v: &Value, key: &str) -> Result<bool, String> {
    v[key].as_bool().ok_or_else(|| format!("invalid {key}"))
}

fn snapshot(session: &Session) -> Result<Value, String> {
    // Copy once under the core lock; PNG compression must not delay APPLIED.
    let (mut rgba, width, height, media_frames, media_sequences, frame_ms) = session
        .snapshot(|frame, frame_ms| {
            (
                frame.bgra.to_vec(),
                frame.width,
                frame.height,
                frame.media_frames,
                frame.media_sequences.clone(),
                frame_ms,
            )
        })
        .ok_or("no frame")?;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
    }
    Ok(
        json!({"png":STANDARD.encode(png), "width":width, "height":height,
            "media_frames":media_frames,"media_sequences":media_sequences,"frame_ms":frame_ms}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_comparison_rejects_every_mismatch_and_length() {
        for length in [32, 64] {
            let token = vec![b'a'; length];
            assert!(token_matches(&token, &token));
            for i in 0..length {
                let mut wrong = token.clone();
                wrong[i] = b'b';
                assert!(!token_matches(&wrong, &token));
            }
            assert!(!token_matches(&token[..length - 1], &token));
            assert!(!token_matches(&vec![b'a'; length + 1], &token));
            assert!(!token_matches(&[], &token));
        }
    }
}
