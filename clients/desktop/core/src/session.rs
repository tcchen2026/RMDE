// SPDX-License-Identifier: Apache-2.0
pub(crate) mod files;

use crate::model::{Applied, Field, Frame, Model, Rect};
use crate::protocol::{self as wire, Result};
use crate::queue::{Outbox, COMMAND_INTERVAL, PING_INTERVAL};
use crate::cursor::Cursor;
use crate::{BundledServer, Target};
use serde_json::{json, Value};
use std::collections::{BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Connecting,
    Attached,
    Closed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Connecting => "connecting",
            Self::Attached => "attached",
            Self::Closed => "closed",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub state: State,
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    pub media_frames: u64,
    pub bytes_received: u64,
    pub reason: String,
    /// The host accepted resize-v1.
    pub resize: bool,
}

pub enum Input {
    PointerMove(i32, i32),
    PointerButton(i32, i32, u16, bool),
    Wheel(i32, i32, i32, i32),
    Key(u16, bool),
    ReleaseAll,
    Refresh,
    ClipboardSet(String),
    ClipboardRequest,
    /// ime-v1: text the input method chose, for the focused field.
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct RectObservation {
    pub frame_ms: f64,
    pub media_frames: u64,
    pub bytes_received: u64,
    pub hash: u64,
}

struct RectObserver {
    rect: Rect,
    initial: u64,
    target: Option<u64>,
    result: Option<Result<RectObservation>>,
}

/// Dropping the handle cancels the watch without retaining the session.
pub struct RectWatch(Arc<Mutex<RectObserver>>);

impl RectWatch {
    pub fn result(&self) -> Option<Result<RectObservation>> {
        self.0.lock().unwrap().result.clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectPrompt {
    Install(crate::ServerArch),
    Update(crate::ServerArch),
    NewerServer { protocol: u64 },
    /// Only the generation the user was asked about may be replaced.
    Existing { generation: u64, attached: bool },
    LogOff(u64),
}

enum Confirmation {
    Idle,
    Requested(ConnectPrompt),
    Confirming(ConnectPrompt),
    Approved(ConnectPrompt),
    LoggingOut,
    Restart,
}

pub(crate) struct Connection {
    pub(crate) state: State,
    confirmation: Confirmation,
    files: files::Transfers,
    interactive: bool,
    takeover: bool,
    reason: String,
    write_error: Option<String>,
    pub(crate) model: Model,
    pub(crate) bytes_received: u64,
    pub(crate) output: Outbox,
    pub(crate) lanes: crate::lanes::Lanes,
    detach: Option<Vec<u8>>,
    keys: BTreeSet<u16>,
    buttons: BTreeSet<u16>,
    pointer: (i32, i32),
    clipboard_serial: u64,
    clipboard_request: Option<(u64, Option<Instant>)>,
    started: Instant,
    last_frame_ms: f64,
    observer: Weak<Mutex<RectObserver>>,
}

impl Connection {
    fn new() -> Self {
        Self {
            state: State::Connecting,
            confirmation: Confirmation::Idle,
            files: Default::default(),
            interactive: false,
            takeover: false,
            reason: String::new(),
            write_error: None,
            model: Model::default(),
            bytes_received: 0,
            output: Outbox::new(Instant::now()),
            lanes: Default::default(),
            detach: None,
            keys: BTreeSet::new(),
            buttons: BTreeSet::new(),
            pointer: (0, 0),
            clipboard_serial: 0,
            clipboard_request: None,
            started: Instant::now(),
            last_frame_ms: 0.0,
            observer: Weak::new(),
        }
    }

    fn watch_rect(&mut self, rect: Rect, target: Option<u64>) -> Result<RectWatch> {
        self.attached()?;
        if self.observer.upgrade().is_some() {
            return Err("rectangle watch already pending".into());
        }
        let observer = Arc::new(Mutex::new(RectObserver {
            rect,
            initial: self.model.rect_hash(rect)?,
            target,
            result: None,
        }));
        self.observer = Arc::downgrade(&observer);
        self.observe_rect();
        Ok(RectWatch(observer))
    }

    fn observe_rect(&self) {
        let Some(observer) = self.observer.upgrade() else {
            return;
        };
        let mut observer = observer.lock().unwrap();
        if observer.result.is_some() {
            return;
        }
        match self.model.rect_hash(observer.rect) {
            Ok(hash)
                if observer
                    .target
                    .map_or(hash != observer.initial, |target| hash == target) =>
            {
                observer.result = Some(Ok(RectObservation {
                    frame_ms: self.last_frame_ms,
                    media_frames: self.model.media_frames,
                    bytes_received: self.bytes_received,
                    hash,
                }));
            }
            Err(reason) => observer.result = Some(Err(reason)),
            _ => {}
        }
    }

    pub(crate) fn frame_applied(&mut self) {
        self.last_frame_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        self.observe_rect();
    }

    fn attached(&self) -> Result<()> {
        if self.state != State::Attached {
            Err("not attached".into())
        } else {
            Ok(())
        }
    }

    fn command(&mut self, value: Value, movement: bool) -> Result<()> {
        self.attached()?;
        self.output.command(self.model.generation, value, movement)
    }

    fn position(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(0, self.model.width as i32 - 1),
            y.clamp(0, self.model.height as i32 - 1),
        )
    }
}

pub(crate) struct Shared {
    pub(crate) connection: Mutex<Connection>,
    pub(crate) changed: Condvar,
    child: Mutex<Child>,
    pub(crate) stderr: Arc<Mutex<VecDeque<u8>>>,
    pub(crate) notifications: Arc<Notifications>,
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// `None` once the session finished; closing drops the callback and its captures.
pub(crate) struct Notifications(Mutex<Option<Wake>>);

impl Notifications {
    // Call outside the lock, so a callback that drops the session cannot deadlock.
    fn finish(&self) {
        let wake = self.0.lock().unwrap().take();
        if let Some(wake) = wake {
            wake();
        }
    }

    pub(crate) fn notify(&self) {
        let wake = self.0.lock().unwrap().clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}

impl Shared {
    fn finish(&self, reason: String) {
        {
            let mut state = self.connection.lock().unwrap();
            if state.state != State::Closed {
                state.files.cancel();
                state.state = State::Closed;
                state.reason = reason;
            }
            if let Some(observer) = state.observer.upgrade() {
                observer
                    .lock()
                    .unwrap()
                    .result
                    .get_or_insert_with(|| Err(format!("closed: {}", state.reason)));
            }
        }
        self.changed.notify_all();
        self.notifications.finish();
    }

    pub(crate) fn abort(&self, reason: String) {
        self.finish(reason);
        self.terminate();
    }

    fn write_failed(&self, reason: String) {
        // Drain stdout before closing: a failed ACK can race the final frame.
        self.connection.lock().unwrap().write_error = Some(reason);
        let _ = self.wait_for_exit();
    }

    fn wait_for_exit(&self) -> io::Result<ExitStatus> {
        let end = Instant::now() + Duration::from_secs(1);
        loop {
            let mut child = self.child.lock().unwrap();
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= end {
                let _ = child.kill();
                return child.wait();
            }
            drop(child);
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn terminate(&self) {
        let mut child = self.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }
}

pub struct Session {
    shared: Arc<Shared>,
    writer: Mutex<Option<JoinHandle<()>>>,
    stop_reads: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    stop_writer: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Session {
    /// `wake` runs on core threads after changes. It must not block or call
    /// `close()`. A wake that races with `close()` may still run once after it.
    pub fn connect(mut target: Target, wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Self> {
        let welcome_timeout = target.welcome_timeout();
        let interactive = target.askpass.is_some();
        let hello = wire::hello(&target);
        let server = target.bundled_server.take();
        let lane_target = target.clone();
        if let Some(server) = server {
            target.remote_command = Some(server.command(hello.len()));
        }
        let crate::transport::Spawned {
            child,
            stdin,
            mut stdout,
            stderr,
            stop_reads,
            stop_writer,
        } = target.spawn()?;
        let notifications = Arc::new(Notifications(Mutex::new(Some(wake))));
        let stderr_log = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_notifications = Arc::downgrade(&notifications);
        let mut connection = Connection::new();
        connection.model.glass = target.glass;
        connection.model.vp8 = target.vp8;
        if target.clipboard && interactive {
            connection.model.sharing = Some(Default::default());
            connection.model.files = true;
            connection.files.target = Some(lane_target.clone());
        }
        connection.interactive = interactive;
        connection.takeover = target.takeover;
        let shared = Arc::new(Shared {
            connection: Mutex::new(connection),
            changed: Condvar::new(),
            child: Mutex::new(child),
            stderr: stderr_log.clone(),
            notifications,
        });
        let session = Self {
            shared: shared.clone(),
            writer: Mutex::new(None),
            stop_reads: Mutex::new(Some(stop_reads)),
            stop_writer: Mutex::new(Some(stop_writer)),
        };
        let start = Instant::now();
        let s = shared.clone();
        let handle = thread::Builder::new()
            .name("rdcore-writer".into())
            .spawn(move || writer(s, stdin, start, &hello, server, welcome_timeout))?;
        *session.writer.lock().unwrap() = Some(handle);
        let s = shared.clone();
        // Descendants may retain either read pipe after ssh exits.
        thread::Builder::new()
            .name("rdcore-reader".into())
            .spawn(move || {
                if server.is_none() {
                    return reader(s, stdout);
                }
                let (request, prefix) = match crate::install::prefix(&mut stdout) {
                    Ok(result) => result,
                    Err(e) => return s.abort(format!("SSH startup: {e}")),
                };
                if let Some(request) = request {
                    if !interactive {
                        if matches!(request, ConnectPrompt::NewerServer { .. }) {
                            return s.abort("The server is newer. Update RMDE Client or connect with the GUI.".into());
                        }
                        return s.abort(
                            "RMDE Server requires confirmation. Connect once with the graphical \
                             client to install or update it.".into()
                        );
                    }
                    s.connection.lock().unwrap().confirmation = Confirmation::Requested(request);
                    s.changed.notify_all();
                    s.notifications.notify();
                }
                reader(s, prefix.as_slice().chain(stdout))
            })?;
        let (s, t) = (shared.clone(), lane_target);
        thread::Builder::new()
            .name("rdcore-lanes".into())
            .spawn(move || crate::lanes::manage(s, t))?;
        thread::Builder::new()
            .name("rdcore-stderr".into())
            .spawn(move || drain_stderr(stderr_log, stderr_notifications, stderr))?;
        Ok(session)
    }

    /// Only the UI for this connection may answer its one-time request.
    pub fn take_connect_prompt(&self) -> Option<ConnectPrompt> {
        let mut state = self.shared.connection.lock().unwrap();
        if state.state == State::Connecting {
            if let Confirmation::Requested(request) = state.confirmation {
                state.confirmation = Confirmation::Confirming(request);
                return Some(request);
            }
        }
        None
    }

    pub fn request_logoff(&self) {
        let mut state = self.shared.connection.lock().unwrap();
        if let Confirmation::Confirming(ConnectPrompt::Existing { generation, .. }) = state.confirmation {
            state.confirmation = Confirmation::Requested(ConnectPrompt::LogOff(generation));
            drop(state);
            self.shared.notifications.notify();
        }
    }

    pub fn approve_prompt(&self) {
        let mut state = self.shared.connection.lock().unwrap();
        if state.state == State::Connecting {
            if let Confirmation::Confirming(request) = state.confirmation {
                state.confirmation = Confirmation::Approved(request);
                self.shared.changed.notify_all();
            }
        }
    }

    pub fn status(&self) -> Status {
        let state = self.shared.connection.lock().unwrap();
        Status {
            state: state.state,
            width: state.model.width,
            height: state.model.height,
            generation: state.model.generation,
            media_frames: state.model.media_frames,
            bytes_received: state.bytes_received,
            reason: state.reason.clone(),
            resize: state.model.resize,
        }
    }

    /// The host's TCP congestion control, when it sent it (B1).
    pub fn tcp_congestion(&self) -> Option<String> {
        self.shared.connection.lock().unwrap().model.tcp_congestion.clone()
    }

    /// The screen lanes (lanes-v1), for status and tests.
    pub fn lanes(&self) -> crate::lanes::LaneStatus {
        self.shared.connection.lock().unwrap().lanes.status()
    }

    pub fn ssh_log(&self) -> String {
        String::from_utf8_lossy(
            &self
                .shared
                .stderr
                .lock()
                .unwrap()
                .iter()
                .copied()
                .collect::<Vec<_>>(),
        )
        .into_owned()
    }

    /// The callback borrows the last image under the model lock; keep it short.
    pub fn frame<R>(&self, callback: impl FnOnce(&Frame<'_>) -> R) -> Option<R> {
        self.shared.connection.lock().unwrap().model.frame(callback)
    }

    /// The frame and the time of its last applied media update share one lock.
    pub fn snapshot<R>(&self, callback: impl FnOnce(&Frame<'_>, f64) -> R) -> Option<R> {
        let mut state = self.shared.connection.lock().unwrap();
        let frame_ms = state.last_frame_ms;
        state.model.snapshot(|frame| callback(frame, frame_ms))
    }

    pub fn watch_rect(&self, rect: Rect, target: Option<u64>) -> Result<RectWatch> {
        self.shared
            .connection
            .lock()
            .unwrap()
            .watch_rect(rect, target)
    }

    /// Atomically queue control input; capacity errors leave the session attached.
    pub fn input_batch(&self, inputs: &[Input]) -> Result<()> {
        self.input_batch_timed(inputs).map(|_| ())
    }

    /// The queue timestamp uses the same monotonic clock as rectangle observations.
    pub fn input_batch_timed(&self, inputs: &[Input]) -> Result<f64> {
        let mut state = self.shared.connection.lock().unwrap();
        state.attached()?;
        let mut keys = state.keys.clone();
        let mut buttons = state.buttons.clone();
        let mut pointer = state.pointer;
        let mut clipboard = state.clipboard_request;
        let mut clipboard_serial = state.clipboard_serial;
        let mut values = Vec::new();
        for input in inputs {
            match input {
                Input::Wheel(x, y, dx, dy) => {
                    if !state.model.wheel {
                        return Err("host lacks wheel-v1".into());
                    }
                    if !(-12000..=12000).contains(dx) || !(-12000..=12000).contains(dy) {
                        return Err("invalid wheel delta".into());
                    }
                    pointer = state.position(*x, *y);
                    values.push((json!({"op":"pointer","kind":"axis","x":pointer.0,"y":pointer.1,"dx":dx,"dy":dy}), false));
                }
                Input::PointerMove(x, y) => {
                    pointer = state.position(*x, *y);
                    values.push((
                        json!({"op":"pointer","kind":"move","x":pointer.0,"y":pointer.1}),
                        true,
                    ));
                }
                Input::PointerButton(x, y, button, pressed) => {
                    if !(272..=274).contains(button) {
                        return Err("invalid pointer button".into());
                    }
                    pointer = state.position(*x, *y);
                    values.push((json!({"op":"pointer","kind":"button","x":pointer.0,"y":pointer.1,"button":button,"state":u8::from(*pressed)}),false));
                    if *pressed {
                        buttons.insert(*button);
                    } else {
                        buttons.remove(button);
                    }
                }
                Input::Key(key, pressed) => {
                    if *key > 767 {
                        return Err("invalid key".into());
                    }
                    let held = keys.contains(key);
                    // An input method may have taken the press.
                    if !*pressed && !held || *pressed && held && !state.model.repeat {
                        continue;
                    }
                    let repeated = *pressed && held;
                    values.push((
                        json!({"op":"key","key":key,"state":if repeated { 2 } else { u8::from(*pressed) }}),
                        false,
                    ));
                    if *pressed {
                        keys.insert(*key);
                    } else {
                        keys.remove(key);
                    }
                }
                Input::ReleaseAll => {
                    for key in std::mem::take(&mut keys) {
                        values.push((json!({"op":"key","key":key,"state":0}), false));
                    }
                    for button in std::mem::take(&mut buttons) {
                        values.push((json!({"op":"pointer","kind":"button","x":pointer.0,"y":pointer.1,"button":button,"state":0}),false));
                    }
                }
                Input::Refresh => values.push((json!({"op":"refresh"}), false)),
                Input::ClipboardSet(text) => {
                    if text.len() >= 65536 || text.contains('\0') {
                        return Err("invalid clipboard text".into());
                    }
                    values.push((json!({"op":"clipboard_set","text":text}), false));
                }
                Input::Text(text) => {
                    if !state.model.ime {
                        return Err("host lacks ime-v1".into());
                    }
                    if text.is_empty() || text.len() > 1024 || text.chars().any(char::is_control) {
                        return Err("invalid text".into());
                    }
                    values.push((json!({"op":"text","text":text}), false));
                }
                Input::ClipboardRequest => {
                    if clipboard.is_some_and(|(_, sent)| {
                        sent.is_none_or(|time| time.elapsed() < Duration::from_secs(3))
                    }) {
                        return Err("clipboard_get already pending".into());
                    }
                    values.push((json!({"op":"clipboard_get"}), false));
                    clipboard_serial += 1;
                    clipboard = Some((clipboard_serial, None));
                }
            }
        }
        let generation = state.model.generation;
        state.output.batch(generation, values)?;
        let queued_ms = state.started.elapsed().as_secs_f64() * 1000.0;
        state.keys = keys;
        state.buttons = buttons;
        state.pointer = pointer;
        if clipboard_serial != state.clipboard_serial {
            state.model.clipboard.text = None;
        }
        state.clipboard_request = clipboard;
        state.clipboard_serial = clipboard_serial;
        drop(state);
        self.shared.changed.notify_all();
        Ok(queued_ms)
    }

    fn input(&self, change: impl FnOnce(&mut Connection) -> Result<()>) -> Result<()> {
        let result = {
            let mut state = self.shared.connection.lock().unwrap();
            state.attached().and_then(|()| change(&mut state))
        };
        if let Err(reason) = &result {
            if reason.starts_with("outbound queue") {
                self.shared.abort(reason.clone());
            }
        }
        self.shared.changed.notify_all();
        result
    }

    pub fn pointer_move(&self, x: i32, y: i32) -> Result<()> {
        self.input(|s| {
            let (x, y) = s.position(x, y);
            s.command(json!({"op":"pointer","kind":"move","x":x,"y":y}), true)?;
            s.pointer = (x, y);
            Ok(())
        })
    }

    pub fn pointer_button(&self, x: i32, y: i32, button: u16, pressed: bool) -> Result<()> {
        self.input(|s| {
            if !(272..=274).contains(&button) { return Err("invalid pointer button".into()); }
            let (x, y) = s.position(x, y);
            s.command(json!({"op":"pointer","kind":"button","x":x,"y":y,"button":button,"state":u8::from(pressed)}), false)?;
            if pressed { s.buttons.insert(button); } else { s.buttons.remove(&button); }
            s.pointer = (x, y);
            Ok(())
        })
    }

    pub fn key(&self, evdev: u16, pressed: bool) -> Result<()> {
        self.input(|s| {
            if evdev > 767 {
                return Err("invalid key".into());
            }
            let held = s.keys.contains(&evdev);
            // An input method may have taken the press.
            if !pressed && !held || pressed && held && !s.model.repeat {
                return Ok(());
            }
            let repeated = pressed && held;
            s.command(
                json!({"op":"key","key":evdev,"state":if repeated { 2 } else { u8::from(pressed) }}),
                false,
            )?;
            if pressed {
                s.keys.insert(evdev);
            } else {
                s.keys.remove(&evdev);
            }
            Ok(())
        })
    }

    pub fn wheel(&self, x: i32, y: i32, dx: i32, dy: i32) -> Result<()> {
        self.input_batch(&[Input::Wheel(x, y, dx, dy)])
    }

    pub fn release_all(&self) -> Result<()> {
        self.input(|s| {
            for key in std::mem::take(&mut s.keys) {
                s.command(json!({"op":"key","key":key,"state":0}), false)?;
            }
            for button in std::mem::take(&mut s.buttons) {
                s.command(json!({"op":"pointer","kind":"button","x":s.pointer.0,"y":s.pointer.1,"button":button,"state":0}), false)?;
            }
            Ok(())
        })
    }

    /// resize-v1: asks the host to resize the desktop; DESKTOP answers.
    pub fn desktop_size(&self, size: crate::DesktopSize) -> Result<()> {
        self.input(|s| {
            if !s.model.resize {
                return Err("host lacks resize-v1".into());
            }
            size.validate()?;
            let mut value = size.json();
            value["op"] = "desktop_size".into();
            s.command(value, false)
        })
    }

    pub fn refresh(&self) -> Result<()> {
        self.input(|s| s.command(json!({"op":"refresh"}), false))
    }

    /// ime-v1: the text field taking input, if any.
    pub fn field(&self) -> Option<Field> {
        self.shared.connection.lock().unwrap().model.field()
    }

    /// ime-v1: sends what the input method committed.
    pub fn text(&self, text: &str) -> Result<()> {
        self.input_batch(&[Input::Text(text.into())])
    }

    /// cursor-v1: the pointer and, for an image, its pixels, once it
    /// changed since revision `seen`.
    pub fn cursor(&self, seen: u64) -> Option<(u64, Cursor, Option<Vec<u8>>)> {
        let state = self.shared.connection.lock().unwrap();
        let cursors = state.model.cursor.as_ref().filter(|c| c.revision != seen)?;
        let cursor = cursors.current.clone()?;
        let rgba = match &cursor {
            Cursor::Image { hash, .. } => cursors.images.get(hash).cloned(),
            _ => None,
        };
        Some((cursors.revision, cursor, rgba))
    }

    /// Announce availability only. The native clipboard stays unread until paste.
    pub fn clipboard_changed(&self, has_text: bool) -> Result<()> {
        self.input(|s| {
            let Some(sharing) = s.model.sharing.as_mut() else { return Ok(()) };
            let Some(version) = sharing.changed(has_text)? else { return Ok(()) };
            s.command(json!({"op":"clipboard_offer","version":version,"available":has_text}), false)
        })
    }

    pub fn clipboard_action(&self) -> Option<crate::ClipboardAction> {
        let mut s = self.shared.connection.lock().unwrap();
        s.attached().ok()?;
        s.model.sharing.as_mut()?.action()
    }

    /// A slow native read must not answer a request for a different copy.
    pub fn clipboard_answer(&self, version: u64, text: Option<&str>) -> Result<()> {
        self.input(|s| {
            if !s.model.sharing.as_mut().is_some_and(|sharing| sharing.answer(version)) {
                return Ok(());
            }
            let text = text.filter(|t| t.len() <= 65536 && !t.contains('\0')).unwrap_or("");
            let mut reply = json!({"op":"clipboard_paste","version":version,"text":text});
            if reply.to_string().len() + 40 > wire::MAX_PAYLOAD {
                reply["text"] = json!("");
            }
            s.command(reply, false)
        })
    }

    pub fn clipboard_set(&self, text: &str) -> Result<()> {
        self.input(|s| {
            if text.len() >= 65536 || text.contains('\0') {
                return Err("invalid clipboard text".into());
            }
            s.command(json!({"op":"clipboard_set","text":text}), false)
        })
    }

    pub fn clipboard_request(&self) -> Result<()> {
        self.input(|s| {
            if let Some((_, sent)) = s.clipboard_request {
                if sent.is_none_or(|time| time.elapsed() < Duration::from_secs(3)) {
                    return Err("clipboard_get already pending".into());
                }
            }
            s.command(json!({"op":"clipboard_get"}), false)?;
            s.clipboard_serial += 1;
            s.clipboard_request = Some((s.clipboard_serial, None));
            s.model.clipboard.text = None;
            Ok(())
        })
    }

    pub fn clipboard_take(&self) -> Option<String> {
        self.shared
            .connection
            .lock()
            .unwrap()
            .model
            .clipboard
            .text
            .take()
    }

    pub fn close(&self) {
        let mut writer = self.writer.lock().unwrap();
        {
            let mut s = self.shared.connection.lock().unwrap();
            if s.state == State::Attached {
                let generation = s.model.generation;
                s.detach = Some(s.output.detach(generation));
            }
        }
        self.shared.finish("client_detach".into());
        let file_worker = self.shared.connection.lock().unwrap().files.worker.take();
        if let Some(stop) = self.stop_reads.lock().unwrap().take() {
            stop();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut child = self.shared.child.lock().unwrap();
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            drop(child);
            thread::sleep(Duration::from_millis(10));
        }
        if let Some(stop) = self.stop_writer.lock().unwrap().take() {
            stop();
        }
        if let Some(worker) = file_worker {
            // A blocked local filesystem must not keep the window open.
            if worker.thread().id() != thread::current().id() {
                while !worker.is_finished() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(10));
                }
                if worker.is_finished() {
                    let _ = worker.join();
                }
            }
        }
        if let Some(worker) = writer.take() {
            // A wake on the writer thread may drop the last session handle.
            if worker.thread().id() != thread::current().id() {
                let _ = worker.join();
            }
        }
        let mut state = self.shared.connection.lock().unwrap();
        state.model.release_storage();
        state.output = Outbox::new(Instant::now());
        state.detach = None;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

impl crate::model::video::Reader {
    pub(crate) fn receive<'a>(
        &mut self,
        shared: &'a Shared,
        mut state: std::sync::MutexGuard<'a, Connection>,
        lane: u32,
        packet: wire::Packet,
    ) -> Result<std::sync::MutexGuard<'a, Connection>> {
        if let Some(pending) = self.push(&mut state.model, lane, packet)? {
            drop(state);
            let pixels = self.decode();
            state = shared.connection.lock().unwrap();
            if state.state != State::Closed && (lane == 0 || state.lanes.active == Some(lane)) {
                pending.finish(&mut state.model, pixels)?;
            }
        }
        Ok(state)
    }
}

fn reader(shared: Arc<Shared>, mut stdout: impl Read) {
    let mut video = crate::model::video::Reader::default();
    let mut parser = wire::Parser::default();
    let mut buffer = [0u8; 65536];
    loop {
        let count = match stdout.read(&mut buffer) {
            Ok(0) => {
                let exit = shared.wait_for_exit();
                let reason = if parser.is_partial() {
                    "truncated RDH1 frame".into()
                } else {
                    let mut reason = match exit {
                        Ok(status) => format!("transport exited: {status}"),
                        Err(error) => format!("transport EOF: {error}"),
                    };
                    if let Some(write) = &shared.connection.lock().unwrap().write_error {
                        reason.push_str(&format!(" ({write})"));
                    }
                    reason
                };
                shared.abort(reason);
                return;
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                shared.abort(format!("transport read: {e}"));
                return;
            }
        };
        let mut media = None;
        let mut failed = None;
        {
            let mut state = shared.connection.lock().unwrap();
            state.bytes_received += count as u64;
            if state.state == State::Closed {
                return;
            }
            let mut input = &buffer[..count];
            while !input.is_empty() {
                let size = (state.model.width, state.model.height);
                let result = match parser.feed(&mut input) {
                    Ok(Some(p)) if crate::model::video::Reader::handles(p.kind) => {
                        let seq = p.seq;
                        state = match video.receive(&shared, state, 0, p) {
                            Ok(guard) => guard,
                            Err(reason) => {
                                shared.abort(reason);
                                return;
                            }
                        };
                        Ok(Some(Applied::Media(seq)))
                    }
                    packet => packet.and_then(|p| p.map(|p| state.model.apply(p)).transpose()),
                };
                match result {
                    Ok(Some(Applied::LoggedOut)) => {
                        if !matches!(state.confirmation, Confirmation::LoggingOut) {
                            failed = Some("unexpected logoff response".into());
                            break;
                        }
                        state.confirmation = Confirmation::Restart;
                    }
                    Ok(Some(Applied::Existing { generation, attached })) => {
                        if !matches!(state.confirmation, Confirmation::Idle | Confirmation::LoggingOut) {
                            failed = Some("unexpected takeover request".into());
                            break;
                        }
                        let request = ConnectPrompt::Existing { generation, attached };
                        state.confirmation = if state.interactive {
                            Confirmation::Requested(request)
                        } else if std::mem::take(&mut state.takeover) {
                            Confirmation::Approved(request)
                        } else {
                            failed = Some("Another viewer is connected. Takeover requires confirmation.".into());
                            break;
                        };
                    }
                    Ok(Some(Applied::Welcome)) => {
                        if !matches!(state.confirmation, Confirmation::Idle) {
                            failed = Some("WELCOME before confirmation".into());
                            break;
                        }
                        state.state = State::Attached;
                        state.frame_applied();
                    }
                    Ok(Some(Applied::Media(sequence))) => {
                        media = Some(sequence);
                        state.frame_applied();
                    }
                    Ok(Some(Applied::Revoked(reason))) => {
                        failed = Some(reason);
                        break;
                    }
                    Ok(Some(Applied::Other)) => {
                        if size != (state.model.width, state.model.height) {
                            state.frame_applied();
                        }
                    }
                    Ok(Some(Applied::Clipboard)) => state.clipboard_request = None,
                    Ok(Some(Applied::FileOffer(offer))) => {
                        if let Err(reason) = state.files.offer(offer) {
                            failed = Some(reason);
                            break;
                        }
                    }
                    Ok(Some(Applied::FileCancel(id))) => state.files.cancel_if(id),
                    Ok(Some(Applied::LaneClosed(lane))) => {
                        state.model.video_lane_closed(lane);
                        state.lanes.closed(lane);
                    }
                    Ok(None) => break,
                    Err(reason) => {
                        failed = Some(reason);
                        break;
                    }
                }
            }
            if failed.is_none() {
                if let Some(sequence) = media {
                    if let Err(reason) = state.output.acknowledge(sequence) {
                        failed = Some(reason);
                    }
                }
                // A SCENE may have released screen frames waiting for it.
                for (lane, sequence) in state.model.lane_acks() {
                    state.output.acknowledge_lane(lane, sequence);
                }
            }
        }
        shared.changed.notify_all();
        if let Some(reason) = failed {
            shared.abort(reason);
            return;
        }
        shared.notifications.notify();
    }
}

fn writer(
    shared: Arc<Shared>,
    mut stdin: impl Write,
    mut started: Instant,
    hello: &[u8],
    server: Option<&BundledServer>,
    welcome_timeout: Duration,
) {
    if let Err(e) = stdin.write_all(hello) {
        shared.write_failed(format!("transport HELLO: {e}"));
        return;
    }
    let mut last_output = Instant::now();
    loop {
        let next = {
            let mut state = shared.connection.lock().unwrap();
            loop {
                let now = Instant::now();
                if state.state == State::Closed {
                    break state.detach.take().map(|bytes| (bytes, true, None));
                }
                let mut delay = (started + welcome_timeout).saturating_duration_since(now);
                if state.state == State::Connecting {
                    match state.confirmation {
                        Confirmation::Requested(_) | Confirmation::Confirming(_) => {
                            state = shared.changed.wait(state).unwrap();
                            continue;
                        }
                        Confirmation::Restart => {
                            state.confirmation = Confirmation::Idle;
                            drop(state);
                            if let Err(e) = stdin.write_all(hello) {
                                shared.write_failed(format!("transport HELLO: {e}"));
                                return;
                            }
                            started = Instant::now();
                            state = shared.connection.lock().unwrap();
                            continue;
                        }
                        Confirmation::Approved(request) => {
                            let logout = matches!(request, ConnectPrompt::LogOff(_));
                            state.confirmation = if logout { Confirmation::LoggingOut } else { Confirmation::Idle };
                            drop(state);
                            let result = match request {
                                ConnectPrompt::NewerServer { .. } => {
                                    stdin.write_all(b"=").and_then(|_| stdin.write_all(hello))
                                }
                                ConnectPrompt::Existing { generation, .. } | ConnectPrompt::LogOff(generation) => {
                                    let mut value = wire::object(&hello[16..]).expect("local HELLO");
                                    value["takeover"] = json!(generation);
                                    if logout {
                                        value["logout"] = json!(true);
                                    }
                                    let bytes = wire::message(wire::HELLO, 0, value).expect("local HELLO fits RDH1");
                                    stdin.write_all(&bytes)
                                }
                                ConnectPrompt::Install(arch) | ConnectPrompt::Update(arch) => {
                                    server.expect("installer offered").image(arch).upload(&mut stdin, hello)
                                }
                            };
                            if let Err(e) = result {
                                shared.write_failed(format!("SSH startup: {e}"));
                                return;
                            }
                            started = Instant::now();
                            state = shared.connection.lock().unwrap();
                            continue;
                        }
                        Confirmation::Idle | Confirmation::LoggingOut => {}
                    }
                    if delay.is_zero() {
                        drop(state);
                        shared.abort(format!(
                            "WELCOME timeout after {} seconds",
                            welcome_timeout.as_secs()
                        ));
                        return;
                    }
                } else {
                    let generation = state.model.generation;
                    match state.output.take(now, generation) {
                        Ok(Some(output)) => {
                            let clipboard = if output.clipboard {
                                state.clipboard_request.map(|r| r.0)
                            } else {
                                None
                            };
                            break Some((output.bytes, false, clipboard));
                        }
                        Err(reason) => {
                            drop(state);
                            shared.abort(reason);
                            return;
                        }
                        Ok(None) => {}
                    }
                    delay = (last_output + PING_INTERVAL).saturating_duration_since(now);
                    if delay.is_zero() {
                        break Some((
                            wire::message(wire::PING, 0, json!({"generation":generation})).unwrap(),
                            false,
                            None,
                        ));
                    }
                    if let Some(queued) = state.output.delay(now) {
                        delay = delay.min(queued);
                    }
                }
                state = shared.changed.wait_timeout(state, delay).unwrap().0;
            }
        };
        let Some((bytes, detach, clipboard)) = next else {
            return;
        };
        if let Err(e) = stdin.write_all(&bytes) {
            shared.write_failed(format!("transport write: {e}"));
            return;
        }
        last_output = Instant::now();
        if bytes[5] == wire::COMMAND {
            let mut state = shared.connection.lock().unwrap();
            state.output.next_command = last_output + COMMAND_INTERVAL;
            if let Some(serial) = clipboard {
                if state.clipboard_request.is_some_and(|r| r.0 == serial) {
                    state.clipboard_request = Some((serial, Some(last_output)));
                }
            }
        }
        if detach {
            return;
        }
    }
}

fn drain_stderr(
    log: Arc<Mutex<VecDeque<u8>>>,
    notifications: std::sync::Weak<Notifications>,
    mut stderr: impl Read,
) {
    let mut bytes = [0u8; 4096];
    loop {
        match stderr.read(&mut bytes) {
            Ok(0) => break,
            Ok(n) => {
                let mut log = log.lock().unwrap();
                log.extend(&bytes[..n]);
                if log.len() > 8192 {
                    let excess = log.len() - 8192;
                    log.drain(..excess);
                }
                drop(log);
                if let Some(notifications) = notifications.upgrade() {
                    notifications.notify();
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };

    struct HeldRead {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl Read for HeldRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            let _ = self.entered.send(());
            let _ = self.release.recv();
            Ok(0)
        }
    }

    #[test]
    fn close_frees_images_and_callback_while_reader_and_stderr_linger() {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let callback_owner = Arc::new(());
        let owner = Arc::downgrade(&callback_owner);
        let notifications = Arc::new(Notifications(Mutex::new(Some(Arc::new(move || {
            let _keep_alive = &callback_owner;
            count.fetch_add(1, Ordering::Relaxed);
        })))));
        let weak_notifications = Arc::downgrade(&notifications);
        let log = Arc::new(Mutex::new(VecDeque::new()));
        let weak_log = Arc::downgrade(&log);
        let mut connection = Connection::new();
        let mut bytes =
            include_bytes!("../../../apple/Tests/RDCoreTests/Fixtures/golden.rdh").as_slice();
        let mut parser = wire::Parser::default();
        while !bytes.is_empty() {
            if let Some(mut packet) = parser.feed(&mut bytes).unwrap() {
                if packet.kind == wire::WELCOME {
                    let mut value: Value = serde_json::from_slice(&packet.payload).unwrap();
                    value["width"] = 1920.into();
                    value["height"] = 1080.into();
                    packet.payload = serde_json::to_vec(&value).unwrap();
                }
                connection.model.apply(packet).unwrap();
            }
        }
        connection.state = State::Attached;
        connection
            .model
            .frame(|f| assert_eq!(f.bgra.len(), 1920 * 1080 * 4))
            .unwrap();
        assert!(!connection.model.windows.is_empty());
        let mut empty = Model::default();
        empty.generation = connection.model.generation;
        empty.width = connection.model.width;
        empty.height = connection.model.height;
        empty.media_frames = connection.model.media_frames;
        let child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let shared = Arc::new(Shared {
            connection: Mutex::new(connection),
            changed: Condvar::new(),
            child: Mutex::new(child),
            stderr: log.clone(),
            notifications,
        });
        let weak_shared = Arc::downgrade(&shared);
        let session = Session {
            shared: shared.clone(),
            writer: Mutex::new(None),
            stop_reads: Mutex::new(None),
            stop_writer: Mutex::new(None),
        };
        let (entered, waiting) = mpsc::channel();
        let (release_reader, held_reader) = mpsc::channel();
        let (release_stderr, held_stderr) = mpsc::channel();
        let entered_reader = entered.clone();
        let reader_thread = thread::spawn(move || {
            reader(
                shared,
                HeldRead {
                    entered: entered_reader,
                    release: held_reader,
                },
            )
        });
        let stderr_notifications = weak_notifications.clone();
        let stderr_thread = thread::spawn(move || {
            drain_stderr(
                log,
                stderr_notifications,
                HeldRead {
                    entered,
                    release: held_stderr,
                },
            )
        });
        for _ in 0..2 {
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        session.close();
        assert!(
            owner.upgrade().is_none(),
            "closed callback retains its owner"
        );
        assert!(session.frame(|_| ()).is_none());
        assert!(
            session.shared.connection.lock().unwrap().model == empty,
            "a lingering reader retains model storage"
        );
        drop(session);
        assert!(weak_shared.upgrade().is_some());
        release_reader.send(()).unwrap();
        reader_thread.join().unwrap();
        assert!(weak_shared.upgrade().is_none());
        assert!(weak_notifications.upgrade().is_none());
        assert!(!stderr_thread.is_finished());
        assert!(weak_log.upgrade().is_some());
        release_stderr.send(()).unwrap();
        stderr_thread.join().unwrap();
        assert!(weak_log.upgrade().is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
