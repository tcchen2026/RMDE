// SPDX-License-Identifier: Apache-2.0
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

struct Asset {
    name: &'static str,
    len: usize,
    sha256: [u8; 32],
    data: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/fonts.rs"));

fn matches(path: &Path, asset: &Asset) -> io::Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() != asset.len as u64 {
        return Ok(false);
    }
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(<[u8; 32]>::from(hash.finalize()) == asset.sha256)
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // A new sibling prevents writes through an old font or config symlink.
    let mut random = [0; 8];
    rustix::rand::getrandom(&mut random, rustix::rand::GetRandomFlags::empty())?;
    let temporary = path.with_file_name(format!(".font-{:016x}.tmp", u64::from_ne_bytes(random)));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn install(home: &Path) -> io::Result<PathBuf> {
    let directory = home.join(".cache/rdehost/fonts");
    fs::create_dir_all(&directory)?;
    for asset in ASSETS {
        let path = directory.join(asset.name);
        if !matches(&path, asset)? {
            let bytes = lz4_flex::block::decompress(asset.data, asset.len)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            replace(&path, &bytes)?;
        }
    }
    Ok(directory)
}

fn xml_path(path: &Path) -> io::Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "font path is not UTF-8"))?;
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

fn fontconfig(
    fonts: &Path,
    cache: &Path,
    system: Option<&Path>,
    antialias: bool,
) -> io::Result<String> {
    let mut text =
        "<?xml version=\"1.0\"?><!DOCTYPE fontconfig SYSTEM \"fonts.dtd\"><fontconfig>\n"
            .to_owned();
    if let Some(system) = system {
        text.push_str(&format!("<include>{}</include>\n", xml_path(system)?));
    }
    text.push_str(&format!(
        "<dir>{}</dir><cachedir>{}</cachedir>\n",
        xml_path(fonts)?,
        xml_path(cache)?
    ));
    text.push_str("<alias binding=\"strong\"><family>monospace</family><prefer><family>VibeOffice Mono</family></prefer></alias>\n");
    for family in ["sans-serif", "serif"] {
        text.push_str(&format!("<alias><family>{family}</family><default><family>VibeOffice Mono</family></default></alias>\n"));
    }
    text.push_str(&format!("<match target=\"font\"><edit name=\"antialias\" mode=\"assign\"><bool>{antialias}</bool></edit><edit name=\"hinting\" mode=\"assign\"><bool>true</bool></edit><edit name=\"hintstyle\" mode=\"assign\"><const>hintfull</const></edit><edit name=\"rgba\" mode=\"assign\"><const>none</const></edit></match>\n"));
    text.push_str("</fontconfig>\n");
    Ok(text)
}

pub fn configure(home: &Path, runtime: &Path, antialias: bool) -> io::Result<()> {
    let fonts = install(home)?;
    let cache = home.join(".cache/rdehost/fontconfig");
    fs::create_dir_all(&cache)?;
    let system = Path::new("/etc/fonts/fonts.conf");
    let text = fontconfig(
        &fonts,
        &cache,
        system.is_file().then_some(system),
        antialias,
    )?;
    replace(&runtime.join("fonts.conf"), text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::unix::fs::{symlink, MetadataExt},
        process::Command,
    };

    fn directory(name: &str) -> PathBuf {
        let path =
            crate::test_support::scratch().join(format!("fonts-{}-{name}", std::process::id()));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn cache_preserves_matching_files_and_repairs_missing_changed_and_linked_files() {
        let home = directory("cache");
        let fonts = install(&home).unwrap();
        let before: Vec<_> = ASSETS
            .iter()
            .map(|a| {
                let path = fonts.join(a.name);
                assert!(matches(&path, a).unwrap());
                let metadata = fs::metadata(path).unwrap();
                (metadata.ino(), metadata.mtime(), metadata.mtime_nsec())
            })
            .collect();
        install(&home).unwrap();
        for (asset, expected) in ASSETS.iter().zip(before) {
            let metadata = fs::metadata(fonts.join(asset.name)).unwrap();
            assert_eq!(
                (metadata.ino(), metadata.mtime(), metadata.mtime_nsec()),
                expected
            );
        }
        fs::write(fonts.join(ASSETS[0].name), vec![0; ASSETS[0].len]).unwrap();
        fs::remove_file(fonts.join(ASSETS[1].name)).unwrap();
        fs::remove_file(fonts.join(ASSETS[2].name)).unwrap();
        let victim = home.join("keep");
        fs::write(&victim, b"leave this alone").unwrap();
        symlink(&victim, fonts.join(ASSETS[2].name)).unwrap();
        install(&home).unwrap();
        assert_eq!(fs::read(victim).unwrap(), b"leave this alone");
        for asset in ASSETS {
            assert!(matches(&fonts.join(asset.name), asset).unwrap());
        }
    }

    fn fc(config: &Path, command: &str, args: &[&str]) -> String {
        let output = Command::new(command)
            .args(args)
            .env("FONTCONFIG_FILE", config)
            .env("HOME", config.parent().unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    #[test]
    fn fontconfig_selects_the_cached_family_and_cjk_without_system_fonts() {
        let home = directory("lookup & paths");
        let fonts = install(&home).unwrap();
        let cache = home.join("font-cache");
        fs::create_dir(&cache).unwrap();
        let config = home.join("fonts.conf");
        for antialias in [false, true] {
            configure(&home, &home, antialias).unwrap();
            let family = fc(
                &config,
                "fc-match",
                &["-f", "%{family}\n%{file}\n", "monospace"],
            );
            assert!(family.starts_with("VibeOffice Mono\n"), "{family}");
            assert!(family.contains(fonts.to_str().unwrap()), "{family}");
            fs::write(
                &config,
                fontconfig(&fonts, &cache, None, antialias).unwrap(),
            )
            .unwrap();
            let found = fc(
                &config,
                "fc-match",
                &[
                    "-f",
                    "%{family}\n%{file}\n%{antialias}\n",
                    "sans-serif:charset=4e2d",
                ],
            );
            assert!(found.starts_with("VibeOffice Mono\n"), "{found}");
            assert!(found.contains("vibeoffice-mono-cjk.ttf"), "{found}");
            assert_eq!(
                found.lines().last(),
                Some(if antialias { "True" } else { "False" })
            );
            let listed = fc(&config, "fc-list", &["-f", "%{file}\n"]);
            let files: std::collections::BTreeSet<_> = listed.lines().collect();
            assert_eq!(files.len(), 2, "{listed}");
            assert!(
                files
                    .iter()
                    .all(|p| Path::new(p).parent() == Some(fonts.as_path())),
                "{listed}"
            );
        }
    }
}
