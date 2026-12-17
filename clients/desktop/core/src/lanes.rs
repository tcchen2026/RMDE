// SPDX-License-Identifier: Apache-2.0
//! lanes-v1: screen connections beside the session's control connection.
//! The client keeps two open, an active one and a spare. The host writes to
//! one at a time; the first media frame on a lane makes it the active one,
//! and the lane it replaces is closed with whatever it hadn't delivered.
use crate::protocol::{self as wire};
use crate::session::{Shared, State};
use crate::Target;
use serde_json::json;
use std::io::{self, Read, Write};
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const LANES: usize = 2;
const BACKOFF_MAX: Duration = Duration::from_secs(30);

struct Worker {
    id: u64,
    /// The host's number for this lane, after its WELCOME.
    lane: Option<u32>,
    child: Arc<Mutex<Option<Child>>>,
    stop: Option<Box<dyn FnOnce() + Send>>,
}

#[derive(Default)]
pub(crate) struct Lanes {
    workers: Vec<Worker>,
    next_id: u64,
    pub active: Option<u32>,
    last_active: Option<u32>,
    pub switches: u32,
    /// Lane logins that reached WELCOME, so the app can keep what was typed.
    logins: u32,
    failures: u32,
    next_try: Option<Instant>,
    /// Lanes the host closed before their worker read WELCOME.
    closed: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaneStatus {
    pub active: Option<u32>,
    pub connected: Vec<u32>,
    pub switches: u32,
    pub logins: u32,
    pub failures: u32,
}

impl Lanes {
    pub fn status(&self) -> LaneStatus {
        LaneStatus {
            active: self.active,
            connected: self.workers.iter().filter_map(|w| w.lane).collect(),
            switches: self.switches,
            logins: self.logins,
            failures: self.failures,
        }
    }

    fn remove(&mut self, id: u64) -> Option<Worker> {
        let index = self.workers.iter().position(|w| w.id == id)?;
        Some(self.workers.remove(index))
    }

    /// LANE: the host stopped using `lane`; nothing more of it applies.
    pub fn closed(&mut self, lane: u32) {
        match self.workers.iter().position(|w| w.lane == Some(lane)) {
            Some(i) => stop(self.workers.remove(i)),
            None => self.closed.push(lane),
        }
        if self.active == Some(lane) {
            self.active = None;
        }
    }

    /// Stops every lane, for the session's close.
    pub fn close(&mut self) {
        for worker in self.workers.drain(..) {
            stop(worker);
        }
        self.active = None;
        self.last_active = None;
    }
}

fn stop(mut worker: Worker) {
    if let Some(stop) = worker.stop.take() {
        stop();
    }
    stop_child(&worker.child);
}

fn stop_child(child: &Mutex<Option<Child>>) {
    if let Some(mut child) = child.lock().unwrap().take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Keeps two lanes open while the session is attached with lanes-v1.
pub(crate) fn manage(shared: Arc<Shared>, target: Target) {
    let mut state = shared.connection.lock().unwrap();
    loop {
        if state.state == State::Closed {
            state.lanes.close();
            return;
        }
        let now = Instant::now();
        let token = state.model.lane_token.clone();
        let mut wait = Duration::from_secs(1);
        if let (State::Attached, Some(token)) = (state.state, token) {
            match state.lanes.next_try {
                Some(at) if at > now => wait = at - now,
                _ if state.lanes.workers.len() < LANES
                    && state.lanes.workers.iter().all(|w| w.lane.is_some()) =>
                {
                    let id = state.lanes.next_id;
                    state.lanes.next_id += 1;
                    let child = Arc::new(Mutex::new(None));
                    state.lanes.workers.push(Worker {
                        id,
                        lane: None,
                        child: child.clone(),
                        stop: None,
                    });
                    let (s, t) = (shared.clone(), target.clone());
                    let spawned = thread::Builder::new()
                        .name("rdcore-lane".into())
                        .spawn(move || work(s, t, token, id, child));
                    if spawned.is_err() {
                        state.lanes.remove(id);
                        fail(&mut state.lanes, now);
                    }
                    continue;
                }
                _ => {}
            }
        }
        state = shared.changed.wait_timeout(state, wait).unwrap().0;
    }
}

fn fail(lanes: &mut Lanes, now: Instant) {
    lanes.failures += 1;
    let delay = Duration::from_secs(1 << lanes.failures.min(5)).min(BACKOFF_MAX);
    lanes.next_try = Some(now + delay);
}

/// One lane: log in, say HELLO, then apply its frames until it ends.
fn work(
    shared: Arc<Shared>,
    target: Target,
    token: String,
    id: u64,
    child: Arc<Mutex<Option<Child>>>,
) {
    let welcomed = run(&shared, &target, &token, id, &child);
    let mut state = shared.connection.lock().unwrap();
    if let Some(worker) = state.lanes.remove(id) {
        if worker.lane.is_some() && state.lanes.active == worker.lane {
            state.lanes.active = None;
        }
        stop(worker);
    }
    if !welcomed && state.state == State::Attached {
        fail(&mut state.lanes, Instant::now());
    }
    drop(state);
    shared.changed.notify_all();
}

/// Returns whether the host accepted the lane.
fn run(
    shared: &Arc<Shared>,
    target: &Target,
    token: &str,
    id: u64,
    child: &Arc<Mutex<Option<Child>>>,
) -> bool {
    let Ok(spawned) = target.spawn() else {
        return false;
    };
    let crate::transport::Spawned {
        child: process,
        mut stdin,
        mut stdout,
        stderr,
        stop_reads,
        stop_writer,
    } = spawned;
    *child.lock().unwrap() = Some(process);
    {
        let mut state = shared.connection.lock().unwrap();
        match state.lanes.workers.iter_mut().find(|w| w.id == id) {
            Some(worker) => {
                worker.stop = Some(Box::new(move || {
                    stop_reads();
                    stop_writer();
                }))
            }
            // Closed while spawning.
            None => {
                stop_reads();
                stop_writer();
                stop_child(child);
                return false;
            }
        }
    }
    let log = shared.stderr.clone();
    let _ = thread::Builder::new()
        .name("rdcore-lane-stderr".into())
        .spawn(move || drain(log, stderr));
    let hello = wire::message(
        wire::HELLO,
        0,
        json!({"version":wire::PROTOCOL_VERSION,"action":"lane","token":token}),
    )
    .expect("lane HELLO fits RDH1");
    if stdin.write_all(&hello).is_err() {
        return false;
    }
    let deadline = Instant::now() + target.welcome_timeout();
    let watchdog = {
        let (shared, child) = (shared.clone(), child.clone());
        move || {
            // A lane that never says WELCOME is ended, like the first login.
            while Instant::now() < deadline {
                thread::sleep(Duration::from_millis(200));
                let state = shared.connection.lock().unwrap();
                let worker = state.lanes.workers.iter().find(|w| w.id == id);
                if worker.is_none_or(|w| w.lane.is_some()) {
                    return;
                }
            }
            if let Some(child) = child.lock().unwrap().as_mut() {
                let _ = child.kill();
            }
        }
    };
    let _ = thread::Builder::new()
        .name("rdcore-lane-watchdog".into())
        .spawn(watchdog);
    let mut video = crate::model::video::Reader::default();
    let mut parser = wire::Parser::default();
    let mut buffer = [0u8; 65536];
    let mut welcomed = false;
    loop {
        let count = match stdout.read(&mut buffer) {
            Ok(0) => return welcomed,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return welcomed,
        };
        let mut failed = None;
        {
            let mut state = shared.connection.lock().unwrap();
            if state.state == State::Closed {
                return welcomed;
            }
            state.bytes_received += count as u64;
            let mut input = &buffer[..count];
            while !input.is_empty() {
                let packet = match parser.feed(&mut input) {
                    Ok(Some(packet)) => packet,
                    Ok(None) => break,
                    Err(reason) => {
                        failed = Some(reason);
                        break;
                    }
                };
                // A lane replaced by another must not apply anything more.
                let Some(index) = state.lanes.workers.iter().position(|w| w.id == id) else {
                    return welcomed;
                };
                let generation = state.model.generation;
                match (packet.kind, state.lanes.workers[index].lane) {
                    (wire::WELCOME, None) => {
                        let v = wire::object(&packet.payload).unwrap_or_default();
                        let lane = v["lane"].as_u64().and_then(|n| u32::try_from(n).ok());
                        if v["generation"].as_u64() != Some(generation)
                            || lane.is_none_or(|n| n == 0)
                        {
                            failed = Some("invalid lane WELCOME".into());
                            break;
                        }
                        if let Some(i) = state.lanes.closed.iter().position(|&n| Some(n) == lane) {
                            // Accepted, then closed: not a failed login.
                            state.lanes.closed.swap_remove(i);
                            return true;
                        }
                        state.lanes.workers[index].lane = lane;
                        state.lanes.failures = 0;
                        state.lanes.next_try = None;
                        state.lanes.logins += 1;
                        welcomed = true;
                    }
                    (_, Some(lane)) => {
                        if state.lanes.active != Some(lane) {
                            // The first frame on a spare makes it active.
                            if let Some(old) = state.lanes.last_active {
                                state.model.video_lane_closed(old);
                            }
                            let old = state.lanes.active.and_then(|old| {
                                let i = state
                                    .lanes
                                    .workers
                                    .iter()
                                    .position(|w| w.lane == Some(old))?;
                                Some(state.lanes.workers.remove(i))
                            });
                            if let Some(old) = old {
                                stop(old);
                            }
                            if state.lanes.last_active.is_some_and(|old| old != lane) {
                                state.lanes.switches += 1;
                            }
                            state.lanes.active = Some(lane);
                            state.lanes.last_active = Some(lane);
                        }
                        let applied = if crate::model::video::Reader::handles(packet.kind) {
                            state = match video.receive(shared, state, lane, packet) {
                                Ok(guard) => guard,
                                Err(reason) => {
                                    shared.abort(reason);
                                    return welcomed;
                                }
                            };
                            if state.state == State::Closed || state.lanes.active != Some(lane) {
                                return welcomed;
                            }
                            Ok(())
                        } else {
                            state.model.apply_lane(lane, packet)
                        };
                        match applied {
                            Ok(()) => {
                                for (lane, sequence) in state.model.lane_acks() {
                                    state.output.acknowledge_lane(lane, sequence);
                                }
                                state.frame_applied();
                            }
                            Err(reason) => {
                                // A malformed media frame is the host's bug, as on control.
                                drop(state);
                                shared.abort(reason);
                                return welcomed;
                            }
                        }
                    }
                    _ => {
                        failed = Some("unexpected lane message".into());
                        break;
                    }
                }
            }
        }
        shared.changed.notify_all();
        shared.notifications.notify();
        if failed.is_some() {
            return welcomed;
        }
    }
}

fn drain(log: Arc<Mutex<std::collections::VecDeque<u8>>>, mut stderr: impl Read) {
    let mut bytes = [0u8; 4096];
    while let Ok(n) = stderr.read(&mut bytes) {
        if n == 0 {
            break;
        }
        let mut log = log.lock().unwrap();
        log.extend(&bytes[..n]);
        if log.len() > 8192 {
            let excess = log.len() - 8192;
            log.drain(..excess);
        }
    }
}
