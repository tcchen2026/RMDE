// SPDX-License-Identifier: Apache-2.0
use std::io;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Target {
    pub destination: String,
    pub port: Option<u16>,
    pub identity: Option<PathBuf>,
    pub ssh_config: Option<PathBuf>,
    pub remote_command: Option<String>,
    /// Only the initial control connection may offer a matching Linux server.
    pub bundled_server: Option<&'static crate::BundledServer<'static>>,
    pub ssh_program: PathBuf,
    pub max_bps: u32,
    pub profile: crate::Profile,
    pub glass: bool,
    /// Allow software VP8 for sustained motion in this session.
    pub vp8: bool,
    /// Share text and allow confirmed Files transfers in interactive sessions.
    pub clipboard: bool,
    /// Explicit approval for one takeover by a headless caller.
    pub takeover: bool,
    pub keyboard: crate::Keyboard,
    /// resize-v1: the desktop size to attach with, if any.
    pub desktop_size: Option<crate::DesktopSize>,
    /// The GUI's own executable; None selects headless BatchMode.
    pub askpass: Option<PathBuf>,
    /// Extra environment for the askpass helper (the GUI's remembered
    /// answers, for lanes-v1's extra logins).
    pub askpass_env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
}

impl Target {
    pub fn new(destination: impl Into<String>) -> Self {
        Self {
            destination: destination.into(),
            port: None,
            identity: None,
            ssh_config: None,
            remote_command: None,
            bundled_server: None,
            ssh_program: "ssh".into(),
            max_bps: 10_000_000,
            profile: crate::Profile::Medium,
            glass: false,
            vp8: true,
            clipboard: false,
            takeover: false,
            keyboard: crate::Keyboard::default(),
            desktop_size: None,
            askpass: None,
            askpass_env: Vec::new(),
        }
    }

    pub(crate) fn command(&self) -> io::Result<Command> {
        self.ssh_command(false)
    }

    fn ssh_command(&self, sftp: bool) -> io::Result<Command> {
        if self.destination.is_empty()
            || self.destination.starts_with('-')
            || self.destination.contains('\0')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid SSH destination",
            ));
        }
        if !(4096..=10_000_000).contains(&self.max_bps) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "max_bps must be within 4096..=10000000",
            ));
        }
        let mut command = Command::new(&self.ssh_program);
        self.keyboard
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        if let Some(size) = self.desktop_size {
            size.validate()
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        command.args([
            "-T",
            "-a",
            "-x",
            "-S",
            "none",
            "-o",
            "Compression=no",
            "-o",
            "ConnectTimeout=15",
            "-o",
            "ServerAliveInterval=10",
            "-o",
            "ServerAliveCountMax=3",
        ]);
        if let Some(askpass) = &self.askpass {
            command
                .env("SSH_ASKPASS", askpass)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("RDECLIENT_ASKPASS", "1")
                .envs(self.askpass_env.iter().map(|(k, v)| (k, v)));
        } else {
            command.args(["-o", "BatchMode=yes"]);
        }
        if let Some(config) = &self.ssh_config {
            command.arg("-F").arg(config);
        }
        if let Some(port) = self.port {
            command.arg("-p").arg(port.to_string());
        }
        if let Some(identity) = &self.identity {
            command
                .arg("-i")
                .arg(identity)
                .args(["-o", "IdentitiesOnly=yes"]);
        }
        if sftp {
            command.args(["-s", "--", &self.destination, "sftp"]);
        } else if let Some(remote) = &self.remote_command {
            command.arg("--").arg(&self.destination).arg(remote);
        } else {
            command
                .args(["-s", "--"])
                .arg(&self.destination)
                .arg("rdehost");
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(command)
    }

    pub(crate) fn spawn(&self) -> io::Result<Spawned> {
        Self::spawn_command(self.command()?)
    }

    pub(crate) fn sftp(&self) -> io::Result<Spawned> {
        Self::spawn_command(self.ssh_command(true)?)
    }

    fn spawn_command(mut command: Command) -> io::Result<Spawned> {
        #[cfg(unix)]
        {
            use std::{
                net::Shutdown,
                os::{fd::OwnedFd, unix::net::UnixStream},
            };
            struct Stdin(UnixStream);
            impl io::Write for Stdin {
                fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                    self.0.write(bytes)
                }
                fn flush(&mut self) -> io::Result<()> {
                    self.0.flush()
                }
            }
            impl Drop for Stdin {
                fn drop(&mut self) {
                    let _ = self.0.shutdown(Shutdown::Write);
                }
            }
            // Socket shutdown wakes readers even when descendants retain stdio.
            let (stdin, child_in) = UnixStream::pair()?;
            let (stdout, child_out) = UnixStream::pair()?;
            let (stderr, child_err) = UnixStream::pair()?;
            let stop_in = stdin.try_clone()?;
            let stop_out = stdout.try_clone()?;
            let stop_err = stderr.try_clone()?;
            command
                .stdin(Stdio::from(OwnedFd::from(child_in)))
                .stdout(Stdio::from(OwnedFd::from(child_out)))
                .stderr(Stdio::from(OwnedFd::from(child_err)));
            Ok(Spawned {
                child: command.spawn()?,
                stdin: Box::new(Stdin(stdin)),
                stdout: Box::new(stdout),
                stderr: Box::new(stderr),
                stop_reads: Box::new(move || {
                    let _ = stop_out.shutdown(Shutdown::Read);
                    let _ = stop_err.shutdown(Shutdown::Read);
                }),
                stop_writer: Box::new(move || {
                    let _ = stop_in.shutdown(Shutdown::Both);
                }),
            })
        }
        #[cfg(not(unix))]
        {
            let mut child = command.spawn()?;
            let stdin = Box::new(child.stdin.take().unwrap());
            let stdout = Box::new(child.stdout.take().unwrap());
            let stderr = Box::new(child.stderr.take().unwrap());
            Ok(Spawned {
                child,
                stdin,
                stdout,
                stderr,
                stop_reads: Box::new(|| {}),
                stop_writer: Box::new(|| {}),
            })
        }
    }

    pub(crate) fn welcome_timeout(&self) -> Duration {
        Duration::from_secs(if self.askpass.is_some() { 120 } else { 30 })
    }
}

pub(crate) struct Spawned {
    pub child: Child,
    pub stdin: Box<dyn io::Write + Send>,
    pub stdout: Box<dyn io::Read + Send>,
    pub stderr: Box<dyn io::Read + Send>,
    pub stop_reads: Box<dyn FnOnce() + Send>,
    pub stop_writer: Box<dyn FnOnce() + Send>,
}
