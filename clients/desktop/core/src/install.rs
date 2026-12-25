// SPDX-License-Identifier: Apache-2.0
//! A missing server can be installed on the authenticated control stream.
//! Screen lanes and custom remote commands never run the installer.
use crate::ConnectPrompt;
use std::io::{self, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerArch {
    X64,
    Armv6,
    Arm64,
}

const ARCHITECTURES: [(&str, ServerArch); 3] = [
    ("x64", ServerArch::X64),
    ("armv6", ServerArch::Armv6),
    ("arm64", ServerArch::Arm64),
];

impl ServerArch {
    pub fn label(self) -> &'static str {
        match self {
            Self::X64 => "x64",
            Self::Armv6 => "ARMv6",
            Self::Arm64 => "ARM64",
        }
    }
}

#[derive(Debug)]
pub struct ServerImage<'a> {
    pub gzip: &'a [u8],
    pub cksum: &'a str,
}

#[derive(Debug)]
pub struct BundledServer<'a> {
    pub x64: ServerImage<'a>,
    pub armv6: ServerImage<'a>,
    pub arm64: ServerImage<'a>,
}

impl BundledServer<'_> {
    pub(crate) fn image(&self, arch: ServerArch) -> &ServerImage<'_> {
        match arch {
            ServerArch::X64 => &self.x64,
            ServerArch::Armv6 => &self.armv6,
            ServerArch::Arm64 => &self.arm64,
        }
    }

    pub(crate) fn command(&self, hello_len: usize) -> String {
        let script = include_str!("install.sh").replace('\'', "'\\''");
        let mut command = format!("exec sh -c '{script}' rmde {hello_len}");
        for (tag, arch) in ARCHITECTURES {
            let image = self.image(arch);
            // The command contains only local metadata. No image bytes leave
            // the client until the user approves the architecture in the prompt.
            command.push_str(&format!(
                " {tag} {} {}",
                image.gzip.len(),
                image.cksum.trim()
            ));
        }
        command
    }
}

impl ServerImage<'_> {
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
    if numbers.next().is_some() {
        return None;
    }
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

fn version_prompt(remote: &str, local: &str, arch: ServerArch) -> io::Result<ConnectPrompt> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid RMDE version");
    let (server, built, protocol) = version_info(remote).ok_or_else(invalid)?;
    let (client, current, ours) = version_info(local).ok_or_else(invalid)?;
    if (server, built) > (client, current) || protocol > ours {
        Ok(ConnectPrompt::NewerServer { protocol })
    } else {
        Ok(ConnectPrompt::Update(arch))
    }
}

// Read only this line so a following protocol byte never gets buffered away.
fn line(input: &mut impl Read, limit: usize) -> io::Result<String> {
    let mut data = Vec::new();
    for _ in 0..=limit {
        let mut byte = [0];
        input.read_exact(&mut byte)?;
        if byte[0] == b'\n' {
            return String::from_utf8(data).map_err(|_| io::ErrorKind::InvalidData.into());
        }
        data.push(byte[0]);
    }
    Err(io::ErrorKind::InvalidData.into())
}

/// Preserve the initial RDH1 bytes even when SSH hands them over in pieces.
pub(crate) fn prefix(mut input: impl Read) -> io::Result<(Option<ConnectPrompt>, Vec<u8>)> {
    let mut bytes = Vec::with_capacity(4);
    input.by_ref().take(4).read_to_end(&mut bytes)?;
    if !matches!(bytes.as_slice(), b"RMI1" | b"RMU1" | b"RMV1") {
        return Ok((None, bytes));
    }
    let name = line(&mut input, 5)?;
    let arch = ARCHITECTURES
        .into_iter()
        .find_map(|(tag, arch)| (tag == name).then_some(arch))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown RMDE server architecture",
            )
        })?;
    let prompt = match bytes.as_slice() {
        b"RMI1" => ConnectPrompt::Install(arch),
        b"RMU1" => ConnectPrompt::Update(arch),
        _ => {
            let version = line(&mut input, 256)?;
            let remote = version
                .strip_prefix("rmde-server ")
                .ok_or(io::ErrorKind::InvalidData)?;
            version_prompt(remote, &rdproto::version(), arch)?
        }
    };
    Ok((Some(prompt), Vec::new()))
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
        let prompt = |remote| version_prompt(remote, local, ServerArch::Arm64);
        for server in ["0.10.0 (remote)", "0.9.0 (remote) build 21 protocol 1"] {
            assert_eq!(
                prompt(server).unwrap(),
                ConnectPrompt::NewerServer { protocol: 1 }
            );
        }
        assert_eq!(
            prompt("0.8.0 (test) build 30 protocol 2").unwrap(),
            ConnectPrompt::NewerServer { protocol: 2 }
        );
        assert_eq!(
            prompt("0.8.0 (test) build 30 protocol 1").unwrap(),
            ConnectPrompt::Update(ServerArch::Arm64)
        );
        assert!(prompt("1.0.bad").is_err());
    }

    #[test]
    fn requests_bind_a_known_architecture_without_consuming_protocol_bytes() {
        for bad in [
            "RMI1",
            "RMI1\n",
            "RMU1mips\n",
            "RMV1arm64\nbogus\n",
            "RMI1arm64x\n",
            "RMI1x64",
            "RMU1../x\n",
        ] {
            assert!(prefix(bad.as_bytes()).is_err());
        }
        let mut input = b"RMV1armv6\nrmde-server 0.0.0 (test) build 0 protocol 1\nRDH1".as_slice();
        assert_eq!(
            prefix(&mut input).unwrap(),
            (Some(ConnectPrompt::Update(ServerArch::Armv6)), vec![])
        );
        assert_eq!(input, b"RDH1");
        assert_eq!(prefix(input).unwrap(), (None, b"RDH1".to_vec()));
    }

    #[test]
    fn install_requires_consent_and_preserves_the_active_stream() {
        let root = tempfile::Builder::new()
            .prefix("rmde install ")
            .tempdir()
            .unwrap();
        let home = root.path();
        let uname = home.join("uname");
        fs::write(&uname, "#!/bin/sh\nprintf '%s\\n' \"$MACHINE\"\n").unwrap();
        fs::set_permissions(&uname, fs::Permissions::from_mode(0o700)).unwrap();
        // Distinct stand-ins echo the original HELLO without starting a desktop.
        let build = |arch: &str| {
            let source = home.join(arch);
            let executable =
                format!("#!/bin/sh\n# {arch}\n[ \"$1\" = serve-stdio ] || exit 1\ncat\n");
            fs::write(&source, &executable).unwrap();
            let output = |tool: &str| {
                let result = Command::new(tool)
                    .stdin(fs::File::open(&source).unwrap())
                    .output()
                    .unwrap();
                assert!(result.status.success());
                result.stdout
            };
            (
                output("gzip"),
                String::from_utf8(output("cksum")).unwrap(),
                executable,
            )
        };
        let (x64, armv6, arm64) = (build("x64"), build("armv6"), build("arm64"));
        let hello = b"RDH1\0\n\xff";
        let server = BundledServer {
            x64: ServerImage {
                gzip: &x64.0,
                cksum: &x64.1,
            },
            armv6: ServerImage {
                gzip: &armv6.0,
                cksum: &armv6.1,
            },
            arm64: ServerImage {
                gzip: &arm64.0,
                cksum: &arm64.1,
            },
        };
        let command = server.command(hello.len());
        let run = |machine: &str, send: &[u8]| {
            let mut child = Command::new("sh")
                .env("HOME", home)
                .env("MACHINE", machine)
                .env("PATH", format!("{}:/usr/bin:/bin", home.display()))
                .args(["-c", &command])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            // An unsupported machine's shell can exit before it reads this.
            let _ = child.stdin.take().unwrap().write_all(send);
            child.wait_with_output().unwrap()
        };
        let dir = home.join(".rmde");
        let binary = dir.join("rmde-server");
        for unsupported in [
            "Darwin arm64",
            "Linux i686",
            "Linux armv5tel",
            "Linux armv7b",
            "Linux riscv64",
        ] {
            let failed = run(unsupported, hello);
            assert!(!failed.status.success() && failed.stdout.is_empty() && !dir.exists());
        }
        for (machine, arch, expected) in [
            ("Linux x86_64", ServerArch::X64, &x64.2),
            ("Linux amd64", ServerArch::X64, &x64.2),
            ("Linux armv6l", ServerArch::Armv6, &armv6.2),
            ("Linux armv7l", ServerArch::Armv6, &armv6.2),
            ("Linux armv8l", ServerArch::Armv6, &armv6.2),
            ("Linux armhf", ServerArch::Armv6, &armv6.2),
            ("Linux aarch64", ServerArch::Arm64, &arm64.2),
            ("Linux arm64", ServerArch::Arm64, &arm64.2),
        ] {
            let run = |bytes: &[u8]| run(machine, bytes);
            let declined = run(hello);
            let (prompt, _) = prefix(&declined.stdout[..]).unwrap();
            assert_eq!(prompt, Some(ConnectPrompt::Install(arch)));
            assert!(!binary.exists());
            let mut upload = hello.to_vec();
            server.image(arch).upload(&mut upload, hello).unwrap();
            let result = run(&upload);
            assert!(result.status.success(), "{machine} {result:?}");
            assert_eq!(result.stdout, [declined.stdout.as_slice(), hello].concat());
            assert_eq!(fs::read_to_string(&binary).unwrap(), *expected);
            for path in [&dir, &binary] {
                assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
            }
            assert_eq!(run(hello).stdout, hello);
            fs::write(&binary, b"prior version").unwrap();
            let update = run(hello);
            assert_eq!(
                prefix(&update.stdout[..]).unwrap().0,
                Some(ConnectPrompt::Update(arch))
            );
            assert!(!run(&upload[..upload.len() / 2]).status.success());
            let wrong = if arch == ServerArch::X64 {
                ServerArch::Arm64
            } else {
                ServerArch::X64
            };
            let mut mismatched = hello.to_vec();
            server.image(wrong).upload(&mut mismatched, hello).unwrap();
            assert!(!run(&mismatched).status.success());
            assert_eq!(fs::read(&binary).unwrap(), b"prior version");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            assert_eq!(
                run(&upload).stdout,
                [update.stdout.as_slice(), hello].concat()
            );
            assert_eq!(fs::read_to_string(&binary).unwrap(), *expected);
            fs::remove_file(&binary).unwrap();
        }
        fs::write(&binary, b"#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'rmde-server 9.0.0 (new) build 1 protocol 1'; else cat; fi\n").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let mut next = hello.to_vec();
        next.push(b'=');
        next.extend_from_slice(hello);
        let result = run("Linux aarch64", &next);
        assert!(result.status.success(), "{result:?}");
        let (prompt, rest) = prefix(&result.stdout[..]).unwrap();
        assert_eq!(prompt, Some(ConnectPrompt::NewerServer { protocol: 1 }));
        assert!(rest.is_empty());
        assert!(result.stdout.ends_with(hello));
        fs::remove_file(&binary).unwrap();
        symlink(&uname, &binary).unwrap();
        assert!(!run("Linux x86_64", hello).status.success());
    }
}
