// SPDX-License-Identifier: Apache-2.0
//! Address parsing and server suggestions shared by the native login windows.
use crate::connections::{self, Connection};
use glob::Pattern;
use rdcore::Profile;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::net::Ipv6Addr;
use std::path::{Path, PathBuf};

pub const USER_HINT: &str = "Ask when connecting";
pub const USER_ERROR: &str = "Enter an SSH user name without spaces, @ or a port.";
pub const ADDRESS_HINT: &str = "Enter a server or user@server:port.";
const PORT_ERROR: &str = "The SSH port must be a number from 1 to 65535.";

pub fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && !user.starts_with('-')
        && !user.contains(['@', ':'])
        && !user.contains(|c: char| c.is_whitespace() || c.is_control())
}

pub fn port(text: &str) -> Result<u16, &'static str> {
    text.parse()
        .ok()
        .filter(|p| *p != 0 && text.bytes().all(|b| b.is_ascii_digit()))
        .ok_or(PORT_ERROR)
}

/// Brackets disambiguate an IPv6 literal with a port. Pass the bare literal
/// to OpenSSH so host matching and known_hosts still work.
pub fn destination(
    input: &str,
    separate_port: &str,
) -> Result<(String, Option<u16>), &'static str> {
    let input = input.trim();
    let (user, authority) = match input.rsplit_once('@') {
        Some((user, host)) if valid_user(user) => (Some(user), host),
        Some(_) => return Err(USER_ERROR),
        None => (None, input),
    };
    let ipv6 = |s: &str| {
        let ip = match s.split_once('%') {
            Some((ip, zone)) if !zone.is_empty() && !zone.contains(['%', ':']) => ip,
            Some(_) => return false,
            None => s,
        };
        ip.parse::<Ipv6Addr>().is_ok()
    };
    let (host, inline) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, suffix) = rest.split_once(']').ok_or(ADDRESS_HINT)?;
        if !ipv6(host) {
            return Err(ADDRESS_HINT);
        }
        (
            host,
            if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or(ADDRESS_HINT)?)
            },
        )
    } else if ipv6(authority) {
        (authority, None)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if host.is_empty()
        || host.starts_with('-')
        || host.contains(['[', ']', '/'])
        || host.contains(|c: char| c.is_control() || c.is_whitespace())
    {
        return Err(ADDRESS_HINT);
    }
    let mut number = inline.map(port).transpose()?;
    if !separate_port.trim().is_empty() {
        let other = port(separate_port.trim())?;
        if number.is_some_and(|p| p != other) {
            return Err("Conflicting SSH ports. Specify the port in one place.");
        }
        number = Some(other);
    }
    let login = match user {
        Some(name) => format!("{name}@{host}"),
        None => host.to_owned(),
    };
    Ok((login, number))
}

#[derive(Clone, Default)]
struct Hosts(Vec<(bool, Pattern)>);

impl Hosts {
    fn matches(&self, host: &str) -> bool {
        let mut matched = false;
        for (exclude, pattern) in &self.0 {
            if pattern.matches(host) {
                if *exclude {
                    return false;
                }
                matched = true;
            }
        }
        matched
    }
}

/// Read only declarative hints. Never run Match exec or connect while
/// populating the list. OpenSSH evaluates the original config at login.
#[derive(Default)]
struct Config {
    hosts: Vec<String>,
    users: Vec<(Vec<Hosts>, String)>,
    ports: Vec<(Vec<Hosts>, u16)>,
    files: usize,
}

impl Config {
    fn read(&mut self, path: &Path, base: &Path, parents: &[Hosts]) {
        if parents.len() >= 12 || self.files >= 128 {
            return;
        }
        self.files += 1;
        if !path
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024)
        {
            return;
        }
        let Ok(data) = std::fs::read_to_string(path) else {
            return;
        };
        let all = || Hosts(vec![(false, Pattern::new("*").unwrap())]);
        let mut scope = all();
        for line in data.trim_start_matches('\u{feff}').lines() {
            let line = line.trim_start();
            let Some((keyword, rest)) = line.split_once(|c: char| c == '=' || c.is_whitespace())
            else {
                continue;
            };
            let rest = rest.trim_start().trim_start_matches('=').trim_start();
            match keyword.to_ascii_lowercase().as_str() {
                "host" => {
                    scope = Hosts::default();
                    for item in shlex::split(rest).unwrap_or_default() {
                        let pattern = item.trim_start_matches('!');
                        if !item.starts_with('!')
                            && !item.contains(['*', '?'])
                            && destination(&item, "").is_ok()
                            && parents
                                .iter()
                                .all(|group| group.matches(&item.to_ascii_lowercase()))
                        {
                            self.hosts.push(item.clone());
                        }
                        if let Ok(p) = Pattern::new(&pattern.to_ascii_lowercase()) {
                            scope.0.push((item.starts_with('!'), p));
                        }
                    }
                }
                "match" => {
                    scope = if rest.eq_ignore_ascii_case("all") {
                        all()
                    } else {
                        Hosts::default()
                    };
                }
                "user" | "port" if !scope.0.is_empty() => {
                    if let Some(value) = shlex::split(rest).and_then(|v| v.into_iter().next()) {
                        let mut conditions = parents.to_vec();
                        conditions.push(scope.clone());
                        if keyword.eq_ignore_ascii_case("port") {
                            if let Ok(number) = port(&value) {
                                self.ports.push((conditions, number));
                            }
                        } else if !value.is_empty() {
                            self.users.push((conditions, value));
                        }
                    }
                }
                "include" if !scope.0.is_empty() => {
                    // Directives inside a conditional Include only apply
                    // when both the parent and the included Host match.
                    let mut conditions = parents.to_vec();
                    conditions.push(scope.clone());
                    #[cfg(windows)]
                    let rest = &rest.replace('\\', "/");
                    for name in shlex::split(rest).unwrap_or_default() {
                        let path = if let Some(name) = name.strip_prefix("~/") {
                            let Some(home) = home() else { continue };
                            home.join(name)
                        } else {
                            base.join(name)
                        };
                        if let Ok(paths) = glob::glob(&path.to_string_lossy()) {
                            for path in paths.flatten().take(128) {
                                self.read(&path, base, &conditions);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn first<'a, T>(rules: &'a [(Vec<Hosts>, T)], host: &str) -> Option<&'a T> {
        let host = host.to_ascii_lowercase();
        rules.iter().find_map(|(conditions, value)| {
            conditions
                .iter()
                .all(|scope| scope.matches(&host))
                .then_some(value)
        })
    }

    fn user(&self, host: &str) -> Option<&str> {
        Self::first(&self.users, host).map(String::as_str)
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

pub struct Logins {
    pub initial: Connection,
    pub entries: Vec<Connection>,
    config: Config,
    default_port: Option<u16>,
    default_profile: Profile,
    profiles: RefCell<HashMap<String, Profile>>,
    // A choice made before typing a host survives partial addresses and list selection.
    pending: Cell<Option<Profile>>,
}

impl Logins {
    pub fn load(recent: Option<&Path>, file: Option<&Path>, defaults: Connection) -> Self {
        let mut config = Config::default();
        let folder = home().map(|h| h.join(".ssh"));
        if let Some(file) = file {
            if file != Path::new("none") {
                config.read(file, folder.as_deref().unwrap_or(Path::new(".")), &[]);
            }
        } else {
            if let Some(dir) = folder {
                config.read(&dir.join("config"), &dir, &[]);
            }
            #[cfg(windows)]
            let system = std::env::var_os("ProgramData").map(|p| PathBuf::from(p).join("ssh"));
            #[cfg(unix)]
            let system = Some(PathBuf::from("/etc/ssh"));
            if let Some(dir) = system {
                config.read(&dir.join("ssh_config"), &dir, &[]);
            }
        }
        let settings = recent.map(connections::load).unwrap_or_default();
        let mut entries = settings.recent;
        let recent_count = entries.len();
        let mut seen: HashSet<_> = entries
            .iter()
            .map(|c| c.address().to_ascii_lowercase())
            .collect();
        for computer in config.hosts.drain(..) {
            if seen.insert(computer.to_ascii_lowercase()) {
                entries.push(Connection {
                    computer,
                    ..defaults.clone()
                });
            }
        }
        let mut logins = Self {
            default_port: defaults.port,
            default_profile: defaults.profile,
            initial: defaults,
            entries: Vec::new(),
            config,
            profiles: RefCell::new(settings.profiles),
            pending: Cell::new(None),
        };
        for entry in &mut entries[..recent_count] {
            // Opening the dialog with --no-vp8 or --glass also overrides saved logins.
            entry.vp8 &= logins.initial.vp8;
            entry.glass |= logins.initial.glass;
            logins.apply_profile(entry, false);
        }
        // Suggestions alone must leave the address field empty.
        if recent_count > 0 {
            logins.initial = entries[0].clone();
        }
        logins.entries = entries;
        logins
    }

    pub fn apply_profile(&self, login: &mut Connection, explicit: bool) {
        if login.port.is_none() {
            login.configured_port = Config::first(&self.config.ports, login.host()).copied();
        }
        if !explicit {
            login.profile = self
                .pending
                .get()
                .or_else(|| self.profiles.borrow().get(&login.server_key()).copied())
                .unwrap_or(self.default_profile);
        }
    }

    pub fn destination(&self, address: &str) -> Result<Connection, &'static str> {
        let (computer, port) = destination(address, "")?;
        let mut login = Connection {
            computer,
            port: port.or(self.default_port),
            ..Connection::default()
        };
        self.apply_profile(&mut login, false);
        Ok(login)
    }

    pub fn profile_index(&self, address: &str) -> usize {
        let profile = self
            .destination(address)
            .map(|c| c.profile)
            .unwrap_or_else(|_| self.pending.get().unwrap_or(self.default_profile));
        connections::PROFILES
            .iter()
            .position(|&(p, _)| p == profile)
            .unwrap()
    }

    pub fn select_profile(&self, address: &str, index: usize) {
        let Some(&(profile, _)) = connections::PROFILES.get(index) else {
            return;
        };
        if let Ok(login) = self.destination(address) {
            self.profiles
                .borrow_mut()
                .insert(login.server_key(), profile);
            self.pending.set(None);
        } else {
            self.pending.set(Some(profile));
        }
    }

    pub fn user<'a>(&'a self, address: &'a str) -> Option<&'a str> {
        if let Some((user, _)) = address.rsplit_once('@') {
            return Some(user).filter(|name| !name.is_empty());
        }
        let (host, _) = destination(address, "").ok()?;
        self.config.user(&host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separate_user_host_and_port_for_openssh() {
        for (input, computer, port) in [
            ("host", "host", None),
            (" me@host:2222 ", "me@host", Some(2222)),
            ("192.0.2.1:1", "192.0.2.1", Some(1)),
            ("me@2001:db8::22", "me@2001:db8::22", None),
            ("[fe80::1%en0]:65535", "fe80::1%en0", Some(65535)),
            ("me@[2001:db8::1]:2200", "me@2001:db8::1", Some(2200)),
        ] {
            let parts = destination(input, "").unwrap();
            assert_eq!(parts, (computer.into(), port));
            let c = Connection {
                computer: parts.0,
                port,
                ..Connection::default()
            };
            assert_eq!(c.address(), input.trim());
            let ssh = c.target(&rdcore::Target::new("")).unwrap();
            assert_eq!((ssh.destination.as_str(), ssh.port), (computer, port));
        }
        assert_eq!(
            destination("host", "2222"),
            destination("host:2222", "2222")
        );
        assert!(destination("host:22", "2222").is_err());
    }

    #[test]
    fn reject_malformed_addresses_before_login() {
        for name in [
            "",
            "@host",
            "user@",
            "a@@h",
            "-l",
            "u@-l",
            "bad host",
            "test\nhost",
            "a:b@host",
            "host:",
            "host:0",
            "host:-1",
            "host:65536",
            "host:+22",
            "host:22:23",
            "[host]:22",
            "[::1",
            "[::1]bad",
            "[::1]:",
            "[::1%]:22",
        ] {
            assert!(destination(name, "").is_err(), "{name}");
        }
    }

    fn index(profile: Profile) -> usize {
        connections::PROFILES
            .iter()
            .position(|p| p.0 == profile)
            .unwrap()
    }

    #[test]
    fn experience_follows_the_address_and_port_even_when_the_user_changes() {
        let tmp = std::env::temp_dir().join(format!("rmde-experience-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let config = tmp.join("config");
        let history = tmp.join("settings").join("connections.json");
        std::fs::write(
            &config,
            "Host work\n Port 2222\nHost * !other\n Port 2200\n",
        )
        .unwrap();
        let open = || Logins::load(Some(&history), Some(&config), Connection::default());
        let login = open();
        login.select_profile("alice@work", index(Profile::Low));
        let mut alice = login.destination("alice@work").unwrap();
        assert_eq!(alice.profile, Profile::Low);
        assert_eq!(alice.configured_port, Some(2222));
        assert_eq!(alice.target(&rdcore::Target::new("")).unwrap().port, None);
        alice.identity = Some("alice.key".into());
        alice.glass = true;
        assert!(!history.exists());
        connections::remember(&history, &alice).unwrap();

        let login = open();
        assert_eq!(login.profile_index("bob@WORK:2222"), index(Profile::Low));
        assert_eq!(login.profile_index("work:22"), index(Profile::Medium));
        assert_eq!(
            login.profile_index("different:2222"),
            index(Profile::Medium)
        );
        let mut bob = login.destination("bob@WORK:2222").unwrap();
        assert!(bob.identity.is_none() && !bob.glass);
        bob.profile = Profile::High;
        login.apply_profile(&mut bob, true);
        assert_eq!(bob.profile, Profile::High);
        connections::remember(&history, &bob).unwrap();

        let login = open();
        assert_eq!(
            login
                .entries
                .iter()
                .map(Connection::address)
                .collect::<Vec<_>>(),
            ["bob@WORK:2222", "alice@work", "work"]
        );
        assert_eq!(login.profile_index("work"), index(Profile::High));
        assert_eq!(login.entries[1].identity, alice.identity);
        assert!(login.entries[1].glass);
        assert_eq!(login.profile_index("alice@work"), index(Profile::High));
        assert_eq!(login.profile_index("other"), index(Profile::Medium));
        login.select_profile("other:22", index(Profile::HugeLatency));
        assert_eq!(
            login.profile_index("user@other"),
            index(Profile::HugeLatency)
        );
        login.select_profile("alice@[2001:db8::7]:2222", index(Profile::Low));
        assert_eq!(
            login.profile_index("bob@[2001:db8:0::7]:2222"),
            index(Profile::Low)
        );
        assert_eq!(
            login.profile_index("bob@[2001:db8::7]:2223"),
            index(Profile::Medium)
        );

        std::fs::write(&config, "Host work\n Port 2200\n").unwrap();
        let changed = open();
        assert_eq!(changed.profile_index("work"), index(Profile::Medium));
        assert_eq!(changed.profile_index("work:2222"), index(Profile::High));
        for i in 0..11 {
            let new_host = changed.destination(&format!("host{i}")).unwrap();
            connections::remember(&history, &new_host).unwrap();
        }
        assert_eq!(open().profile_index("work:2222"), index(Profile::High));
        std::fs::write(&config, "Host work\n Port 2222\n").unwrap();
        assert_eq!(open().profile_index("work"), index(Profile::High));
        let reset = open().destination("work").unwrap();
        connections::remember(
            &history,
            &Connection {
                profile: Profile::Medium,
                ..reset
            },
        )
        .unwrap();
        assert_eq!(
            open().profile_index("alice@work:2222"),
            index(Profile::Medium)
        );
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn choosing_experience_before_an_address_only_changes_the_next_success() {
        let tmp = std::env::temp_dir().join(format!("rmde-pending-{}", std::process::id()));
        let path = tmp.join("connections.json");
        let open = || Logins::load(Some(&path), Some(Path::new("none")), Connection::default());
        let first = open();
        first.select_profile("one", index(Profile::Low));
        connections::remember(&path, &first.destination("one").unwrap()).unwrap();
        let before = std::fs::read(&path).unwrap();
        let next = open();
        next.select_profile("", index(Profile::High));
        for field in [
            "",
            "a",
            "alice@",
            "alice@one:",
            "alice@one:22",
            "other",
            "one",
        ] {
            assert_eq!(next.profile_index(field), index(Profile::High));
        }
        let _failed = next.destination("other").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(open().profile_index("one"), index(Profile::Low));
        let chosen = next.destination("bob@one:22").unwrap();
        assert_eq!(chosen.profile, Profile::High);
        connections::remember(&path, &chosen).unwrap();
        let saved = open();
        assert_eq!(saved.profile_index("one"), index(Profile::High));
        assert_eq!(saved.profile_index("one:2222"), index(Profile::Medium));
        assert_eq!(saved.profile_index("other"), index(Profile::Medium));
        std::fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn recent_logins_precede_concrete_aliases_and_users_follow_config_order() {
        let tmp = std::env::temp_dir().join(format!("rmde-login-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let config = tmp.join("config");
        let history = tmp.join("recent").join("connections.json");
        let extra = tmp.join("only this host.conf");
        std::fs::write(&extra, "User alice\n").unwrap();
        std::fs::write(
            &config,
            format!(
                "Host work prod !skip\n Include \"{}\"\nHost *.dev !private.dev\nUser=tester\n\
             hOsT work home # aliases\n User other\nHost no-user\n HostName box.example\n\
             Match exec whatever\n User dynamic\n",
                extra.display()
            ),
        )
        .unwrap();
        let last = Connection {
            computer: "home".into(),
            ..Connection::default()
        };
        connections::remember(&history, &last).unwrap();
        let logins = Logins::load(Some(&history), Some(&config), Connection::default());
        assert_eq!(logins.initial, last);
        assert_eq!(
            logins
                .entries
                .iter()
                .map(Connection::address)
                .collect::<Vec<_>>(),
            ["home", "work", "prod", "no-user"]
        );
        assert_eq!(logins.user("WORK:2222"), Some("alice"));
        assert_eq!(logins.user("bob@work:2222"), Some("bob"));
        assert_eq!(logins.user("home"), Some("other"));
        assert_eq!(logins.user("box.dev"), Some("tester"));
        for host in ["private.dev", "no-user", "unknown"] {
            assert_eq!(logins.user(host), None);
        }
        let empty = Logins::load(None, Some(Path::new("none")), Connection::default());
        assert!(empty.entries.is_empty());
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
