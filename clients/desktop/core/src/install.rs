// SPDX-License-Identifier: Apache-2.0
//! A missing server can be installed on the authenticated control stream.
//! Screen lanes and custom remote commands never run the installer.
use crate::ConnectPrompt;
use std::io::{self, Read, Write};

#[derive(Debug)]
pub struct BundledServer<'a> {
    pub gzip: &'a [u8],
    pub cksum: &'a str,
}

impl BundledServer<'_> {
    pub(crate) fn command(&self, hello_len: usize) -> String {
        let script = include_str!("install.sh").replace('\'', "'\\''");
        format!(
            "exec sh -c '{script}' rmde {hello_len} {} {}",
            self.gzip.len(),
            self.cksum.trim()
        )
    }

    pub(crate) fn upload(&self, mut stream: impl Write, hello: &[u8]) -> io::Result<()> {
        stream.write_all(b"+")?;
        stream.write_all(self.gzip)?;
        stream.write_all(hello)
    }
}

/// Order releases numerically. Only compare source dates within one release.
fn version_info(text: &str) -> Option<([u64; 3], u64, u64)> {
    let mut words = text.split_whitespace();
    let mut numbers = words.next()?.split('.');
    let release = [
        numbers.next()?.parse().ok()?,
        numbers.next()?.parse().ok()?,
        numbers.next()?.parse().ok()?,
    ];
    if numbers.next().is_some() { return None; }
    let mut build = 0;
    let mut protocol = 1;
    while let Some(word) = words.next() {
        match word {
            "build" => build = words.next()?.parse().ok()?,
            "protocol" => protocol = words.next()?.parse().ok()?,
            _ => {}
        }
    }
    Some((release, build, protocol))
}

fn version_prompt(remote: &str, local: &str) -> io::Result<ConnectPrompt> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid RMDE version");
    let (server, built, protocol) = version_info(remote).ok_or_else(invalid)?;
    let (client, current, ours) = version_info(local).ok_or_else(invalid)?;
    if (server, built) > (client, current) || protocol > ours {
        Ok(ConnectPrompt::NewerServer { protocol })
    } else {
        Ok(ConnectPrompt::Update)
    }
}

/// Preserve the initial RDH1 bytes even when SSH hands them over in pieces.
pub(crate) fn prefix(mut input: impl Read) -> io::Result<(Option<ConnectPrompt>, Vec<u8>)> {
    let mut bytes = Vec::with_capacity(4);
    input.by_ref().take(4).read_to_end(&mut bytes)?;
    match bytes.as_slice() {
        b"RMI1" => Ok((Some(ConnectPrompt::Install), vec![])),
        b"RMU1" => Ok((Some(ConnectPrompt::Update), vec![])),
        b"RMV1" => {
            let mut line = Vec::new();
            for _ in 0..=256 {
                let mut byte = [0];
                input.read_exact(&mut byte)?;
                if byte[0] == b'\n' {
                    let remote = std::str::from_utf8(&line).ok()
                        .and_then(|s| s.strip_prefix("rmde-server "))
                        .ok_or(io::ErrorKind::InvalidData)?;
                    return Ok((Some(version_prompt(remote, &rdproto::version())?), vec![]));
                }
                line.push(byte[0]);
            }
            Err(io::ErrorKind::InvalidData.into())
        }
        _ => Ok((None, bytes)),
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::process::{Command, Stdio};

    #[test]
    fn newer_release_or_build_offers_a_client_update_independently_of_protocol() {
        let local = "0.9.0 (local) build 20 protocol 1";
        for server in ["0.10.0 (remote)", "0.9.0 (remote) build 21 protocol 1"] {
            assert_eq!(version_prompt(server, local).unwrap(), ConnectPrompt::NewerServer { protocol: 1 });
        }
        assert_eq!(version_prompt("0.8.0 (test) build 30 protocol 2", local).unwrap(),
                   ConnectPrompt::NewerServer { protocol: 2 });
        assert_eq!(version_prompt("0.8.0 (test) build 30 protocol 1", local).unwrap(), ConnectPrompt::Update);
        assert!(version_prompt("1.0.bad", local).is_err());
        assert!(prefix(&b"RMV1bogus\\n"[..]).is_err());
    }

    #[test]
    fn install_requires_consent_and_preserves_the_active_stream() {
        // This small stand-in echoes the original HELLO without starting a desktop.
        let home = std::env::temp_dir().join(format!("rmde install {}", std::process::id()));
        fs::create_dir(&home).unwrap();
        let source = home.join("source");
        let executable = b"#!/bin/sh\n[ \"$1\" = serve-stdio ] || exit 1\ncat\n";
        fs::write(&source, executable).unwrap();
        let output = |tool: &str| {
            let result = Command::new(tool)
                .stdin(fs::File::open(&source).unwrap())
                .output()
                .unwrap();
            assert!(result.status.success());
            result.stdout
        };
        let gzip = output("gzip");
        let cksum = String::from_utf8(output("cksum")).unwrap();
        let hello = b"RDH1\0\n\xff";
        let server = BundledServer {
            gzip: &gzip,
            cksum: &cksum,
        };
        let command = server.command(hello.len());
        let run = |send: &[u8]| {
            let mut child = Command::new("sh")
                .env("HOME", &home)
                .args(["-c", &command])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(send).unwrap();
            child.wait_with_output().unwrap()
        };
        let dir = home.join(".rmde");
        let binary = dir.join("rmde-server");
        let mut upload = hello.to_vec();
        server.upload(&mut upload, hello).unwrap();
        let declined = run(hello);
        assert_eq!(declined.stdout, b"RMI1");
        assert!(!dir.exists());
        let result = run(&upload);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, [b"RMI1".as_slice(), hello].concat());
        assert_eq!(fs::read(&binary).unwrap(), executable);
        for path in [&dir, &binary] {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        }
        assert_eq!(run(hello).stdout, hello);
        fs::write(&binary, b"prior version").unwrap();
        assert_eq!(run(hello).stdout, b"RMU1");
        assert!(!run(&upload[..upload.len() / 2]).status.success());
        assert_eq!(fs::read(&binary).unwrap(), b"prior version");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(run(&upload).stdout, [b"RMU1".as_slice(), hello].concat());
        fs::write(&binary, b"#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'rmde-server 9.0.0 (new) build 1 protocol 1'; else cat; fi\n").unwrap();
        let mut next = hello.to_vec();
        next.push(b'=');
        next.extend_from_slice(hello);
        let result = run(&next);
        assert!(result.status.success(), "{result:?}");
        let (prompt, rest) = prefix(&result.stdout[..]).unwrap();
        assert_eq!(prompt, Some(ConnectPrompt::NewerServer { protocol: 1 }));
        assert!(rest.is_empty());
        assert!(result.stdout.ends_with(hello));
        fs::remove_file(&binary).unwrap();
        symlink(&source, &binary).unwrap();
        assert!(!run(hello).status.success());
        fs::remove_dir_all(home).unwrap();
    }
}
