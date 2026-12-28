// SPDX-License-Identifier: Apache-2.0
use super::*;

fn key(key: Key, ctrl: bool) -> Event {
    Event::Key { key, mods: Mods { ctrl, ..Mods::default() }, text: None }
}

fn typed(s: &str) -> Event {
    Event::Key { key: Key::Char(s.chars().next().unwrap()), mods: Mods::default(), text: Some(s.into()) }
}

fn notepad(path: Option<&Path>) -> (Notepad, Canvas) {
    let mut n = Notepad::new(path);
    n.event(&Event::Resize { width: 760, height: 420 }, &mut Context::default());
    let mut c = Canvas::new(760, 420);
    n.paint(&mut c);
    (n, c)
}

pub(super) fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdapps-tests").join(format!("notepad-{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

fn asks(n: &Notepad) -> Option<&Ask> {
    match &n.modal {
        Some(Modal::Dialog(_, ask)) => Some(ask),
        _ => None,
    }
}

fn click(n: &mut Notepad, r: Rect) -> Context {
    let (x, y) = (r.x + 4, r.y + 4);
    let mut cx = Context::default();
    n.event(&Event::Down { x, y, button: Button::Left, clicks: 1, mods: Mods::default() }, &mut cx);
    n.event(&Event::Up { x, y, button: Button::Left }, &mut cx);
    cx
}

/// Chooses a menu's item by its label, as the host's menu window does.
fn pick(n: &mut Notepad, cx: Context, label: &str) -> Context {
    let menu = cx.menu.expect("a menu");
    let item = menu.items.iter().position(|i| i.label == label).unwrap_or_else(|| panic!("{label} in {:?}", menu.items));
    assert!(!menu.items[item].disabled);
    let mut cx = Context::default();
    n.event(&Event::Menu(Some(item)), &mut cx);
    cx
}

fn menu(n: &mut Notepad, which: usize) -> Context {
    let at = n.tools.place_of(which);
    click(n, at)
}

#[test]
fn new_and_ctrl_n_open_another_empty_notepad() {
    let (mut n, _) = notepad(None);
    let mut cx = Context::default();
    n.event(&key(Key::Char('n'), true), &mut cx);
    let new = n.tools.place_of(NEW);
    cx.open.extend(click(&mut n, new).open);
    let from_menu = menu(&mut n, FILE);
    cx.open.extend(pick(&mut n, from_menu, "New window").open);
    assert_eq!(cx.open, vec![("notepad".to_string(), String::new()); 3]);
}

#[test]
fn concurrent_saves_ask_and_do_not_touch_other_files() {
    let d = dir("conflicting-edit");
    let path = d.join("a.txt");
    let other = d.join(".a.txt.rdnotepad");
    std::fs::write(&path, "source").unwrap();
    std::fs::write(&other, "unrelated").unwrap();
    let (mut first, _) = notepad(Some(&path));
    let (mut second, _) = notepad(Some(&path));
    let mut cx = Context::default();
    first.event(&typed("A"), &mut cx);
    second.event(&typed("B"), &mut cx);
    first.save(After::Stay, &mut cx);
    assert!(!first.modified());
    second.save(After::Close, &mut cx);
    assert!(matches!(asks(&second), Some(Ask::Overwrite { after: After::Close, .. })));
    assert!(second.modified() && !cx.close);
    assert_eq!(second.editor.text(), "Bsource");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "Asource");
    assert_eq!(std::fs::read_to_string(&other).unwrap(), "unrelated");
    // Escape keeps both. An answer is only good for the revision it asked about.
    second.event(&key(Key::Escape, false), &mut cx);
    assert!(!cx.close && second.modified());
    second.save(After::Close, &mut cx);
    std::fs::write(&path, "another writer").unwrap();
    second.event(&key(Key::Enter, false), &mut cx);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "another writer");
    assert!(second.modified() && !cx.close);
    assert!(matches!(asks(&second), Some(Ask::Overwrite { after: After::Close, .. })));
    second.event(&key(Key::Enter, false), &mut cx);
    assert!(cx.close && !second.modified());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "Bsource");
}

#[test]
fn save_as_rechecks_the_confirmed_file_and_new_documents_cannot_clobber() {
    let d = dir("replace-conflict");
    let path = d.join("target");
    let (mut n, _) = notepad(Some(&path));
    let mut cx = Context::default();
    n.event(&typed("A"), &mut cx);
    std::fs::write(&path, "another").unwrap();
    n.save(After::Close, &mut cx);
    assert!(matches!(asks(&n), Some(Ask::Overwrite { after: After::Close, .. })));
    let (mut n, _) = notepad(None);
    n.event(&typed("B"), &mut cx);
    n.chosen(Chosen::SaveAs(After::Close), path.clone(), &mut cx);
    assert!(matches!(asks(&n), Some(Ask::Replace { .. })));
    std::fs::write(&path, "new contents").unwrap();
    n.event(&key(Key::Enter, false), &mut cx);
    assert!(!cx.close && n.modified() && asks(&n) == Some(&Ask::Message));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "new contents");
}

#[test]
fn edits_save_keeping_crlf_bom_and_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("crlf");
    let path = d.join("a.txt");
    std::fs::write(&path, "\u{feff}one\r\ntwo\r\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let (mut n, _) = notepad(Some(&path));
    let mut cx = Context::default();
    n.event(&typed("1"), &mut cx);
    assert_eq!(cx.title.as_deref(), Some("*a.txt — Notepad"));
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert_eq!(std::fs::read(&path).unwrap(), "\u{feff}1one\r\ntwo\r\n".as_bytes());
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o640);
    assert_eq!(n.title(), "a.txt — Notepad");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
    // The format is a change too, and undoing it isn't one.
    let file = menu(&mut n, FILE);
    pick(&mut n, file, "Windows line ends (CRLF)");
    assert_eq!(n.title(), "*a.txt — Notepad");
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert_eq!(std::fs::read(&path).unwrap(), "\u{feff}1one\ntwo\n".as_bytes());
    let file = menu(&mut n, FILE);
    let encodings = pick(&mut n, file, "Save in another encoding…");
    pick(&mut n, encodings, "GB18030 (Chinese)");
    n.event(&Event::Input("中".into()), &mut cx);
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert_eq!(std::fs::read(&path).unwrap(), b"1\xd6\xd0one\ntwo\n");
    let file = menu(&mut n, FILE);
    let encodings = pick(&mut n, file, "Save in another encoding…");
    pick(&mut n, encodings, "Windows-1252 (Western)");
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert!(matches!(asks(&n), Some(Ask::Unmappable { .. })));
    n.event(&key(Key::Enter, false), &mut cx);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "1中one\ntwo\n");
    assert!(!n.modified());
}

#[test]
fn closing_with_changes_asks_and_save_as_creates_the_file() {
    let d = dir("close");
    let (mut n, mut c) = notepad(None);
    let mut cx = Context::default();
    n.event(&Event::Input("中文".into()), &mut cx);
    n.event(&key(Key::Char('w'), true), &mut cx);
    assert!(!cx.close);
    n.paint(&mut c);
    // Save, then the chooser's name: replace "Untitled.txt" with our path.
    n.event(&key(Key::Enter, false), &mut cx);
    assert!(matches!(&n.modal, Some(Modal::Chooser(_, Chosen::SaveAs(After::Close)))));
    n.event(&key(Key::Char('a'), true), &mut cx);
    n.event(&Event::Input(d.join("new.txt").to_string_lossy().into_owned()), &mut cx);
    n.event(&key(Key::Enter, false), &mut cx);
    assert!(cx.close);
    assert_eq!(std::fs::read_to_string(d.join("new.txt")).unwrap(), "中文");
    // Closing with the title bar's button goes the same way.
    let (mut n, _) = notepad(Some(&d.join("new.txt")));
    n.event(&typed("x"), &mut Context::default());
    let at = Rect::new(755, 2, 1, 1);
    let mut cx = Context::default();
    n.event(&Event::Down { x: at.x, y: at.y, button: Button::Left, clicks: 1, mods: Mods::default() }, &mut cx);
    assert!(!cx.close && asks(&n) == Some(&Ask::Unsaved(After::Close)));
    n.event(&key(Key::Tab, false), &mut cx);
    n.event(&key(Key::Enter, false), &mut cx);
    assert!(cx.close);
    assert_eq!(std::fs::read_to_string(d.join("new.txt")).unwrap(), "中文");
}

#[test]
fn opens_from_the_chooser_and_asks_before_replacing() {
    let d = dir("replace");
    std::fs::write(d.join("a.txt"), "alpha").unwrap();
    std::fs::write(d.join("b.txt"), "beta").unwrap();
    let (mut n, mut c) = notepad(Some(&d.join("a.txt")));
    let mut cx = Context::default();
    n.event(&key(Key::Char('o'), true), &mut cx);
    n.paint(&mut c);
    assert!(matches!(&n.modal, Some(Modal::Chooser(_, Chosen::Open))));
    n.event(&Event::Input("b.txt".into()), &mut cx);
    n.event(&key(Key::Enter, false), &mut cx);
    assert!(n.modal.is_none());
    assert_eq!(n.editor.text(), "beta");
    assert_eq!(n.title(), "b.txt — Notepad");
    // Save as a.txt: asked first; Cancel keeps both files.
    n.event(&typed("2"), &mut cx);
    n.event(&Event::Key { key: Key::Char('s'), mods: Mods { ctrl: true, shift: true, ..Mods::default() }, text: None }, &mut cx);
    n.event(&key(Key::Char('a'), true), &mut cx);
    n.event(&Event::Input("a.txt".into()), &mut cx);
    n.event(&key(Key::Enter, false), &mut cx);
    assert!(matches!(asks(&n), Some(Ask::Replace { .. })));
    n.event(&key(Key::Escape, false), &mut cx);
    assert_eq!(std::fs::read_to_string(d.join("a.txt")).unwrap(), "alpha");
    assert_eq!(n.title(), "*b.txt — Notepad");
    // Saving over the open file itself doesn't ask.
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert!(n.modal.is_none());
    assert_eq!(std::fs::read_to_string(d.join("b.txt")).unwrap(), "2beta");
}

#[test]
fn a_file_changed_by_others_loads_again_or_asks() {
    let d = dir("reload");
    let path = d.join("log.txt");
    std::fs::write(&path, "one\ntwo\nthree").unwrap();
    let (mut n, _) = notepad(Some(&path));
    let mut cx = Context::default();
    n.editor.go_to(2);
    n.event(&Event::Focus(false), &mut cx);
    std::fs::write(&path, "one\ntwo\nthree\nfour").unwrap();
    n.event(&Event::Focus(true), &mut cx);
    assert_eq!((n.editor.text().as_str(), n.editor.position()), ("one\ntwo\nthree\nfour", (2, 1)));
    assert!(n.modal.is_none() && !n.modified());
    // Dismissing the reload prompt keeps our edits without approving a replacement.
    n.event(&typed("x"), &mut cx);
    std::fs::write(&path, "theirs").unwrap();
    n.event(&Event::Focus(true), &mut cx);
    assert!(matches!(asks(&n), Some(Ask::Changed(_))));
    n.event(&key(Key::Escape, false), &mut cx);
    n.event(&Event::Focus(true), &mut cx);
    assert!(n.modal.is_none(), "asked once");
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert!(matches!(asks(&n), Some(Ask::Overwrite { .. })));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "theirs");
    n.event(&key(Key::Enter, false), &mut cx);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\nxtwo\nthree\nfour");
    // One that's gone is made again.
    std::fs::remove_file(&path).unwrap();
    n.event(&Event::Focus(true), &mut cx);
    n.event(&key(Key::Char('s'), true), &mut cx);
    assert!(path.exists());
}

#[test]
fn the_text_menu_and_the_edit_menu_run_the_editors_commands() {
    let d = dir("menu");
    std::fs::write(d.join("m.txt"), "one\ntwo").unwrap();
    let (mut n, mut c) = notepad(Some(&d.join("m.txt")));
    let (x, y) = (n.editor.rect.x + 40, n.editor.rect.y + 5);
    let mut cx = Context::default();
    n.event(&Event::Down { x, y, button: Button::Right, clicks: 1, mods: Mods::default() }, &mut cx);
    let copy = cx.menu.as_ref().unwrap().items.iter().find(|i| i.label == "Copy").unwrap();
    assert!(copy.disabled, "nothing is selected");
    pick(&mut n, cx, "Select all");
    let edit = menu(&mut n, EDIT);
    assert_eq!(pick(&mut n, edit, "Copy").copy.as_deref(), Some("one\ntwo"));
    let edit = menu(&mut n, EDIT);
    pick(&mut n, edit, "Cut");
    let edit = menu(&mut n, EDIT);
    pick(&mut n, edit, "Undo");
    assert_eq!(n.editor.text(), "one\ntwo");
    let edit = menu(&mut n, EDIT);
    pick(&mut n, edit, "Go to line…");
    n.event(&Event::Input("2".into()), &mut Context::default());
    n.event(&key(Key::Enter, false), &mut Context::default());
    assert_eq!(n.editor.position(), (2, 1));
    let edit = menu(&mut n, EDIT);
    pick(&mut n, edit, "Delete line");
    assert_eq!(n.editor.text(), "one");
    n.event(&key(Key::F(5), false), &mut Context::default());
    assert_eq!(n.editor.text().len(), "one2026-12-26 01:30".len());
    n.paint(&mut c);
}

#[test]
fn finds_counts_and_replaces() {
    let d = dir("find");
    std::fs::write(d.join("bin"), [0xff, 0xfe, 0]).unwrap();
    let (n, _) = notepad(Some(&d.join("bin")));
    assert_eq!(asks(&n), Some(&Ask::Message));
    assert!(n.path.is_none());

    std::fs::write(d.join("t.txt"), "alpha\nbeta\ngamma Beta\nbetas").unwrap();
    let (mut n, mut c) = notepad(Some(&d.join("t.txt")));
    let mut cx = Context::default();
    n.event(&key(Key::Char('f'), true), &mut cx);
    n.event(&Event::Input("be".into()), &mut cx);
    n.event(&Event::Input("ta".into()), &mut cx);
    let result = |n: &Notepad| n.find.as_ref().unwrap().result.clone();
    assert_eq!((n.editor.position(), result(&n)), ((2, 5), "1 of 3".into()), "found while typing");
    n.event(&key(Key::Enter, false), &mut cx);
    assert_eq!((n.editor.position(), result(&n)), ((3, 11), "2 of 3".into()));
    n.event(&Event::Key { key: Key::F(3), mods: Mods { shift: true, ..Mods::default() }, text: None }, &mut cx);
    assert_eq!(result(&n), "1 of 3");
    assert_eq!(n.ime().map(|(_, p)| p), Some(Purpose::Text));
    n.paint(&mut c);
    let alt = |c| Event::Key { key: Key::Char(c), mods: Mods { alt: true, ..Mods::default() }, text: None };
    n.event(&alt('c'), &mut cx);
    assert_eq!(result(&n), "1 of 2");
    n.event(&alt('w'), &mut cx);
    assert_eq!(result(&n), "1 of 1");
    n.event(&alt('w'), &mut cx);
    // Ctrl+H adds the second row; Tab goes there.
    n.event(&key(Key::Char('h'), true), &mut cx);
    n.event(&key(Key::Tab, false), &mut cx);
    n.event(&Event::Input("BETA".into()), &mut cx);
    n.event(&key(Key::Enter, false), &mut cx);
    assert_eq!(n.editor.text(), "alpha\nBETA\ngamma Beta\nbetas");
    n.paint(&mut c);
    let all = n.find.as_ref().unwrap().actions.place_of(1);
    click(&mut n, all);
    assert_eq!((n.editor.text().as_str(), result(&n)), ("alpha\nBETA\ngamma Beta\nBETAs", "No matches".into()));
    n.event(&key(Key::Escape, false), &mut cx);
    assert!(n.find.is_none());
    n.paint(&mut c);
    // A click in the text area focuses the editor and types there.
    let text = n.editor.rect;
    click(&mut n, Rect::new(text.x + 1 - 4, text.y + 3 - 4, 9, 9));
    n.event(&typed("x"), &mut cx);
    assert!(n.editor.text().starts_with("xalpha"));
}

#[test]
fn settings_keep_the_last_files_first() {
    let mut s = Settings::parse("");
    assert!(s.wrap && !s.numbers && s.recent.is_empty());
    for i in 0..RECENT + 2 {
        s.opened(Path::new(&format!("/tmp/{i}")));
    }
    s.opened(Path::new("/tmp/4"));
    assert_eq!((s.recent.len(), s.recent[0].to_str()), (RECENT, Some("/tmp/4")));
    s.numbers = true;
    assert_eq!(Settings::parse(&s.text()), s);
    let d = dir("recent");
    std::fs::write(d.join("a"), "first").unwrap();
    std::fs::write(d.join("b"), "second").unwrap();
    let (mut n, _) = notepad(Some(&d.join("a")));
    n.load(&d.join("b"), None);
    let file = menu(&mut n, FILE);
    pick(&mut n, file, &short(&d.join("a")));
    assert_eq!(n.editor.text(), "first");
    let long = PathBuf::from("/srv").join("folder-".repeat(9)).join("notes.txt");
    assert!(short(&long).starts_with('…') && short(&long).ends_with("notes.txt") && rdui::width(&short(&long)) <= 41);
}

#[test]
fn a_dialog_leaves_what_is_behind_it_alone() {
    let (mut n, mut c) = notepad(None);
    n.event(&typed("a"), &mut Context::default());
    n.event(&key(Key::Char('w'), true), &mut Context::default());
    n.paint(&mut c);
    let once = c.raw().to_vec();
    n.event(&Event::Focus(false), &mut Context::default());
    n.event(&Event::Focus(true), &mut Context::default());
    n.paint(&mut c);
    assert!(c.raw() == once);
    n.event(&key(Key::Escape, false), &mut Context::default());
    n.paint(&mut c);
    let mut fresh = Canvas::new(760, 420);
    n.event(&Event::Resize { width: 760, height: 420 }, &mut Context::default());
    n.paint(&mut fresh);
    assert!(c.raw() == fresh.raw());
}
