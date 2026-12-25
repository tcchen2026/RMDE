// SPDX-License-Identifier: Apache-2.0
//! Recent connections with their options, newest first, in
//! `$XDG_CONFIG_HOME/rdeclient/connections.json` (mode 0600). Nothing secret
//! is stored: ssh asks for passwords and passphrases each time.
use crate::display::Display;
use rdcore::{Profile, Target};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const RECENT: usize = 10;
pub const DEFAULT_COMMAND: &str = "~/.rmde/rmde-server serve-stdio";
macro_rules! server_image {
    ($arch:literal) => {
        rdcore::ServerImage {
            gzip: include_bytes!(concat!("../../../../build/payload/", $arch, "/rmde-server.gz")),
            cksum: include_str!(concat!("../../../../build/payload/", $arch, "/cksum")),
        }
    };
}

static SERVER: rdcore::BundledServer = rdcore::BundledServer {
    x64: server_image!("x64"),
    armv6: server_image!("armv6"),
    arm64: server_image!("arm64"),
};

pub fn takeover_notice(host: &str) -> (String, String) {
    (
        format!("Another client took over your desktop on {host}."),
        "Your desktop and applications are still running.\n\n\
         To use this server at the same time, each person needs a separate Linux user account.".into(),
    )
}

#[cfg(not(target_os = "macos"))]
pub const DISCONNECT_MESSAGE: &str = "Your desktop and applications will keep running in the background. Reconnect to continue where you left off.";

pub const RELEASES: &str = "https://github.com/tcchen2026/RMDE/releases/latest";

pub struct Prompt {
    pub title: String,
    pub message: String,
    pub actions: &'static [&'static str],
}

pub fn connect_prompt(request: rdcore::ConnectPrompt, address: &str) -> Prompt {
    use rdcore::ConnectPrompt::*;
    match request {
        Existing { attached: true, .. } => Prompt {
            title: format!("Take over the desktop on {address}?"),
            message: "Another client is using this account. Taking over disconnects that client \
                      and keeps the applications open. Logging off closes all applications.".into(),
            actions: &["Take Over", "Log Off…"],
        },
        Existing { attached: false, .. } => Prompt {
            title: format!("A desktop is running on {address}."),
            message: "Connect to continue where you left off, or log off to close the applications \
                      and start a new desktop.".into(),
            actions: &["Connect", "Log Off…"],
        },
        LogOff(_) => Prompt {
            title: format!("Log off the desktop on {address}?"),
            message: "All applications in this desktop will close. Unsaved work will be lost. \
                      RMDE will connect to a new desktop.".into(),
            actions: &["Log Off"],
        },
        NewerServer { protocol } => {
            let compatibility = if protocol == rdcore::PROTOCOL_VERSION {
                format!("Both use protocol {protocol}. You can try connecting with this client.")
            } else {
                format!("The server uses protocol {protocol}. This client uses protocol {}. \
                         Connecting may fail.", rdcore::PROTOCOL_VERSION)
            };
            Prompt {
                title: "Update RMDE Client?".into(),
                message: format!("The server on {address} is newer than this client. {compatibility}\n\n\
                                  Update opens the latest RMDE release on GitHub."),
                actions: &["Update", "Try Connecting"],
            }
        }
        Install(arch) | Update(arch) => {
            let (actions, reason): (&[&str], _) = if matches!(request, Install(_)) {
                (&["Install"], "RMDE Server is missing. It will be installed only in your remote home directory.")
            } else {
                (&["Update"], "RMDE will replace only the server file in your remote home directory. Running desktops will stay open.")
            };
            Prompt {
                title: format!("{} RMDE Server on {address}?", actions[0]),
                message: format!("{reason}\n\nLinux {}  ·  ~/.rmde/rmde-server\n\nNo root access is needed. \
                                  This will not change system settings or affect other users.", arch.label()),
                actions,
            }
        }
    }
}

/// Returns true when the connection should continue. The URL is always local policy.
pub fn answer_prompt(request: rdcore::ConnectPrompt, session: &rdcore::Session, button: Option<usize>) -> bool {
    use rdcore::ConnectPrompt::*;
    if session.status().state != rdcore::State::Connecting {
        return true;
    }
    match (request, button) {
        (NewerServer { .. }, Some(0)) => {
            open_releases();
            return false;
        }
        (Existing { .. }, Some(1)) => session.request_logoff(),
        (NewerServer { .. }, Some(1)) | (_, Some(0)) => session.approve_prompt(),
        _ => return false,
    }
    true
}

fn open_releases() {
    #[cfg(all(unix, not(target_os = "macos")))]
    let ok = gtk4::gio::AppInfo::launch_default_for_uri(RELEASES, None::<&gtk4::gio::AppLaunchContext>).is_ok();
    #[cfg(target_os = "macos")]
    let ok = std::process::Command::new("/usr/bin/open").arg(RELEASES).status().is_ok_and(|s| s.success());
    #[cfg(windows)]
    let ok = unsafe {
        use windows::core::{w, HSTRING, PCWSTR};
        use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let url = HSTRING::from(RELEASES);
        ShellExecuteW(None, w!("open"), PCWSTR(url.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL).0 as usize > 32
    };
    if !ok {
        eprintln!("RMDE: open {RELEASES} to update the client.");
    }
}

/// The profile chooses colour depth and a ceiling below the host's limit.
pub const PROFILES: [(Profile, &str); 4] = [
    (Profile::Low, "Low (under 2 Mbps)"),
    (Profile::Medium, "Medium (2–10 Mbps)"),
    (Profile::High, "High (over 10 Mbps)"),
    (Profile::HugeLatency, "Huge latency (satellite)"),
];

/// Where system key combinations (Alt+Tab, Super) go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keys {
    Local,
    Remote,
    FullScreen,
}

impl Keys {
    pub const ALL: [(Keys, &'static str, &'static str); 3] = [
        (Keys::Local, "local", "On this computer"),
        (Keys::Remote, "remote", "On the remote computer"),
        (
            Keys::FullScreen,
            "fullscreen",
            "Only when using the full screen",
        ),
    ];

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|k| k.0 == self).unwrap().1
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|k| k.1 == name).map(|k| k.0)
    }
}

pub const VP8_LABEL: &str = "Use VP8 for smoother animations and video";
pub const VP8_HELP: &str = "Uses more CPU on the server.\nYou can turn this off for office work.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// The ssh destination, `[user@]host`.
    pub computer: String,
    pub identity: Option<PathBuf>,
    pub port: Option<u16>,
    /// Use the current SSH config for profile selection without forcing -p.
    pub configured_port: Option<u16>,
    /// Only an explicit subsystem request bypasses remote command selection.
    pub remote_command: Option<String>,
    pub profile: Profile,
    pub fullscreen: bool,
    pub display: Display,
    pub glass: bool,
    pub vp8: bool,
    pub connection_bar: bool,
    pub keys: Keys,
    pub clipboard: bool,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            computer: String::new(),
            identity: None,
            port: None,
            configured_port: None,
            remote_command: Some(DEFAULT_COMMAND.into()),
            profile: Profile::Medium,
            fullscreen: true,
            display: Display::default(),
            glass: false,
            vp8: true,
            connection_bar: true,
            keys: Keys::FullScreen,
            clipboard: true,
        }
    }
}

/// An empty field uses the same installer and bridge as a fresh login.
pub fn remote_command(value: &str) -> String {
    let command = value.trim();
    if command.is_empty() {
        DEFAULT_COMMAND
    } else {
        command
    }
    .to_owned()
}

impl Connection {
    pub fn command_field(&self) -> &str {
        self.remote_command
            .as_deref()
            .filter(|s| *s != DEFAULT_COMMAND)
            .unwrap_or("")
    }

    pub fn server_key(&self) -> String {
        let host = self.host();
        let port = self.port.or(self.configured_port).unwrap_or(22);
        let (name, zone) = host.split_at(host.find('%').unwrap_or(host.len()));
        if let Ok(ip) = name.parse::<std::net::Ipv6Addr>() {
            format!("[{ip}{zone}]:{port}")
        } else {
            format!("{}:{port}", host.to_ascii_lowercase())
        }
    }

    /// Keep the SSH port separate internally, but visible in the recent list.
    pub fn address(&self) -> String {
        match self.port {
            None => self.computer.clone(),
            Some(_) if self.computer.is_empty() => String::new(),
            Some(port) if self.host().contains(':') => {
                let prefix = &self.computer[..self.computer.len() - self.host().len()];
                format!("{prefix}[{}]:{port}", self.host())
            }
            Some(port) => format!("{}:{port}", self.computer),
        }
    }

    /// The host part, for titles and messages.
    pub fn host(&self) -> &str {
        self.computer
            .rsplit_once('@')
            .map_or(&self.computer, |(_, host)| host)
    }

    /// `base` supplies what the dialog doesn't set: the ssh program and config.
    pub fn target(&self, base: &Target) -> Result<Target, String> {
        let mut target = base.clone();
        target.destination = self.computer.clone();
        target.port = self.port;
        target.identity = self.identity.clone();
        target.remote_command = self.remote_command.clone();
        target.bundled_server =
            (self.remote_command.as_deref() == Some(DEFAULT_COMMAND)).then_some(&SERVER);
        target.glass = self.glass;
        target.vp8 = self.vp8;
        target.clipboard = self.clipboard;
        target.profile = self.profile;
        Ok(target)
    }

    fn json(&self) -> Value {
        json!({
            "computer": self.computer,
            "identity": self.identity.as_ref().map(|p| p.to_string_lossy()),
            "port": self.port,
            "remote_command": self.remote_command,
            "fullscreen": self.fullscreen,
            "resolution": self.display.resolution(),
            "scale": self.display.scale(),
            "glass": self.glass,
            "vp8": self.vp8,
            "connection_bar": self.connection_bar,
            "keys": self.keys.name(),
            "clipboard": self.clipboard,
        })
    }

    /// Missing or invalid fields keep their defaults.
    fn parse(value: &Value) -> Option<Self> {
        let mut c = Self {
            computer: value["computer"].as_str().filter(|s| !s.is_empty())?.into(),
            ..Self::default()
        };
        let text = |name: &str| value[name].as_str().filter(|s| !s.is_empty());
        let flag = |name: &str, default: bool| value[name].as_bool().unwrap_or(default);
        c.identity = text("identity").map(PathBuf::from);
        c.port = value["port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0);
        c.remote_command = Some(remote_command(text("remote_command").unwrap_or_default()));
        c.fullscreen = flag("fullscreen", c.fullscreen);
        if let Some(resolution) = text("resolution") {
            let _ = c.display.set_resolution(resolution);
        }
        if let Some(scale) = text("scale") {
            let _ = c.display.set_scale(scale);
        }
        c.glass = flag("glass", false);
        c.vp8 = flag("vp8", c.vp8);
        c.connection_bar = flag("connection_bar", c.connection_bar);
        c.keys = text("keys").and_then(Keys::parse).unwrap_or(c.keys);
        c.clipboard = flag("clipboard", c.clipboard);
        Some(c)
    }
}

pub fn path() -> Option<PathBuf> {
    #[cfg(unix)]
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
    #[cfg(windows)]
    let config = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())?;
    Some(config.join("rdeclient/connections.json"))
}

/// Server preferences survive eviction from the ten most recent logins.
#[derive(Default)]
pub struct Settings {
    pub recent: Vec<Connection>,
    pub profiles: HashMap<String, Profile>,
}

pub fn load(path: &Path) -> Settings {
    let value: Value = fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let recent = value["recent"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Connection::parse)
        .take(RECENT)
        .collect();
    let profiles = value["profiles"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, name)| Some((key.clone(), Profile::parse(name.as_str()?)?)))
        .collect();
    Settings { recent, profiles }
}

/// Commit the login and its server preference together after WELCOME.
pub fn remember(path: &Path, connection: &Connection) -> io::Result<()> {
    let Settings {
        mut recent,
        mut profiles,
    } = load(path);
    recent.retain(|c| c.computer != connection.computer || c.port != connection.port);
    recent.insert(0, connection.clone());
    recent.truncate(RECENT);
    let list: Vec<_> = recent.iter().map(Connection::json).collect();
    let key = connection.server_key();
    if connection.profile == Profile::Medium {
        profiles.remove(&key);
    } else {
        profiles.insert(key, connection.profile);
    }
    let profiles: Value = profiles
        .into_iter()
        .map(|(key, p)| (key, json!(p.name())))
        .collect();
    write(
        path,
        &json!({"version": 1, "recent": list, "profiles": profiles}),
    )
}

/// Replaces the settings file at `path` (mode 0600, in a 0700 directory)
/// in one step, so a crash leaves the old or the new one.
pub fn write(path: &Path, value: &Value) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("invalid path"))?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(directory)?;
    #[cfg(windows)]
    crate::windows_platform::private_directory(directory)?;
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    #[cfg(windows)]
    match fs::remove_file(&temporary) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let result = (|| {
        #[cfg(unix)]
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        #[cfg(unix)]
        let mut file = options.open(&temporary)?;
        #[cfg(windows)]
        let mut file = crate::windows_platform::private_file(&temporary)?;
        let mut text = serde_json::to_vec_pretty(value)?;
        text.push(b'\n');
        file.write_all(&text)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_save_cleans_up_and_a_stale_temporary_does_not_block_saving() {
        let directory = std::env::temp_dir().join(format!("rdeclient-save-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("blocked.json");
        fs::create_dir(&path).unwrap();
        let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
        assert!(write(&path, &json!({"value": 1})).is_err());
        assert!(!temporary.exists());
        fs::remove_dir(&path).unwrap();
        fs::write(&temporary, "stale").unwrap();
        write(&path, &json!({"value": 2})).unwrap();
        assert!(!temporary.exists());
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            json!({"value": 2})
        );
        fs::remove_dir_all(directory).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_settings_use_appdata() {
        let previous = std::env::var_os("APPDATA");
        std::env::set_var("APPDATA", r"C:\Users\test\AppData\Roaming");
        assert_eq!(
            path().unwrap(),
            PathBuf::from(r"C:\Users\test\AppData\Roaming\rdeclient\connections.json")
        );
        assert_eq!(
            crate::bbr::path().unwrap(),
            path().unwrap().with_file_name("bbr.json")
        );
        if let Some(value) = previous {
            std::env::set_var("APPDATA", value);
        } else {
            std::env::remove_var("APPDATA");
        }
    }

    #[test]
    fn blank_commands_restore_the_bundled_server_and_custom_commands_are_preserved() {
        for field in [Value::Null, json!(""), json!("   "), json!(DEFAULT_COMMAND)] {
            let c = Connection::parse(&json!({"computer":"host", "remote_command":field})).unwrap();
            assert!(c.command_field().is_empty());
            let target = c.target(&Target::new("")).unwrap();
            assert_eq!(target.remote_command.as_deref(), Some(DEFAULT_COMMAND));
            assert!(target.bundled_server.is_some());
        }
        let cmd = "/opt/rmde/rmde-server serve-stdio";
        let c = Connection::parse(&json!({"computer":"host", "remote_command":cmd})).unwrap();
        assert_eq!(c.command_field(), cmd);
        assert!(c.target(&Target::new("")).unwrap().bundled_server.is_none());
    }

    #[test]
    fn vp8_defaults_cover_old_settings_and_invalid_fields() {
        for value in [Value::Null, json!(0), json!("false")] {
            let mut entry = json!({"computer":"server"});
            if !value.is_null() {
                entry["vp8"] = value;
            }
            let c = Connection::parse(&entry).unwrap();
            assert!(c.vp8 && c.target(&Target::new("")).unwrap().vp8);
        }
    }

    #[test]
    fn recent_list_round_trip_dedupe_and_mode() {
        let directory =
            std::env::temp_dir().join(format!("rdeclient-recent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        let path = directory.join("rdeclient/connections.json");
        let read_recent = || {
            crate::login::Logins::load(Some(&path), Some(Path::new("none")), Connection::default())
                .entries
        };
        assert!(read_recent().is_empty());
        let first = Connection {
            computer: "alice@vps.example.org".into(),
            identity: Some("/home/alice/.ssh/id_ed25519".into()),
            port: Some(2222),
            configured_port: None,
            remote_command: Some("rdehost serve-stdio".into()),
            profile: Profile::HugeLatency,
            fullscreen: false,
            display: Display::selected(2, 3),
            connection_bar: false,
            keys: Keys::Remote,
            clipboard: false,
            glass: true,
            vp8: false,
        };
        remember(&path, &first).unwrap();
        assert_eq!(read_recent(), vec![first.clone()]);
        let alternate = Connection {
            port: Some(2200),
            ..first.clone()
        };
        remember(&path, &alternate).unwrap();
        assert_eq!(read_recent(), vec![alternate.clone(), first.clone()]);
        let second = Connection {
            computer: "bear@localhost".into(),
            ..Connection::default()
        };
        remember(&path, &second).unwrap();
        let disabled = crate::login::Logins::load(
            Some(&path), Some(Path::new("none")), Connection { vp8: false, glass: true, ..Connection::default() }
        );
        assert!(!disabled.initial.vp8 && disabled.initial.glass);
        assert!(disabled.entries.iter().all(|c| !c.vp8 && c.glass));
        assert!(read_recent()[0].vp8 && !read_recent()[0].glass);
        remember(&path, &first).unwrap();
        assert_eq!(
            read_recent(),
            vec![first.clone(), second.clone(), alternate]
        );
        for i in 0..12 {
            remember(
                &path,
                &Connection {
                    computer: format!("h{i}"),
                    ..Connection::default()
                },
            )
            .unwrap();
        }
        let recent = read_recent();
        assert_eq!((recent.len(), recent[0].computer.as_str()), (10, "h11"));
        let settings = load(&path);
        assert_eq!(settings.profiles.len(), 2);
        assert_eq!(settings.profiles[&first.server_key()], Profile::HugeLatency);
        remember(
            &path,
            &Connection {
                profile: Profile::Medium,
                ..first.clone()
            },
        )
        .unwrap();
        assert!(!load(&path).profiles.contains_key(&first.server_key()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
        // Bad entries are skipped and bad fields keep their defaults.
        fs::write(
            &path,
            r#"{"profiles":{"a:22":"fast"},"recent":[{"computer":""},{"computer":"a","port":0,"keys":"x"},7]}"#,
        )
        .unwrap();
        assert_eq!(
            read_recent(),
            vec![Connection {
                computer: "a".into(),
                ..Connection::default()
            }]
        );
        fs::write(&path, "not json").unwrap();
        assert!(read_recent().is_empty());
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn user_host_and_target() {
        let c = Connection {
            computer: "alice@vps.example.org".into(),
            profile: Profile::High,
            ..Connection::default()
        };
        assert_eq!(c.host(), "vps.example.org");
        let target = c.target(&Target::new("")).unwrap();
        assert_eq!(
            (target.destination.as_str(), target.max_bps, target.profile),
            ("alice@vps.example.org", 10_000_000, Profile::High)
        );
        let c = Connection {
            computer: "vps".into(),
            profile: Profile::Low,
            ..Connection::default()
        };
        assert_eq!(c.host(), "vps");
        let mut base = Target::new("");
        base.max_bps = 64_000;
        let target = c.target(&base).unwrap();
        assert_eq!((target.max_bps, target.profile), (64_000, Profile::Low));
    }
}
