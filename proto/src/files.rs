// SPDX-License-Identifier: Apache-2.0
//! Files notifies a viewer of the remote path. Only the viewer chooses a
//! local path and talks to the SSH server's SFTP subsystem.
use crate::wire;
use serde_json::{json, Value};

pub const EXTENSION: &str = "files-v1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    Upload { folder: String },
    Download { path: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: u32,
    pub request: Request,
}

pub fn valid_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..")
        && name.len() <= 255
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Offer {
    pub fn json(&self, generation: u64) -> Value {
        let (op, path) = match &self.request {
            Request::Upload { folder } => ("upload", folder),
            Request::Download { path } => ("download", path),
        };
        json!({"generation":generation,"op":op,"path":path})
    }

    pub fn parse(id: u32, value: &Value, generation: u64) -> wire::Result<Self> {
        if id == 0 || wire::number(value, "generation")? != generation {
            return Err("stale file request".into());
        }
        let path = value["path"].as_str().ok_or("missing file path")?;
        let relative = path
            .strip_prefix('/')
            .ok_or("expected an absolute file path")?;
        if path.len() > 4096 || !relative.is_empty() && !relative.split('/').all(valid_name) {
            return Err("unsupported file path".into());
        }
        let request = match value["op"].as_str() {
            Some("upload") => Request::Upload {
                folder: path.into(),
            },
            Some("download") if path != "/" => Request::Download { path: path.into() },
            _ => return Err("invalid file operation".into()),
        };
        Ok(Self { id, request })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_paths_round_trip_without_shell_quoting() {
        for request in [
            Request::Upload { folder: "/".into() },
            Request::Download {
                path: "/home/測試/a $b'! [c] #.txt".into(),
            },
        ] {
            let offer = Offer { id: 12, request };
            let value = offer.json(7);
            assert_eq!(Offer::parse(12, &value, 7).unwrap(), offer);
            assert!(Offer::parse(0, &value, 7).is_err());
            assert!(Offer::parse(12, &value, 8).is_err());
        }
    }

    #[test]
    fn malformed_download_paths_are_rejected_before_display() {
        let bad = format!("/{}", "x".repeat(256));
        let too_long = format!("/{}", "x/".repeat(2048));
        for path in [
            "",
            "/",
            "x",
            "/a//b",
            "/x/",
            "/./x",
            "/a/../x",
            "/a\\file",
            "/a:file",
            "/x\ny",
            "/a\0b",
            "/a\u{202e}exe.pdf",
            &bad,
            &too_long,
        ] {
            let value = json!({"generation":1,"op":"download","path":path});
            assert!(Offer::parse(1, &value, 1).is_err(), "{path:?}");
        }
    }
}
