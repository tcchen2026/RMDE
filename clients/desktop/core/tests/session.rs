// SPDX-License-Identifier: Apache-2.0
use rdcore::{Cursor, Field, Input, Purpose, Rect, Session, State, Target};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};
#[allow(dead_code)]
#[path = "support/data.rs"]
mod data;

static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn start(target: Target, wake: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Session> {
    let _guard = SPAWN.lock().unwrap();
    Session::connect(target, wake)
}

fn connect(mode: &str) -> (Session, Arc<AtomicUsize>) {
    let mut target = Target::new(mode);
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let session = start(
        target,
        Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();
    (session, calls)
}

fn wait(seconds: u64, condition: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while !condition() {
        assert!(Instant::now() < end, "condition timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

fn attached(session: &Session) {
    wait(10, || {
        session.status().media_frames == 16 || session.status().state == State::Closed
    });
    assert_eq!(
        session.status().state,
        State::Attached,
        "{}\n{}",
        session.status().reason,
        session.ssh_log()
    );
    assert_eq!(session.status().media_frames, 16);
}

fn lane_session(case: &str) -> (Session, std::path::PathBuf) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let directory = root
        .join("tmp")
        .join(format!("t2-{case}-{}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let mut target = Target::new(format!("lanes-{case}:{}", directory.display()));
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    (start(target, Arc::new(|| {})).unwrap(), directory)
}

#[test]
fn a_file_offer_is_not_approval_and_a_decline_cannot_be_reused() {
    let mut target = Target::new("file-prompt");
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    target.askpass = Some(target.ssh_program.clone());
    target.clipboard = true;
    let session = start(target, Arc::new(|| {})).unwrap();
    attached(&session);
    let dir = tempfile::tempdir().unwrap();
    let local = dir.path().join("chosen.txt");
    let offer = rdcore::FileOffer {
        id: 1,
        request: rdcore::FileRequest::Download { path: "/requested.txt".into() },
    };
    assert!(session.transfer_files(&offer, vec![local.clone()]).is_err());
    let end = Instant::now() + Duration::from_secs(5);
    while session.take_file_offer().is_none() {
        assert!(Instant::now() < end);
        thread::yield_now();
    }
    assert!(session.take_file_offer().is_none());
    assert!(session.transfer_files(&offer, vec!["relative".into()]).is_err());
    session.decline_file(&offer);
    wait(5, || session.ssh_log().contains("file_done"));
    assert!(!session.ssh_log().contains("chosen.txt"));
    assert!(session.transfer_files(&offer, vec![local]).is_err());
    assert!(dir.path().read_dir().unwrap().next().is_none());
    session.close();
}

#[test]
fn concurrent_desktops_keep_their_own_clipboard_input_and_lifetime() {
    let open = |destination| {
        let mut target = Target::new(destination);
        target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
        target.askpass = Some(target.ssh_program.clone());
        target.clipboard = true;
        let session = start(target, Arc::new(|| {})).unwrap();
        attached(&session);
        session
    };
    let first = open("clipboard-source");
    let second = open("clipboard-target");
    let key = |session: &Session, key| {
        session.key(key, true).unwrap();
        session.key(key, false).unwrap();
    };
    first.clipboard_changed(true).unwrap();
    key(&first, 60);
    wait(5, || first.clipboard_action() == Some(rdcore::ClipboardAction::Paste(1)));
    assert!(second.clipboard_action().is_none());
    first.clipboard_answer(1, Some("only the first desktop")).unwrap();
    wait(5, || first.ssh_log().contains("only the first desktop"));
    first.close();
    assert_eq!(second.status().state, State::Attached);
    key(&second, 59);
    wait(5, || second.clipboard_action() == Some(rdcore::ClipboardAction::Copy("hello".into())));
    assert!(!second.ssh_log().contains("only the first desktop"));
    assert_eq!(first.status().state, State::Closed);
    second.close();
}

#[test]
fn a_server_cannot_enable_file_access_for_a_headless_client() {
    let (session, _) = connect("file-disabled");
    wait(5, || session.status().state == State::Closed);
    assert!(session.take_file_offer().is_none());
    assert!(session.file_progress().is_none());
}

#[test]
fn lanes_wait_for_first_welcome_switch_on_spare_media_and_drop_partial_old_frame() {
    let (session, directory) = lane_session("switch");
    wait(5, || directory.join("start-1").exists());
    thread::sleep(Duration::from_millis(200));
    assert!(
        !directory.join("start-2").exists(),
        "spare started before the first WELCOME"
    );
    std::fs::write(directory.join("allow-first"), "").unwrap();
    wait(5, || {
        session.lanes().connected.len() == 2 && session.lanes().active == Some(1)
    });
    assert_eq!(session.status().media_frames, 2);
    std::fs::write(directory.join("switch"), "").unwrap();
    wait(5, || {
        session.lanes().active == Some(2) && directory.join("ack-2").exists()
    });
    assert_eq!(session.lanes().switches, 1);
    assert_eq!(session.status().media_frames, 3);
    session
        .frame(|f| assert_eq!(&f.bgra[..4], &[0, 255, 0, 255]))
        .unwrap();
    let old = std::fs::read_to_string(directory.join("start-1")).unwrap();
    wait(3, || {
        !std::path::Path::new(&format!("/proc/{old}")).exists()
    });
    session.close();
}

#[test]
fn lanes_retry_a_failed_login_with_backoff_and_reset_failure_count_on_welcome() {
    let (session, directory) = lane_session("fail");
    wait(5, || session.lanes().failures == 1);
    assert_eq!(session.status().state, State::Attached);
    thread::sleep(Duration::from_millis(200));
    assert!(
        !directory.join("start-2").exists(),
        "failed login retried without backoff"
    );
    wait(8, || session.lanes().connected.len() == 2);
    assert_eq!(session.lanes().failures, 0);
    // The failed login doesn't count: the app keeps answers only for these.
    assert_eq!(session.lanes().logins, 2);
    session.close();
}

#[test]
fn lanes_close_interrupts_a_login_without_welcome() {
    let (session, directory) = lane_session("silent");
    wait(5, || directory.join("start-1").exists());
    let pid = std::fs::read_to_string(directory.join("start-1")).unwrap();
    let start = Instant::now();
    session.close();
    assert!(start.elapsed() < Duration::from_secs(3));
    wait(3, || {
        !std::path::Path::new(&format!("/proc/{pid}")).exists()
    });
    assert!(session.lanes().connected.is_empty());
}

#[test]
fn lanes_lane_closed_stops_the_lane_before_control_replacements() {
    let (session, directory) = lane_session("closed");
    wait(5, || directory.join("closed").exists());
    wait(5, || session.lanes().active.is_none() && !session.lanes().connected.contains(&1));
    let old = std::fs::read_to_string(directory.join("start-1")).unwrap();
    wait(3, || !std::path::Path::new(&format!("/proc/{old}")).exists());
    thread::sleep(Duration::from_millis(500));
    // The control replacement (green), not lane 1's late white frame.
    session.frame(|f| assert_eq!(&f.bgra[..4], &[0, 255, 0, 255])).unwrap();
    assert_eq!(session.status().state, State::Attached);
    session.close();
}

#[test]
fn lanes_count_a_switch_when_old_eof_precedes_the_spares_first_frame() {
    let (session, directory) = lane_session("eof");
    wait(5, || {
        directory.join("ack-1").exists() && session.lanes().active.is_none()
    });
    std::fs::write(directory.join("switch"), "").unwrap();
    wait(5, || session.lanes().active == Some(2));
    assert_eq!(session.lanes().switches, 1);
    session.close();
}

#[test]
fn rectangle_observer_latches_first_frame_and_releases_its_slot_on_drop() {
    let (session, _) = connect("observe");
    attached(&session);
    let rect = Rect {
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let white = [255u8; 3]
        .into_iter()
        .fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    let observer = session.watch_rect(rect, Some(white)).unwrap();
    assert!(session.watch_rect(rect, None).is_err());
    let queued = session
        .input_batch_timed(&[Input::Key(45, true), Input::Key(45, false)])
        .unwrap();
    wait(2, || session.status().media_frames == 18);
    let found = observer.result().unwrap().unwrap();
    assert_eq!((found.media_frames, found.hash), (17, white));
    assert!(found.frame_ms >= queued);
    assert_eq!(observer.result().unwrap().unwrap(), found);
    drop(observer);
    let change = session.watch_rect(rect, None).unwrap();
    assert!(change.result().is_none());
    session
        .input_batch(&[Input::Key(45, true), Input::Key(45, false)])
        .unwrap();
    wait(2, || session.status().media_frames == 20);
    assert_eq!(change.result().unwrap().unwrap().media_frames, 19);
    drop(change);
    let closed = session.watch_rect(rect, None).unwrap();
    session.close();
    assert!(closed.result().unwrap().unwrap_err().starts_with("closed:"));
}

#[test]
fn target_bandwidth_override_reaches_the_transport_hello() {
    let mut target = Target::new("custom-rate");
    target.max_bps = 524_288;
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    let session = start(target, Arc::new(|| {})).unwrap();
    attached(&session);
    wait(2, || session.ssh_log().contains("HELLO verified"));
    session
        .frame(|frame| assert_eq!(frame.bgra, data::BGRA))
        .unwrap();
    session.close();
}

#[test]
fn snapshot_preserves_renderer_damage_and_matches_the_frame() {
    let (session, _) = connect("fixture");
    attached(&session);
    let mut last_frame = None;
    for _ in 0..2 {
        session
            .snapshot(|f, frame_ms| {
                assert!(frame_ms > 0.0);
                assert_eq!(*last_frame.get_or_insert(frame_ms), frame_ms);
                assert!(f.dirty.is_some());
                assert_eq!(f.bgra, data::BGRA);
            })
            .unwrap();
    }
    session
        .frame(|f| {
            assert!(f.dirty.is_some());
            assert_eq!(f.bgra, data::BGRA);
        })
        .unwrap();
    session.frame(|f| assert!(f.dirty.is_none())).unwrap();
    session.close();
}

#[test]
fn atomic_input_capacity_rejection_preserves_keys_and_session() {
    let (session, _) = connect("fixture");
    attached(&session);
    let events: Vec<_> = (0..600)
        .flat_map(|_| [Input::Key(45, true), Input::Key(45, false)])
        .collect();
    assert_eq!(
        session.input_batch(&events).unwrap_err(),
        "input queue full"
    );
    thread::sleep(Duration::from_millis(100));
    assert!(!session.ssh_log().contains("COMMAND"));
    session
        .input_batch(&[Input::Key(45, true), Input::ReleaseAll])
        .unwrap();
    wait(2, || session.ssh_log().contains("\"state\":0"));
    assert_eq!(session.status().state, State::Attached);
    session.close();
}

#[test]
fn fake_transport_attaches_acknowledges_and_frees_image_on_explicit_close() {
    let (session, wakes) = connect("fixture");
    attached(&session);
    wait(2, || session.ssh_log().contains("ACK 16"));
    // APPLIED precedes any request to compose or display the image.
    session
        .frame(|f| {
            assert_eq!(f.bgra, data::BGRA);
            assert_eq!(f.media_frames, 16);
        })
        .unwrap();
    assert!(wakes.load(Ordering::Relaxed) > 0);
    assert!(session.ssh_log().contains("HELLO verified"));
    assert_eq!(session.status().bytes_received, data::GOLDEN.len() as u64);
    let start = Instant::now();
    session.close();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(session.status().state, State::Closed);
    assert!(session.frame(|_| ()).is_none());
    assert!(session.refresh().is_err());
    session.close();
}

#[test]
fn no_input_or_ping_before_delayed_welcome() {
    let (session, _) = connect("delayed");
    assert_eq!(session.status().state, State::Connecting);
    assert!(session.pointer_move(1, 1).is_err());
    assert!(session.pointer_button(1, 1, 272, true).is_err());
    assert!(session.key(30, true).is_err());
    assert!(session.release_all().is_err());
    assert!(session.refresh().is_err());
    assert!(session.clipboard_set("hello").is_err());
    assert!(session.clipboard_request().is_err());
    assert!(session.frame(|_| ()).is_none());
    attached(&session);
    wait(2, || {
        session.ssh_log().contains("no messages before WELCOME")
    });
    session.close();
}

#[test]
fn idle_ping_and_clipboard_round_trip() {
    let (session, _) = connect("fixture");
    attached(&session);
    session.clipboard_request().unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(text) = session.clipboard_take() {
            assert_eq!(text, "hello");
            break;
        }
        assert!(Instant::now() < end);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(session.clipboard_take(), None);
    wait(7, || session.ssh_log().contains("PING"));
    assert_eq!(session.status().state, State::Attached);
    session.close();
}

#[test]
fn coordinate_clamping_key_order_release_all_and_invalid_input() {
    let (session, _) = connect("fixture");
    attached(&session);
    assert!(session.pointer_button(0, 0, 271, true).is_err());
    assert!(session.pointer_button(0, 0, 275, true).is_err());
    assert!(session.key(768, true).is_err());
    assert!(session.clipboard_set("a\0b").is_err());
    assert!(session.clipboard_set(&"x".repeat(65536)).is_err());
    assert!(session.clipboard_set(&"é".repeat(32768)).is_err());
    assert!(session.clipboard_set(&"\u{1}".repeat(21845)).is_err());
    assert_eq!(session.status().state, State::Attached);
    session.pointer_move(-50, 1000).unwrap();
    session.pointer_button(i32::MAX, -5, 272, true).unwrap();
    session.key(30, true).unwrap();
    session.key(30, true).unwrap();
    session.key(30, false).unwrap();
    session.key(42, true).unwrap();
    session.pointer_button(1000, 1000, 274, true).unwrap();
    session.release_all().unwrap();
    session.clipboard_set("éhi").unwrap();
    wait(3, || session.ssh_log().contains("éhi"));
    let log = session.ssh_log();
    let events: Vec<serde_json::Value> = log
        .lines()
        .filter_map(|l| l.strip_prefix("COMMAND "))
        .map(|v| serde_json::from_str(v).unwrap())
        .collect();
    assert_eq!(events.len(), 10, "{log}");
    assert_eq!(
        (events[0]["x"].as_i64(), events[0]["y"].as_i64()),
        (Some(0), Some(199))
    );
    assert_eq!(
        (events[1]["x"].as_i64(), events[1]["y"].as_i64()),
        (Some(319), Some(0))
    );
    assert_eq!(events[2]["key"], 30);
    assert_eq!(events[2]["state"], 1);
    assert_eq!(events[3]["key"], 30);
    assert_eq!(events[3]["state"], 0);
    assert_eq!(events[4]["key"], 42);
    assert_eq!(events[6]["key"], 42);
    assert_eq!(events[6]["state"], 0);
    assert_eq!(events[7]["button"], 272);
    assert_eq!(events[8]["button"], 274);
    assert_eq!(events[7]["state"], 0);
    assert_eq!(events[8]["state"], 0);
    assert!(events.iter().all(|v| v["generation"] == 7));
    session.close();
}

#[test]
fn writer_paces_real_pipe_commands() {
    let (session, _) = connect("fixture");
    attached(&session);
    for _ in 0..201 {
        session.refresh().unwrap();
    }
    wait(5, || {
        session.ssh_log().contains("COMMAND pacing verified")
            || session.status().state == State::Closed
    });
    assert_eq!(
        session.status().state,
        State::Attached,
        "{}",
        session.ssh_log()
    );
    assert!(session.ssh_log().contains("COMMAND pacing verified"));
    session.close();
}

#[test]
fn overflow_closes_instead_of_dropping_key_transitions() {
    let (session, _) = connect("blocked");
    attached(&session);
    let mut failure = None;
    for i in 0..2000 {
        if let Err(error) = session.key(30, i % 2 == 0) {
            failure = Some(error);
            break;
        }
    }
    assert!(failure.unwrap().contains("1024"));
    assert_eq!(session.status().state, State::Closed);
    session.frame(|f| assert_eq!(f.bgra, data::BGRA)).unwrap();
    session.close();
}

#[test]
fn close_interrupts_a_blocked_pipe_writer_within_three_seconds() {
    let (session, _) = connect("blocked");
    attached(&session);
    session.clipboard_set(&"a".repeat(65535)).unwrap();
    thread::sleep(Duration::from_millis(50));
    let start = Instant::now();
    session.close();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(session.status().state, State::Closed);
}

#[test]
fn stderr_is_drained_and_bounded() {
    let (session, _) = connect("stderr");
    attached(&session);
    wait(3, || session.ssh_log().contains("stderr tail marker"));
    let log = session.ssh_log();
    assert!(log.len() <= 8192);
    assert!(!log.contains("HELLO verified"));
    assert_eq!(session.status().state, State::Attached);
    session.close();
}

#[test]
fn revoked_transport_preserves_reason_and_does_not_reconnect() {
    let (session, _) = connect("revoked");
    wait(3, || session.status().state == State::Closed);
    assert_eq!(session.status().reason, "replaced_by_new_login");
    session.frame(|f| assert_eq!(f.bgra, data::BGRA)).unwrap();
    let bytes = session.status().bytes_received;
    thread::sleep(Duration::from_millis(100));
    assert_eq!(session.status().bytes_received, bytes);
    assert!(session.key(30, true).is_err());
    session.close();
    assert_eq!(session.status().reason, "replaced_by_new_login");
}

#[test]
fn every_malformed_case_closes_with_a_reason() {
    for case in data::bad_cases() {
        let (session, _) = connect(&format!("bad-{}", case.name));
        wait(3, || session.status().state == State::Closed);
        assert!(!session.status().reason.is_empty(), "{}", case.name);
        assert_eq!(
            session.status().media_frames,
            if case.prefix.is_empty() { 16 } else { 17 },
            "{}",
            case.name
        );
        if case.prefix.is_empty() {
            session
                .frame(|f| assert_eq!(f.bgra, data::BGRA, "{}", case.name))
                .unwrap();
        }
        session.close();
    }
}

#[test]
fn truncated_stream_closes_without_applying_partial_frame() {
    for _ in 0..32 {
        let (session, _) = connect("truncated");
        wait(3, || session.status().state == State::Closed);
        assert_eq!(session.status().media_frames, 15);
        assert!(
            session.status().reason.contains("truncated"),
            "{}",
            session.status().reason
        );
        session.close();
    }
}

#[test]
fn missing_welcome_times_out_without_sending_other_messages() {
    let (session, _) = connect("silent");
    wait(33, || session.status().state == State::Closed);
    assert!(
        session.status().reason.contains("WELCOME timeout"),
        "{}",
        session.status().reason
    );
    assert!(session.ssh_log().contains("HELLO verified"));
    session.close();
}

#[test]
fn eof_without_revoked_is_authoritative_and_preserves_image() {
    let (session, _) = connect("eof");
    wait(3, || session.status().state == State::Closed);
    assert!(session.status().reason.starts_with("transport"));
    assert_eq!(session.status().media_frames, 16);
    session
        .frame(|frame| assert_eq!(frame.bgra, data::BGRA))
        .unwrap();
    session.close();
}

#[test]
fn close_while_connecting_drops_stdin_and_joins_workers() {
    let (session, _) = connect("silent");
    wait(2, || session.ssh_log().contains("HELLO verified"));
    let start = Instant::now();
    session.close();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(session.status().state, State::Closed);
    assert_eq!(session.status().media_frames, 0);
}

#[test]
fn clipboard_requests_wait_for_reply_or_three_seconds() {
    let (session, _) = connect("clipboard-delayed");
    attached(&session);
    for _ in 0..2 {
        session.clipboard_request().unwrap();
        for _ in 0..10 {
            assert_eq!(
                session.clipboard_request().unwrap_err(),
                "clipboard_get already pending"
            );
        }
        let mut text = None;
        let end = Instant::now() + Duration::from_secs(2);
        while text.is_none() {
            text = session.clipboard_take();
            assert!(Instant::now() < end);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(text.as_deref(), Some("hello"));
    }
    session.close();
    let (session, _) = connect("clipboard-timeout");
    attached(&session);
    session.clipboard_request().unwrap();
    wait(2, || session.ssh_log().contains("clipboard_get"));
    thread::sleep(Duration::from_millis(200));
    assert!(session.clipboard_request().is_err());
    thread::sleep(Duration::from_secs(3));
    session.clipboard_request().unwrap();
    wait(2, || {
        session.ssh_log().matches("clipboard_get").count() == 2
    });
    assert_eq!(session.status().state, State::Attached);
    session.close();
}

#[cfg(unix)]
fn wrapper(name: &str, script: &str) -> std::path::PathBuf {
    // A concurrent fork must not inherit a still-writable script descriptor.
    let _guard = SPAWN.lock().unwrap();
    use std::os::unix::fs::PermissionsExt;
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tmp");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("r2-{name}-{}.sh", std::process::id()));
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[test]
#[cfg(unix)]
fn stdout_eof_waits_for_the_actual_transport_exit_status() {
    let path = wrapper("exit-status", "exec 1>&-\nsleep 0.2\nexit 23");
    let mut target = Target::new("unused");
    target.ssh_program = path.clone();
    let session = start(target, Arc::new(|| {})).unwrap();
    wait(3, || session.status().state == State::Closed);
    assert!(
        session.status().reason.contains("exit status: 23"),
        "{}",
        session.status().reason
    );
    session.close();
    std::fs::remove_file(path).unwrap();
}

#[test]
#[cfg(unix)]
fn close_does_not_join_orphaned_pipe_writers_or_wake_after_close() {
    let fake = env!("CARGO_BIN_EXE_rdcore-fake-ssh").replace('\'', "'\\''");
    let path = wrapper("orphan-pipes", &format!("(sleep 1; echo orphan-stdout; echo orphan-stderr >&2; exec sleep 19) &\necho ORPHAN_PID=$! >&2\nexec '{fake}' \"$@\""));
    let mut target = Target::new("fixture");
    target.ssh_program = path.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let session = start(
        target,
        Arc::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        }),
    )
    .unwrap();
    attached(&session);
    wait(2, || session.ssh_log().contains("ORPHAN_PID="));
    let pid: u32 = session
        .ssh_log()
        .lines()
        .find_map(|line| line.strip_prefix("ORPHAN_PID="))
        .unwrap()
        .parse()
        .unwrap();
    let start = Instant::now();
    session.close();
    let elapsed = start.elapsed();
    let before = calls.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(1200));
    let after = calls.load(Ordering::Relaxed);
    // The shell has exec'd its last sleep; terminate only this test's child.
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status();
    std::fs::remove_file(path).unwrap();
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
    assert_eq!(before, after);
}

#[test]
#[cfg(unix)]
fn close_returns_with_the_literal_twenty_second_orphan_wrapper() {
    let fake = env!("CARGO_BIN_EXE_rdcore-fake-ssh").replace('\'', "'\\''");
    let path = wrapper(
        "literal-orphan",
        &format!("(sleep 20) &\necho ORPHAN_PID=$! >&2\nexec '{fake}' \"$@\""),
    );
    let mut target = Target::new("fixture");
    target.ssh_program = path.clone();
    let session = start(target, Arc::new(|| {})).unwrap();
    attached(&session);
    wait(2, || session.ssh_log().contains("ORPHAN_PID="));
    let pid: u32 = session
        .ssh_log()
        .lines()
        .find_map(|line| line.strip_prefix("ORPHAN_PID="))
        .unwrap()
        .parse()
        .unwrap();
    let start = Instant::now();
    session.close();
    let elapsed = start.elapsed();
    let _ = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
    std::fs::remove_file(path).unwrap();
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}

#[test]
fn wheel_is_negotiated_bounded_and_preserves_smooth_deltas() {
    let (old, _) = connect("fixture");
    attached(&old);
    assert_eq!(old.wheel(0, 0, 0, 120).unwrap_err(), "host lacks wheel-v1");
    assert_eq!(old.status().state, State::Attached);
    old.close();

    let mut target = Target::new("extensions-de");
    target.keyboard.layout = "de".into();
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    let session = start(target, Arc::new(|| {})).unwrap();
    attached(&session);
    assert_eq!(
        session.wheel(0, 0, 0, 12001).unwrap_err(),
        "invalid wheel delta"
    );
    assert_eq!(
        session.wheel(0, 0, -12001, 0).unwrap_err(),
        "invalid wheel delta"
    );
    session.wheel(-5, 500, 17, -120).unwrap();
    wait(2, || session.ssh_log().contains("COMMAND"));
    let log = session.ssh_log();
    let value: serde_json::Value = serde_json::from_str(
        log.lines()
            .find_map(|l| l.strip_prefix("COMMAND "))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        value,
        serde_json::json!({"op":"pointer","kind":"axis","x":0,"y":199,"dx":17,"dy":-120,"generation":7})
    );
    session.close();
}

#[test]
fn desktop_size_is_negotiated_and_desktop_resizes_the_frame() {
    let size = |width, height| rdcore::DesktopSize {
        width,
        height,
        scale: 1,
    };
    let (old, _) = connect("fixture");
    attached(&old);
    assert!(!old.status().resize);
    assert_eq!(
        old.desktop_size(size(640, 480)).unwrap_err(),
        "host lacks resize-v1"
    );
    old.close();

    let mut target = Target::new("resize");
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    target.desktop_size = Some(size(640, 480));
    let session = start(target, Arc::new(|| {})).unwrap();
    attached(&session);
    let status = session.status();
    assert!(status.resize);
    assert_eq!((status.width, status.height), (640, 480));
    wait(2, || {
        session.ssh_log().contains("HELLO desktop_size 640 480")
    });
    assert_eq!(
        session.desktop_size(size(641, 480)).unwrap_err(),
        "invalid desktop size"
    );
    session.desktop_size(size(1000, 700)).unwrap();
    wait(3, || session.status().width == 1000);
    assert_eq!(session.status().height, 700);
    assert_eq!(session.status().state, State::Attached);
    session
        .frame(|frame| {
            assert_eq!((frame.width, frame.height, frame.stride), (1000, 700, 4000));
            // The first window; the wallpaper follows the size.
            for row in 0..96 {
                assert_eq!(
                    frame.bgra[row * 4000..][..512],
                    data::BGRA[row * 1280..][..512]
                );
            }
        })
        .unwrap();
    session.close();
}

#[test]
fn repeated_keys_require_negotiation_and_keep_press_repeat_release_order() {
    for (mode, expected) in [
        ("fixture", vec![1, 0, 1, 0]),
        ("extensions", vec![1, 2, 0, 1, 2, 0]),
    ] {
        let (session, _) = connect(mode);
        attached(&session);
        session.key(30, true).unwrap();
        session.key(30, true).unwrap();
        session.key(30, false).unwrap();
        session
            .input_batch(&[
                Input::Key(42, true),
                Input::Key(42, true),
                Input::ReleaseAll,
            ])
            .unwrap();
        wait(3, || {
            session
                .ssh_log()
                .lines()
                .filter_map(|l| l.strip_prefix("COMMAND "))
                .filter(|s| serde_json::from_str::<serde_json::Value>(s).is_ok())
                .count()
                == expected.len()
        });
        let commands: Vec<serde_json::Value> = session
            .ssh_log()
            .lines()
            .filter_map(|l| {
                l.strip_prefix("COMMAND ")
                    .map(|s| serde_json::from_str(s).unwrap())
            })
            .collect();
        assert_eq!(
            commands
                .iter()
                .map(|c| c["state"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            expected,
            "{commands:?}"
        );
        session.close();
    }
}

#[test]
fn ime_fields_come_from_the_host_and_text_needs_ime_v1() {
    let (old, _) = connect("fixture");
    attached(&old);
    assert_eq!(old.text("中文").unwrap_err(), "host lacks ime-v1");
    old.close();

    let (session, _) = connect("ime");
    attached(&session);
    assert_eq!(session.field(), None);
    // F1: the fake focuses a text field in window 3, at (240, 120).
    session.key(59, true).unwrap();
    wait(3, || session.field().is_some());
    let field = Field { rect: (245, 126, 2, 16), purpose: Purpose::Text };
    assert_eq!(session.field(), Some(field));
    for bad in ["", "a\nb", "\u{7f}", &"x".repeat(1025)] {
        assert_eq!(session.text(bad).unwrap_err(), "invalid text");
    }
    session.text("中文").unwrap();
    session.key(61, true).unwrap();
    wait(3, || session.field().is_none());
    // The input method took this press, so its release stays local.
    session.key(30, false).unwrap();
    session.key(59, false).unwrap();
    wait(3, || session.ssh_log().matches("COMMAND ").count() == 4);
    let commands: Vec<serde_json::Value> = session
        .ssh_log()
        .lines()
        .filter_map(|l| l.strip_prefix("COMMAND ").map(|s| serde_json::from_str(s).unwrap()))
        .map(|mut c: serde_json::Value| {
            c.as_object_mut().unwrap().remove("generation");
            c
        })
        .collect();
    assert_eq!(
        commands,
        [
            serde_json::json!({"op":"key","key":59,"state":1}),
            serde_json::json!({"op":"text","text":"中文"}),
            serde_json::json!({"op":"key","key":61,"state":1}),
            serde_json::json!({"op":"key","key":59,"state":0}),
        ]
    );
    session.close();
}

#[test]
fn cursors_come_from_the_host_with_each_image_once() {
    let (old, _) = connect("fixture");
    attached(&old);
    assert!(old.cursor(0).is_none());
    old.close();

    let (session, _) = connect("cursor");
    attached(&session);
    wait(3, || session.cursor(0).is_some_and(|c| c.0 == 3));
    let (revision, cursor, rgba) = session.cursor(0).unwrap();
    assert_eq!(cursor, Cursor::Image { hash: "1".repeat(64), w: 1, h: 1, hot_x: 0, hot_y: 0 });
    assert_eq!(rgba, Some(vec![1, 2, 3, 4]));
    assert!(session.cursor(revision).is_none());
    session.close();
}

#[test]
fn invalid_keymap_fails_before_spawn() {
    for value in ["../us", "us\0", "us\n", ""] {
        let mut target = Target::new("fixture");
        target.keyboard.layout = value.into();
        target.ssh_program = "missing-program-must-not-be-run".into();
        let err = start(target, Arc::new(|| {})).err().unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}

#[test]
fn wake_may_drop_the_last_session_handle_on_a_core_thread() {
    type Slot = std::sync::Mutex<Option<Arc<Session>>>;
    let slot: Arc<Slot> = Arc::default();
    let dropped = Arc::new(AtomicUsize::new(0));
    let (held, count) = (slot.clone(), dropped.clone());
    let mut target = Target::new("fixture");
    target.ssh_program = env!("CARGO_BIN_EXE_rdcore-fake-ssh").into();
    let session = Arc::new(
        start(
            target,
            Arc::new(move || {
                // Release the slot's lock first: dropping the session wakes once more.
                let last = held.lock().unwrap().take();
                if last.is_some() {
                    drop(last);
                    count.fetch_add(1, Ordering::SeqCst);
                }
            }),
        )
        .unwrap(),
    );
    attached(&session);
    let weak = Arc::downgrade(&session);
    *slot.lock().unwrap() = Some(session);
    // The clipboard reply makes the reader wake and drop the last handle.
    weak.upgrade().unwrap().clipboard_request().unwrap();
    wait(5, || {
        dropped.load(Ordering::SeqCst) == 1 && weak.upgrade().is_none()
    });
}
