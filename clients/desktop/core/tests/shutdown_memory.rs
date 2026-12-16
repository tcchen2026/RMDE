// SPDX-License-Identifier: Apache-2.0
#![cfg(target_os = "linux")]
use rdcore::{Session, State, Target};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

struct Orphans(Vec<(u32, String)>);
fn start_time(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(stat.rsplit_once(") ")?.1.split_whitespace().nth(19)?.into())
}
impl Drop for Orphans {
    fn drop(&mut self) {
        for (pid, started) in &self.0 {
            if start_time(*pid).as_ref() != Some(started) {
                continue;
            }
            let _ = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn rss() -> u64 {
    fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| {
            line.strip_prefix("VmRSS:")
                .map(|s| s.split_whitespace().next().unwrap().parse::<u64>().unwrap() * 1024)
        })
        .unwrap()
}

#[test]
fn three_hundred_closes_with_retained_pipes_reach_an_rss_plateau() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tmp");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("r2-orphan-memory-{}.sh", std::process::id()));
    let fake = env!("CARGO_BIN_EXE_rdcore-fake-ssh").replace('\'', "'\\''");
    fs::write(
        &path,
        format!("#!/bin/sh\n(sleep 20) &\necho ORPHAN_PID=$! >&2\nexec '{fake}' \"$@\"\n"),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let mut orphans = Orphans(vec![]);
    let mut baseline = 0;
    let mut samples = vec![];
    for i in 0..310 {
        let mut target = Target::new("large");
        target.ssh_program = path.clone();
        let session = Session::connect(target, Arc::new(|| {})).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while session.status().media_frames != 16 || !session.ssh_log().contains("ORPHAN_PID=") {
            assert!(Instant::now() < deadline);
            assert_ne!(session.status().state, State::Closed);
            thread::sleep(Duration::from_millis(1));
        }
        let pid = session
            .ssh_log()
            .lines()
            .find_map(|line| line.strip_prefix("ORPHAN_PID="))
            .unwrap()
            .parse()
            .unwrap();
        orphans.0.push((pid, start_time(pid).unwrap()));
        assert_eq!(session.status().width, 1920);
        session
            .frame(|f| assert_eq!(f.bgra.len(), 1920 * 1080 * 4))
            .unwrap();
        let start = Instant::now();
        session.close();
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(session.frame(|_| ()).is_none());
        drop(session);
        if i == 9 {
            baseline = rss();
        }
        if i >= 10 {
            samples.push(rss());
        }
    }
    let peak = *samples.iter().max().unwrap();
    let after_100 = samples[99];
    let after_300 = samples[299];
    eprintln!(
        "300 retained-pipe closes: warm RSS={baseline}, peak RSS={peak}, after 100={after_100}, after 300={after_300}"
    );
    drop(orphans);
    let deadline = Instant::now() + Duration::from_secs(2);
    while fs::read_dir("/proc/self/task").unwrap().count() > 4 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    eprintln!("RSS after orphan cleanup: {}", rss());
    fs::remove_file(path).unwrap();
    // Stacks and allocator arenas may retain pages; 100 leaked canvases exceed 790 MiB.
    assert!(
        peak.saturating_sub(baseline) < 32 * 1024 * 1024,
        "RSS grew by {} bytes",
        peak.saturating_sub(baseline)
    );
    assert!(
        after_300 <= after_100 + 2 * 1024 * 1024,
        "RSS grew by {} bytes between closes 100 and 300",
        after_300.saturating_sub(after_100)
    );
}
