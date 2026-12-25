// SPDX-License-Identifier: Apache-2.0
//! Reading and writing text files: their encoding, byte order mark and
//! line ends stay as they were, and a file that changed meanwhile is never
//! overwritten unasked.
use encoding_rs::{Encoding, UTF_16BE, UTF_16LE, UTF_8};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

pub const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// How the text is stored, apart from its lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub encoding: &'static Encoding,
    pub bom: bool,
    pub crlf: bool,
}

impl Default for Format {
    fn default() -> Self {
        Self { encoding: UTF_8, bom: false, crlf: false }
    }
}

/// The encodings to choose from, with what they are for.
pub const ENCODINGS: [(&Encoding, &str); 9] = [
    (UTF_8, "UTF-8"),
    (UTF_16LE, "UTF-16 LE"),
    (UTF_16BE, "UTF-16 BE"),
    (encoding_rs::GB18030, "GB18030 (Chinese)"),
    (encoding_rs::BIG5, "Big5 (Chinese)"),
    (encoding_rs::SHIFT_JIS, "Shift JIS (Japanese)"),
    (encoding_rs::EUC_KR, "EUC-KR (Korean)"),
    (encoding_rs::WINDOWS_1251, "Windows-1251 (Cyrillic)"),
    (encoding_rs::WINDOWS_1252, "Windows-1252 (Western)"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Version {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
}

impl From<std::fs::Metadata> for Version {
    fn from(m: std::fs::Metadata) -> Self {
        Self {
            device: m.dev(), inode: m.ino(), size: m.len(), mode: m.mode(),
            modified: (m.mtime(), m.mtime_nsec()), changed: (m.ctime(), m.ctime_nsec()),
        }
    }
}

pub fn version(path: &Path) -> Result<Option<Version>, String> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(Some(m.into())),
        Ok(_) => Err(format!("{} isn't a regular file.", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !path.is_symlink() => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Why a file wasn't written.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// It isn't as it was when read.
    Changed,
    /// The encoding lacks some of the characters.
    Unmappable,
    Failed(String),
}

impl From<String> for Refused {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// The text and how it was stored. Without `encoding`, that is guessed.
pub fn load(path: &Path, encoding: Option<&'static Encoding>) -> Result<(String, Format, Version), String> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = crate::open_regular(path).map_err(error)?;
    let before = Version::from(file.metadata().map_err(error)?);
    let too_large = || format!("{} is larger than 16 MB.", path.display());
    if before.size > MAX_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(before.size as usize);
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(error)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(too_large());
    }
    if version(path)? != Some(before) {
        return Err(format!("{} changed while it was read. Try again.", path.display()));
    }
    let (text, encoding, bom) = decode(&bytes, encoding).ok_or_else(|| match encoding {
        Some(e) => format!("{} isn't {} text.", path.display(), e.name()),
        None => format!("{} isn't text that Notepad knows.", path.display()),
    })?;
    let crlf = text.find('\n').is_some_and(|i| text[..i].ends_with('\r'));
    Ok((text, Format { encoding, bom, crlf }, before))
}

fn decode(bytes: &[u8], wanted: Option<&'static Encoding>) -> Option<(String, &'static Encoding, bool)> {
    let marked = Encoding::for_bom(bytes).filter(|(e, _)| wanted.is_none_or(|w| w == *e));
    let (encoding, body) = match (marked, wanted) {
        (Some((encoding, mark)), _) => (encoding, &bytes[mark..]),
        (None, Some(encoding)) => (encoding, bytes),
        (None, None) if std::str::from_utf8(bytes).is_ok() => (UTF_8, bytes),
        (None, None) => (guess(bytes)?, bytes),
    };
    let text = encoding.decode_without_bom_handling_and_without_replacement(body)?;
    Some((text.into_owned(), encoding, marked.is_some()))
}

/// Which legacy encoding a text is in, or None for what isn't text.
fn guess(bytes: &[u8]) -> Option<&'static Encoding> {
    if bytes.iter().any(|b| *b < 32 && !matches!(b, 7..=13 | 27)) {
        return None;
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(bytes, true);
    let guess = detector.guess(None, false);
    // GB18030 holds everything its subset does, for text added later.
    Some(if guess == encoding_rs::GBK { encoding_rs::GB18030 } else { guess })
}

fn encode(text: &str, format: Format) -> Result<Vec<u8>, Refused> {
    let mut bytes = Vec::with_capacity(text.len() + 3);
    let text = if format.crlf { Cow::Owned(text.replace('\n', "\r\n")) } else { Cow::Borrowed(text) };
    let mark = if format.bom { "\u{feff}" } else { "" };
    if format.encoding == UTF_16LE {
        bytes.extend(mark.encode_utf16().chain(text.encode_utf16()).flat_map(u16::to_le_bytes));
    } else if format.encoding == UTF_16BE {
        bytes.extend(mark.encode_utf16().chain(text.encode_utf16()).flat_map(u16::to_be_bytes));
    } else {
        let (body, _, unmappable) = format.encoding.encode(&text);
        if unmappable {
            return Err(Refused::Unmappable);
        }
        if format.encoding == UTF_8 {
            bytes.extend_from_slice(mark.as_bytes());
        }
        bytes.extend_from_slice(&body);
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Err(Refused::Failed("The saved file would exceed the 16 MB editing limit.".into()));
    }
    Ok(bytes)
}

/// The bits a new file leaves out. Asking the kernel through /proc doesn't
/// disturb the host's other threads, as umask() would.
fn umask() -> u32 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    status.lines().find_map(|l| u32::from_str_radix(l.strip_prefix("Umask:")?.trim(), 8).ok()).unwrap_or(0o077)
}

/// Keep the temporary file private until its contents are complete. Follow
/// an existing symlink to its target and recheck the version before rename.
pub fn store(path: &Path, text: &str, format: Format, expected: Option<Version>) -> Result<Version, Refused> {
    let error = |e: std::io::Error| format!("{}: {e}", path.display());
    let bytes = encode(text, format)?;
    if version(path)? != expected {
        return Err(Refused::Changed);
    }
    let target = if expected.is_some() {
        std::fs::canonicalize(path).map_err(error)?
    } else {
        path.to_path_buf()
    };
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
    temp.write_all(&bytes).map_err(error)?;
    if let Some(old) = expected {
        temp.as_file().set_permissions(std::fs::Permissions::from_mode(old.mode & 0o777)).map_err(error)?;
    } else {
        temp.as_file().set_permissions(std::fs::Permissions::from_mode(0o666 & !umask())).map_err(error)?;
    }
    temp.as_file().sync_all().map_err(error)?;
    let file = if expected.is_some() {
        if version(&target)? != expected || version(path)? != expected {
            return Err(Refused::Changed);
        }
        temp.persist(&target)
    } else {
        temp.persist_noclobber(&target)
    }.map_err(|e| if e.error.kind() == std::io::ErrorKind::AlreadyExists { Refused::Changed } else { error(e.error).into() })?;
    if let Ok(dir) = std::fs::File::open(parent) {
        dir.sync_all().map_err(error)?;
    }
    Ok(file.metadata().map_err(error)?.into())
}

#[cfg(test)]
mod tests {
    use super::super::tests::dir;
    use super::*;

    #[test]
    fn follows_a_file_link_but_refuses_pipes_and_dangling_links() {
        use rustix::fs::{mkfifoat, Mode, CWD};
        let d = dir("save-links");
        let path = d.join("link");
        std::os::unix::fs::symlink("target", &path).unwrap();
        assert!(store(&path, "text", Format::default(), None).is_err());
        std::fs::write(d.join("target"), "old").unwrap();
        let (_, format, stamp) = load(&path, None).unwrap();
        store(&path, "new", format, Some(stamp)).unwrap();
        assert!(path.is_symlink());
        assert_eq!(std::fs::read_to_string(d.join("target")).unwrap(), "new");
        let fifo = d.join("pipe");
        mkfifoat(CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        assert!(load(&fifo, None).is_err());
    }

    #[test]
    fn every_encoding_round_trips_and_legacy_text_is_recognized() {
        let d = dir("encodings");
        for (encoding, text) in [
            (UTF_16LE, "Notes 中文 🙂"), (UTF_16BE, "Notes 中文 🙂"), (UTF_8, "Notes 中文 🙂"),
            (encoding_rs::GB18030, "这是一个文本文件，用来测试编码的识别。"),
            (encoding_rs::BIG5, "這是一個文字檔案，用來測試編碼的識別。"),
            (encoding_rs::SHIFT_JIS, "これは文字コードを調べるためのテキストです。"),
            (encoding_rs::EUC_KR, "이것은 인코딩을 확인하기 위한 텍스트입니다."),
            (encoding_rs::WINDOWS_1251, "Это текст для проверки кодировки файла."),
            (encoding_rs::WINDOWS_1252, "Ça marche très bien, à bientôt, déjà vu."),
        ] {
            let path = d.join(encoding.name());
            let format = Format { encoding, bom: encoding.output_encoding() != encoding, crlf: true };
            let _ = std::fs::remove_file(&path);
            store(&path, &format!("{text}\n{text}\n"), format, None).unwrap();
            let (read, found, _) = load(&path, None).unwrap();
            assert_eq!((read.replace("\r\n", "\n"), found), (format!("{text}\n{text}\n"), format), "{}", encoding.name());
            assert!(load(&path, Some(encoding)).is_ok());
        }
        assert!(load(&d.join("GBK"), None).is_err(), "no such file");
        assert_eq!(encode("中文", Format { encoding: encoding_rs::WINDOWS_1252, ..Format::default() }), Err(Refused::Unmappable));
        assert_eq!(encode("€", Format { encoding: encoding_rs::WINDOWS_1252, ..Format::default() }), Ok(vec![0x80]));
        std::fs::write(d.join("binary"), [0x89, b'P', 0xff, 0xd8, 0, 0, 1, 2]).unwrap();
        assert!(load(&d.join("binary"), None).unwrap_err().contains("isn't text"));
        assert!(load(&d.join("windows-1252"), Some(UTF_8)).unwrap_err().contains("isn't UTF-8 text"));
    }

    #[test]
    fn a_new_file_has_the_usual_permissions() {
        let path = dir("new-mode").join("new");
        store(&path, "x", Format::default(), None).unwrap();
        let plain = path.with_file_name("plain");
        std::fs::write(&plain, "x").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().mode();
        assert_eq!(mode(&path), mode(&plain));
        assert_eq!(store(&path, "y", Format::default(), None), Err(Refused::Changed));
    }
}
