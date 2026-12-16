// SPDX-License-Identifier: Apache-2.0
//! Independent fake SSH processes for lane ordering, retry and shutdown tests.
use super::data;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};

const FIXTURE_ID: &str = "0123456789abcdef0123456789abcdef";

fn wait(path: &Path) {
    let until = Instant::now() + Duration::from_secs(20);
    while !path.exists() {
        assert!(Instant::now() < until, "missing {}", path.display());
        thread::sleep(Duration::from_millis(5));
    }
}

fn send(bytes: &[u8]) {
    io::stdout().write_all(bytes).unwrap();
    io::stdout().flush().unwrap();
}

fn tile(seq: u32, color: u8) -> Vec<u8> {
    let mut bytes = data::tile(1, 1, 0, 0, 64, 32, 0, &[color; 2048]);
    bytes[8..12].copy_from_slice(&seq.to_be_bytes());
    bytes
}

pub fn run(mode: &str, hello: &Value) -> bool {
    let Some((case, directory)) = mode
        .split_once(':')
        .filter(|(m, _)| m.starts_with("lanes-"))
    else {
        return false;
    };
    let directory = Path::new(directory);
    if hello["action"] == "attach" {
        let welcome = data::welcome();
        let mut value: Value = serde_json::from_slice(&welcome[16..]).unwrap();
        value["extensions"] = json!(["lanes-v1"]);
        value["lane_token"] = json!(FIXTURE_ID);
        send(&data::frame(2, 0, value.to_string().as_bytes()));
        send(&data::scene(1, 1, &[(1, 1, 0, 0, 64, 32, 0)]));
        if case == "lanes-closed" {
            // Once lane 1's tile is applied: LANE, then a replacement on control.
            let directory = directory.to_path_buf();
            thread::spawn(move || {
                wait(&directory.join("ack-1"));
                send(&data::frame(20, 0, br#"{"closed":1}"#));
                send(&tile(2, 0x1c));
                fs::write(directory.join("closed"), "").unwrap();
            });
        }
        let mut input = io::stdin();
        while let Ok((kind, seq, payload)) = super::read_frame(&mut input) {
            if kind == 4 {
                let lane = payload["lane"].as_u64().unwrap_or(0);
                fs::write(directory.join(format!("ack-{lane}")), seq.to_string()).unwrap();
            } else if kind == 8 {
                send(&data::frame(9, seq, br#"{"generation":7}"#));
            }
        }
        return true;
    }
    assert_eq!(
        hello,
        &json!({"version":1,"action":"lane","token":FIXTURE_ID})
    );
    let number = (1..100)
        .find(|n| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(directory.join(format!("start-{n}")))
                .map(|mut f| write!(f, "{}", std::process::id()).unwrap())
                .is_ok()
        })
        .unwrap();
    if case == "lanes-fail" && number == 1 {
        return true;
    }
    if number == 1 && matches!(case, "lanes-switch" | "lanes-silent") {
        wait(&directory.join("allow-first"));
    }
    send(&data::frame(
        2,
        0,
        json!({"generation":7,"lane":number}).to_string().as_bytes(),
    ));
    if case == "lanes-closed" && number == 1 {
        send(&tile(1, 0xe0));
        // A late frame of the closed lane, which must not apply.
        wait(&directory.join("closed"));
        thread::sleep(Duration::from_millis(300));
        let _ = io::stdout().write_all(&tile(2, 0xff));
        let _ = io::stdout().flush();
    }
    if matches!(case, "lanes-switch" | "lanes-eof") {
        if number == 1 {
            send(&tile(1, 0xe0));
            if case == "lanes-eof" {
                return true;
            }
            send(&tile(2, 0xff)[..9]);
        } else if number == 2 {
            wait(&directory.join("switch"));
            send(&tile(1, 0x1c));
        }
    }
    let mut byte = [0];
    while io::stdin().read(&mut byte).unwrap() != 0 {}
    true
}
