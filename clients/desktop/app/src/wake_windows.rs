// SPDX-License-Identifier: Apache-2.0
//! A manual-reset event shared with the UI's message wait.
use std::io;
use std::net::TcpStream;
use std::os::windows::io::{AsRawHandle, AsRawSocket, FromRawHandle, OwnedHandle};
use std::time::Duration;
use windows::Win32::{
    Foundation::{HANDLE, WAIT_FAILED},
    Networking::WinSock::{
        WSACloseEvent, WSACreateEvent, WSAEventSelect, WSAGetLastError, FD_CLOSE, FD_READ,
        FD_WRITE, SOCKET, SOCKET_ERROR, WSAEVENT,
    },
    System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE},
};

pub struct Wake(OwnedHandle);

impl Wake {
    pub fn new() -> io::Result<Self> {
        // SAFETY: unnamed event, no inherited handle or borrowed security descriptor.
        let event = unsafe { CreateEventW(None, true, false, None) }.map_err(io::Error::other)?;
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event.0) }))
    }

    /// Borrowed handle for MsgWaitForMultipleObjectsEx; Wake owns its lifetime.
    pub fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn notify(&self) {
        let _ = unsafe { SetEvent(self.handle()) };
    }

    /// Call before checking state, so a later notify is never lost.
    pub fn drain(&self) {
        let _ = unsafe { ResetEvent(self.handle()) };
    }

    pub fn wait(
        &self,
        socket: Option<(&TcpStream, bool)>,
        timeout: Option<Duration>,
    ) -> io::Result<()> {
        let network = socket
            .map(|(socket, writing)| SocketEvent::new(socket, writing))
            .transpose()?;
        let mut handles = vec![self.handle()];
        if let Some(network) = &network {
            handles.push(HANDLE(network.event.0 as _));
        }
        let timeout = timeout.map_or(INFINITE, |t| {
            t.as_nanos().div_ceil(1_000_000).min((INFINITE - 1) as u128) as u32
        });
        if unsafe { WaitForMultipleObjects(&handles, false, timeout) } == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

struct SocketEvent<'a> {
    socket: &'a TcpStream,
    event: WSAEVENT,
}

impl<'a> SocketEvent<'a> {
    fn new(socket: &'a TcpStream, writing: bool) -> io::Result<Self> {
        let event = unsafe { WSACreateEvent() }.map_err(io::Error::other)?;
        let result = Self { socket, event };
        let events = FD_READ | FD_CLOSE | if writing { FD_WRITE } else { 0 };
        if unsafe {
            WSAEventSelect(
                SOCKET(socket.as_raw_socket() as _),
                Some(event),
                events as _,
            )
        } == SOCKET_ERROR
        {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }.0));
        }
        Ok(result)
    }
}

impl Drop for SocketEvent<'_> {
    fn drop(&mut self) {
        unsafe {
            WSAEventSelect(SOCKET(self.socket.as_raw_socket() as _), None, 0);
            let _ = WSACloseEvent(self.event);
        }
    }
}
