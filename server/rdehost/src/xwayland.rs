// SPDX-License-Identifier: Apache-2.0
use crate::{
    apps::Apps,
    lifecycle::{self, Identity, Result},
};
use smithay::{
    reexports::wayland_server::{backend::DisconnectReason, Client, DisplayHandle},
    xwayland::XWaylandClientData,
};
use std::{
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
        unix::{
            fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::{UnixListener, UnixStream},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

struct Starting {
    pipe: File,
    reply: Vec<u8>,
    wm: UnixStream,
}
struct Instance {
    pid: u32,
    client: Client,
    starting: Option<Starting>,
    startup_deadline: Instant,
    exit: Option<bool>,
    running: bool,
    owners: Vec<u32>,
    failed: bool,
}

pub struct Xwayland {
    sockets: DisplaySockets,
    authority: PathBuf,
    executable: PathBuf,
    instance: Option<Instance>,
    starts: Starts,
}

#[derive(Default)]
struct Starts {
    failures: VecDeque<Instant>,
    retry_at: Option<Instant>,
}
impl Starts {
    fn failed(&mut self, now: Instant) -> bool {
        self.failures
            .retain(|at| now.duration_since(*at) < Duration::from_secs(60));
        self.failures.push_back(now);
        if self.failures.len() < 3 {
            return false;
        }
        while self.failures.len() > 3 {
            self.failures.pop_front();
        }
        self.retry_at = Some(now + Duration::from_secs(30));
        true
    }
    fn tick(&mut self, now: Instant) {
        if self.retry_at.is_some_and(|at| now >= at) {
            self.retry_at = None;
        }
    }
}

impl Xwayland {
    pub fn new(runtime: &Path, executable: PathBuf) -> Result<Self> {
        let sockets = DisplaySockets::reserve()?;
        let authority = sockets.authority(runtime)?;
        Ok(Self {
            sockets,
            authority,
            executable,
            instance: None,
            starts: Starts::default(),
        })
    }
    pub fn environment(&self) -> (String, PathBuf) {
        (format!(":{}", self.sockets.number), self.authority.clone())
    }
    pub fn startup_fd(&self) -> Option<RawFd> {
        self.instance
            .as_ref()?
            .starting
            .as_ref()
            .map(|s| s.pipe.as_raw_fd())
    }
    pub fn deadline(&self) -> Option<Instant> {
        let instance = self.instance.as_ref().filter(|i| !i.failed);
        self.starts
            .retry_at
            .into_iter()
            .chain(instance.filter(|i| !i.running).map(|i| i.startup_deadline))
            .min()
    }
    pub fn listens_on(&self, fd: RawFd) -> bool {
        self.instance.is_none()
            && self.starts.retry_at.is_none()
            && self.sockets.listener.as_raw_fd() == fd
    }
    pub fn fds<'a>(&'a self, wanted: &mut Vec<(BorrowedFd<'a>, calloop::Interest)>) {
        if let Some(instance) = &self.instance {
            if let Some(starting) = &instance.starting {
                wanted.push((starting.pipe.as_fd(), calloop::Interest::READ));
            }
        } else if self.starts.retry_at.is_none() {
            wanted.push((self.sockets.listener.as_fd(), calloop::Interest::READ));
        }
    }
    pub fn start(
        &mut self,
        apps: &mut Apps,
        user: &Identity,
        dh: &DisplayHandle,
        data: Arc<XWaylandClientData>,
    ) -> Result<()> {
        if self.instance.is_some() || self.starts.retry_at.is_some() {
            return Ok(());
        }
        let (wm, wm_child) = UnixStream::pair()?;
        let (wayland, wayland_child) = UnixStream::pair()?;
        let (ready, ready_child) = rustix::pipe::pipe_with(
            rustix::pipe::PipeFlags::CLOEXEC | rustix::pipe::PipeFlags::NONBLOCK,
        )?;
        let mut command = apps.xwayland_command(&self.executable, user)?;
        command
            .args([
                format!(":{}", self.sockets.number),
                "-rootless".into(),
                "-shm".into(),
                "-terminate".into(),
                "-nolisten".into(),
                "tcp".into(),
            ])
            .arg("-auth")
            .arg(&self.authority)
            .arg("-wm")
            .arg(wm_child.as_raw_fd().to_string())
            .arg("-displayfd")
            .arg(ready_child.as_raw_fd().to_string())
            .env("WAYLAND_SOCKET", wayland_child.as_raw_fd().to_string());
        command
            .arg("-listenfd")
            .arg(self.sockets.listener.as_raw_fd().to_string());
        let handoff = [
            wm_child.as_raw_fd(),
            wayland_child.as_raw_fd(),
            ready_child.as_raw_fd(),
            self.sockets.listener.as_raw_fd(),
        ];
        // Only the child's copy loses CLOEXEC; the host keeps every socket private.
        unsafe {
            command.pre_exec(move || {
                for fd in &handoff {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let client = dh.clone().insert_client(wayland, data)?;
        let child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                dh.backend_handle()
                    .kill_client(client.id(), DisconnectReason::ConnectionClosed);
                return Err(error.into());
            }
        };
        let pid = child.id();
        // Apps::reap is the sole waiter, including early startup failures.
        apps.launched.insert(pid);
        apps.note(&format!(
            "Xwayland starting: {pid}, display :{}",
            self.sockets.number
        ));
        self.instance = Some(Instance {
            pid,
            client,
            exit: None,
            running: false,
            owners: vec![],
            failed: false,
            starting: Some(Starting {
                pipe: File::from(ready),
                reply: vec![],
                wm,
            }),
            startup_deadline: Instant::now() + Duration::from_secs(10),
        });
        Ok(())
    }
    // Keep the pipe alive until the caller removes its poll registration.
    pub fn ready(&mut self) -> Result<bool> {
        let Some(starting) = self.instance.as_mut().and_then(|i| i.starting.as_mut()) else {
            return Ok(false);
        };
        let mut bytes = [0; 16];
        match starting.pipe.read(&mut bytes) {
            Ok(0) => return Err("Xwayland closed its startup pipe".into()),
            Ok(n) => starting.reply.extend_from_slice(&bytes[..n]),
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                return Ok(false)
            }
            Err(e) => return Err(e.into()),
        }
        let expected = format!("{}\n", self.sockets.number);
        if !expected.as_bytes().starts_with(&starting.reply) {
            return Err("Xwayland reported an unexpected display".into());
        }
        Ok(starting.reply == expected.as_bytes())
    }
    pub fn take_wm(&mut self) -> Option<(UnixStream, Client)> {
        let instance = self.instance.as_mut()?;
        Some((instance.starting.take()?.wm, instance.client.clone()))
    }
    /// A short-lived X11 probe can close the last connection just after
    /// -displayfd reported readiness. With -terminate the server may then
    /// exit during WM setup. Only SIGCHLD can tell a clean exit from a crash.
    pub fn wm_failed(&mut self, apps: &mut Apps, error: &(dyn std::error::Error + 'static)) {
        use smithay::reexports::x11rb::errors::{ConnectError, ConnectionError, ReplyError, ReplyOrIdError};
        let connection = error.downcast_ref::<ConnectionError>()
            .or_else(|| match error.downcast_ref::<ReplyError>() {
                Some(ReplyError::ConnectionError(e)) => Some(e),
                _ => None,
            })
            .or_else(|| match error.downcast_ref::<ReplyOrIdError>() {
                Some(ReplyOrIdError::ConnectionError(e)) => Some(e),
                _ => None,
            });
        let io = match (connection, error.downcast_ref::<ConnectError>()) {
            (Some(ConnectionError::IoError(e)), _) | (_, Some(ConnectError::IoError(e))) => Some(e),
            _ => error.downcast_ref::<io::Error>(),
        };
        if io.is_some_and(|e| matches!(e.kind(),
            io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset))
        {
            // Keep the startup deadline armed. Never block the compositor.
            apps.note(&format!("Xwayland connection closed during WM setup: {error}"));
        } else {
            self.fail(apps, &error.to_string());
        }
    }
    pub fn started(&mut self) {
        if let Some(instance) = &mut self.instance {
            instance.running = true;
        }
    }
    pub fn exited(&mut self, pid: u32, success: bool) {
        if let Some(i) = self.instance.as_mut().filter(|i| i.pid == pid) {
            i.exit = Some(success);
        }
    }
    pub fn disconnected(&mut self, owners: Vec<u32>) {
        if let Some(i) = &mut self.instance {
            i.owners = owners;
        }
    }
    pub fn check(&mut self, now: Instant) -> Option<&'static str> {
        self.starts.tick(now);
        let i = self.instance.as_ref().filter(|i| !i.failed)?;
        // A clean exit can arrive before the display pipe is dispatched.
        // Still require a valid display reply or report a startup error.
        match i.exit {
            Some(true) if i.starting.is_none() => return None,
            Some(false) => return Some("process exited before startup or with an error"),
            _ => {}
        }
        if !i.running && now >= i.startup_deadline {
            return Some("startup timed out");
        }
        None
    }
    pub fn failed_owners(&mut self) -> Vec<u32> {
        self.instance
            .as_mut()
            .filter(|i| i.failed)
            .map(|i| std::mem::take(&mut i.owners))
            .unwrap_or_default()
    }
    pub fn finish_exit(&mut self, wm_alive: bool) -> Option<Client> {
        if !self.instance.as_ref().is_some_and(|i| i.exit.is_some() && i.starting.is_none()) || wm_alive {
            return None;
        }
        self.instance.take().map(|i| i.client)
    }
    pub fn start_failed(&mut self, apps: &mut Apps) {
        if self.starts.failed(Instant::now()) {
            let message = "Xwayland failed to start three times. Trying again in 30 seconds.";
            apps.notice("error", message, None);
        }
    }
    pub fn fail(&mut self, apps: &mut Apps, reason: &str) {
        let Some(instance) = &mut self.instance else {
            return;
        };
        if std::mem::replace(&mut instance.failed, true) {
            return;
        }
        instance.starting = None;
        apps.note(&format!("Xwayland failed: {reason}"));
        apps.notice(
            "error",
            "Xwayland stopped unexpectedly. Its X11 apps have closed; you can open them again.",
            None,
        );
        let failed_start = !instance.running;
        if instance.exit.is_none() {
            if let Err(error) = apps.stop_child(instance.pid, Instant::now()) {
                apps.note(&format!("Xwayland stop: {error}"));
            }
        }
        if failed_start {
            self.start_failed(apps);
        }
        self.reject_pending(apps, false);
    }
    pub fn reject_pending(&self, apps: &mut Apps, unavailable: bool) {
        let mut seen = std::collections::BTreeSet::new();
        // One readiness turn must not monopolize the desktop under a connection flood.
        for _ in 0..64 {
            let stream = match self.sockets.listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let Ok(peer) = rustix::net::sockopt::socket_peercred(&stream) else {
                continue;
            };
            let pid = peer.pid.as_raw_nonzero().get();
            if peer.uid != rustix::process::getuid() || !seen.insert(pid) {
                continue;
            }
            let name = fs::read_to_string(format!("/proc/{pid}/comm"))
                .unwrap_or_else(|_| "This app".into());
            let name = lifecycle::label(name.trim(), 128);
            let text = if unavailable {
                format!("{name} needs X11 support. Install the xwayland package on this computer.")
            } else {
                format!(
                    "{name} could not start because Xwayland failed. Try opening the app again."
                )
            };
            apps.note(&format!(
                "X11 launch rejected: pid {pid}, uid {}",
                peer.uid.as_raw()
            ));
            apps.notice("error", &text, None);
        }
    }
}

struct OwnedPath {
    path: PathBuf,
    device: u64,
    inode: u64,
}
impl OwnedPath {
    fn new(path: PathBuf) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(&path)?;
        Ok(Self {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}
impl Drop for OwnedPath {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.dev() == self.device && m.ino() == self.inode)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub struct DisplaySockets {
    pub number: u32,
    listener: UnixListener,
    _abstract: OwnedFd,
    _socket: OwnedPath,
    _lock: OwnedPath,
}

impl DisplaySockets {
    pub fn reserve() -> io::Result<Self> {
        Self::reserve_at(Path::new("/tmp"))
    }

    fn reserve_at(base: &Path) -> io::Result<Self> {
        socket_directory(base)?;
        Self::reserve_numbers(base, 0..1024)
    }

    fn reserve_numbers(base: &Path, numbers: impl IntoIterator<Item = u32>) -> io::Result<Self> {
        let mut last = io::Error::new(io::ErrorKind::AddrInUse, "no free X11 display");
        for number in numbers {
            match Self::bind(base, number) {
                Ok(display) => return Ok(display),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    fn bind(base: &Path, number: u32) -> io::Result<Self> {
        let lock = base.join(format!(".X{number}-lock"));
        let path = base.join(".X11-unix").join(format!("X{number}"));
        // Reserve the abstract name before touching stale filesystem entries.
        let abstract_address =
            rustix::net::SocketAddrUnix::new_abstract_name(path.as_os_str().as_encoded_bytes())?;
        let abstract_fd = rustix::net::socket_with(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            rustix::net::SocketFlags::CLOEXEC | rustix::net::SocketFlags::NONBLOCK,
            None,
        )?;
        rustix::net::bind(&abstract_fd, &abstract_address)?;
        // Reserve the abstract name, but accept clients only through the private path socket.
        remove_stale_lock(&lock, &path)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock)?;
        let lock = OwnedPath::new(lock)?;
        writeln!(file, "{:>10}", std::process::id())?;
        file.set_permissions(fs::Permissions::from_mode(0o444))?;
        drop(file);
        let listener = UnixListener::bind(&path)?;
        let socket = OwnedPath::new(path)?;
        listener.set_nonblocking(true)?;
        fs::set_permissions(&socket.path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            number,
            listener,
            _abstract: abstract_fd,
            _socket: socket,
            _lock: lock,
        })
    }

    pub fn authority(&self, runtime: &Path) -> Result<PathBuf> {
        let mut cookie = [0; 16];
        rustix::rand::getrandom(&mut cookie, rustix::rand::GetRandomFlags::empty())?;
        let path = runtime.join("Xauthority");
        let mut file = lifecycle::private_file(&path, false)?;
        file.set_len(0)?;
        // FamilyWild covers both local transports; only this UID can read the cookie.
        file.write_all(&u16::MAX.to_be_bytes())?;
        for field in [
            b"".as_slice(),
            self.number.to_string().as_bytes(),
            b"MIT-MAGIC-COOKIE-1",
            &cookie,
        ] {
            file.write_all(&(field.len() as u16).to_be_bytes())?;
            file.write_all(field)?;
        }
        Ok(path)
    }
}

fn socket_directory(base: &Path) -> io::Result<()> {
    let path = base.join(".X11-unix");
    let m = fs::symlink_metadata(&path)?;
    if !m.is_dir() || m.uid() != 0 || m.mode() & 0o1777 != 0o1777 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe X11 socket directory",
        ));
    }
    Ok(())
}

fn remove_stale_lock(path: &Path, socket: &Path) -> io::Result<()> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        // An existing unowned or malformed lock is an occupied display.
        Err(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
    };
    let metadata = file.metadata()?;
    let uid = rustix::process::getuid().as_raw();
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.nlink() != 1
        || metadata.len() != 11
        || metadata.mode() & 0o022 != 0
    {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    let mut pid = String::new();
    file.take(12)
        .read_to_string(&mut pid)
        .map_err(|_| io::Error::from(io::ErrorKind::AlreadyExists))?;
    let Some(pid) = pid
        .trim()
        .parse::<i32>()
        .ok()
        .filter(|p| *p > 1)
        .and_then(rustix::process::Pid::from_raw)
    else {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    };
    if rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH) {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    let current = fs::symlink_metadata(path)?;
    if (current.dev(), current.ino()) != (metadata.dev(), metadata.ino()) {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    if let Ok(m) = fs::symlink_metadata(socket) {
        if !m.file_type().is_socket() || m.uid() != uid {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        drop(OwnedPath {
            path: socket.to_owned(),
            device: m.dev(),
            inode: m.ino(),
        });
    }
    let current = fs::symlink_metadata(path)?;
    if (current.dev(), current.ino()) != (metadata.dev(), metadata.ino()) {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists));
    }
    fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::{fs::symlink, net::UnixStream},
        sync::atomic::{AtomicUsize, Ordering},
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            crate::test_account::require_uid(
                rustix::process::getuid().as_raw(),
                rustix::process::geteuid().as_raw(),
            );
            let path =
                PathBuf::from(std::env::var_os("RDEHOST_TEST_TMP").expect("private test scratch"))
                    .join(format!("x{}", NEXT.fetch_add(1, Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            fs::create_dir(path.join(".X11-unix")).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn listeners_hold_the_first_connection_and_remove_only_their_own_paths() {
        let scratch = Scratch::new();
        let display = DisplaySockets::bind(&scratch.0, 0).unwrap();
        assert!(DisplaySockets::bind(&scratch.0, 0).is_err());
        let path = scratch.0.join(".X11-unix/X0");
        let _client = UnixStream::connect(&path).unwrap();
        let (client, _) = display.listener.accept().unwrap();
        let credentials = rustix::net::sockopt::socket_peercred(client.as_fd()).unwrap();
        assert_eq!(
            credentials.pid.as_raw_nonzero().get() as u32,
            std::process::id()
        );
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(scratch.0.join(".X0-lock")).unwrap().mode() & 0o777,
            0o444
        );
        let abstract_address =
            rustix::net::SocketAddrUnix::new_abstract_name(path.as_os_str().as_encoded_bytes())
                .unwrap();
        let client = rustix::net::socket(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            None,
        )
        .unwrap();
        assert_eq!(
            rustix::net::connect(&client, &abstract_address),
            Err(rustix::io::Errno::CONNREFUSED)
        );
        let authority = display.authority(&scratch.0).unwrap();
        assert_eq!(fs::metadata(&authority).unwrap().mode() & 0o777, 0o600);
        let bytes = fs::read(authority).unwrap();
        assert_eq!(&bytes[..4], &[255, 255, 0, 0]);
        assert!(bytes.windows(18).any(|b| b == b"MIT-MAGIC-COOKIE-1"));
        drop(display);
        assert!(!path.exists() && !scratch.0.join(".X0-lock").exists());
    }

    #[test]
    fn occupied_or_symlinked_paths_are_not_removed() {
        let scratch = Scratch::new();
        let path = scratch.0.join(".X0-lock");
        let sentinel = scratch.0.join("sentinel");
        fs::write(&sentinel, b"retain").unwrap();
        symlink(&sentinel, &path).unwrap();
        assert!(DisplaySockets::bind(&scratch.0, 0).is_err());
        assert!(path.is_symlink());
        assert_eq!(fs::read(sentinel).unwrap(), b"retain");
        let fifo = scratch.0.join(".X2-lock");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        assert!(DisplaySockets::bind(&scratch.0, 2).is_err());
        assert!(fs::symlink_metadata(fifo).unwrap().file_type().is_fifo());
        let display = DisplaySockets::bind(&scratch.0, 1).unwrap();
        let path = scratch.0.join(".X11-unix/X1");
        fs::rename(&path, scratch.0.join("saved-socket")).unwrap();
        fs::write(&path, b"replacement").unwrap();
        drop(display);
        assert_eq!(fs::read(path).unwrap(), b"replacement");
    }

    #[test]
    fn dead_owned_locks_can_be_reused_without_removing_a_live_abstract_socket() {
        let scratch = Scratch::new();
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        let lock = scratch.0.join(".X0-lock");
        let path = scratch.0.join(".X11-unix/X0");
        fs::write(&lock, format!("{pid:>10}\n")).unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
        drop(UnixListener::bind(&path).unwrap());
        let display = DisplaySockets::bind(&scratch.0, 0).unwrap();
        // A dead lock owner alone does not authorize removing a live server socket.
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(&lock, format!("{pid:>10}\n")).unwrap();
        let inode = fs::symlink_metadata(&path).unwrap().ino();
        assert!(DisplaySockets::bind(&scratch.0, 0).is_err());
        assert_eq!(fs::symlink_metadata(&path).unwrap().ino(), inode);
        drop(display);
        assert!(!path.exists() && !lock.exists());
    }

    #[test]
    fn unavailable_directories_are_not_created_or_adopted() {
        let scratch = Scratch::new();
        let directory = scratch.0.join(".X11-unix");
        fs::remove_dir(&directory).unwrap();
        assert!(DisplaySockets::reserve_at(&scratch.0).is_err());
        assert!(!directory.exists());
        fs::create_dir(&directory).unwrap();
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o1777)).unwrap();
        assert_ne!(fs::metadata(&directory).unwrap().uid(), 0);
        assert!(DisplaySockets::reserve_at(&scratch.0).is_err());
        assert!(!scratch.0.join(".X0-lock").exists());
    }

    #[test]
    fn squatted_names_and_failed_numbers_are_skipped() {
        let scratch = Scratch::new();
        let name = scratch.0.join(".X11-unix/X0");
        let address =
            rustix::net::SocketAddrUnix::new_abstract_name(name.as_os_str().as_encoded_bytes())
                .unwrap();
        let squat = rustix::net::socket(
            rustix::net::AddressFamily::UNIX,
            rustix::net::SocketType::STREAM,
            None,
        )
        .unwrap();
        rustix::net::bind(&squat, &address).unwrap();
        assert!(DisplaySockets::reserve_numbers(&scratch.0, 0..1).is_err());
        assert!(!scratch.0.join(".X0-lock").exists());
        fs::create_dir(scratch.0.join(".X11-unix/X1")).unwrap();
        let display = DisplaySockets::reserve_numbers(&scratch.0, 0..3).unwrap();
        assert_eq!(display.number, 2);
        assert!(scratch.0.join(".X11-unix/X1").is_dir());
        assert!(!scratch.0.join(".X1-lock").exists());
    }

    #[test]
    fn three_failed_starts_back_off_and_old_failures_expire() {
        let now = Instant::now();
        let mut starts = Starts::default();
        assert!(!starts.failed(now));
        assert!(!starts.failed(now + Duration::from_secs(1)));
        assert!(starts.failed(now + Duration::from_secs(2)));
        starts.tick(now + Duration::from_secs(31));
        assert!(starts.retry_at.is_some());
        starts.tick(now + Duration::from_secs(32));
        assert!(starts.retry_at.is_none());
        assert!(!starts.failed(now + Duration::from_secs(62)));
        assert_eq!(starts.failures.len(), 1);
    }
}
