// SPDX-License-Identifier: Apache-2.0
use rdproto::wire::Result;
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Config {
    pub width: i32,
    pub height: i32,
    pub max_bps: u32,
    pub demo: bool,
    pub app_argv: Option<Vec<String>>,
    pub autostart: Vec<Vec<String>>,
    pub text_antialias: bool,
    pub test_pixel_budget: Option<usize>,
    pub test_xwayland: Option<PathBuf>,
    /// Less than 1 GB of RAM: resize-v1 requests are capped at 1920x1080.
    pub small: bool,
}

pub(crate) fn pixel_budget() -> usize {
    let mut info = std::mem::MaybeUninit::<libc::sysinfo>::uninit();
    let ram = unsafe {
        if libc::sysinfo(info.as_mut_ptr()) == 0 {
            let info = info.assume_init();
            u128::from(info.totalram) * u128::from(info.mem_unit)
        } else {
            0
        }
    };
    (ram / 4).clamp(64 * 1024 * 1024, usize::MAX as u128) as usize
}

impl Default for Config {
    fn default() -> Self {
        let mut info = std::mem::MaybeUninit::<libc::sysinfo>::uninit();
        let small = unsafe {
            libc::sysinfo(info.as_mut_ptr()) == 0 && {
                let info = info.assume_init();
                u128::from(info.totalram) * u128::from(info.mem_unit) < 1024 * 1024 * 1024
            }
        };
        Self {
            width: if small { 1280 } else { 1920 },
            height: if small { 720 } else { 1080 },
            max_bps: 10000000,
            demo: false,
            app_argv: None,
            autostart: vec![],
            text_antialias: false,
            test_pixel_budget: None,
            test_xwayland: None,
            small,
        }
    }
}

impl Config {
    pub fn load(path: &Path, uid: u32) -> Result<Self> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        let metadata = file.metadata().map_err(|e| e.to_string())?;
        if !metadata.is_file()
            || (metadata.uid() != 0 && metadata.uid() != uid)
            || metadata.mode() & 0o022 != 0
            || metadata.len() > 65536
        {
            return Err("unsafe session config".into());
        }
        let mut bytes = vec![];
        file.take(65537)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 65536 {
            return Err("session config too large".into());
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        Self::parse(value)
    }
    pub fn parse(value: Value) -> Result<Self> {
        let object = value
            .as_object()
            .ok_or("session config must be an object")?;
        let allowed = [
            "server_max_bps",
            "width",
            "height",
            "read_budget",
            "compose_tiles",
            "demo",
            "app_argv",
            "native_x11",
            "app_backend",
            "x11_display",
            "autostart",
            "text_antialias",
            "_test_pixel_budget_bytes",
            "_test_xwayland",
        ];
        if object.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err("unknown configuration key".into());
        }
        let mut cfg = Self::default();
        let number = |key: &str, default: i64, lo: i64, hi: i64| -> Result<i64> {
            let n = match object.get(key) {
                Some(v) => v
                    .as_i64()
                    .ok_or_else(|| format!("configuration range: {key}"))?,
                None => default,
            };
            if !(lo..=hi).contains(&n) {
                return Err(format!("configuration range: {key}"));
            }
            Ok(n)
        };
        let boolean = |key: &str, default: bool| -> Result<bool> {
            match object.get(key) {
                Some(v) => v.as_bool().ok_or_else(|| format!("invalid {key}")),
                None => Ok(default),
            }
        };
        cfg.width = number("width", cfg.width.into(), 320, 3840)? as i32;
        cfg.height = number("height", cfg.height.into(), 200, 2160)? as i32;
        cfg.max_bps = number("server_max_bps", cfg.max_bps.into(), 4096, 10000000)? as u32;
        number("read_budget", 524288, 16384, 67108864)?;
        number("compose_tiles", 128, 1, 2048)?;
        cfg.demo = boolean("demo", false)?;
        cfg.text_antialias = boolean("text_antialias", false)?;
        if object.contains_key("_test_pixel_budget_bytes") {
            cfg.test_pixel_budget =
                Some(number("_test_pixel_budget_bytes", 0, 1, i64::MAX)? as usize);
        }
        if let Some(path) = object.get("_test_xwayland") {
            let path = path.as_str().filter(|s| !s.contains('\0') && s.len() <= 4096)
                .ok_or("invalid _test_xwayland")?;
            if !Path::new(path).is_absolute() { return Err("_test_xwayland must be an absolute path".into()); }
            cfg.test_xwayland = Some(path.into());
        }
        if boolean("native_x11", false)?
            || object.get("app_backend").is_some_and(|v| v != "wayland")
            || object.get("x11_display").is_some_and(|v| !v.is_null())
        {
            return Err("Xwayland starts automatically; explicit X11 backend settings are unsupported".into());
        }
        fn argv(v: &Value) -> Result<Vec<String>> {
            let list = v.as_array().ok_or("argv must be an array")?;
            let list: Vec<_> = list
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.contains('\0'))
                        .map(str::to_string)
                        .ok_or("invalid argv".to_string())
                })
                .collect::<Result<_>>()?;
            if list.is_empty() || (!Path::new(&list[0]).is_absolute()
                && !["builtin:terminal", "builtin:files", "builtin:notepad"].contains(&list[0].as_str())) {
                return Err("argv requires an absolute executable or a built-in app".into());
            }
            Ok(list)
        }
        if let Some(v) = object.get("app_argv").filter(|v| !v.is_null()) {
            cfg.app_argv = Some(argv(v)?);
        }
        if let Some(v) = object.get("autostart") {
            cfg.autostart = v
                .as_array()
                .ok_or("autostart must be an array")?
                .iter()
                .map(argv)
                .collect::<Result<_>>()?;
        }
        Ok(cfg)
    }
    pub fn applications(&self) -> Vec<Vec<String>> {
        let mut apps = vec![];
        if let Some(argv) = &self.app_argv {
            apps.push(argv.clone());
        } else if self.demo {
            apps.push(vec![PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../build/gtk-eight")
                .to_string_lossy()
                .into_owned()]);
        }
        apps.extend(self.autostart.clone());
        apps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_new_desktop_starts_empty_unless_autostart_is_configured() {
        let missing = std::env::temp_dir().join(format!("no-session-{}.json", std::process::id()));
        let uid = rustix::process::getuid().as_raw();
        assert!(Config::load(&missing, uid).unwrap().applications().is_empty());
        let example =
            serde_json::from_str(include_str!("../../deploy/session.json.example")).unwrap();
        assert!(Config::parse(example).unwrap().applications().is_empty());
        let custom = Config::parse(json!({"autostart":[["builtin:terminal"]]})).unwrap();
        assert_eq!(custom.applications(), vec![vec!["builtin:terminal"]]);
    }

    #[test]
    fn default_speed_leaves_the_ceiling_to_the_client() {
        assert_eq!(Config::default().max_bps, 10000000);
        assert_eq!(Config::parse(json!({})).unwrap().max_bps, 10000000);
        let example =
            serde_json::from_str(include_str!("../../deploy/session.json.example")).unwrap();
        assert_eq!(Config::parse(example).unwrap().max_bps, 10000000);
        assert_eq!(
            Config::parse(json!({"server_max_bps": 128000}))
                .unwrap()
                .max_bps,
            128000
        );
    }

    #[test]
    fn validates_config_ranges_and_literal_argv() {
        for v in [
            json!([]),
            json!({"width":true}),
            json!({"width":8192}),
            json!({"height":199}),
            json!({"server_max_bps":4095}),
            json!({"unknown":0}),
            json!({"app_argv":[]}),
            json!({"app_argv":["relative"]}),
            json!({"app_argv":["/bin/sh","a\u{0}"]}),
            json!({"autostart":[[]]}),
            json!({"text_antialias":1}),
            json!({"xwayland_path":"/usr/bin/Xwayland"}),
            json!({"_test_xwayland":"relative"}),
            json!({"_test_xwayland":null}),
        ] {
            assert!(Config::parse(v.clone()).is_err(), "{v}");
        }
        let c=Config::parse(json!({"demo":false,"app_argv":["/bin/echo","$(untouched)"],"autostart":[["/bin/true"]]})).unwrap();
        assert_eq!(
            c.applications(),
            vec![vec!["/bin/echo", "$(untouched)"], vec!["/bin/true"]]
        );
        assert!(!c.text_antialias);
    }
}
