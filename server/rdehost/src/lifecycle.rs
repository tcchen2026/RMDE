// SPDX-License-Identifier: Apache-2.0
use crate::config::Config;
use rdproto::wire;
use serde_json::{json, Value};
use std::{
    ffi::{CStr, OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::{
        fd::AsFd,
        unix::{
            ffi::OsStringExt,
            fs::{MetadataExt, OpenOptionsExt},
            net::UnixStream,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn label(text: &str, limit: usize) -> &str {
    // JSON escaping must not multiply a bounded label into an oversized reply.
    let mut bytes = 0;
    for (index, ch) in text.char_indices() {
        bytes += match ch {
            '"' | '\\' | '\u{8}' | '\t' | '\n' | '\u{c}' | '\r' => 2,
            '\u{0}'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if bytes > limit {
            return &text[..index];
        }
    }
    text
}

pub struct Identity {
    pub uid: u32,
    pub name: OsString,
    pub home: PathBuf,
    /// The login shell, for the built-in terminal.
    pub shell: PathBuf,
}
impl Identity {
    pub fn current() -> Result<Self> {
        let uid = rustix::process::getuid().as_raw();
        if uid != rustix::process::geteuid().as_raw() {
            return Err("setuid invocation is not supported".into());
        }
        let mut size = 16384;
        loop {
            let mut buffer = vec![0u8; size];
            let mut record = MaybeUninit::<libc::passwd>::uninit();
            let mut found = std::ptr::null_mut();
            // getpwuid_r owns no returned storage; copy strings before dropping buffer.
            let rc = unsafe {
                libc::getpwuid_r(
                    uid,
                    record.as_mut_ptr(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                    &mut found,
                )
            };
            if rc == libc::ERANGE && size < 1024 * 1024 {
                size *= 2;
                continue;
            }
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc).into());
            }
            if found.is_null() {
                return Err("real UID has no passwd entry".into());
            }
            let record = unsafe { record.assume_init() };
            let name = unsafe { CStr::from_ptr(record.pw_name) }
                .to_bytes()
                .to_vec();
            let home = unsafe { CStr::from_ptr(record.pw_dir) }.to_bytes().to_vec();
            let shell = match record.pw_shell.is_null() {
                true => vec![],
                false => unsafe { CStr::from_ptr(record.pw_shell) }.to_bytes().to_vec(),
            };
            return Ok(Self {
                uid,
                name: OsString::from_vec(name),
                home: PathBuf::from(OsString::from_vec(home)),
                shell: PathBuf::from(OsString::from_vec(if shell.is_empty() {
                    b"/bin/sh".to_vec()
                } else {
                    shell
                })),
            });
        }
    }
}

#[derive(Clone)]
pub struct Options {
    pub command: String,
    pub runtime: PathBuf,
    pub config: Option<PathBuf>,
    pub isolated: bool,
    /// `launch`'s app: an argv, or `builtin:<name> [path]`.
    pub argv: Vec<String>,
}
impl Options {
    pub fn parse(args: impl IntoIterator<Item = OsString>, user: &Identity) -> Result<Self> {
        let mut args = args.into_iter();
        let command = args
            .next()
            .and_then(|s| s.into_string().ok())
            .filter(|s| matches!(s.as_str(), "daemon" | "start" | "serve-stdio" | "status" | "stop" | "--logout" | "launch"))
            .ok_or("expected daemon, start, serve-stdio, status, stop, --logout or launch")?;
        let mut runtime = None;
        let mut config = None;
        let mut argv = vec![];
        while let Some(arg) = args.next() {
            let target = if arg == "--runtime" && argv.is_empty() {
                &mut runtime
            } else if arg == "--config" && argv.is_empty() {
                &mut config
            } else if command == "launch" {
                argv.push(arg.into_string().map_err(|_| "launch arguments must be UTF-8")?);
                continue;
            } else {
                return Err(format!("unknown option: {}", arg.to_string_lossy()).into());
            };
            if target.is_some() {
                return Err("duplicate option".into());
            }
            *target = Some(PathBuf::from(args.next().ok_or("option requires a path")?));
        }
        if config.is_some() && runtime.is_none() {
            return Err("--config requires --runtime".into());
        }
        if command == "launch" && argv.is_empty() {
            return Err("launch needs an app".into());
        }
        let isolated = runtime.is_some();
        let runtime = std::path::absolute(
            runtime.unwrap_or_else(|| PathBuf::from(format!("/tmp/rdehost-{}", user.uid))),
        )?;
        Ok(Self {
            command,
            runtime,
            config,
            isolated,
            argv,
        })
    }
    pub fn config(&self, user: &Identity) -> Result<Config> {
        let config = Config::load(
            self.config
                .as_deref()
                .unwrap_or(&user.home.join(".config/rdehost/session.json")),
            user.uid,
        )?;
        if config.test_pixel_budget.is_some() && (!self.isolated || self.config.is_none()) {
            return Err("test pixel budget requires --runtime and --config".into());
        }
        Ok(config)
    }
    pub fn child_args(&self, command: &mut Command) {
        if self.isolated {
            command.arg("--runtime").arg(&self.runtime);
        }
        if let Some(config) = &self.config {
            command.arg("--config").arg(config);
        }
    }
}

pub fn directory(path: &Path, uid: u32, create: bool) -> Result<()> {
    if create {
        match fs::DirBuilder::new().mode(0o700).create(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.uid() != uid || metadata.mode() & 0o7777 != 0o700 {
        return Err(format!(
            "unsafe runtime directory: {} (requires own UID and mode 0700)",
            path.display()
        )
        .into());
    }
    Ok(())
}
use std::os::unix::fs::DirBuilderExt;

pub fn private_file(path: &Path, append: bool) -> Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .append(append)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::getuid().as_raw()
        || meta.mode() & 0o7777 != 0o600
        || meta.nlink() != 1
    {
        return Err(format!("unsafe file: {}", path.display()).into());
    }
    Ok(file)
}
pub fn lock(runtime: &Path, name: &str) -> Result<File> {
    let file = private_file(&runtime.join(name), false)?;
    rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive)?;
    Ok(file)
}
pub fn atomic_json(runtime: &Path, value: &Value) -> Result<()> {
    let path = runtime.join("session.json.tmp");
    let mut file = private_file(&path, false)?;
    file.set_len(0)?;
    serde_json::to_writer(&mut file, value)?;
    file.write_all(b"\n")?;
    fs::rename(path, runtime.join("session.json"))?;
    Ok(())
}
pub fn peer(stream: &UnixStream) -> Result<()> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)?;
    if credentials.uid.as_raw() != rustix::process::getuid().as_raw() {
        return Err("peer UID mismatch".into());
    }
    Ok(())
}
pub fn connect(options: &Options) -> Result<UnixStream> {
    directory(&options.runtime, rustix::process::getuid().as_raw(), false)?;
    let stream = UnixStream::connect(options.runtime.join("attach.sock"))?;
    peer(&stream)?;
    Ok(stream)
}
/// Version 2 added 'N'. Version 3 requires confirmation before takeover.
pub const HANDOFF: u64 = 3;

pub fn query(options: &Options, action: &str) -> Result<Value> {
    if action == "stop" {
        rust_host(query(options, "status")?)?;
    }
    let mut stream = connect(options)?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut hello = json!({"version":wire::PROTOCOL_VERSION,"action":action});
    if action == "launch" {
        hello["argv"] = json!(options.argv);
    }
    stream.write_all(&wire::message(wire::HELLO, 0, hello)?)?;
    let mut parser = wire::Parser::default();
    let mut buf = [0; 8192];
    loop {
        let n = stream.read(&mut buf)?;
        if n == 0 {
            return Err("session closed before management reply".into());
        }
        let mut bytes = &buf[..n];
        while !bytes.is_empty() {
            if let Some(packet) = parser.feed(&mut bytes)? {
                if packet.kind != wire::REPLY {
                    return Err("unexpected management reply".into());
                }
                return Ok(wire::object(&packet.payload)?);
            }
        }
    }
}
/// No desktop runs: no runtime, no socket, or nobody listening.
pub fn absent(error: &(dyn std::error::Error + 'static)) -> bool {
    error.downcast_ref::<io::Error>().is_some_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
        )
    })
}
/// Stop only the user's existing desktop. The daemon unlinks its socket
/// after shutting down the apps, so a subsequent login can start cleanly.
pub fn logout(options: &Options) -> Result<bool> {
    match query(options, "stop") {
        Ok(_) => {}
        Err(e) if absent(e.as_ref()) => return Ok(false),
        Err(e) => return Err(e),
    }
    wait_for_logout(options)?;
    Ok(true)
}

fn wait_for_logout(options: &Options) -> Result<()> {
    let socket = options.runtime.join("attach.sock");
    let deadline = Instant::now() + Duration::from_secs(12);
    while socket.try_exists()? {
        if Instant::now() >= deadline {
            return Err("Timed out waiting for RMDE to log off.".into());
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    Ok(())
}

/// The flag distinguishes the connection that started a desktop from a
/// login to an existing one, even if it has never had a viewer.
pub fn ensure(options: &Options, user: &Identity) -> Result<(Value, bool)> {
    match query(options, "status") {
        Ok(v) => return Ok((rust_host(v)?, false)),
        Err(e) if absent(e.as_ref()) => {}
        Err(e) => return Err(e),
    }
    directory(&options.runtime, user.uid, true)?;
    let deadline = Instant::now() + Duration::from_secs(8);
    let try_lock = |name| -> Result<Option<File>> {
        match lock(&options.runtime, name) {
            Ok(guard) => Ok(Some(guard)),
            Err(e)
                if e.downcast_ref::<rustix::io::Errno>()
                    == Some(&rustix::io::Errno::WOULDBLOCK) =>
            {
                if Instant::now() >= deadline {
                    return Err(format!("desktop startup timed out waiting for {name}").into());
                }
                std::thread::sleep(Duration::from_millis(40));
                Ok(None)
            }
            Err(e) => Err(e),
        }
    };
    let _startup = loop {
        if let Some(guard) = try_lock("startup.lock")? {
            break guard;
        }
    };
    loop {
        match query(options, "status") {
            Ok(v) => return Ok((rust_host(v)?, false)),
            Err(e) if absent(e.as_ref()) => {}
            Err(e) => return Err(e),
        }
        // Log Off unlinks the socket before the compositor finishes dropping.
        // Probe the owner's lock under startup.lock, then let the child take it.
        if try_lock("daemon.lock")?.is_some() {
            break;
        }
    }
    let log = private_file(&options.runtime.join("daemon.log"), true)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("daemon");
    options.child_args(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .env("HOME", &user.home);
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"SSH_")
            || [
                OsStr::new("LD_PRELOAD"),
                OsStr::new("LD_LIBRARY_PATH"),
                OsStr::new("DISPLAY"),
                OsStr::new("WAYLAND_DISPLAY"),
            ]
            .contains(&key.as_os_str())
        {
            command.env_remove(key);
        }
    }
    // The daemon must survive the per-connection bridge and sshd.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return Err(format!(
                "daemon exited {status}; see {}/daemon.log",
                options.runtime.display()
            )
            .into());
        }
        match query(options, "status") {
            Ok(v) => return Ok((rust_host(v)?, true)),
            Err(e) if absent(e.as_ref()) => {}
            Err(e) => return Err(e),
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    Err("desktop startup timeout".into())
}

fn rust_host(status: Value) -> Result<Value> {
    if status["backend"] != "smithay-shm" {
        return Err("another desktop host owns this runtime".into());
    }
    Ok(status)
}

// Classify sshd's address per bridge, not from the persistent daemon's environment.
fn stdio_handoff_tag(ssh_connection: Option<&str>, desktop: &Value) -> Result<u8> {
    let version = desktop["handoff"].as_u64().unwrap_or(1);
    if version < HANDOFF && desktop["attached"] == true {
        return Err("An older RMDE desktop is in use. Save your work and log off on the other client before connecting.".into());
    }
    if version < 2 {
        return Ok(b'F');
    }
    let client = ssh_connection
        .and_then(|text| text.split_whitespace().next())
        .and_then(|address| address.parse::<std::net::IpAddr>().ok());
    if client.is_some_and(|address| !address.to_canonical().is_loopback()) {
        Ok(b'N')
    } else {
        Ok(b'F')
    }
}

pub fn bridge(options: &Options, user: &Identity) -> Result<()> {
    use rustix::net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
    let stdin = io::stdin();
    let stdout = io::stdout();
    if rustix::termios::isatty(&stdin) || rustix::termios::isatty(&stdout) {
        return Err("binary stream requires ssh -T; no PTY".into());
    }
    let mut restart = false;
    loop {
        let (desktop, fresh) = ensure(options, user)?;
        let tag = stdio_handoff_tag(std::env::var("SSH_CONNECTION").ok().as_deref(), &desktop)?;
        if restart {
            // The old daemon has closed its descriptors. Ask for a clean HELLO.
            stdout.lock().write_all(&wire::message(wire::REPLY, 0, json!({"logged_out":true}))?)?;
            stdout.lock().flush()?;
        }
        let mut stream = connect(options)?;
        let tag = [if fresh { tag.to_ascii_lowercase() } else { tag }];
        let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut ancillary = SendAncillaryBuffer::new(&mut storage);
        let descriptors = [stdin.as_fd(), stdout.as_fd()];
        assert!(ancillary.push(SendAncillaryMessage::ScmRights(&descriptors)));
        let n = sendmsg(
            &stream,
            &[io::IoSlice::new(&tag)],
            &mut ancillary,
            SendFlags::NOSIGNAL,
        )?;
        if n != 1 {
            return Err("could not hand off stdio".into());
        }
        // Only the bridge that requested a confirmed logoff stays connected.
        let mut done = [0; 1];
        if stream.read(&mut done)? == 0 {
            return Ok(());
        }
        if done != [b'R'] {
            return Err("unexpected desktop response".into());
        }
        wait_for_logout(options)?;
        restart = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_cannot_bypass_confirmation_after_a_server_update() {
        for old in [json!({"attached":true}), json!({"attached":true,"handoff":2})] {
            assert!(stdio_handoff_tag(None, &old).is_err());
        }
        for current in [json!({"attached":false,"handoff":2}), json!({"attached":true,"handoff":HANDOFF})] {
            assert!(stdio_handoff_tag(None, &current).is_ok());
        }
    }

    #[test]
    fn b1_stdio_handoff_classifies_the_ssh_client_address() {
        let current = json!({"handoff": HANDOFF});
        for connection in [
            None,
            Some(""),
            Some("invalid"),
            Some("127.0.0.1 50123 127.0.0.1 22"),
            Some("127.2.3.4 50123 127.0.0.1 22"),
            Some("::1 50123 ::1 22"),
            Some("::ffff:127.0.0.1 50123 ::1 22"),
        ] {
            assert_eq!(stdio_handoff_tag(connection, &current).unwrap(), b'F', "{connection:?}");
        }
        for connection in [
            "192.0.2.4 50123 192.0.2.5 22",
            "2001:db8::4 50123 2001:db8::5 22",
            "::ffff:192.0.2.4 50123 ::1 22",
        ] {
            assert_eq!(stdio_handoff_tag(Some(connection), &current).unwrap(), b'N', "{connection}");
            assert_eq!(stdio_handoff_tag(Some(connection), &json!({})).unwrap(), b'F');
        }
    }
}
