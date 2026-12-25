// SPDX-License-Identifier: Apache-2.0
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub generic: String,
    pub keywords: String,
    pub category: String,
    pub icon: rdui::Icon,
    pub class: String,
    pub argv: Vec<String>,
    pub terminal: bool,
    pub directory: Option<PathBuf>,
    /// The MIME types it opens.
    pub types: Vec<String>,
    /// Where a file goes in `argv`, and whether as a file: URI. None: it
    /// takes no files.
    pub file: Option<(usize, bool)>,
}

#[derive(Default, PartialEq, Eq)]
pub struct Catalog {
    pub entries: Vec<Entry>,
}

pub fn capped(text: &str, limit: usize) -> &str {
    let mut end = limit.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

impl Catalog {
    pub fn load(roots: &[PathBuf]) -> Self {
        let mut catalog = Self::default();
        use rdui::Icon;
        for (id, name, icon) in [
            ("terminal", "Terminal", Icon::Terminal),
            ("files", "Files", Icon::Folder),
            ("notepad", "Notepad", Icon::Notepad),
        ] {
            catalog.entries.push(Entry {
                id: format!("builtin:{id}"),
                name: name.into(),
                generic: String::new(),
                keywords: String::new(),
                category: rdapps::shell::BUILTIN_CATEGORY.into(),
                icon,
                class: String::new(),
                argv: vec![format!("builtin:{id}")],
                terminal: false,
                directory: None,
                types: Vec::new(),
                file: None,
            });
        }
        let mut seen = BTreeSet::new();
        for root in roots {
            let applications = root.join("applications");
            let mut files = Vec::new();
            desktop_files(&applications, &mut files);
            files.sort();
            for path in files {
                let id = path
                    .strip_prefix(&applications)
                    .unwrap()
                    .to_string_lossy()
                    .replace('/', "-");
                // A hidden user entry masks the system entry too.
                if !seen.insert(id.clone()) {
                    continue;
                }
                let Some(bytes) = limited_read(&path, 1024 * 1024) else {
                    continue;
                };
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                let fields = desktop_fields(text);
                let Some(entry) = entry(id, &fields) else {
                    continue;
                };
                catalog.entries.push(entry);
            }
        }
        catalog.entries[3..].sort_by(|a, b| {
            a.name
                .to_lowercase()
                .cmp(&b.name.to_lowercase())
                .then(a.id.cmp(&b.id))
        });
        catalog
    }

    pub fn launchers(&self) -> Vec<rdapps::shell::Launcher> {
        self.entries.iter().map(|e| rdapps::shell::Launcher {
            id: e.id.clone(), name: e.name.clone(), generic: e.generic.clone(),
            keywords: e.keywords.clone(), category: e.category.clone(),
            icon: e.icon, class: e.class.clone(),
        }).collect()
    }

    /// The apps that take files, for Files' "Open with".
    pub fn file_apps(&self) -> Vec<rdapps::files::FileApp> {
        self.entries.iter().filter(|e| e.file.is_some()).map(|e| rdapps::files::FileApp {
            id: e.id.clone(), name: e.name.clone(), icon: e.icon, types: e.types.clone(),
        }).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }
}

impl Entry {
    /// The command that opens `path`.
    pub fn opening(&self, path: &str) -> Vec<String> {
        let mut argv = self.argv.clone();
        if let Some((at, uri)) = self.file {
            let escape = |b: u8| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { char::from(b).to_string() } else { format!("%{b:02X}") };
            argv.insert(at, if uri { format!("file://{}", path.bytes().map(escape).collect::<String>()) } else { path.into() });
        }
        argv
    }
}

fn desktop_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        // Do not follow directory symlinks: desktop IDs must stay beneath applications/.
        if kind.is_dir() {
            desktop_files(&path, files);
        } else if path.extension().is_some_and(|ext| ext == "desktop") {
            files.push(path);
        }
    }
}

fn limited_read(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn desktop_fields(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let mut main = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            main = line == "[Desktop Entry]";
            continue;
        }
        if !main {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if let Some(value) = unescape(value) {
            fields.insert(key.to_owned(), value);
        }
    }
    fields
}

fn unescape(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        out.push(if ch == '\\' {
            match chars.next()? {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '\\' => '\\',
                _ => return None,
            }
        } else {
            ch
        });
    }
    Some(out)
}

fn entry(id: String, fields: &BTreeMap<String, String>) -> Option<Entry> {
    let value = |key| fields.get(key).map(String::as_str).unwrap_or("");
    let contains = |key| value(key).split(';').any(|part| part == "RemoteDE");
    if value("Type") != "Application"
        || value("Hidden") == "true"
        || value("NoDisplay") == "true"
        || (!value("OnlyShowIn").is_empty() && !contains("OnlyShowIn"))
        || contains("NotShowIn")
    {
        return None;
    }
    let name = value("Name");
    if name.is_empty() {
        return None;
    }
    let (argv, file) = exec_argv(value("Exec"))?;
    Some(Entry {
        id,
        name: capped(name, 64).into(),
        generic: capped(value("GenericName"), 64).into(),
        keywords: capped(value("Keywords"), 128).into(),
        category: rdapps::shell::category(value("Categories")).into(),
        icon: rdapps::shell::icon(value("Categories")),
        class: capped(value("StartupWMClass"), 64).into(),
        argv,
        terminal: value("Terminal") == "true",
        directory: (!value("Path").is_empty()).then(|| PathBuf::from(value("Path"))),
        types: value("MimeType").split(';').filter(|t| !t.is_empty()).take(256).map(String::from).collect(),
        file,
    })
}

type Command = (Vec<String>, Option<(usize, bool)>);

// Desktop Exec quoting is not shell syntax; never run the result through a shell.
/// The arguments without their field codes, and where a file would go.
fn exec_argv(text: &str) -> Option<Command> {
    let mut args = Vec::new();
    let mut file = None;
    let mut arg = String::new();
    let mut quoted = false;
    let mut started = false;
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' => {
                arg.push(chars.next()?);
                started = true;
            }
            '%' => match chars.next()? {
                '%' => {
                    arg.push('%');
                    started = true;
                }
                // Only one that is an argument by itself.
                code @ ('f' | 'F' | 'u' | 'U') if !started => file = file.or(Some((args.len(), matches!(code, 'u' | 'U')))),
                'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'i' | 'c' | 'k' | 'v' | 'm' => {}
                _ => return None,
            },
            ch if ch.is_whitespace() && !quoted => {
                if started {
                    args.push(std::mem::take(&mut arg));
                    started = false;
                }
            }
            ch => {
                arg.push(ch);
                started = true;
            }
        }
    }
    if quoted {
        return None;
    }
    if started {
        args.push(arg);
    }
    let file = file.filter(|&(at, _)| at > 0);
    (!args.is_empty() && !args[0].is_empty()).then_some((args, file))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let base = std::env::var_os("TMPDIR")
                .map(PathBuf::from)
                .expect("TMPDIR");
            let path = base.join(format!(
                "shell-catalog-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn put(&self, path: &str, bytes: &[u8]) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn catalog_precedence_filters_and_utf8_caps() {
        let dir = Directory::new();
        dir.put(
            "system/applications/hidden.desktop",
            b"[Desktop Entry]\nType=Application\nName=Hidden\nExec=true\n",
        );
        dir.put(
            "user/applications/hidden.desktop",
            b"[Desktop Entry]\nHidden=true\n",
        );
        dir.put(
            "system/applications/excluded.desktop",
            b"[Desktop Entry]\nType=Application\nName=Excluded\nExec=true\nOnlyShowIn=Other;\n",
        );
        dir.put(
            "system/applications/no.desktop",
            b"[Desktop Entry]\nType=Application\nName=No\nExec=true\nNotShowIn=RemoteDE;\n",
        );
        dir.put("system/applications/menu/test.desktop", format!("[Desktop Entry]\nType=Application\nName={}\nExec=app %U\nMimeType=image/png;text/html;\nOnlyShowIn=RemoteDE;\nTerminal=true\nCategories=Network;WebBrowser;\nStartupWMClass=Test\n[Desktop Action Other]\nName=Wrong\nExec=wrong\n", "中".repeat(30)).as_bytes());
        let catalog = Catalog::load(&[dir.0.join("user"), dir.0.join("system")]);
        assert_eq!(catalog.entries.len(), 4);
        let app = catalog.get("menu-test.desktop").unwrap();
        assert_eq!(app.name, "中".repeat(21));
        assert_eq!(app.argv, ["app"]);
        assert!(app.terminal);
        assert_eq!((app.icon, app.class.as_str()), (rdui::Icon::Browser, "Test"));
        assert_eq!(app.opening("/a b/中"), ["app", "file:///a%20b/%E4%B8%AD"]);
        assert_eq!(catalog.file_apps().iter().map(|a| (a.id.as_str(), a.types.len())).collect::<Vec<_>>(), [("menu-test.desktop", 2)]);
        assert_eq!(catalog.launchers().len(), 4);
        assert_eq!(catalog.entries[0].category, rdapps::shell::BUILTIN_CATEGORY);
    }

    #[test]
    fn exec_quotes_field_codes_and_literal_shell_text() {
        let (argv, file) = exec_argv(r#""/a path/app" "a b" %U %% "$(touch nope)""#).unwrap();
        assert_eq!((argv, file), (["/a path/app", "a b", "%", "$(touch nope)"].map(String::from).to_vec(), Some((2, true))));
        assert_eq!(exec_argv("app --file=%f").unwrap().1, None);
        assert!(exec_argv("app %x").is_none());
        assert!(exec_argv("app \"unfinished").is_none());
        assert_eq!(unescape(r"one\stwo\\three"), Some("one two\\three".into()));
    }

}
