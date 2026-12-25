// SPDX-License-Identifier: Apache-2.0
use crate::connections::Connection;
use rdcore::{Profile, Target};
use std::ffi::OsString;
use std::path::PathBuf;

pub const HELP: &str = "[options] [destination]
  Without a destination, the connection dialog opens.
  Destination: [user@]server[:port] or [user@][IPv6]:port
  -p PORT  -i IDENTITY  -F SSH_CONFIG  --remote-command CMD  --ssh-program PATH
  The GUI detects Linux x64, ARMv6 or ARM64 and offers to install the matching server in ~/.rmde/.
  Default remote command is ~/.rmde/rmde-server serve-stdio.
  --version                show the build version
  --subsystem              use the rdehost SSH subsystem (requires a destination)
  --speed auto|lan|128K|1M|... (bytes/s, K=1024, M=1048576; default auto)
  --profile low|medium|high|huge-latency (default medium)
  --no-vp8                 disable VP8 animation and video encoding on the server
  --glass                  frost what is behind title bars, menus and the terminal
  --fullscreen | --window  full screen (the default) or a window
  --resolution auto|WxH    virtual desktop size, e.g. 1920x1080 (default auto)
  --scale auto|PERCENT     DPI for automatic resolution, e.g. 150% (default system)
  --headless               no UI; requires destination and --control-file
  --takeover               allow one takeover in headless mode
  --control-file PATH      enable authenticated loopback WebSocket control";

pub struct Options {
    /// An empty computer opens the connection dialog.
    pub connection: Connection,
    /// The ssh program and config; the destination comes from `connection`.
    pub ssh: Target,
    pub control_file: Option<PathBuf>,
    pub headless: bool,
    pub explicit_profile: bool,
}

fn utf8(value: OsString) -> Result<String, String> {
    value
        .into_string()
        .map_err(|_| "expected UTF-8 text".into())
}

pub fn speed(value: &str) -> Result<u32, String> {
    if value == "auto" || value == "lan" {
        return Ok(10_000_000);
    }
    let (digits, scale) = if let Some(n) = value.strip_suffix('K') {
        (n, 1024)
    } else if let Some(n) = value.strip_suffix('M') {
        (n, 1024 * 1024)
    } else {
        (value, 1)
    };
    digits
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|n| (4096..=10_000_000).contains(n))
        .ok_or_else(|| "speed must be auto, lan or 4096..10000000 bytes/s (K or M suffix)".into())
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut args = args.into_iter();
    let mut connection = Connection::default();
    let mut ssh = Target::new("");
    #[cfg(target_os = "macos")]
    {
        ssh.ssh_program = "/usr/bin/ssh".into();
    }
    #[cfg(windows)]
    {
        ssh.ssh_program = crate::windows_platform::system_ssh().map_err(|e| e.to_string())?;
    }
    let mut control_file = None;
    let mut headless = false;
    let mut explicit_profile = false;
    let mut view = false;
    let mut positional = false;
    while let Some(arg) = args.next() {
        if !positional {
            let flag = arg.to_str().unwrap_or("");
            if flag == "--help" || flag == "-h" {
                return Ok(None);
            }
            if flag == "--" {
                positional = true;
                continue;
            }
            if flag == "--headless" {
                headless = true;
                continue;
            }
            if flag == "--no-vp8" {
                connection.vp8 = false;
                continue;
            }
            if flag == "--glass" {
                connection.glass = true;
                continue;
            }
            if flag == "--subsystem" {
                connection.remote_command = None;
                continue;
            }
            if flag == "--takeover" {
                ssh.takeover = true;
                continue;
            }
            if matches!(flag, "--fullscreen" | "--window") {
                view = true;
                connection.fullscreen = flag == "--fullscreen";
                continue;
            }
            if flag.starts_with('-') {
                if !matches!(
                    flag,
                    "-p" | "-i"
                        | "-F"
                        | "--remote-command"
                        | "--ssh-program"
                        | "--speed"
                        | "--profile"
                        | "--resolution"
                        | "--scale"
                        | "--control-file"
                ) {
                    return Err(format!("unknown option: {flag}"));
                }
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value for {flag}"))?;
                match flag {
                    "-p" => connection.port = Some(crate::login::port(&utf8(value)?)?),
                    "-i" => connection.identity = Some(value.into()),
                    "-F" => ssh.ssh_config = Some(value.into()),
                    "--remote-command" => {
                        let command = utf8(value)?;
                        connection.remote_command =
                            Some(crate::connections::remote_command(&command));
                    }
                    "--ssh-program" => ssh.ssh_program = value.into(),
                    "--speed" => {
                        let value = utf8(value)?;
                        ssh.max_bps = speed(&value)?;
                    }
                    "--resolution" => {
                        view = true;
                        connection.display.set_resolution(&utf8(value)?)?;
                    }
                    "--scale" => {
                        view = true;
                        connection.display.set_scale(&utf8(value)?)?;
                    }
                    "--profile" => {
                        explicit_profile = true;
                        connection.profile = Profile::parse(&utf8(value)?)
                            .ok_or("profile must be low, medium, high or huge-latency")?;
                    }
                    "--control-file" => control_file = Some(PathBuf::from(value)),
                    _ => unreachable!(),
                }
                continue;
            }
        }
        if !connection.computer.is_empty() {
            return Err("only one destination is allowed".into());
        }
        connection.computer = utf8(arg)?;
        if connection.computer.is_empty() || connection.computer.starts_with('-') {
            return Err("a valid SSH destination is required".into());
        }
    }
    if connection.remote_command.is_none() && connection.computer.is_empty() {
        return Err("--subsystem requires a destination".into());
    }
    if headless && view {
        return Err("--headless has no window options".into());
    }
    if ssh.takeover && !headless {
        return Err("--takeover requires --headless".into());
    }
    if control_file
        .as_ref()
        .is_some_and(|p| p.as_os_str().is_empty())
    {
        return Err("--control-file needs a path".into());
    }
    if headless && (control_file.is_none() || connection.computer.is_empty()) {
        return Err("--headless requires a destination and --control-file PATH".into());
    }
    if !connection.computer.is_empty() {
        let port = connection.port.map(|p| p.to_string()).unwrap_or_default();
        (connection.computer, connection.port) =
            crate::login::destination(&connection.computer, &port)?;
    }
    Ok(Some(Options {
        connection,
        ssh,
        control_file,
        headless,
        explicit_profile,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_port_and_explicit_port_agree_in_either_order() {
        for args in [
            ["alice@server:2222", "-p", "2222"],
            ["-p", "2222", "alice@server:2222"],
        ] {
            let c = parse(args.map(OsString::from)).unwrap().unwrap().connection;
            assert_eq!((c.computer.as_str(), c.port), ("alice@server", Some(2222)));
        }
        assert!(parse(["-p", "22", "server:2222"].map(OsString::from)).is_err());
    }

    #[test]
    fn command_line_and_rate_limits() {
        let options = parse(
            [
                "--headless",
                "--control-file",
                "control.json",
                "-p",
                "2222",
                "-i",
                "key",
                "-F",
                "config",
                "--ssh-program",
                "wrapper",
                "--remote-command",
                "rdehost serve-stdio",
                "--speed",
                "128K",
                "--profile",
                "huge-latency",
                "--no-vp8",
                "--glass",
                "bear@localhost",
            ]
            .map(OsString::from),
        )
        .unwrap()
        .unwrap();
        let target = options.connection.target(&options.ssh).unwrap();
        assert_eq!(target.destination, "bear@localhost");
        assert_eq!(target.port, Some(2222));
        assert_eq!(target.max_bps, 131072);
        assert_eq!(target.profile, Profile::HugeLatency);
        assert!(!target.vp8 && target.glass);
        assert_eq!(
            target.remote_command.as_deref(),
            Some("rdehost serve-stdio")
        );
        assert_eq!(target.identity, Some("key".into()));
        assert_eq!(target.ssh_config, Some("config".into()));
        assert_eq!(target.ssh_program, PathBuf::from("wrapper"));
        assert!(target.bundled_server.is_none());
        assert!(options.headless);
        // A destination alone opens full screen, as mstsc does.
        let gui = parse(["bear@localhost"].map(OsString::from))
            .unwrap()
            .unwrap();
        assert!(gui.connection.fullscreen && !gui.headless);
        assert_eq!(gui.connection.profile, Profile::Medium);
        assert!(gui.connection.vp8 && !gui.connection.glass);
        assert!(gui.connection.target(&gui.ssh).unwrap().bundled_server.is_some());
        assert_eq!(
            gui.connection.remote_command.as_deref(),
            Some("~/.rmde/rmde-server serve-stdio")
        );
        for empty in ["", "   "] {
            let login = parse(["--remote-command", empty, "bear@localhost"].map(OsString::from))
                .unwrap()
                .unwrap();
            assert!(login.connection.command_field().is_empty());
            assert!(login
                .connection
                .target(&login.ssh)
                .unwrap()
                .bundled_server
                .is_some());
        }
        let subsystem = parse(["--subsystem", "bear@localhost"].map(OsString::from))
            .unwrap()
            .unwrap();
        assert_eq!(subsystem.connection.remote_command, None);
        assert!(subsystem.connection.target(&subsystem.ssh).unwrap().bundled_server.is_none());
        let gui = parse(
            ["--window", "--resolution", "1280x720", "--scale", "150%", "bear@localhost"]
                .map(OsString::from),
        )
        .unwrap()
        .unwrap();
        assert!(!gui.connection.fullscreen && gui.control_file.is_none());
        assert_eq!(gui.connection.display.resolution(), "1280x720");
        assert_eq!(gui.connection.display.scale(), "150%");
        for args in [["--resolution", "0x0"], ["--resolution", "1234x5678"], ["--scale", "0%"]] {
            assert!(parse(args.map(OsString::from)).is_err());
        }
        // No destination: the connection dialog.
        let dialog = parse(["--ssh-program", "fake"].map(OsString::from))
            .unwrap()
            .unwrap();
        assert!(dialog.connection.computer.is_empty());
        assert_eq!(speed("auto").unwrap(), 10_000_000);
        assert_eq!(speed("lan").unwrap(), 10_000_000);
        assert_eq!(speed("1M").unwrap(), 1048576);
        for value in ["0", "4095", "10M", "-1", "99999999999M", "slow"] {
            assert!(speed(value).is_err(), "{value}");
        }
        for args in [
            vec!["--headless", "bear"],
            vec!["--headless", "--control-file", "c"],
            vec!["--headless", "--window", "--control-file", "c", "bear"],
            vec!["--control-file", "", "bear"],
            vec!["--headless", "--control-file", "c", "--", "-bad"],
            vec!["--", ""],
            vec!["--unknown"],
            vec!["--subsystem"],
            vec!["-p", "0"],
            vec!["--speed", "fast"],
            vec!["--profile"],
            vec!["--profile", "fast"],
            vec!["--profile", "Medium"],
        ] {
            assert!(parse(args.into_iter().map(OsString::from)).is_err());
        }
    }
}
