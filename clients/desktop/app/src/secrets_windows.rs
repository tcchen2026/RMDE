// SPDX-License-Identifier: Apache-2.0
//! Local, user-owned askpass pipe. Every pending operation is cancellable.
use crate::{wake::Wake, windows_platform};
use std::io::{self, Read, Write};
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{HRESULT, PCWSTR};
use windows::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
        ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        },
        Threading::{WaitForMultipleObjects, INFINITE},
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

const IO_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Pipe {
    handle: OwnedHandle,
    cancel: Option<Arc<Wake>>,
}

fn name(path: &Path) -> io::Result<Vec<u16>> {
    // Never let an askpass environment variable initiate an SMB login:
    // a local pipe, and no "..", "\" or "/" that could lead elsewhere.
    if !path
        .as_os_str()
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\.\pipe\rdeclient-"))
        .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
    if name.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    name.push(0);
    Ok(name)
}

fn started(result: windows::core::Result<()>) -> io::Result<bool> {
    match result {
        Ok(()) => Ok(true),
        Err(e) if e.code() == HRESULT::from_win32(ERROR_IO_PENDING.0) => Ok(true),
        Err(e) => Err(io::Error::from_raw_os_error(e.code().0 & 0xffff)),
    }
}

impl Pipe {
    pub(super) fn create(path: &Path, cancel: Arc<Wake>) -> io::Result<Self> {
        let name = name(path)?;
        let descriptor = windows_platform::private_descriptor()?;
        let attributes = descriptor.attributes();
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                64 * 1024,
                64 * 1024,
                5000,
                Some(&attributes),
            )
        };
        if handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            handle: unsafe { OwnedHandle::from_raw_handle(handle.0) },
            cancel: Some(cancel),
        })
    }

    pub(super) fn connect(path: &Path) -> io::Result<Self> {
        Self::connect_owned(path, &windows_platform::current_user_sid()?)
    }

    fn connect_owned(path: &Path, expected_owner: &str) -> io::Result<Self> {
        let name = name(path)?;
        let deadline = Instant::now() + IO_TIMEOUT;
        let handle = loop {
            let result = unsafe {
                CreateFileW(
                    PCWSTR(name.as_ptr()),
                    FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
            };
            match result {
                Ok(handle) => break handle,
                Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_BUSY.0) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    if !unsafe {
                        WaitNamedPipeW(PCWSTR(name.as_ptr()), remaining.as_millis().max(1) as u32)
                    }
                    .as_bool()
                    {
                        return Err(io::Error::last_os_error());
                    }
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        };
        let pipe = Self {
            handle: unsafe { OwnedHandle::from_raw_handle(handle.0) },
            cancel: None,
        };
        // Check this opened handle, before sending a token or credential.
        if windows_platform::owner_sid(pipe.handle())? != expected_owner {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(pipe)
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.handle.as_raw_handle())
    }

    pub(super) fn accept(&self) -> io::Result<()> {
        self.operation(None, |overlapped| {
            match unsafe { ConnectNamedPipe(self.handle(), Some(overlapped)) } {
                Err(e) if e.code() == HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) => Ok(false),
                result => started(result),
            }
        })
        .map(|_| ())
    }

    pub(super) fn disconnect(&self) {
        let _ = unsafe { DisconnectNamedPipe(self.handle()) };
    }

    fn operation(
        &self,
        timeout: Option<Duration>,
        start: impl FnOnce(*mut OVERLAPPED) -> io::Result<bool>,
    ) -> io::Result<usize> {
        let event = Wake::new()?;
        let mut overlapped = OVERLAPPED {
            hEvent: event.handle(),
            ..Default::default()
        };
        let mut handles = [event.handle(), HANDLE::default()];
        let count = if let Some(cancel) = &self.cancel {
            handles[1] = cancel.handle();
            2
        } else {
            1
        };
        if !start(&mut overlapped)? {
            return Ok(0);
        }
        let timeout = timeout.map_or(INFINITE, |t| t.as_millis() as u32);
        let wait = unsafe { WaitForMultipleObjects(&handles[..count], false, timeout) };
        let mut transferred = 0;
        if wait != WAIT_OBJECT_0 {
            let error = if wait == WAIT_TIMEOUT {
                io::ErrorKind::TimedOut.into()
            } else if wait == WAIT_FAILED {
                io::Error::last_os_error()
            } else {
                // Read::read_until and Write::write_all retry Interrupted indefinitely.
                io::ErrorKind::ConnectionAborted.into()
            };
            // The buffer and OVERLAPPED must remain alive until cancellation completes.
            unsafe {
                let _ = CancelIoEx(self.handle(), Some(&overlapped));
                let _ = GetOverlappedResult(self.handle(), &overlapped, &mut transferred, true);
            }
            return Err(error);
        }
        unsafe { GetOverlappedResult(self.handle(), &overlapped, &mut transferred, false) }
            .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xffff))?;
        Ok(transferred as usize)
    }
}

impl Read for &Pipe {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self.operation(Some(IO_TIMEOUT), |overlapped| {
            started(unsafe { ReadFile(self.handle(), Some(bytes), None, Some(overlapped)) })
        }) {
            Err(e) if matches!(e.raw_os_error(), Some(code) if code == ERROR_BROKEN_PIPE.0 as i32 || code == ERROR_PIPE_NOT_CONNECTED.0 as i32) => {
                Ok(0)
            }
            result => result,
        }
    }
}

impl Write for &Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.operation(Some(IO_TIMEOUT), |overlapped| {
            started(unsafe { WriteFile(self.handle(), Some(bytes), None, Some(overlapped)) })
        })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn endpoint() -> PathBuf {
        let mut random = [0; 16];
        getrandom::fill(&mut random).unwrap();
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        format!(r"\\.\pipe\rdeclient-test-{suffix}").into()
    }

    #[test]
    fn pipe_rejects_a_second_first_instance_and_remote_names() {
        let path = endpoint();
        let cancel = Arc::new(Wake::new().unwrap());
        let _server = Pipe::create(&path, cancel.clone()).unwrap();
        assert!(Pipe::create(&path, cancel).is_err());
        assert!(Pipe::connect(Path::new(r"\\remote\pipe\rdeclient-test")).is_err());
        assert!(Pipe::connect(Path::new(r"\\.\pipe\rdeclient-..\..\remote\pipe\x")).is_err());
    }

    #[test]
    fn helper_rejects_a_different_owner_before_sending() {
        let path = endpoint();
        let server = Pipe::create(&path, Arc::new(Wake::new().unwrap())).unwrap();
        assert_eq!(
            windows_platform::owner_sid(server.handle()).unwrap(),
            windows_platform::current_user_sid().unwrap()
        );
        assert_eq!(
            Pipe::connect_owned(&path, "S-1-5-18").err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn pipe_retains_a_protected_user_and_system_dacl() {
        use windows::core::PWSTR;
        use windows::Win32::{
            Foundation::{LocalFree, HLOCAL},
            Security::{
                Authorization::{
                    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo,
                    SDDL_REVISION_1, SE_FILE_OBJECT,
                },
                GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
                SE_DACL_PROTECTED,
            },
        };
        let server = Pipe::create(&endpoint(), Arc::new(Wake::new().unwrap())).unwrap();
        let (text, control) = unsafe {
            let mut descriptor = PSECURITY_DESCRIPTOR::default();
            GetSecurityInfo(
                server.handle(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                None,
                None,
                Some(&mut descriptor),
            )
            .ok()
            .unwrap();
            let (mut control, mut revision) = (0, 0);
            GetSecurityDescriptorControl(descriptor, &mut control, &mut revision).unwrap();
            let mut text = PWSTR::null();
            ConvertSecurityDescriptorToStringSecurityDescriptorW(
                descriptor,
                SDDL_REVISION_1,
                DACL_SECURITY_INFORMATION,
                &mut text,
                None,
            )
            .unwrap();
            let result = text.to_string().unwrap();
            LocalFree(Some(HLOCAL(text.0.cast())));
            LocalFree(Some(HLOCAL(descriptor.0)));
            (result, control)
        };
        assert_ne!(control & SE_DACL_PROTECTED.0, 0, "{text}");
        assert_eq!(text.matches('(').count(), 2, "{text}");
        assert!(
            text.contains(&format!(
                ";;;{})",
                windows_platform::current_user_sid().unwrap()
            )),
            "{text}"
        );
        assert!(text.contains(";;;SY)"), "{text}");
    }
}
