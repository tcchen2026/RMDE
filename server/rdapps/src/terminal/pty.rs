// SPDX-License-Identifier: Apache-2.0
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub(super) struct Pty {
    master: File,
    child: Child,
    pub eof: bool,
}

impl Pty {
    pub fn spawn(
        argv: &[OsString],
        env: &[(OsString, OsString)],
        cwd: &Path,
        rows: u16,
        cols: u16,
    ) -> io::Result<Self> {
        let program = argv
            .first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty terminal argv"))?;
        let mut master = -1;
        let mut slave = -1;
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // openpty returns two owned descriptors only on success.
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [master.as_raw_fd(), slave.as_raw_fd()] {
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
        if flags < 0
            || unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) }
                < 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut command = Command::new(program);
        command
            .args(&argv[1..])
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave));
        // Only async-signal-safe calls run between fork and exec. Restore
        // ordinary app signals and descriptor limits before starting the shell.
        unsafe {
            command.pre_exec(|| {
                let mut signals = std::mem::zeroed::<libc::sigset_t>();
                if libc::sigemptyset(&mut signals) < 0
                    || libc::sigprocmask(libc::SIG_SETMASK, &signals, std::ptr::null_mut()) < 0
                {
                    return Err(io::Error::last_os_error());
                }
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                let mut limit = std::mem::zeroed::<libc::rlimit>();
                if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                limit.rlim_cur = limit.rlim_max.min(1024);
                if libc::setrlimit(libc::RLIMIT_NOFILE, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self {
            master,
            child: command.spawn()?,
            eof: false,
        })
    }

    /// The shell's working directory, for a new window beside it.
    pub fn cwd(&self) -> Option<std::path::PathBuf> {
        std::fs::read_link(format!("/proc/{}/cwd", self.child.id())).ok()
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.master.as_fd()
    }

    pub fn pid(&self) -> i32 {
        self.child.id() as i32
    }

    /// The process group that has the terminal: the shell's own, or that of
    /// the program it runs.
    pub fn foreground(&self) -> Option<i32> {
        // SAFETY: the descriptor is open; the call touches no memory.
        let group = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        (group > 0).then_some(group)
    }

    pub fn resize(&self, rows: u16, cols: u16) -> io::Result<()> {
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.master.read(buf) {
            Ok(0) => {
                self.eof = true;
                Ok(0)
            }
            Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                self.eof = true;
                Ok(0)
            }
            result => result,
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.master.write(bytes)
    }
    pub fn exited(&mut self) -> io::Result<bool> {
        match self.child.try_wait() {
            Ok(status) => Ok(status.is_some()),
            Err(e) if e.raw_os_error() == Some(libc::ECHILD) => Ok(true),
            Err(e) => Err(e),
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        // The host's reaper collects it; closing a window must never wait.
        if matches!(self.child.try_wait(), Ok(None)) {
            unsafe {
                libc::kill(-(self.child.id() as libc::pid_t), libc::SIGHUP);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn spawn(script: &str) -> Pty {
        let cwd = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp");
        Pty::spawn(
            &["/bin/sh".into(), "-c".into(), script.into()],
            &std::env::vars_os().collect::<Vec<_>>(),
            &cwd,
            24,
            80,
        )
        .unwrap()
    }

    fn ready(pty: &mut Pty) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buf = [0; 32];
        loop {
            match pty.read(&mut buf) {
                Ok(n) if n > 0 => return,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                other => panic!("child did not become ready: {other:?}"),
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn reap(pid: libc::pid_t) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut status = 0;
            let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if result == pid {
                return status;
            }
            assert_eq!(result, 0, "waitpid: {}", io::Error::last_os_error());
            if Instant::now() > deadline {
                // Test cleanup only, for the process group this fixture owns.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                    libc::waitpid(pid, &mut status, 0);
                }
                panic!("fixture child did not exit");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn drop_signals_hup_and_leaves_reaping_to_the_host() {
        let _guard = crate::terminal::tests::PTY_TESTS.lock().unwrap();
        let mut pty = spawn("trap 'exit 23' HUP; printf ready; while :; do read x; done");
        ready(&mut pty);
        let pid = pty.child.id() as libc::pid_t;
        drop(pty);
        let status = reap(pid);
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 23);
    }

    #[test]
    fn drop_does_not_kill_or_wait_for_a_child_ignoring_hup() {
        let _guard = crate::terminal::tests::PTY_TESTS.lock().unwrap();
        let mut pty = spawn("trap '' HUP; printf ready; sleep 1");
        ready(&mut pty);
        let pid = pty.child.id() as libc::pid_t;
        let start = Instant::now();
        drop(pty);
        let elapsed = start.elapsed();
        let mut status = 0;
        let running = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if running == 0 {
            status = reap(pid);
        }
        assert_eq!(running, 0, "drop must leave the running child for the host");
        assert!(
            elapsed < Duration::from_millis(500),
            "drop took {elapsed:?}"
        );
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 0);
    }

    #[test]
    fn an_externally_reaped_child_counts_as_exited() {
        let _guard = crate::terminal::tests::PTY_TESTS.lock().unwrap();
        let mut pty = spawn("exit 0");
        reap(pty.child.id() as libc::pid_t);
        assert!(pty.exited().unwrap());
    }
}
