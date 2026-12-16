// SPDX-License-Identifier: Apache-2.0
//! A self-pipe: core threads, the control listener and signal handlers wake a
//! blocked `poll` through it instead of the loop polling on a timer.
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub struct Wake {
    read: UnixStream,
    write: UnixStream,
}

impl Wake {
    pub fn new() -> io::Result<Self> {
        let (read, write) = UnixStream::pair()?;
        read.set_nonblocking(true)?;
        write.set_nonblocking(true)?;
        Ok(Self { read, write })
    }

    /// Never blocks; a full pipe already holds a pending wake.
    pub fn notify(&self) {
        let _ = (&self.write).write(&[0]);
    }

    /// Call before checking state, so a later notify is never lost.
    pub fn drain(&self) {
        let mut bytes = [0; 64];
        while matches!((&self.read).read(&mut bytes), Ok(n) if n > 0) {}
    }

    pub fn fd(&self) -> RawFd {
        self.read.as_raw_fd()
    }

    /// A second handle on the read end, for an event loop that owns its fds.
    #[cfg(not(target_os = "macos"))]
    pub fn reader(&self) -> io::Result<std::os::fd::OwnedFd> {
        Ok(self.read.try_clone()?.into())
    }

    pub fn notify_fd(&self) -> RawFd {
        self.write.as_raw_fd()
    }

    pub fn wait(
        &self,
        socket: Option<(&std::net::TcpStream, bool)>,
        timeout: Option<Duration>,
    ) -> io::Result<()> {
        let mut fds = vec![(self.fd(), READABLE)];
        if let Some((socket, writing)) = socket {
            fds.push((
                socket.as_raw_fd(),
                READABLE | if writing { WRITABLE } else { 0 },
            ));
        }
        poll(&fds, timeout)
    }
}

pub const READABLE: i16 = libc::POLLIN;
pub const WRITABLE: i16 = libc::POLLOUT;

/// Blocks until one of `(fd, events)` is ready or `timeout` (None: forever) passes.
pub fn poll(fds: &[(RawFd, i16)], timeout: Option<Duration>) -> io::Result<()> {
    let mut fds: Vec<_> = fds
        .iter()
        .map(|&(fd, events)| libc::pollfd {
            fd,
            events,
            revents: 0,
        })
        .collect();
    // Round up, so a deadline is never polled before it is due.
    let timeout = timeout.map_or(-1, |t| {
        t.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
    });
    // SAFETY: `fds` is a live array of `count` pollfd structs for the call.
    let result = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
    let error = io::Error::last_os_error();
    if result < 0 && error.kind() != io::ErrorKind::Interrupted {
        return Err(error);
    }
    Ok(())
}
