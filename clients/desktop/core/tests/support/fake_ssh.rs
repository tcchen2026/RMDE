// SPDX-License-Identifier: Apache-2.0
#![forbid(unsafe_code)]
#[allow(dead_code)]
mod data;
mod lanes;
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn read_frame(input: &mut impl Read) -> io::Result<(u8, u32, Value)> {
    let mut header = [0; 16];
    input.read_exact(&mut header)?;
    assert_eq!(&header[..5], b"RDH1\x01");
    assert_eq!(&header[6..8], &[0, 0]);
    let size = u32::from_be_bytes(header[12..16].try_into().unwrap()) as usize;
    assert!(size <= 131072);
    let mut payload = vec![0; size];
    input.read_exact(&mut payload)?;
    Ok((
        header[5],
        u32::from_be_bytes(header[8..12].try_into().unwrap()),
        serde_json::from_slice(&payload)?,
    ))
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let marker = args.iter().position(|a| a == "--").unwrap();
    let mode = &args[marker + 1];
    if mode == "alice@demo.example.org" {
        assert!(args.windows(2).any(|a| a == ["-p", "2222"]));
    }
    assert!(args.windows(2).any(|a| a == ["-S", "none"]));
    let mut input = io::stdin();
    let (kind, seq, mut hello) = read_frame(&mut input).unwrap();
    assert_eq!((kind, seq), (1, 0));
    if matches!(mode.as_str(), "install-test" | "update-test" | "install-arm64") {
        let command = &args[marker + 2];
        assert!(command.contains(".rmde"));
        let (request, arch) = match mode.as_str() {
            "install-test" => ("RMI1", "x64"),
            "install-arm64" => ("RMI1", "arm64"),
            _ => ("RMU1", "armv6"),
        };
        let (_, metadata) = command.rsplit_once("' rmde ").unwrap();
        let fields: Vec<_> = metadata.split_whitespace().skip(1).collect();
        assert_eq!(fields.len(), 12);
        let size: usize = fields.chunks_exact(4).find(|f| f[0] == arch).unwrap()[1].parse().unwrap();
        writeln!(io::stdout(), "{request}{arch}").unwrap();
        io::stdout().flush().unwrap();
        let mut consent = [0];
        if input.read(&mut consent).unwrap_or(0) == 0 {
            return;
        }
        assert_eq!(consent, [b'+']);
        let mut gzip = vec![0; size];
        input.read_exact(&mut gzip).unwrap();
        assert!(gzip.starts_with(&[0x1f, 0x8b, 0x08]));
        assert_eq!(read_frame(&mut input).unwrap(), (kind, seq, hello.clone()));
    }
    if mode == "newer" {
        io::stdout().write_all(b"RMV1arm64\nrmde-server 10.0.0 (test) build 1 protocol 1\n").unwrap();
        io::stdout().flush().unwrap();
        let mut choice = [0];
        if input.read(&mut choice).unwrap_or(0) == 0 { return }
        assert_eq!(choice, [b'=']);
        assert_eq!(read_frame(&mut input).unwrap(), (kind, seq, hello.clone()));
    }
    if mode == "inactive" || mode == "logoff" {
        let challenge = json!({"takeover":4, "attached":false});
        io::stdout().write_all(&data::frame(6, 0, challenge.to_string().as_bytes())).unwrap();
        io::stdout().flush().unwrap();
        let Ok(response) = read_frame(&mut input) else { return };
        let mut confirmed = hello.clone();
        confirmed["takeover"] = json!(4);
        if mode == "logoff" { confirmed["logout"] = json!(true); }
        assert_eq!(response, (kind, seq, confirmed));
        if mode == "logoff" {
            io::stdout().write_all(&data::frame(6, 0, br#"{"logged_out":true}"#)).unwrap();
            io::stdout().flush().unwrap();
            assert_eq!(read_frame(&mut input).unwrap(), (kind, seq, hello.clone()));
        }
    }
    if mode == "occupied" || mode == "occupied-again" {
        for generation in 5..=if mode == "occupied" { 5 } else { 6 } {
            let challenge = json!({"takeover": generation, "attached":true});
            io::stdout().write_all(&data::frame(6, 0, challenge.to_string().as_bytes())).unwrap();
            io::stdout().flush().unwrap();
            let Ok(response) = read_frame(&mut input) else { return };
            let mut confirmed = hello.clone();
            confirmed["takeover"] = json!(generation);
            assert_eq!(response, (kind, seq, confirmed));
        }
    }
    let file_prompt = matches!(mode.as_str(), "file-prompt" | "file-disabled");
    let live = matches!(mode.as_str(), "clipboard-source" | "clipboard-target");
    if live {
        assert!(hello["extensions"].as_array().unwrap().contains(&json!("clipboard-v1")));
    }
    if hello.as_object_mut().unwrap().remove("interactive").is_some() {
        hello["extensions"].as_array_mut().unwrap().retain(|v| v != "files-v1" && v != "clipboard-v1");
    }
    if lanes::run(mode, &hello) {
        return;
    }
    if mode == "alice@glass-test" {
        assert_eq!(hello["extensions"].as_array_mut().unwrap().pop(), Some(json!("glass-v2")));
    }
    let extensions = hello["extensions"].as_array_mut().unwrap();
    let offered = extensions.contains(&json!("vp8-v1"));
    assert_eq!(offered, mode != "alice@vp8-off-test");
    extensions.retain(|v| v != "vp8-v1");
    let size = hello.as_object_mut().unwrap().remove("desktop_size");
    if let Some(size) = &size {
        eprintln!("HELLO desktop_size {} {}", size["width"], size["height"]);
    }
    let profile = if mode.ends_with("@profile-test") {
        assert!(args.last().unwrap().contains("serve-stdio"));
        if args.windows(2).any(|p| p == ["-p", "2222"]) {
            "high"
        } else {
            "medium"
        }
    } else {
        "medium"
    };
    let max_bps = if mode == "custom-rate" {
        524_288
    } else {
        10_000_000
    };
    assert_eq!(
        hello,
        json!({"version":1,"action":"attach","max_bps":max_bps,"profile":profile,
        "credit_bytes":4194304,"render_mode":"windows-v1","window_cache_bytes":201326592,
        "extensions":["wheel-v1","keymap-v1","repeat-v1","resize-v1","pacing-v1","lanes-v1","draw-v1","ime-v1","cursor-v1","shadow-v1","profile-v1"],
        "draw_font":rddraw::STRIKE_SHA256,
        "keyboard":{"layout":if mode == "extensions-de" {"de"} else {"us"},"variant":"","model":"pc105","options":""}})
    );
    eprintln!("fake transport: HELLO verified");
    if mode == "blocked" {
        io::stdout().write_all(data::GOLDEN).unwrap();
        io::stdout().flush().unwrap();
        thread::sleep(Duration::from_secs(60));
        return;
    }
    let (send, recv) = mpsc::channel();
    let reader = thread::spawn(move || {
        while let Ok(frame) = read_frame(&mut input) {
            if send.send(frame).is_err() {
                break;
            }
        }
    });
    if mode == "delayed" {
        assert!(matches!(
            recv.recv_timeout(Duration::from_secs(6)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        eprintln!("fake transport: no messages before WELCOME");
    }
    if mode == "silent" {
        assert!(matches!(
            recv.recv_timeout(Duration::from_secs(35)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        return;
    }
    if mode == "truncated" {
        io::stdout()
            .write_all(&data::GOLDEN[..data::GOLDEN.len() - 1])
            .unwrap();
        return;
    }
    if live || file_prompt || mode == "large"
        || mode.starts_with("extensions")
        || mode == "resize"
        || mode == "ime"
        || mode == "cursor"
        || mode == "faraway"
    {
        let welcome = data::welcome();
        let mut value: Value = serde_json::from_slice(&welcome[16..]).unwrap();
        if file_prompt {
            value["extensions"] = json!(["files-v1"]);
        } else if live {
            value["extensions"] = json!(["clipboard-v1"]);
        } else if mode == "large" {
            value["width"] = 1920.into();
            value["height"] = 1080.into();
        } else if mode == "resize" {
            // As a resize-v1 host: WELCOME gives HELLO's size.
            let size = size.unwrap_or(json!({"width":1920,"height":1080}));
            value["width"] = size["width"].clone();
            value["height"] = size["height"].clone();
            value["extensions"] = json!(["wheel-v1", "keymap-v1", "repeat-v1", "resize-v1"]);
        } else if mode == "ime" {
            value["extensions"] = json!(["wheel-v1", "keymap-v1", "repeat-v1", "ime-v1"]);
        } else if mode == "cursor" {
            value["extensions"] = json!(["wheel-v1", "keymap-v1", "repeat-v1", "cursor-v1"]);
        } else if mode == "faraway" {
            // A host over a non-local link without BBR (B1).
            value["tcp_congestion"] = "cubic".into();
        } else {
            value["extensions"] = json!(["wheel-v1", "keymap-v1", "repeat-v1"]);
        }
        io::stdout()
            .write_all(&data::frame(2, 0, &serde_json::to_vec(&value).unwrap()))
            .unwrap();
        io::stdout()
            .write_all(&data::GOLDEN[welcome.len()..])
            .unwrap();
    } else {
        io::stdout().write_all(data::GOLDEN).unwrap();
    }
    if file_prompt {
        let offer = json!({"generation":7,"op":"download","path":"/requested.txt"});
        io::stdout().write_all(&data::frame(21, 1, offer.to_string().as_bytes())).unwrap();
        io::stdout().flush().unwrap();
    }
    if mode == "cursor" {
        // A shape, then an image twice: its pixels go only the first time.
        let image = json!({"hash":"1".repeat(64),"w":1,"h":1,"hot_x":0,"hot_y":0});
        let mut first = image.clone();
        first["rgba"] = "AQIDBA==".into();
        for cursor in [json!({"shape":"text"}), json!({"image":first}), json!({"image":image})] {
            io::stdout().write_all(&data::frame(14, 0, cursor.to_string().as_bytes())).unwrap();
        }
        io::stdout().flush().unwrap();
    }
    if mode == "eof" {
        return;
    }
    if let Some(name) = mode.strip_prefix("bad-") {
        let case = data::bad_cases()
            .into_iter()
            .find(|c| c.name == name)
            .unwrap();
        io::stdout().write_all(&case.prefix).unwrap();
        io::stdout().write_all(&case.bad).unwrap();
    }
    if mode == "revoked" || mode == "disconnect" {
        let reason = if mode == "revoked" { "replaced_by_new_login" } else { "user_disconnect" };
        let notice = json!({"generation": 7, "reason": reason});
        io::stdout().write_all(&data::frame(7, 0, notice.to_string().as_bytes())).unwrap();
    }
    io::stdout().flush().unwrap();
    if mode == "stderr" {
        for _ in 0..32 {
            io::stderr().write_all(&[b'x'; 4096]).unwrap();
        }
        eprintln!("\nfake transport: stderr tail marker");
    }
    let mut clipboard_version = 0u64;
    let mut last_ack = 0;
    let mut last_sent = 16;
    let mut command_times = Vec::new();
    let start = Instant::now();
    for (kind, seq, payload) in recv {
        assert_eq!(payload["generation"], 7);
        match kind {
            4 => {
                assert!(seq >= last_ack && seq <= last_sent);
                last_ack = seq;
                eprintln!("ACK {seq}");
            }
            8 => {
                eprintln!("PING");
                io::stdout()
                    .write_all(&data::frame(9, 0, br#"{"generation":7}"#))
                    .unwrap();
                io::stdout().flush().unwrap();
            }
            5 => {
                command_times.push(start.elapsed());
                eprintln!("COMMAND {payload}");
                if mode == "observe" && payload["op"] == "key" && payload["state"] == 1 {
                    let mut frames = Vec::new();
                    // Both changes can arrive in one read; the first must stay observable.
                    for value in [255, 0] {
                        let mut frame = data::tile(1, 1, 0, 0, 64, 32, 0, &[value; 2048]);
                        last_sent += 1;
                        frame[8..12].copy_from_slice(&last_sent.to_be_bytes());
                        frames.extend(frame);
                    }
                    io::stdout().write_all(&frames).unwrap();
                    io::stdout().flush().unwrap();
                }
                if mode == "ime" && payload["op"] == "key" && payload["state"] == 1 {
                    // F1, F2 and F3 focus a text field, a password field and nothing.
                    let field = |purpose| json!({"active":true,"window":3,"rect":[5,6,2,16],"purpose":purpose});
                    let ime = match payload["key"].as_u64() {
                        Some(59) => field("text"),
                        Some(60) => field("password"),
                        Some(61) => json!({"active":false}),
                        _ => continue,
                    };
                    io::stdout()
                        .write_all(&data::frame(19, 0, ime.to_string().as_bytes()))
                        .unwrap();
                    io::stdout().flush().unwrap();
                }
                if payload["op"] == "desktop_size" && mode == "resize" {
                    let desktop = json!({"generation":7,"width":payload["width"],
                        "height":payload["height"],"scale":1});
                    io::stdout()
                        .write_all(&data::frame(17, 0, desktop.to_string().as_bytes()))
                        .unwrap();
                    io::stdout().flush().unwrap();
                }
                if live && payload["op"] == "clipboard_offer" {
                    clipboard_version = payload["version"].as_u64().unwrap();
                    assert!(payload.get("text").is_none());
                }
                if live && payload["op"] == "key" && payload["state"] == 1 {
                    let mut value = json!({"generation":7, "version":clipboard_version});
                    let seq = match payload["key"].as_u64().unwrap() {
                        59 => { value["text"] = json!("hello"); 1 }
                        60 => 2,
                        _ => continue,
                    };
                    io::stdout().write_all(&data::frame(10, seq, value.to_string().as_bytes())).unwrap();
                    io::stdout().flush().unwrap();
                }
                if payload["op"] == "clipboard_get" {
                    if mode == "clipboard-timeout" {
                        continue;
                    }
                    if mode == "clipboard-delayed" {
                        thread::sleep(Duration::from_millis(200));
                    }
                    io::stdout()
                        .write_all(&data::frame(
                            10,
                            0,
                            br#"{"generation":7,"id":1,"offset":0,"total":5,"b64":"aGVsbG8="}"#,
                        ))
                        .unwrap();
                    io::stdout().flush().unwrap();
                }
                if command_times.len() == 201 {
                    assert!(command_times[200] - command_times[0] >= Duration::from_millis(990));
                    eprintln!("fake transport: COMMAND pacing verified");
                }
            }
            _ => panic!("unexpected client message {kind}"),
        }
    }
    reader.join().unwrap();
}
