// SPDX-License-Identifier: Apache-2.0
//! Remembers the passwords and passphrases typed during a session, in this
//! process's memory only, so lanes-v1's extra SSH logins don't ask again.
//!
//! ssh runs the askpass helper (this executable) for every prompt. The
//! helper asks this process over a private Unix socket or a user-owned
//! Windows named pipe. If the prompt was answered before, the old answer comes
//! back and no dialog shows; otherwise the helper shows its dialog and
//! hands the answer back. An answer is only kept once a login with it
//! succeeds (`confirm`), so a mistyped password is asked again, not
//! replayed. Each ssh process gets a remembered answer once: if it asks
//! again, the answer failed (a changed password), so it is forgotten and
//! the user is asked, instead of replaying it into an account lockout.
//! Host-key questions are never remembered.
use getrandom::fill;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::{self, BufRead, BufReader, Read, Write};
#[cfg(windows)]
#[path = "secrets_windows.rs"]
mod pipe;
#[cfg(windows)]
use pipe::Pipe as Stream;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener as Listener, UnixStream as Stream};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
#[cfg(any(unix, test))]
use std::time::Duration;

const SOCKET: &str = "RDECLIENT_SECRETS";
const TOKEN: &str = "RDECLIENT_SECRETS_TOKEN";

/// A remembered answer, overwritten when dropped.
struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.iter_mut().for_each(|b| *b = 0);
        std::hint::black_box(&self.0);
    }
}

/// A confirmed answer, and the ssh processes it was given to.
struct Remembered {
    secret: Secret,
    served: HashSet<u32>,
}

#[derive(Default)]
struct Answers {
    /// Typed during a login that hasn't succeeded yet.
    pending: HashMap<String, Secret>,
    remembered: HashMap<String, Remembered>,
}

pub struct Broker {
    #[cfg(unix)]
    directory: PathBuf,
    endpoint: PathBuf,
    token: String,
    answers: Arc<Mutex<Answers>>,
    stopped: Arc<AtomicBool>,
    #[cfg(unix)]
    incoming: Arc<Mutex<Option<Stream>>>,
    #[cfg(windows)]
    incoming: Arc<AtomicBool>,
    #[cfg(windows)]
    wake: Arc<crate::wake::Wake>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Broker {
    /// The endpoint and random token live only for this session.
    pub fn start() -> io::Result<Self> {
        #[cfg(unix)]
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Self::create(
            #[cfg(unix)]
            &base,
        )
    }

    fn create(#[cfg(unix)] base: &Path) -> io::Result<Self> {
        let mut bytes = [0u8; 16];
        fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        #[cfg(unix)]
        let (directory, listener, endpoint) = {
            let directory = base.join(format!("rdeclient-{}-{}", std::process::id(), &token[..8]));
            std::fs::DirBuilder::new().mode(0o700).create(&directory)?;
            let endpoint = directory.join("s");
            let listener = Listener::bind(&endpoint)?;
            std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600))?;
            (directory, listener, endpoint)
        };
        let answers: Arc<Mutex<Answers>> = Arc::default();
        let (expected, shared) = (token.clone(), answers.clone());
        let stopped = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let incoming = Arc::new(Mutex::new(None));
        #[cfg(windows)]
        let incoming = Arc::new(AtomicBool::new(false));
        let (stop, active) = (stopped.clone(), incoming.clone());
        #[cfg(windows)]
        let wake = Arc::new(crate::wake::Wake::new()?);
        #[cfg(windows)]
        let (listener, endpoint) = {
            fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
            let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let endpoint = PathBuf::from(format!(r"\\.\pipe\rdeclient-secrets-{suffix}"));
            (Stream::create(&endpoint, wake.clone())?, endpoint)
        };
        let worker = std::thread::Builder::new()
            .name("rdeclient-secrets".into())
            .spawn(move || {
                #[cfg(unix)]
                for stream in listener.incoming() {
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    *active.lock().unwrap() = stream.try_clone().ok();
                    if !stop.load(Ordering::Acquire) {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = serve(stream, &expected, &shared);
                    }
                    active.lock().unwrap().take();
                }
                #[cfg(windows)]
                while !stop.load(Ordering::Acquire) && listener.accept().is_ok() {
                    active.store(true, Ordering::Release);
                    if !stop.load(Ordering::Acquire) && serve(&listener, &expected, &shared).is_ok()
                    {
                        // Disconnect discards unread output; wait for the helper to read and close.
                        let _ = (&listener).read(&mut [0]);
                    }
                    active.store(false, Ordering::Release);
                    listener.disconnect();
                }
            })?;
        Ok(Self {
            #[cfg(unix)]
            directory,
            endpoint,
            token,
            answers,
            stopped,
            incoming,
            #[cfg(windows)]
            wake,
            worker: Some(worker),
        })
    }

    /// A login succeeded: keep what was typed for it.
    pub fn confirm(&self) {
        let mut answers = self.answers.lock().unwrap();
        let pending = std::mem::take(&mut answers.pending);
        answers
            .remembered
            .extend(pending.into_iter().map(|(prompt, secret)| {
                (
                    prompt,
                    Remembered {
                        secret,
                        served: HashSet::new(),
                    },
                )
            }));
    }

    /// The environment the askpass helper needs to reach this broker.
    pub fn env(&self) -> Vec<(OsString, OsString)> {
        vec![
            (SOCKET.into(), self.endpoint.as_os_str().to_owned()),
            (TOKEN.into(), self.token.clone().into()),
        ]
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        #[cfg(windows)]
        self.wake.notify();
        #[cfg(unix)]
        if let Some(stream) = self.incoming.lock().unwrap().as_ref() {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        #[cfg(unix)]
        let _ = Stream::connect(&self.endpoint);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn password(prompt: &str) -> bool {
    let prompt = prompt.trim_end();
    prompt.ends_with("'s password:") || prompt == "Password:"
}

/// Keep the exact SSH challenge as the broker key. Only the displayed
/// server password prompt gets the public key suggestion.
pub fn prompt_text(prompt: &str) -> String {
    let prompt = prompt.trim_end();
    if password(prompt) {
        format!("{prompt}\n\nFor future connections, add your SSH public key to this account on the server.")
    } else {
        prompt.to_owned()
    }
}

fn reusable(prompt: &str) -> bool {
    let prompt = prompt.trim_end();
    password(prompt) || (prompt.starts_with("Enter passphrase for key '") && prompt.ends_with("':"))
}

fn serve(mut stream: impl Read + Write, token: &str, answers: &Mutex<Answers>) -> io::Result<()> {
    let mut line = String::new();
    BufReader::new((&mut stream).take(64 * 1024)).read_line(&mut line)?;
    let request: Value = serde_json::from_str(&line).map_err(io::Error::other)?;
    let supplied = request["token"].as_str().unwrap_or_default();
    if !crate::control::token_matches(supplied.as_bytes(), token.as_bytes()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let prompt = request["prompt"].as_str().unwrap_or_default().to_owned();
    if !reusable(&prompt) {
        return stream.write_all(b"{}\n");
    }
    let mut answers = answers.lock().unwrap();
    let reply = match request["answer"].as_str() {
        Some(answer) => {
            answers
                .pending
                .insert(prompt, Secret(answer.as_bytes().to_vec()));
            json!({})
        }
        None => {
            let ssh = request["ssh"].as_u64().and_then(|n| u32::try_from(n).ok());
            match (answers.remembered.get_mut(&prompt), ssh) {
                (Some(r), Some(ssh)) => {
                    if r.served.insert(ssh) {
                        json!({"answer": String::from_utf8_lossy(&r.secret.0)})
                    } else {
                        // Asked again by the same ssh: the answer failed.
                        answers.remembered.remove(&prompt);
                        json!({})
                    }
                }
                _ => json!({}),
            }
        }
    };
    drop(answers);
    stream.write_all(format!("{reply}\n").as_bytes())
}

fn request(value: Value) -> Option<Value> {
    let socket = std::env::var_os(SOCKET)?;
    request_at(Path::new(&socket), value)
}

fn request_at(socket: &Path, value: Value) -> Option<Value> {
    let stream = Stream::connect(socket).ok()?;
    #[cfg(unix)]
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    (&stream).write_all(format!("{value}\n").as_bytes()).ok()?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

/// In the askpass helper: the remembered answer to `prompt`, if any.
pub fn recall(prompt: &str) -> Option<String> {
    let token = std::env::var(TOKEN).ok()?;
    // ssh runs the helper, so the parent is the ssh asking.
    let ssh = parent_id()?;
    let reply = request(json!({"token": token, "prompt": prompt, "ssh": ssh}))?;
    reply["answer"].as_str().map(str::to_owned)
}

/// In the askpass helper: remember what the user typed for `prompt`.
pub fn remember(prompt: &str, answer: &str) {
    if let Ok(token) = std::env::var(TOKEN) {
        let _ = request(json!({"token": token, "prompt": prompt, "answer": answer}));
    }
}

#[cfg(unix)]
fn parent_id() -> Option<u32> {
    Some(std::os::unix::process::parent_id())
}

#[cfg(windows)]
fn parent_id() -> Option<u32> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let _owned = OwnedHandle::from_raw_handle(snapshot.0);
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as _,
            ..Default::default()
        };
        Process32FirstW(snapshot, &mut entry).ok()?;
        loop {
            if entry.th32ProcessID == std::process::id() {
                return Some(entry.th32ParentProcessID);
            }
            Process32NextW(snapshot, &mut entry).ok()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_password_prompts_suggest_public_keys() {
        for prompt in ["alice@server's password: ", "Password:"] {
            assert!(prompt_text(prompt).contains("SSH public key"));
        }
        for prompt in [
            "One-time password:",
            "Enter passphrase for key 'id':",
            "Verification code:",
        ] {
            assert_eq!(prompt_text(prompt), prompt);
        }
    }

    #[test]
    #[cfg(unix)]
    fn broker_preserves_a_non_utf8_runtime_path() {
        use std::os::unix::ffi::OsStringExt;
        let mut name = format!("r6-path-{}-", std::process::id()).into_bytes();
        name.push(0xff);
        let base = std::env::temp_dir().join(OsString::from_vec(name));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&base)
            .unwrap();
        let broker = Broker::create(&base).unwrap();
        let environment = broker.env();
        let endpoint = environment
            .iter()
            .find(|(k, _)| k == SOCKET)
            .unwrap()
            .1
            .clone();
        assert_eq!(Path::new(&endpoint), broker.endpoint);
        let prompt = "Password:";
        assert!(request_at(
            Path::new(&endpoint),
            json!({"token":broker.token,"prompt":prompt,"answer":"exact path"})
        )
        .is_some());
        broker.confirm();
        assert_eq!(
            request_at(
                Path::new(&endpoint),
                json!({"token":broker.token,"prompt":prompt,"ssh":1})
            )
            .unwrap()["answer"],
            "exact path"
        );
        drop(broker);
        assert!(!Path::new(&endpoint).exists());
        std::fs::remove_dir(base).unwrap();
    }

    #[test]
    fn answers_are_remembered_per_prompt_and_need_the_token() {
        let broker = Broker::start().unwrap();
        for (k, v) in broker.env() {
            std::env::set_var(k, v);
        }
        let prompt = "bear@localhost's password: ";
        assert_eq!(recall(prompt), None);
        // A typo during a failed login is asked again, not replayed.
        remember(prompt, "typo");
        assert_eq!(recall(prompt), None);
        remember(prompt, "secret");
        broker.confirm();
        assert_eq!(recall(prompt).as_deref(), Some("secret"));
        assert_eq!(recall("other@host's password: "), None);
        // The same ssh asking again means the answer failed: forget it.
        assert_eq!(recall(prompt), None);
        let other = json!({"token": broker.token, "prompt": prompt, "ssh": 1});
        assert!(request(other).is_some_and(|r| r.get("answer").is_none()));
        remember(prompt, "new");
        broker.confirm();
        let other = json!({"token": broker.token, "prompt": prompt, "ssh": 1});
        assert_eq!(request(other).unwrap()["answer"], "new");
        for prompt in [
            "Verification code: ",
            "One-time password: ",
            "Are you sure you want to continue connecting (yes/no)?",
        ] {
            remember(prompt, "123456");
            broker.confirm();
            assert_eq!(recall(prompt), None);
        }
        let phrase = "Enter passphrase for key '/a private key': ";
        remember(phrase, "phrase");
        broker.confirm();
        assert_eq!(recall(phrase).as_deref(), Some("phrase"));
        let reply = request(json!({"token": "wrong", "prompt": prompt}));
        assert!(reply.is_none_or(|r| r.get("answer").is_none()));
        #[cfg(unix)]
        let directory = broker.directory.clone();
        let endpoint = broker.endpoint.clone();
        let answers = Arc::downgrade(&broker.answers);
        drop(broker);
        #[cfg(unix)]
        assert!(!directory.exists());
        assert!(Stream::connect(&endpoint).is_err());
        assert!(
            answers.upgrade().is_none(),
            "broker thread retained the answers"
        );
    }

    #[test]
    fn close_interrupts_an_incomplete_helper_request() {
        let broker = Broker::start().unwrap();
        let client = Stream::connect(&broker.endpoint).unwrap();
        (&client).write_all(b"{").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let active = || {
            #[cfg(unix)]
            return broker.incoming.lock().unwrap().is_some();
            #[cfg(windows)]
            return broker.incoming.load(Ordering::Acquire);
        };
        while !active() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        let started = std::time::Instant::now();
        drop(broker);
        assert!(started.elapsed() < Duration::from_secs(1));
        let mut byte = [0];
        match (&client).read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset => {}
            result => panic!("helper connection remained open: {result:?}"),
        }
    }
}
