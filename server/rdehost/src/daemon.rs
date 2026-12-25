// SPDX-License-Identifier: Apache-2.0
mod files;
use crate::{
    apps::Apps,
    catalog_watch::CatalogWatch,
    compositor::Compositor,
    config::Config,
    delivery::{Flow, WindowStream, CONTROL, SCREEN},
    lifecycle::{self, Identity, Options, Result},
    notifications::Notifications,
    pacing::MediaSchedule,
    poller::Poller,
    cursor::Cursor,
    shell_catalog::Catalog,
    xwayland::Xwayland,
};
use calloop::Interest;
use rdproto::{
    desktop::{self, DesktopSize},
    keyboard::Keyboard,
    scene,
    wire::{self, Packet, Parser},
};
use serde_json::{json, Value};
use smithay::reexports::wayland_server::{Display, ListeningSocket};
use std::{
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, RawFd},
        unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        },
    },
    time::{Duration, Instant},
};

struct Connection {
    socket: UnixStream,
    input: Option<File>,
    output: Option<File>,
    parser: Parser,
    created: Instant,
    takeover: Option<u64>,
    fresh: bool,
    last_rx: Instant,
    generation: u64,
    profile: Option<wire::Profile>,
    flow: Flow,
    stream: Option<WindowStream>,
    management: bool,
    remote_ssh: bool,
    close_after: bool,
    files: bool,
    wheel: bool,
    repeat: bool,
    resize: bool,
    clipboard: VecDeque<(u32, Vec<u8>)>,
    share_text: bool,
    clipboard_version: u64,
    clipboard_id: u64,
    /// A lane connection: its attachment and lane number (lanes-v1).
    lane: Option<(u64, u32)>,
    /// An attachment's lanes, when it negotiated lanes-v1.
    lanes: Option<Lanes>,
    /// ime-v1: the last IME sent, and when.
    ime: Option<(Value, Instant)>,
    cursor: Option<Cursor>,
}

/// The screen lanes of an attachment (lanes-v1): (connection id, number).
struct Lanes {
    token: String,
    next: u32,
    active: Option<(u64, u32)>,
    spare: Option<(u64, u32)>,
    last_switch: Option<Instant>,
    switches: u32,
}

impl Lanes {
    /// How long the oldest screen frame may wait before the host switches
    /// to the spare: past a fast retransmit, so only real stalls switch.
    fn patience(flow: &Flow) -> Duration {
        flow.min_rtt().unwrap_or(Duration::from_millis(300)) * 3 + Duration::from_millis(500)
    }
}
impl Connection {
    fn new(socket: UnixStream, now: Instant) -> Self {
        Self {
            socket,
            input: None,
            output: None,
            parser: Parser::default(),
            created: now,
            takeover: None,
            fresh: false,
            last_rx: now,
            generation: 0,
            profile: None,
            flow: Flow::new(128000, 32768, now),
            stream: None,
            management: false,
            remote_ssh: false,
            close_after: false,
            files: false,
            wheel: false,
            repeat: false,
            resize: false,
            clipboard: VecDeque::new(),
            share_text: false,
            clipboard_version: 0,
            clipboard_id: 0,
            lane: None,
            lanes: None,
            ime: None,
            cursor: None,
        }
    }
    fn hello_deadline(&self) -> Instant {
        self.created + Duration::from_secs(if self.takeover.is_some() { 120 } else { 3 })
    }
    fn send(&mut self, kind: u8, seq: u32, value: Value) -> wire::Result<()> {
        self.flow.enqueue(wire::message(kind, seq, value)?)
    }
    fn clipboard_reply(&mut self, seq: u32, text: String) -> wire::Result<()> {
        if text.len() > 65536 || text.contains('\0') {
            return Err("invalid clipboard text".into());
        }
        self.clipboard_id += 1;
        // Keep explicit clipboard_get replies separate from live copies.
        self.clipboard.retain(|(channel, _)| *channel != seq);
        for offset in (0..text.len().max(1)).step_by(1024) {
            let bytes = &text.as_bytes()[offset..text.len().min(offset + 1024)];
            let mut value = json!({"generation":self.generation,"id":self.clipboard_id,
                "offset":offset,"total":text.len(),"b64":base64(bytes)});
            if seq == wire::CLIPBOARD_COPY {
                value["version"] = self.clipboard_version.into();
            }
            self.clipboard.push_back((seq, wire::message(wire::CLIPBOARD, seq, value)?));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Retry {
    until: Option<Instant>,
    logged: Option<Instant>,
}
impl Retry {
    fn blocked_until(&self, now: Instant) -> Option<Instant> {
        self.until.filter(|at| *at > now)
    }
    fn failed(&mut self, now: Instant) -> bool {
        self.until = Some(now + Duration::from_millis(100));
        if self
            .logged
            .is_none_or(|last| now.duration_since(last) >= Duration::from_secs(1))
        {
            self.logged = Some(now);
            true
        } else {
            false
        }
    }
}

struct Host {
    options: Options,
    user: Identity,
    config: Config,
    display: Display<Compositor>,
    compositor: Compositor,
    apps: Apps,
    catalog: Catalog,
    catalog_roots: Vec<std::path::PathBuf>,
    catalog_watch: Option<CatalogWatch>,
    notifications: Option<Notifications>,
    notification_bus: Option<u32>,
    notification_retry: Option<Instant>,
    notification_unavailable: bool,
    launched: bool,
    /// Said once: there is no xdg-open for `default` opens.
    xdg_open_missing: bool,
    /// Said once: text arrived with no field to take it.
    text_dropped: bool,
    listener: UnixListener,
    wayland: ListeningSocket,
    signals: File,
    poller: Poller<Compositor>,
    xwayland: Option<Xwayland>,
    attach_retry: Retry,
    wayland_retry: Retry,
    dispatch_retry: Retry,
    signal_retry: Retry,
    io_errors: Retry,
    connections: BTreeMap<u64, Connection>,
    next_connection: u64,
    active: Option<u64>,
    transfer: Option<u64>,
    file_id: u32,
    motion: Option<(i32, i32)>,
    session_id: String,
    generation: u64,
    stopping: bool,
    start: Instant,
    media_schedule: MediaSchedule,
    bytes: u64,
    tiles: u64,
    max_queue: usize,
    max_flight: usize,
}

pub fn run(options: Options, user: Identity) -> Result<()> {
    lifecycle::directory(&options.runtime, user.uid, true)?;
    let _lock = lifecycle::lock(&options.runtime, "daemon.lock")?;
    // Keep large surface allocations out of glibc's growing heap during
    // resize. Configure the daemon once, before any threads are running.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 2 * 1024 * 1024);
    }
    // Apps lower only their own soft limit before exec.
    unsafe {
        let mut limit = std::mem::zeroed::<libc::rlimit>();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        limit.rlim_cur = limit.rlim_max;
        if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    let config = options.config(&user)?;
    let signals = signals()?;
    for name in ["attach.sock", "xdg/wayland-0", "xdg/wayland-0.lock"] {
        match fs::remove_file(options.runtime.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    lifecycle::directory(&options.runtime.join("xdg"), user.uid, true)?;
    let listener = UnixListener::bind(options.runtime.join("attach.sock"))?;
    fs::set_permissions(
        options.runtime.join("attach.sock"),
        fs::Permissions::from_mode(0o600),
    )?;
    listener.set_nonblocking(true)?;
    let wayland = ListeningSocket::bind_absolute(options.runtime.join("xdg/wayland-0"))?;
    let display = Display::<Compositor>::new()?;
    display.handle().set_default_max_buffer_size(1024 * 1024);
    let mut compositor = Compositor::new(display.handle(), config.width, config.height)?;
    if let Some(limit) = config.test_pixel_budget {
        compositor.set_pixel_budget(limit);
    }
    if config.test_xwayland.is_some() && !options.isolated {
        return Err("_test_xwayland requires an isolated --runtime".into());
    }
    let xwayland = Xwayland::new(&options.runtime, config.test_xwayland.clone().unwrap_or_else(|| "Xwayland".into()));
    let mut apps = Apps::new(&options.runtime, &user, &config, options.isolated,
        xwayland.as_ref().ok().map(Xwayland::environment))?;
    let xwayland = match xwayland {
        Ok(xwayland) => Some(xwayland),
        Err(error) => {
            apps.note(&format!("X11 unavailable; continuing without DISPLAY: {error}"));
            None
        }
    };
    let env = apps.environment(&user, &config)?;
    let data_home = env.iter().find(|(k, _)| k == "XDG_DATA_HOME")
        .map(|(_, v)| v.into()).unwrap_or_else(|| apps.home().join(".local/share"));
    let mut catalog_roots = vec![data_home];
    if let Some((_, dirs)) = env.iter().find(|(k, _)| k == "XDG_DATA_DIRS") {
        catalog_roots.extend(std::env::split_paths(dirs));
    }
    let catalog = Catalog::load(&catalog_roots);
    rdapps::files::set_apps(catalog.file_apps());
    let config_home = env.iter().find(|(k, _)| k == "XDG_CONFIG_HOME")
        .map(|(_, v)| v.into()).unwrap_or_else(|| apps.home().join(".config"));
    compositor.enable_shell(catalog.launchers(), Some(config_home.join("rdehost/taskbar.json")));
    let catalog_watch = match CatalogWatch::new(catalog_roots.clone()) {
        Ok(watch) => Some(watch),
        Err(error) => {
            apps.note(&format!("Cannot watch installed applications: {error}"));
            None
        }
    };
    let mut bytes = [0u8; 16];
    rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())?;
    let session_id = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let now = Instant::now();
    let mut host = Host {
        options,
        user,
        config,
        display,
        compositor,
        apps,
        catalog,
        catalog_roots,
        catalog_watch,
        notifications: None,
        notification_bus: None,
        notification_retry: None,
        notification_unavailable: false,
        launched: false,
        xdg_open_missing: false,
        text_dropped: false,
        listener,
        wayland,
        signals,
        poller: Poller::new()?,
        xwayland,
        attach_retry: Retry::default(),
        wayland_retry: Retry::default(),
        dispatch_retry: Retry::default(),
        signal_retry: Retry::default(),
        io_errors: Retry::default(),
        connections: BTreeMap::new(),
        next_connection: 1,
        active: None,
        transfer: None,
        file_id: 0,
        motion: None,
        session_id,
        generation: 0,
        stopping: false,
        start: now,
        media_schedule: MediaSchedule::default(),
        bytes: 0,
        tiles: 0,
        max_queue: 0,
        max_flight: 0,
    };
    let prior = fs::read(host.options.runtime.join("session.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    if prior.is_some_and(|v| v["exit_reason"].is_null()) {
        host.apps.notice("warning", "Your previous desktop ended unexpectedly", None);
    }
    host.save_note(None);
    let result = host.run();
    let ids: Vec<_> = host.connections.keys().copied().collect();
    for id in ids {
        host.detach(id, "session_stop");
    }
    host.apps.stop();
    host.save_note(Some(if result.is_ok() {
        "stopped"
    } else {
        "daemon_error"
    }));
    fs::remove_file(host.options.runtime.join("attach.sock"))?;
    result
}

impl Host {
    fn summary(&self) -> Value {
        let active = self.active.and_then(|id| self.connections.get(&id));
        let app_pids: std::collections::BTreeSet<_> = self
            .apps
            .pids()
            .into_iter()
            .chain(self.compositor.windows.iter().filter_map(|w| w.pid))
            .collect();
        let mut status = json!({"uid":self.user.uid,"user":self.user.name.to_string_lossy(),"pid":std::process::id(),"session_id":self.session_id,
            "generation":self.generation,"attached":self.active.is_some(),"backend":"smithay-shm","handoff":crate::lifecycle::HANDOFF,"width":self.compositor.viewport.w,"height":self.compositor.viewport.h,
            "app_pids":app_pids,"app_exit_codes":self.apps.exits,"input_keys":self.compositor.keys,"input_buttons":self.compositor.buttons,
            "transitions":self.generation,"synthetic_releases":self.compositor.releases,"bytes_sent":self.bytes,"tiles_sent":self.tiles,
            "max_queue":self.max_queue,"max_unapplied_bytes":self.max_flight,"active_cap":active.map(|a|a.flow.cap),
            "render_mode":active.map(|_|wire::RENDER_MODE),"window_stream":active.and_then(|a|a.stream.as_ref().map(WindowStream::summary)),
            "scene":{"window_count":self.compositor.windows.iter().filter(|w|w.mapped).count(),
                "windows":self.compositor.windows.iter().rev().filter(|w|w.mapped).take(128).map(|w|json!({"id":w.key,"title":lifecycle::label(&w.title,256),"app_id":lifecycle::label(&w.app_id,128),"parent":w.parent,
                "rect":[w.x,w.y,w.signature.width,w.signature.height],"focused":w.focused,"minimized":w.minimized,"maximized":w.maximized,"fullscreen":w.fullscreen,
                "decoration":if self.compositor.decorated(w.key) { "server-side" } else { "client-side" },"alpha":w.signature.alpha,"pid":w.pid,"responding":w.responding,"storm":self.compositor.storm(w.key)})).collect::<Vec<_>>()},
            "input_grab":self.compositor.has_grab()});
        status["protocol_version"] = json!(wire::PROTOCOL_VERSION);
        status["rate"] = json!(active.map(|a| a.flow.rate()));
        status["bw"] = json!(active.map(|a| a.flow.bandwidth()));
        status["queue_ms"] = json!(active.and_then(|a| a.flow.queue_ms()));
        status["min_rtt_ms"] = json!(active.and_then(|a| a.flow.min_rtt_ms()));
        status["in_flight"] = json!(active.map(|a| a.flow.flight()));
        status["lanes"] = json!(active.and_then(|a| a.lanes.as_ref().map(|l| {
            let screen = &a.flow.lanes[SCREEN];
            json!({"active":l.active.map(|x| x.1),"spare":l.spare.map(|x| x.1),"switches":l.switches,
                "control_flight":a.flow.lanes[CONTROL].flight,"screen_flight":screen.flight,
                "screen_oldest_ms":screen.oldest().map(|at| at.elapsed().as_secs_f64() * 1000.0)})
        })));
        status
    }
    fn save(&self, exit_reason: Option<&str>) -> Result<()> {
        let mut value = self.summary();
        value["exit_reason"] = json!(exit_reason);
        lifecycle::atomic_json(&self.options.runtime, &value)
    }
    fn save_note(&mut self, reason: Option<&str>) {
        if let Err(error) = self.save(reason) {
            self.io_error("session.json", error.as_ref());
        }
    }
    fn io_error(&mut self, operation: &str, error: &dyn std::error::Error) {
        if self.io_errors.failed(Instant::now()) {
            self.apps.note(&format!("{operation}: {error}"));
        }
    }
    fn detach(&mut self, id: u64, reason: &str) {
        if let Some((attachment, number)) = self.connections.get(&id).and_then(|c| c.lane) {
            let active = self
                .connections
                .get(&attachment)
                .and_then(|a| a.lanes.as_ref())
                .is_some_and(|l| l.active == Some((id, number)));
            if active {
                self.drop_screen(attachment, Instant::now());
            } else if let Some(l) = self
                .connections
                .get_mut(&attachment)
                .and_then(|a| a.lanes.as_mut())
                .filter(|l| l.spare == Some((id, number)))
            {
                l.spare = None;
            }
        }
        let lanes: Vec<_> = self
            .connections
            .iter()
            .filter(|(_, c)| c.lane.is_some_and(|(a, _)| a == id))
            .map(|(&lane, _)| lane)
            .collect();
        if let Some(mut c) = self.connections.remove(&id) {
            for fd in [
                Some(c.socket.as_raw_fd()),
                c.input.as_ref().map(AsRawFd::as_raw_fd),
                c.output.as_ref().map(AsRawFd::as_raw_fd),
            ]
            .into_iter()
            .flatten()
            {
                self.poller.remove(fd);
            }
            let active = self.active == Some(id);
            if active {
                self.active = None;
                self.cancel_transfer();
                self.motion = None;
                self.compositor.release_inputs();
                for (window, _) in std::mem::take(&mut self.compositor.file_actions) {
                    self.compositor.builtin_send(window, rdui::Event::FileFinished(Ok(())));
                }
                let mut files = vec![];
                self.compositor.clipboard_fds(&mut files);
                for (fd, _) in files {
                    self.poller.remove(fd.as_raw_fd());
                }
                self.compositor.cancel_clipboard();
                self.save_note(None);
            }
            match c.lane {
                Some((attachment, number)) => self.apps.note(&format!(
                    "lane {number} of attachment {attachment} closed: {reason}"
                )),
                None if !c.close_after || c.management => self.apps.note(&format!("attachment {id} ended: {reason}")),
                None => {}
            }
            if active && matches!(reason, "user_disconnect" | "replaced_by_new_login") {
                // Release ownership immediately. Give the final notice a bounded
                // drain on the old connection, even after a partial frame write.
                c.flow.finish_control(wire::message(
                    wire::REVOKED, 0, json!({"generation": c.generation, "reason": reason}),
                ).expect("bounded disconnect notice"));
                c.close_after = true;
                c.generation = 0;
                c.created = Instant::now();
                c.stream = None;
                c.lanes = None;
                self.connections.insert(id, c);
            } else {
                let _ = c.socket.shutdown(std::net::Shutdown::Both);
            }
        }
        for lane in lanes {
            self.detach(lane, reason);
        }
    }
    /// The active screen lane is gone or stalled: the spare, if any, takes
    /// over, and every cell that lane may not have delivered goes again as a
    /// replacement. Returns the dropped lane's connection.
    fn drop_screen(&mut self, attachment: u64, now: Instant) -> Option<u64> {
        let c = self.connections.get_mut(&attachment)?;
        let l = c.lanes.as_mut()?;
        let (old, number) = l.active.take()?;
        l.active = l.spare.take();
        l.last_switch = Some(now);
        if l.active.is_some() {
            l.switches += 1;
        }
        let promoted = l.active.map(|x| x.1);
        let cells = c.flow.reset_screen(number, promoted.is_some());
        if let Some(stream) = &mut c.stream {
            stream.screen_reset(&cells);
        }
        if let Some(number) = promoted {
            self.apps.note(&format!(
                "attachment {attachment}: screen lane {number} active, {} cells resent",
                cells.len()
            ));
        }
        Some(old)
    }
    /// Switches away from a stalled screen lane, or closes it after the
    /// APPLIED timeout when there is no spare.
    fn check_lanes(&mut self, now: Instant) -> Option<Instant> {
        let id = self.active?;
        let c = self.connections.get(&id)?;
        let l = c.lanes.as_ref()?;
        l.active?;
        let oldest = c.flow.lanes[SCREEN].oldest()?;
        let switch_at = oldest + Lanes::patience(&c.flow);
        let switch_at = l
            .last_switch
            .map_or(switch_at, |t| switch_at.max(t + Duration::from_secs(10)));
        let close_at = oldest + Duration::from_secs(10);
        if l.spare.is_some() && now >= switch_at {
            if let Some(old) = self.drop_screen(id, now) {
                self.detach(old, "screen_lane_stalled");
            }
            None
        } else if now >= close_at {
            if let Some(old) = self.drop_screen(id, now) {
                self.detach(old, "screen_lane_timeout");
            }
            None
        } else {
            Some(if l.spare.is_some() {
                switch_at.min(close_at)
            } else {
                close_at
            })
        }
    }
    fn run(&mut self) -> Result<()> {
        while !self.stopping {
            if let Some((x, y)) = self.motion.take() {
                self.compositor.pointer(x, y, None);
            }
            let now = Instant::now();
            self.check_xwayland(now);
            if self.apps.bus_deadline().is_some_and(|at| now >= at) {
                self.apps.start_bus(&self.user);
            }
            self.notification_io(now);
            self.catalog_io(now, false);
            if !self.launched
                && (self.apps.bus.is_none()
                    || self.options.runtime.join("xdg/bus").exists()
                    || now.duration_since(self.start) >= Duration::from_secs(2))
            {
                for argv in self.apps.launch(&self.user, &self.config) {
                    let _ = self.start_builtin(&argv);
                }
                self.launched = true;
                self.save_note(None);
            }
            self.compositor.viewer_attached = self.active.is_some();
            if let Some(c) = self.active.and_then(|id| self.connections.get(&id)) {
                if let Some(stream) = &c.stream {
                    for (&key, r) in &stream.records {
                        self.compositor.delivered(
                            key,
                            stream.probe_motion(r, now)
                                || r.dirty.is_disjoint(&r.visible) && WindowStream::written(r, &c.flow),
                            stream.video_interval(key),
                        );
                    }
                }
            }
            let next_frame = self.compositor.frames(now);
            let next_ping = self.compositor.health(now);
            self.compositor.builtin_timers(now);
            for argv in std::mem::take(&mut self.compositor.launches) {
                self.open(argv);
            }
            for note in std::mem::take(&mut self.compositor.notices) {
                self.apps.notice("warning", &note, None);
            }
            let mut files = vec![];
            self.compositor.clipboard_fds(&mut files);
            for (fd, _) in files {
                self.poller.remove(fd.as_raw_fd());
            }
            for (tag, text) in self.compositor.clipboard_io(now) {
                if self.compositor.builtin_paste(tag, text.clone()) {
                    continue;
                }
                if self.active == Some(tag) {
                    if let Some(c) = self.connections.get_mut(&tag) {
                        if c.clipboard_reply(0, text).is_err() {
                            self.detach(tag, "clipboard limit");
                        }
                    }
                }
            }
            self.share_clipboard(now);
            let lane_deadline = self.check_lanes(now);
            self.shell_events();
            if self.transfer.is_some_and(|w| !self.compositor.builtins.contains_key(&w)) {
                self.cancel_transfer();
            }
            let rtt = self.active.and_then(|id| self.connections.get(&id)).and_then(|c| c.flow.latest_rtt_ms());
            self.compositor.sync_frames();
            if let Some(stream) = self.active.and_then(|id| self.connections.get(&id)).and_then(|c| c.stream.as_ref()) {
                if let Some(hide) = self.compositor.cache_plan(stream.cache_limit, stream.pixel_format) {
                    self.compositor.apply_cache_plan(hide, now);
                }
            }
            self.compositor.refresh_shell(rtt, now);
            self.media(now);
            let ime_deadline = self.ime(now);
            self.cursor();
            if let Err(error) = self.display.flush_clients() {
                self.io_error("Wayland flush", &error);
            }
            self.compositor.cleanup_clients(&mut self.display);
            self.apps.track_windows(&self.compositor.windows);
            let ids: Vec<_> = self.connections.keys().copied().collect();
            for id in ids {
                let Some(c) = self.connections.get(&id) else {
                    continue;
                };
                let reason = if c.generation == 0 && now >= c.hello_deadline() {
                    Some("hello_timeout")
                } else if c.generation > 0
                    && c.lane.is_none()
                    && now.duration_since(c.last_rx) >= Duration::from_secs(30)
                {
                    Some("heartbeat_timeout")
                } else if c.flow.timed_out(now) {
                    Some("apply_timeout")
                } else if c.close_after && c.flow.queued() == 0 {
                    Some("reply_complete")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    self.detach(id, reason);
                }
            }
            let mut deadline = next_frame;
            let mut sooner = |at: Instant| {
                deadline = Some(deadline.map_or(at, |old| old.min(at)));
            };
            if let Some(at) = lane_deadline {
                sooner(at);
            }
            if let Some(at) = ime_deadline {
                sooner(at);
            }
            if let Some(at) = next_ping {
                sooner(at);
            }
            if let Some(at) = self.apps.bus_deadline() {
                sooner(at);
            }
            if let Some(at) = self.notification_retry {
                sooner(at);
            }
            if let Some(at) = self.catalog_watch.as_ref().and_then(CatalogWatch::deadline) {
                sooner(at);
            }
            if let Some(at) = self.notifications.as_ref().and_then(Notifications::deadline) {
                sooner(at);
            }
            if let Some(at) = self.apps.force_quit_deadline(now) {
                sooner(at);
            }
            if let Some(at) = self.xwayland.as_ref().and_then(Xwayland::deadline) { sooner(at); }
            if !self.launched {
                sooner(now + Duration::from_millis(10));
            }
            if let Some(at) = self.compositor.clipboard_deadline() {
                sooner(at);
            }
            if let Some(at) = self.compositor.builtin_deadline() {
                sooner(at);
            }
            let mut wanted = vec![(self.apps.log_fd(), Interest::READ)];
            if let Some(xwayland) = &self.xwayland { xwayland.fds(&mut wanted); }
            if let Some(watch) = &self.catalog_watch {
                wanted.push((watch.fd(), Interest::READ));
            }
            if let Some(notifications) = &self.notifications {
                wanted.push((notifications.fd(), if notifications.writable() { Interest::BOTH } else { Interest::READ }));
            }
            for (fd, retry) in [
                (self.listener.as_fd(), &self.attach_retry),
                (self.wayland.as_fd(), &self.wayland_retry),
                (self.display.as_fd(), &self.dispatch_retry),
                (self.signals.as_fd(), &self.signal_retry),
            ] {
                if let Some(at) = retry.blocked_until(now) {
                    sooner(at);
                } else {
                    wanted.push((fd, Interest::READ));
                }
            }
            self.compositor.clipboard_fds(&mut wanted);
            let builtin_fds = self.compositor.builtin_fds();
            for &(_, fd) in &builtin_fds {
                // The app keeps it open: no app code runs before the poll.
                wanted.push((unsafe { BorrowedFd::borrow_raw(fd) }, Interest::READ));
            }
            for (&id, c) in &self.connections {
                if c.generation == 0 {
                    sooner(c.hello_deadline());
                } else if c.lane.is_none() {
                    sooner(c.last_rx + Duration::from_secs(30));
                }
                if let Some(at) = c.flow.timeout_at() {
                    sooner(at);
                }
                wanted.push((
                    c.socket.as_fd(),
                    if c.input.is_none() && c.flow.lanes[CONTROL].queued > 0 {
                        Interest::BOTH
                    } else {
                        Interest::READ
                    },
                ));
                if let Some(input) = &c.input {
                    wanted.push((input.as_fd(), Interest::READ));
                }
                // An active screen lane writes its attachment's screen queue.
                let screen = c.lane.and_then(|(a, n)| {
                    self.connections
                        .get(&a)
                        .filter(|a| a.lanes.as_ref().is_some_and(|l| l.active == Some((id, n))))
                        .map(|a| &a.flow)
                        .filter(|f| f.lanes[SCREEN].queued > 0)
                });
                // Its own output carries only its control lane.
                let own = c.flow.lanes[CONTROL].queued;
                if own > 0 || screen.is_some() {
                    let flow = screen.filter(|_| own == 0).unwrap_or(&c.flow);
                    if flow.writable() || c.generation == 0 || c.lane.is_some() && own > 0 {
                        if let Some(output) = &c.output {
                            wanted.push((output.as_fd(), Interest::WRITE));
                        }
                    } else {
                        sooner(now + Duration::from_secs_f64(1.0 / flow.rate()));
                    }
                }
                if let Some(stream) = &c.stream {
                    if let Some(fd) = stream.video_fd() {
                        wanted.push((fd, Interest::READ));
                    }
                    if let Some(at) = stream.video_deadline().filter(|&at| at > now) {
                        sooner(at);
                    }
                    let work = !c.clipboard.is_empty()
                        || stream.has_work(&self.compositor.windows, self.compositor.viewport);
                    if !work || c.flow.has_room() {
                        if let Some(at) = self.media_schedule.deadline(now, work) {
                            sooner(at.max(now));
                        }
                    }
                }
            }
            self.poller.update(&wanted);
            let result = self.poller.wait(
                deadline.map(|at| at.saturating_duration_since(Instant::now())),
                &mut self.compositor,
            );
            let (ready, errors) = match result {
                Ok(result) => result,
                Err(error) => {
                    self.io_error("poll", &error);
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
            };
            for (fd, error) in errors {
                self.io_error(&format!("poll fd {fd}"), &error);
                if self.notifications.as_ref().is_some_and(|n| n.fd().as_raw_fd() == fd) {
                    self.close_notifications();
                    self.notification_retry = Some(now + Duration::from_secs(1));
                }
                if let Some(id) = self.connections.iter().find_map(|(&id, c)| {
                    (fd == c.socket.as_raw_fd()
                        || c.input.as_ref().is_some_and(|f| f.as_raw_fd() == fd)
                        || c.output.as_ref().is_some_and(|f| f.as_raw_fd() == fd))
                    .then_some(id)
                }) {
                    self.detach(id, "poll registration failed");
                }
            }
            for (fd, event) in ready {
                if fd == self.listener.as_raw_fd() {
                    self.accept();
                } else if fd == self.wayland.as_raw_fd() {
                    loop {
                        let stream = match self.wayland.accept() {
                            Ok(Some(stream)) => stream,
                            Ok(None) => break,
                            Err(error) => {
                                if self.wayland_retry.failed(Instant::now()) {
                                    self.apps.note(&format!("Wayland accept failed: {error}"));
                                }
                                break;
                            }
                        };
                        if lifecycle::peer(&stream).is_ok() {
                            if let Err(error) = self
                                .display
                                .handle()
                                .insert_client(stream, self.compositor.client_state())
                            {
                                self.apps.note(&format!("Wayland client rejected: {error}"));
                            }
                        }
                    }
                } else if fd == self.display.as_fd().as_raw_fd() {
                    if let Err(error) = self.display.dispatch_clients(&mut self.compositor) {
                        if self.dispatch_retry.failed(Instant::now()) {
                            self.apps.note(&format!("Wayland dispatch failed: {error}"));
                        }
                    }
                } else if fd == self.signals.as_raw_fd() {
                    if let Err(error) = self.signal() {
                        if self.signal_retry.failed(Instant::now()) {
                            self.apps.note(&format!("signal failed: {error}"));
                        }
                    }
                } else if fd == self.apps.log_fd().as_raw_fd() {
                    self.apps.drain_log();
                } else if self.xwayland.as_ref().is_some_and(|x| x.listens_on(fd)) {
                    let xwayland = self.xwayland.as_mut().unwrap();
                    let data = std::sync::Arc::new(smithay::xwayland::XWaylandClientData::default());
                    if let Err(error) = xwayland.start(&mut self.apps, &self.user, &self.display.handle(), data) {
                        self.apps.note(&format!("Xwayland could not start: {error}"));
                        let missing = error.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::NotFound);
                        xwayland.reject_pending(&mut self.apps, missing);
                        if !missing { xwayland.start_failed(&mut self.apps); }
                    }
                } else if self.xwayland.as_ref().and_then(Xwayland::startup_fd) == Some(fd) {
                    let xwayland = self.xwayland.as_mut().unwrap();
                    match xwayland.ready() {
                        Ok(true) => {
                            self.poller.remove(fd);
                            if let Some((socket, client)) = xwayland.take_wm() {
                                if let Err(error) = self.compositor.start_x11(self.poller.handle(), socket, client) {
                                    xwayland.wm_failed(&mut self.apps, error.as_ref());
                                } else {
                                    xwayland.started();
                                    self.apps.note("Xwayland ready");
                                }
                            }
                        }
                        Ok(false) => {},
                        Err(error) => {
                            self.poller.remove(fd);
                            xwayland.fail(&mut self.apps, &error.to_string());
                        }
                    }
                } else if self.catalog_watch.as_ref().is_some_and(|watch| watch.fd().as_raw_fd() == fd) {
                    self.catalog_io(Instant::now(), true);
                } else if let Some(&(key, _)) = builtin_fds.iter().find(|(_, f)| *f == fd) {
                    self.compositor.builtin_send(key, rdui::Event::Readable);
                } else {
                    let id = self.connections.iter().find_map(|(&id, c)| {
                        (fd == c.socket.as_raw_fd()
                            || c.input.as_ref().is_some_and(|f| f.as_raw_fd() == fd)
                            || c.output.as_ref().is_some_and(|f| f.as_raw_fd() == fd))
                        .then_some(id)
                    });
                    if let Some(id) = id {
                        let result = self.remote(id, fd, event.readable, event.writable);
                        if let Err(e) = result {
                            self.apps.note(&format!("attachment {id}: {e}"));
                            self.detach(id, "transport_or_protocol_error");
                        }
                    }
                }
            }
        }
        // A stop reply is tiny; give its nonblocking write one final attempt.
        for c in self.connections.values_mut().filter(|c| c.management) {
            let _ = c.flow.flush(CONTROL, &mut c.socket, false);
        }
        Ok(())
    }
    fn catalog_io(&mut self, now: Instant, readable: bool) {
        let Some(watch) = &mut self.catalog_watch else { return; };
        let result = (|| {
            if readable { watch.changed(now)?; }
            watch.rescan(now)
        })();
        match result {
            Ok(true) => {
                let catalog = Catalog::load(&self.catalog_roots);
                if catalog != self.catalog {
                    self.catalog = catalog;
                    rdapps::files::set_apps(self.catalog.file_apps());
                    self.compositor.shell_catalog(self.catalog.launchers());
                }
            }
            Ok(false) => {}
            Err(error) => {
                self.apps.note(&format!("Cannot watch installed applications: {error}"));
                self.poller.remove(watch.fd().as_raw_fd());
                self.catalog_watch = None;
            }
        }
    }
    fn close_notifications(&mut self) {
        if let Some(connection) = self.notifications.take() {
            self.poller.remove(connection.fd().as_raw_fd());
        }
    }
    fn notification_error(&mut self, now: Instant, error: rustbus::connection::Error) {
        if matches!(error, rustbus::connection::Error::NameTaken) {
            self.notification_unavailable = true;
            self.notification_retry = None;
            self.apps.note("Another service owns org.freedesktop.Notifications; notifications disabled");
        } else {
            self.io_error("notification bus", &error);
            self.notification_retry = Some(now + Duration::from_secs(1));
        }
    }
    fn notification_io(&mut self, now: Instant) {
        if self.notification_bus != self.apps.bus {
            self.close_notifications();
            self.notification_bus = self.apps.bus;
            self.notification_retry = None;
            self.notification_unavailable = false;
        }
        if self.apps.bus.is_none() || self.notification_unavailable { return; }
        if self.notifications.is_none() && self.notification_retry.is_none_or(|at| now >= at) {
            let path = self.options.runtime.join("xdg/bus");
            if !path.exists() {
                self.notification_retry = Some(now + Duration::from_millis(100));
                return;
            }
            match Notifications::connect(&path) {
                Ok(connection) => {
                    self.notifications = Some(connection);
                    self.notification_retry = None;
                }
                Err(error) => {
                    self.notification_error(now, error);
                }
            }
        }
        if let Some(connection) = &mut self.notifications {
            match connection.dispatch(now) {
                Ok(notices) => { for notice in notices { self.apps.queue_notice(notice); } }
                Err(error) => {
                    self.close_notifications();
                    self.notification_error(now, error);
                }
            }
        }
    }
    /// Starts `builtin:<name> [path]` in a window of its own.
    fn start_builtin(&mut self, argv: &[String]) -> std::result::Result<u64, String> {
        let started = self
            .apps
            .environment(&self.user, &self.config)
            .map_err(|e| e.to_string())
            .and_then(|env| {
                let session = crate::builtin::Session {
                    env: &env,
                    home: self.apps.home(),
                    shell: &self.user.shell,
                };
                crate::builtin::start(argv, &session, self.compositor.work_area())
            });
        match started {
            Ok(app) => {
                let key = self.compositor.add_builtin(app, &argv[0]);
                self.apps.note(&format!("app started: window {key} {argv:?}"));
                Ok(key)
            }
            Err(error) => {
                self.apps.notice("error", &format!("App could not start: {argv:?}: {error}"), argv.first().map(String::as_str));
                Err(error)
            }
        }
    }
    /// A built-in app's `open`: another built-in app, the app the user chose
    /// for a file, or whatever the desktop opens the file or address with.
    fn open(&mut self, argv: Vec<String>) {
        let [app, path] = &argv[..] else {
            return;
        };
        if let Some(id) = app.strip_prefix("app:") {
            let Some(entry) = self.catalog.get(id).cloned() else {
                return self.apps.notice("warning", "The application is no longer available", Some(id));
            };
            let argv = entry.opening(path);
            if !entry.terminal {
                self.apps.spawn_in(argv, &self.user, &self.config, entry.directory.as_deref());
            } else if let Err(error) = self.start_terminal(&argv) {
                self.apps.notice("error", &error, Some(id));
            }
            return;
        }
        if !matches!(app.as_str(), "default" | "url") {
            // Each window is its own instance, all in this process; an empty
            // path starts one with nothing open.
            let mut argv = vec![format!("{}{app}", crate::builtin::PREFIX)];
            argv.extend((!path.is_empty()).then(|| path.clone()));
            let _ = self.start_builtin(&argv);
            return;
        }
        let found = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("xdg-open").is_file()));
        if found {
            self.apps.spawn(vec!["xdg-open".into(), path.clone()], &self.user, &self.config);
        } else if !std::mem::replace(&mut self.xdg_open_missing, true) {
            self.apps.notice("warning", "xdg-open isn't installed. Use Open with in Files to choose an app.", None);
        }
    }
    fn signal(&mut self) -> Result<()> {
        let mut bytes = [0u8; 128];
        loop {
            match self.signals.read(&mut bytes) {
                Ok(128) => {
                    let signal = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as i32;
                    if signal == libc::SIGCHLD {
                        for (pid, success) in self.apps.reap() {
                            if let Some(xwayland) = &mut self.xwayland { xwayland.exited(pid, success); }
                        }
                        self.save_note(None);
                    } else {
                        self.stopping = true;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
                _ => return Err("short signalfd record".into()),
            }
        }
        Ok(())
    }
    fn check_xwayland(&mut self, now: Instant) {
        let Some(xwayland) = &mut self.xwayland else { return; };
        if let Some(pids) = self.compositor.x11_disconnected.take() {
            xwayland.disconnected(pids);
        }
        if let Some(reason) = xwayland.check(now) {
            if let Some(fd) = xwayland.startup_fd() { self.poller.remove(fd); }
            xwayland.fail(&mut self.apps, reason);
        }
        for pid in xwayland.failed_owners() {
            // The existing window-owner stamp and descendant check protect every signal.
            let _ = self.apps.force_quit(pid, now);
        }
        if let Some(client) = xwayland.finish_exit(self.compositor.x11_running()) {
            self.compositor.close_x11_client(client);
        }
    }
    fn accept(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((socket, _)) => {
                    if self.connections.len() >= 16 || lifecycle::peer(&socket).is_err() {
                        continue;
                    }
                    if let Err(error) = socket.set_nonblocking(true) {
                        self.io_error("attachment nonblocking", &error);
                        continue;
                    }
                    let id = self.next_connection;
                    self.next_connection += 1;
                    self.connections
                        .insert(id, Connection::new(socket, Instant::now()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    if self.attach_retry.failed(Instant::now()) {
                        self.apps.note(&format!("attachment accept failed: {e}"));
                    }
                    break;
                }
            }
        }
    }
    fn remote(&mut self, id: u64, fd: RawFd, read: bool, write: bool) -> Result<()> {
        let mut buffer = [0u8; 16384];
        if read {
            let c = self.connections.get_mut(&id).unwrap();
            let n = if fd == c.socket.as_raw_fd() {
                if c.input.is_some() {
                    let n = c.socket.read(&mut buffer)?;
                    if n == 0 {
                        self.detach(id, "bridge_eof");
                        return Ok(());
                    }
                    return Err("unexpected bridge data".into());
                }
                use rustix::net::{
                    recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
                };
                let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
                let mut ancillary = RecvAncillaryBuffer::new(&mut space);
                let got = recvmsg(
                    &c.socket,
                    &mut [io::IoSliceMut::new(&mut buffer)],
                    &mut ancillary,
                    RecvFlags::CMSG_CLOEXEC,
                )?;
                let mut fds = vec![];
                for msg in ancillary.drain() {
                    if let RecvAncillaryMessage::ScmRights(rights) = msg {
                        fds.extend(rights);
                    }
                }
                if got.flags.contains(ReturnFlags::CTRUNC) {
                    return Err("truncated descriptor transfer".into());
                }
                if !fds.is_empty() {
                    if got.bytes != 1
                        || !matches!(buffer[0].to_ascii_uppercase(), b'F' | b'N')
                        || fds.len() != 2
                        || c.parser.is_partial()
                        || c.management
                    {
                        return Err("invalid stdio handoff".into());
                    }
                    for file in &fds {
                        let kind = rustix::fs::fstat(file)?.st_mode & libc::S_IFMT;
                        if kind != libc::S_IFSOCK && kind != libc::S_IFIFO {
                            return Err("stdio handoff requires pipes or sockets".into());
                        }
                        let flags = rustix::fs::fcntl_getfl(file)?;
                        rustix::fs::fcntl_setfl(file, flags | rustix::fs::OFlags::NONBLOCK)?;
                    }
                    c.remote_ssh = buffer[0].eq_ignore_ascii_case(&b'N');
                    c.fresh = buffer[0].is_ascii_lowercase();
                    c.output = Some(File::from(fds.pop().unwrap()));
                    c.input = Some(File::from(fds.pop().unwrap()));
                    return Ok(());
                }
                c.management = true;
                got.bytes
            } else {
                c.input
                    .as_mut()
                    .ok_or("unexpected input fd")?
                    .read(&mut buffer)?
            };
            if n == 0 {
                self.detach(id, "eof");
                return Ok(());
            }
            let mut bytes = &buffer[..n];
            while !bytes.is_empty() {
                let Some(c) = self.connections.get_mut(&id) else {
                    break;
                };
                if let Some(packet) = c.parser.feed(&mut bytes)? {
                    self.handle(id, packet)?;
                    self.shell_events();
                }
            }
        }
        if write {
            let Some(c) = self.connections.get_mut(&id) else {
                return Ok(());
            };
            let before = c.flow.bytes_sent;
            if let Some((attachment, number)) = c.lane {
                // The lane's own WELCOME first, then the attachment's screen queue.
                let mut output = c.output.take().ok_or("lane without output")?;
                let result = c.flow.flush(CONTROL, &mut output, false);
                let idle = c.flow.queued() == 0;
                c.output = Some(output);
                result?;
                self.bytes += c.flow.bytes_sent - before;
                let Some(a) = self.connections.get_mut(&attachment) else {
                    return Ok(());
                };
                if idle && a.lanes.as_ref().is_some_and(|l| l.active == Some((id, number))) {
                    let before = a.flow.bytes_sent;
                    let mut output = self
                        .connections
                        .get_mut(&id)
                        .and_then(|c| c.output.take())
                        .ok_or("lane without output")?;
                    let a = self.connections.get_mut(&attachment).unwrap();
                    let result = a.flow.flush(SCREEN, &mut output, true);
                    self.bytes += a.flow.bytes_sent - before;
                    self.connections.get_mut(&id).unwrap().output = Some(output);
                    result?;
                }
            } else if let Some(output) = &mut c.output {
                c.flow.flush(CONTROL, output, c.generation > 0)?;
                self.bytes += c.flow.bytes_sent - before;
            } else {
                c.flow.flush(CONTROL, &mut c.socket, false)?;
                self.bytes += c.flow.bytes_sent - before;
            }
        }
        Ok(())
    }
    fn handle(&mut self, id: u64, packet: Packet) -> Result<()> {
        let now = Instant::now();
        let c = self.connections.get_mut(&id).ok_or("attachment closed")?;
        if c.close_after {
            if !c.management {
                // Input and acknowledgements can still be in transit after revocation.
                return Ok(());
            }
            return Err("management request already answered".into());
        }
        if c.lane.is_some() {
            return Err("unexpected data on a screen lane".into());
        }
        c.last_rx = now;
        c.flow.receive(packet.kind, now)?;
        let value = wire::object(&packet.payload)?;
        if c.generation == 0 {
            if packet.kind != wire::HELLO || value["version"].as_u64() != Some(wire::PROTOCOL_VERSION) {
                return Err(format!("HELLO version {} required", wire::PROTOCOL_VERSION).into());
            }
            match value["action"].as_str().unwrap_or("attach") {
                "status" | "stop" if c.management => {
                    if value["action"] == "stop" {
                        self.stopping = true;
                    }
                    let status = self.summary();
                    let c = self.connections.get_mut(&id).unwrap();
                    c.flow
                        .management_reply(wire::message(wire::REPLY, 0, status)?)?;
                    c.close_after = true;
                    return Ok(());
                }
                "launch" if c.management => {
                    let argv: Option<Vec<String>> = value["argv"]
                        .as_array()
                        .filter(|a| !a.is_empty() && a.len() <= 64)
                        .and_then(|a| a.iter().map(|v| v.as_str().map(str::to_owned)).collect());
                    let argv = argv.ok_or("launch needs an argv")?;
                    let reply = if argv[0].starts_with(crate::builtin::PREFIX) {
                        match self.start_builtin(&argv) {
                            Ok(key) => json!({"launched": argv, "window": key}),
                            Err(error) => json!({"error": error}),
                        }
                    } else {
                        self.apps.spawn(argv.clone(), &self.user, &self.config);
                        json!({"launched": argv})
                    };
                    let c = self.connections.get_mut(&id).unwrap();
                    c.flow.management_reply(wire::message(wire::REPLY, 0, reply)?)?;
                    c.close_after = true;
                    return Ok(());
                }
                "attach" if !c.management => return self.attach(id, value, now),
                "lane" if !c.management && c.takeover.is_none() => return self.lane(id, &value),
                _ => return Err("unsupported HELLO action".into()),
            }
        }
        if self.active != Some(id) || value["generation"].as_u64() != Some(c.generation) {
            return Err("stale controller generation".into());
        }
        if packet.kind != wire::COMMAND || value["op"] != "pointer" || value["kind"] != "move" {
            if let Some((x, y)) = self.motion.take() {
                self.compositor.pointer(x, y, None);
            }
        }
        match packet.kind {
            wire::APPLIED => match value.get("lane") {
                None => c.flow.applied(CONTROL, packet.seq, now)?,
                Some(lane) => {
                    let lane = lane.as_u64().ok_or("invalid APPLIED lane")?;
                    let active = c.lanes.as_ref().and_then(|l| l.active).map(|x| u64::from(x.1));
                    // A dropped lane's late APPLIED is harmless.
                    if active == Some(lane) {
                        c.flow.applied(SCREEN, packet.seq, now)?;
                    }
                }
            },
            wire::PING => c.send(wire::PONG, packet.seq, json!({"generation":c.generation}))?,
            wire::COMMAND => match value["op"].as_str().ok_or("missing command operation")? {
                "file_done" if c.files => {
                    if value["id"] == self.file_id {
                        self.finish_transfer();
                    }
                }
                "key" => {
                    let key = range(&value, "key", 0, 767)? as u16;
                    let state = range(&value, "state", 0, if c.repeat { 2 } else { 1 })?;
                    if state != 0 {
                        c.flow.prioritize_input(now);
                    }
                    if state == 2 {
                        self.compositor.repeat(key);
                    } else {
                        self.compositor.key(key, state == 1);
                    }
                }
                "pointer" => {
                    let desktop = self.compositor.viewport;
                    // Before the viewer applies DESKTOP, it may point outside a smaller desktop.
                    let (w, h) = if c.resize {
                        (3840, 2160)
                    } else {
                        (desktop.w, desktop.h)
                    };
                    let x = (range(&value, "x", 0, i64::from(w) - 1)? as i32).min(desktop.w - 1);
                    let y = (range(&value, "y", 0, i64::from(h) - 1)? as i32).min(desktop.h - 1);
                    match value["kind"].as_str() {
                        Some("move") => self.motion = Some((x, y)),
                        Some("button") => {
                            let button = range(&value, "button", 272, 274)? as u16;
                            let pressed = range(&value, "state", 0, 1)? != 0;
                            self.compositor.pointer(x, y, Some((button, pressed)));
                        }
                        Some("axis") if c.wheel => {
                            let dx = range(&value, "dx", -12000, 12000)? as i32;
                            let dy = range(&value, "dy", -12000, 12000)? as i32;
                            self.compositor.wheel(x, y, dx, dy);
                        }
                        _ => return Err("unsupported pointer kind".into()),
                    }
                }
                "refresh" => c.stream.as_mut().unwrap().refresh(),
                "desktop_size" if c.resize => {
                    let request = DesktopSize::parse(&value)?;
                    let size = grant(request, self.config.small);
                    let (width, height) = (size.width as i32, size.height as i32);
                    let changed =
                        (width, height) != (self.compositor.viewport.w, self.compositor.viewport.h);
                    self.compositor.resize(width, height);
                    let mut answer = size.json();
                    answer["generation"] = c.generation.into();
                    if changed {
                        c.send(wire::DESKTOP, 0, answer.clone())?;
                    }
                    if size != request {
                        c.send(wire::REPLY, packet.seq, answer)?;
                    }
                    if changed {
                        self.save_note(None);
                    }
                }
                "budget" => {
                    let cap = range(&value, "max_bps", 4096, 10000000)? as u32;
                    let cap = c.profile.map_or(cap.min(self.config.max_bps), |profile| {
                        profile.max_bps(cap, self.config.max_bps)
                    });
                    c.flow.budget(cap);
                    c.send(
                        wire::REPLY,
                        packet.seq,
                        json!({"generation":c.generation,"max_bps":c.flow.cap}),
                    )?;
                }
                "text" => {
                    let text = value["text"].as_str().ok_or("text required")?;
                    if c.ime.is_none() || text.len() > 1024 || text.chars().any(char::is_control) {
                        return Err("invalid text".into());
                    }
                    c.flow.prioritize_input(now);
                    if !self.compositor.text(text) && !std::mem::replace(&mut self.text_dropped, true) {
                        self.apps.note("text from the input method had no field to go to");
                    }
                }
                "clipboard_offer" if c.share_text => {
                    let version = wire::number(&value, "version")?;
                    let available = value["available"].as_bool().ok_or("missing clipboard state")?;
                    if version <= c.clipboard_version {
                        return Err("reused clipboard version".into());
                    }
                    c.clipboard_version = version;
                    self.compositor.clipboard_offer(version, available);
                }
                "clipboard_paste" if c.share_text => {
                    let version = wire::number(&value, "version")?;
                    let text = value["text"].as_str().ok_or("clipboard text required")?;
                    if text.len() > 65536 || text.contains('\0') {
                        return Err("clipboard text limit".into());
                    }
                    self.compositor.clipboard_supply(version, text);
                }
                "clipboard_set" => {
                    let text = value["text"].as_str().ok_or("clipboard text required")?;
                    if text.len() > 65536 || text.contains('\0') {
                        return Err("clipboard text limit".into());
                    }
                    self.compositor.clipboard_set(text.into());
                }
                "clipboard_get" => {
                    if let Some(text) = self.compositor.clipboard_get(id)? {
                        c.clipboard_reply(0, text)?;
                    }
                }
                "state" => {
                    let summary = self.summary();
                    self.connections.get_mut(&id).unwrap().send(
                        wire::REPLY,
                        packet.seq,
                        summary,
                    )?;
                }
                "detach" => self.detach(id, "client_detach"),
                _ => return Err("unknown operation".into()),
            },
            _ => return Err("unexpected message".into()),
        }
        Ok(())
    }
    fn attach(&mut self, id: u64, value: Value, now: Instant) -> Result<()> {
        let cap = range_default(&value, "max_bps", 128000, 4096, 10000000)? as u32;
        let cache = range_default(
            &value,
            "window_cache_bytes",
            wire::CACHE_BYTES as i64,
            16 * 1024 * 1024,
            512 * 1024 * 1024,
        )? as usize;
        if value["render_mode"] != wire::RENDER_MODE {
            return Err(format!("{} required", wire::RENDER_MODE).into());
        }
        let entries: Vec<_> = crate::window::scene_windows(&self.compositor.windows)
            .enumerate()
            .map(|(i, w)| w.entry(i as u32 + 1, 1))
            .collect();
        let mut extensions = vec![];
        if let Some(names) = value.get("extensions") {
            for name in names.as_array().ok_or("extensions must be an array")? {
                let name = name.as_str().ok_or("extension must be a string")?;
                if [
                    "wheel-v1",
                    "keymap-v1",
                    "repeat-v1",
                    desktop::EXTENSION,
                    "pacing-v1",
                    "lanes-v1",
                    "ime-v1",
                    rdproto::cursor::EXTENSION,
                    rdproto::scene::EXTENSION,
                    rdproto::scene::GLASS_EXTENSION,
                    rdproto::files::EXTENSION,
                    rdproto::video::EXTENSION,
                    wire::CLIPBOARD_EXTENSION,
                    wire::PROFILE_EXTENSION,
                ]
                .contains(&name)
                    && !extensions.contains(&name)
                {
                    extensions.push(name);
                }
                // Both sides must draw text from the same strike.
                if name == rdproto::draw::EXTENSION
                    && value["draw_font"] == rddraw::ART_SHA256
                    && !extensions.contains(&name)
                {
                    extensions.push(name);
                }
            }
        }
        let profiles = extensions.contains(&wire::PROFILE_EXTENSION);
        let profile = wire::Profile::negotiate(profiles, value["profile"].as_str());
        let cap = if profiles {
            profile.max_bps(cap, self.config.max_bps)
        } else {
            cap.min(self.config.max_bps)
        };
        if let Err(error) = scene::validate(&entries, cache, profile.pixel_format()) {
            // A reconnect can meet windows opened while detached. A smaller
            // replacement viewer cannot force changes on a live controller.
            if self.active.is_some() {
                return Err(error.into());
            }
            scene::validate(&entries, usize::MAX, profile.pixel_format())?;
            self.compositor.cache_plan(cache, profile.pixel_format()).ok_or(error)?;
        }
        let adaptive = extensions.contains(&"pacing-v1");
        let credit = range_default(
            &value,
            "credit_bytes",
            32768,
            8192,
            if adaptive { 4 * 1024 * 1024 } else { 65536 },
        )? as usize;
        let keyboard = if extensions.contains(&"keymap-v1") {
            value
                .get("keyboard")
                .map(Keyboard::parse)
                .transpose()?
                .unwrap_or_default()
        } else {
            Keyboard::default()
        };
        let size = if extensions.contains(&desktop::EXTENSION) {
            value
                .get("desktop_size")
                .map(DesktopSize::parse)
                .transpose()?
        } else {
            None
        };
        // Validate both HELLOs before touching the current desktop. A confirmation
        // is good only on the connection and for the viewer it was issued for.
        let approved = value.get("takeover")
            .map(|v| v.as_u64().ok_or("invalid takeover generation"))
            .transpose()?;
        let c = self.connections.get_mut(&id).unwrap();
        if approved != c.takeover {
            return Err("unexpected takeover confirmation".into());
        }
        let attached = self.active.is_some();
        let prompt = attached || (value["interactive"] == true && !c.fresh);
        if (prompt || approved.is_some()) && approved != Some(self.generation) {
            c.takeover = Some(self.generation);
            c.created = now;
            c.send(wire::REPLY, 0, json!({"takeover":self.generation,"attached":attached}))?;
            return Ok(());
        }
        if value["logout"] == true {
            if approved.is_none() {
                return Err("logoff requires confirmation".into());
            }
            c.socket.write_all(b"R")?;
            c.close_after = true;
            self.stopping = true;
            return Ok(());
        }
        if let Some(old) = self.active {
            self.detach(old, "replaced_by_new_login");
        }
        if let Some(size) = size {
            let size = grant(size, self.config.small);
            self.compositor
                .resize(size.width as i32, size.height as i32);
        }
        self.compositor.keyboard(&keyboard)?;
        self.compositor
            .viewer_repeat(extensions.contains(&"repeat-v1"));
        self.compositor.viewer_glass(extensions.contains(&rdproto::scene::GLASS_EXTENSION));
        self.generation = self.generation.checked_add(1).ok_or("generation wrapped")?;
        self.active = Some(id);
        let c = self.connections.get_mut(&id).unwrap();
        c.takeover = None;
        c.generation = self.generation;
        c.profile = profiles.then_some(profile);
        c.flow = if adaptive {
            Flow::adaptive(cap, credit, now)
        } else {
            Flow::new(cap, credit, now)
        };
        let mut stream = WindowStream::new(cache);
        stream.pixel_format = profile.pixel_format();
        stream.draw = extensions.contains(&rdproto::draw::EXTENSION);
        stream.chrome = extensions.contains(&rdproto::scene::EXTENSION);
        if extensions.contains(&rdproto::video::EXTENSION) {
            stream.enable_video();
        }
        c.stream = Some(stream);
        c.wheel = extensions.contains(&"wheel-v1");
        c.files = extensions.contains(&rdproto::files::EXTENSION);
        c.share_text = extensions.contains(&wire::CLIPBOARD_EXTENSION);
        c.repeat = extensions.contains(&"repeat-v1");
        c.resize = extensions.contains(&desktop::EXTENSION);
        c.ime = extensions
            .contains(&"ime-v1")
            .then(|| (json!({"active": false}), now - Duration::from_secs(1)));
        c.cursor = extensions.contains(&rdproto::cursor::EXTENSION).then(Cursor::default);
        c.lanes = if extensions.contains(&"lanes-v1") {
            let mut bytes = [0u8; 16];
            rustix::rand::getrandom(&mut bytes, rustix::rand::GetRandomFlags::empty())?;
            Some(Lanes {
                token: bytes.iter().map(|b| format!("{b:02x}")).collect(),
                next: 1,
                active: None,
                spare: None,
                last_switch: None,
                switches: 0,
            })
        } else {
            None
        };
        let mut welcome = json!({"uid":self.user.uid,"session_id":self.session_id,"generation":self.generation,"width":self.compositor.viewport.w,"height":self.compositor.viewport.h,
            "pixel_format":profile.pixel_format().name(),"max_bps":c.flow.cap,"credit_bytes":credit,"backend":"smithay-shm","render_mode":wire::RENDER_MODE,"window_cache_bytes":cache,"window_tile":[64,32],"extensions":extensions});
        if profiles {
            welcome["profile"] = json!(profile.name());
        }
        if let Some(l) = &c.lanes {
            welcome["lane_token"] = json!(l.token);
        }
        if let Some(value) = tcp_congestion(c.remote_ssh, || {
            fs::read_to_string("/proc/sys/net/ipv4/tcp_congestion_control")
        }) {
            welcome["tcp_congestion"] = json!(value);
        }
        c.send(wire::WELCOME, 0, welcome)?;
        let antialias = profile == wire::Profile::High;
        if self.config.text_antialias != antialias {
            self.config.text_antialias = antialias;
            if let Err(error) = self.apps.text_defaults(antialias) {
                self.apps.note(&format!("Cannot update text smoothing defaults: {error}"));
            }
        }
        self.media_schedule = MediaSchedule::default();
        self.save_note(None);
        Ok(())
    }
    /// A screen lane's HELLO: it joins the active attachment whose token it
    /// carries, as the active lane or the spare. A bad token closes only this
    /// connection.
    fn lane(&mut self, id: u64, value: &Value) -> Result<()> {
        let token = value["token"].as_str().ok_or("lane token required")?;
        let attachment = self.active.ok_or("no attachment for a lane")?;
        let a = self.connections.get_mut(&attachment).unwrap();
        let generation = a.generation;
        let l = a
            .lanes
            .as_mut()
            .filter(|l| l.token == token)
            .ok_or("invalid lane token")?;
        if l.active.is_some() && l.spare.is_some() {
            return Err("lane limit".into());
        }
        let number = l.next;
        l.next = l.next.checked_add(1).ok_or("lane number wrapped")?;
        if l.active.is_none() {
            l.active = Some((id, number));
            a.flow.screen = true;
        } else {
            l.spare = Some((id, number));
        }
        let c = self.connections.get_mut(&id).unwrap();
        c.lane = Some((attachment, number));
        c.generation = generation;
        c.send(
            wire::WELCOME,
            0,
            json!({"generation":generation,"lane":number}),
        )?;
        self.apps
            .note(&format!("lane {number} joined attachment {attachment}"));
        Ok(())
    }
    /// ime-v1: tells the client about the focused text field when it
    /// changes, at most 30 times a second. Returns when a held one may go.
    fn ime(&mut self, now: Instant) -> Option<Instant> {
        let id = self.active?;
        let state = self.compositor.ime();
        let c = self.connections.get_mut(&id)?;
        let records = &c.stream.as_ref()?.records;
        // A window the client hasn't had in a SCENE yet can't be named.
        let value = match state.and_then(|(key, r, p)| Some((records.get(&key)?.id, r, p))) {
            Some((window, r, p)) => json!({"active": true, "window": window,
                "rect": [r.x, r.y, r.w, r.h], "purpose": p.name()}),
            None => json!({"active": false}),
        };
        let (sent, at) = c.ime.as_ref()?;
        if value == *sent {
            return None;
        }
        let at = *at + Duration::from_millis(33);
        if now < at {
            return Some(at);
        }
        c.ime = Some((value.clone(), now));
        if c.send(wire::IME, 0, value).is_err() {
            self.detach(id, "control queue limit");
        }
        None
    }
    fn cursor(&mut self) {
        let Some(c) = self.active.and_then(|id| self.connections.get_mut(&id)) else { return; };
        let Some(cursor) = &mut c.cursor else { return; };
        let was_limited = cursor.limited;
        let result = cursor.pump(&mut c.flow, self.compositor.cursor());
        if cursor.limited && !was_limited {
            self.apps.note("Cursor image history reached 512 images; using the default cursor");
        }
        if let Err(error) = result {
            self.apps.note(&format!("Cursor delivery failed: {error}"));
            if let Some(id) = self.active { self.detach(id, "cursor_limit_or_protocol_error"); }
        }
    }
    fn share_clipboard(&mut self, now: Instant) {
        let copied = self.compositor.copied_text();
        let Some(id) = self.active else { return };
        let Some(c) = self.connections.get_mut(&id).filter(|c| c.share_text) else { return };
        if let Some(text) = copied.filter(|s| s.len() <= 65536 && !s.contains('\0')) {
            if c.clipboard_reply(wire::CLIPBOARD_COPY, text).is_err() {
                return self.detach(id, "clipboard limit");
            }
        }
        if let Some(version) = self.compositor.clipboard_request(now) {
            let value = json!({"generation":c.generation,"version":version});
            if c.send(wire::CLIPBOARD, wire::CLIPBOARD_PASTE, value).is_err() {
                self.detach(id, "clipboard queue limit");
            }
        }
    }

    fn shell_events(&mut self) {
        use rdapps::shell::ShellAction;
        for (window, action) in std::mem::take(&mut self.compositor.file_actions) {
            self.file_action(window, action);
        }
        for action in self.compositor.take_shell_actions() {
            match action {
                ShellAction::LogOffConfirmed => self.stopping = true,
                ShellAction::DisconnectConfirmed => {
                    if let Some(id) = self.active {
                        self.detach(id, "user_disconnect");
                    }
                }
                ShellAction::Launch(app) => {
                    if let Some(entry) = self.catalog.get(&app).cloned() {
                        if entry.terminal {
                            if let Err(error) = self.start_terminal(&entry.argv) {
                                self.apps.notice("error", &error, Some(&app));
                            }
                        } else if app.starts_with(crate::builtin::PREFIX) {
                            let _ = self.start_builtin(&entry.argv);
                        } else {
                            self.apps.spawn_in(entry.argv, &self.user, &self.config, entry.directory.as_deref());
                        }
                    } else {
                        self.apps.notice("warning", "The application is no longer available", Some(&app));
                    }
                }
                ShellAction::ForceQuit(key) => {
                    let window = self.compositor.windows.iter().find(|w| w.key == key && self.compositor.taskbar_window(w));
                    let result = if let Some(window) = window {
                        if window.responding { Err("The window is responding".to_owned()) }
                        else if let Some(pid) = window.pid {
                            self.apps.force_quit(pid, Instant::now()).map_err(|e| e.to_string())
                        } else { Err("The window has no separate process".to_owned()) }
                    } else { Err("The window is no longer available".to_owned()) };
                    if let Err(error) = result { self.apps.notice("warning", &error, None); }
                }
                _ => {} // Window and popup actions are handled by the compositor.
            }
        }
        if self.active.is_some() {
            for notice in self.apps.notices.drain(..) {
                self.compositor.shell_notice(&notice.level, &notice.display_text());
            }
        }
    }
    fn start_terminal(&mut self, argv: &[String]) -> std::result::Result<u64, String> {
        let env = self.apps.environment(&self.user, &self.config).map_err(|e| e.to_string())?;
        let session = crate::builtin::Session { env: &env, home: self.apps.home(), shell: &self.user.shell };
        let app = crate::builtin::terminal(argv, &session, self.compositor.work_area())?;
        Ok(self.compositor.add_builtin(app, "builtin:terminal"))
    }
    fn media(&mut self, now: Instant) {
        let tick = now.duration_since(self.start).as_millis() as u64 / 200;
        let Some(id) = self.active else {
            self.compositor.damage.clear();
            // The next attachment starts with tiles; keep no commands for it.
            for b in self.compositor.builtins.values_mut() {
                b.ops.clear();
                b.unrecorded = true;
            }
            return;
        };
        let c = self.connections.get_mut(&id).unwrap();
        c.flow.refill(now);
        let stream = c.stream.as_mut().unwrap();
        stream.poll_video(now);
        // Before the damage, so a batch starts only from cells in sync.
        for window in &self.compositor.windows {
            let Some(b) = self.compositor.builtins.get_mut(&window.key) else { continue };
            if !b.ops.is_empty() || b.unrecorded {
                stream.drawn(window, std::mem::take(&mut b.ops), std::mem::take(&mut b.unrecorded));
            }
        }
        let mut interval = c.flow.media_interval();
        for (key, rect) in std::mem::take(&mut self.compositor.damage) {
            if let Some(w) = self.compositor.windows.iter().find(|w| w.key == key) {
                stream.pixels_changed(w, rect, tick);
                // Background output must not set the cadence for a key echo.
                if w.focused && !self.compositor.storm(key) {
                    interval = stream.foreground_interval(&c.flow, now);
                }
            }
        }
        let work = !c.clipboard.is_empty()
            || stream.has_work(&self.compositor.windows, self.compositor.viewport);
        if !self.media_schedule.ready(now, work, interval) {
            return;
        }
        let before = stream.stats.window_tiles;
        let result = stream.media(
            &self.compositor.windows,
            self.compositor.viewport,
            self.compositor.mouse,
            tick,
            &mut c.flow,
            now,
        );
        c.flow.app_limited = !stream.has_work(&self.compositor.windows, self.compositor.viewport);
        self.tiles += stream.stats.window_tiles - before;
        self.max_queue = self.max_queue.max(c.flow.max_queue);
        self.max_flight = self.max_flight.max(c.flow.max_flight);
        if result.is_err() {
            self.detach(id, "media_limit_or_protocol_error");
            return;
        }
        if let Some((_, next)) = c.clipboard.front() {
            if c.flow.lanes[CONTROL].queued < c.flow.burst_bytes() / 4 && next.len() as f64 <= c.flow.tokens {
                let (_, bytes) = c.clipboard.pop_front().unwrap();
                c.flow.tokens -= bytes.len() as f64;
                if c.flow.enqueue(bytes).is_err() {
                    self.detach(id, "clipboard queue limit");
                }
            }
        }
    }
}

/// The client accounts for DPI in the requested dimensions. Wire scale stays at one.
fn grant(request: DesktopSize, small: bool) -> DesktopSize {
    if !small || (request.width <= 1920 && request.height <= 1080) {
        return DesktopSize { scale: 1, ..request };
    }
    // Preserve the monitor's shape when limiting a low-memory desktop.
    let factor = (1920.0 / f64::from(request.width)).min(1080.0 / f64::from(request.height));
    let even = |n| (f64::from(n) * factor / 2.0).round() as u32 * 2;
    DesktopSize::fit(even(request.width), even(request.height))
}
fn range(value: &Value, key: &str, low: i64, high: i64) -> wire::Result<i64> {
    value[key]
        .as_i64()
        .filter(|n| (low..=high).contains(n))
        .ok_or_else(|| format!("invalid {key}"))
}
fn range_default(value: &Value, key: &str, default: i64, low: i64, high: i64) -> wire::Result<i64> {
    if value.get(key).is_none() {
        Ok(default)
    } else {
        range(value, key, low, high)
    }
}
fn signals() -> Result<File> {
    // signalfd keeps shutdown and child reaping on the calloop thread.
    unsafe {
        let mut mask = std::mem::zeroed::<libc::sigset_t>();
        libc::sigemptyset(&mut mask);
        for signal in [
            libc::SIGTERM,
            libc::SIGINT,
            libc::SIGHUP,
            libc::SIGQUIT,
            libc::SIGCHLD,
        ] {
            libc::sigaddset(&mut mask, signal);
        }
        if libc::sigprocmask(libc::SIG_BLOCK, &mask, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error().into());
        }
        let fd = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(File::from_raw_fd(fd))
    }
}
pub(crate) fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        for index in [a >> 2, ((a & 3) << 4) | (b >> 4)] {
            out.push(TABLE[index as usize] as char);
        }
        out.push(if chunk.len() > 1 {
            TABLE[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn tcp_congestion(remote: bool, read: impl FnOnce() -> io::Result<String>) -> Option<String> {
    if !remote {
        return None;
    }
    let value = read().ok()?;
    let value = value.trim();
    // Match the kernel-name limit accepted by the desktop client's WELCOME parser.
    ((1..16).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
    .then(|| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b1_tcp_congestion_is_read_only_for_remote_attachments() {
        assert_eq!(
            tcp_congestion(false, || panic!("local attachment read sysctl")),
            None
        );
        for value in ["cubic", "bbr", "reno", "test_1234567890"] {
            assert_eq!(
                tcp_congestion(true, || Ok(format!("{value}\n"))),
                Some(value.into())
            );
        }
        for value in [
            "\n", "test_12345678901", "CUBIC", "cubic reno", "cubic\0", "cübic", "tcp-bbr",
        ] {
            assert_eq!(tcp_congestion(true, || Ok(value.into())), None, "{value:?}");
        }
        assert_eq!(
            tcp_congestion(true, || Err(io::ErrorKind::NotFound.into())),
            None
        );
    }

    #[test]
    fn desktop_sizes_are_validated_and_small_hosts_cap_them() {
        let size = |width, height, scale| DesktopSize {
            width,
            height,
            scale,
        };
        assert_eq!(grant(size(3840, 2160, 2), false), size(3840, 2160, 1));
        assert_eq!(grant(size(3840, 2160, 1), true), size(1920, 1080, 1));
        assert_eq!(grant(size(2560, 720, 1), true), size(1920, 540, 1));
        assert_eq!(grant(size(1920, 1200, 1), true), size(1728, 1080, 1));
        assert_eq!(grant(size(3840, 480, 1), true), size(1920, 480, 1));
        assert_eq!(grant(size(640, 480, 1), true), size(640, 480, 1));
        for value in [
            json!({"width": 640, "height": 480, "scale": 1}),
            json!({"width": 3840, "height": 2160, "scale": 2}),
        ] {
            assert_eq!(DesktopSize::parse(&value).unwrap().json(), value);
        }
        for value in [
            json!({"width": 641, "height": 480, "scale": 1}),
            json!({"width": 640, "height": 481, "scale": 1}),
            json!({"width": 638, "height": 480, "scale": 1}),
            json!({"width": 640, "height": 478, "scale": 1}),
            json!({"width": 3842, "height": 480, "scale": 1}),
            json!({"width": 640, "height": 2162, "scale": 1}),
            json!({"width": 640, "height": 480, "scale": 3}),
            json!({"width": 640, "height": 480, "scale": 0}),
            json!({"width": 640, "height": 480}),
            json!({"width": -640, "height": 480, "scale": 1}),
            json!({"width": 640.0, "height": 480, "scale": 1}),
            json!({"width": 4294967936u64, "height": 480, "scale": 1}),
        ] {
            assert!(DesktopSize::parse(&value).is_err(), "{value}");
        }
    }

    #[test]
    fn round2_persistent_dispatch_and_signal_errors_back_off_without_blocking_other_fds() {
        let (dispatch, dispatch_writer) = UnixStream::pair().unwrap();
        let (signal, signal_writer) = UnixStream::pair().unwrap();
        drop((dispatch_writer, signal_writer)); // EOF remains level-triggered readable.
        let (healthy, mut writer) = UnixStream::pair().unwrap();
        writer.write_all(b"x").unwrap();
        let mut retry = [Retry::default(), Retry::default()];
        let fds = [dispatch.as_fd(), signal.as_fd()];
        let mut calls = [vec![], vec![]];
        let mut logs = [0, 0];
        let mut healthy_events = 0;
        let mut poller = Poller::new().unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(1150) {
            let now = Instant::now();
            let mut wanted = vec![];
            let mut timeout = Duration::from_millis(25);
            for i in 0..2 {
                if let Some(at) = retry[i].blocked_until(now) {
                    timeout = timeout.min(at.saturating_duration_since(now));
                } else {
                    wanted.push((fds[i], Interest::READ));
                }
            }
            if healthy_events == 0 {
                wanted.push((healthy.as_fd(), Interest::READ));
            }
            poller.update(&wanted);
            let (events, errors) = poller.wait(Some(timeout), &mut ()).unwrap();
            assert!(errors.is_empty());
            for (fd, _) in events {
                if fd == healthy.as_raw_fd() {
                    healthy_events += 1;
                }
                for i in 0..2 {
                    if fd == fds[i].as_raw_fd() {
                        let now = Instant::now();
                        calls[i].push(now);
                        logs[i] += usize::from(retry[i].failed(now));
                    }
                }
            }
        }
        assert_eq!(healthy_events, 1);
        for i in 0..2 {
            assert!((2..=12).contains(&calls[i].len()), "{:?}", calls[i]);
            assert!(calls[i]
                .windows(2)
                .all(|at| at[1].duration_since(at[0]) >= Duration::from_millis(100)));
            assert!((1..=2).contains(&logs[i]));
        }
    }
}
