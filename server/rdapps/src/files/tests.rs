// SPDX-License-Identifier: Apache-2.0
use super::*;
use std::sync::{Mutex, MutexGuard};

pub(super) fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdapps-tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

/// The tests' trash, beside their other scratch.
pub(super) fn trash() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tmp/rdapps-tests/trash")
}

/// For tests that count what the trash holds, or that use the clipboard.
static ONE: Mutex<()> = Mutex::new(());

fn empty_trash() -> MutexGuard<'static, ()> {
    let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(trash());
    guard
}

fn window(dir: &Path, width: i32, height: i32) -> (Files, Canvas) {
    let mut f = Files::new(dir);
    f.event(&Event::Resize { width, height }, &mut Context::default());
    let mut c = Canvas::new(width, height);
    f.paint(&mut c);
    (f, c)
}

fn press(f: &mut Files, key: Key, ctrl: bool, shift: bool, alt: bool) -> Context {
    let mut cx = Context::default();
    f.event(&Event::Key { key, mods: Mods { ctrl, shift, alt }, text: None }, &mut cx);
    cx
}

fn key(f: &mut Files, k: Key) -> Context {
    press(f, k, false, false, false)
}

fn ctrl(f: &mut Files, c: char) -> Context {
    press(f, Key::Char(c), true, false, false)
}

fn write(f: &mut Files, text: &str) {
    f.event(&Event::Input(text.into()), &mut Context::default());
}

fn names(f: &Files) -> Vec<&str> {
    f.shown.iter().map(|&i| f.entries[i].name.as_str()).collect()
}

fn chosen(f: &Files) -> Vec<String> {
    f.selected().into_iter().map(|e| e.name.clone()).collect()
}

/// Chooses a menu's item by its label, as the host's menu window does.
fn pick(f: &mut Files, cx: Context, label: &str) -> Context {
    let menu = cx.menu.expect("a menu");
    let item = menu.items.iter().position(|i| i.label == label).unwrap_or_else(|| panic!("{label} in {:?}", menu.items));
    assert!(!menu.items[item].disabled);
    let mut cx = Context::default();
    f.event(&Event::Menu(Some(item)), &mut cx);
    cx
}

fn context_menu(f: &mut Files, row: Option<usize>) -> Context {
    let r = row.map_or_else(|| { let l = f.list.rect; Rect::new(l.x, l.y + l.h - 12, 1, 1) }, |row| f.list.row_rect(row).unwrap());
    let mut cx = Context::default();
    f.event(&Event::Down { x: r.x + 60, y: r.y + 5, button: Button::Right, clicks: 1, mods: Mods::default() }, &mut cx);
    cx
}

/// Runs the worker's jobs to their end.
fn finish(f: &mut Files) {
    let start = Instant::now();
    while f.job.is_some() || f.reading.is_some() {
        assert!(start.elapsed() < Duration::from_secs(20));
        f.event(&Event::Readable, &mut Context::default());
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn listing(d: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

fn sample(name: &str) -> PathBuf {
    let d = dir(name);
    std::fs::create_dir_all(d.join("sub/deep")).unwrap();
    std::fs::write(d.join("a.txt"), "alpha").unwrap();
    std::fs::write(d.join("b.bin"), [0u8; 3000]).unwrap();
    std::fs::write(d.join(".hidden"), "x").unwrap();
    std::fs::write(d.join("sub/inner-a.txt"), "x").unwrap();
    d
}

#[test]
fn folders_open_sort_filter_and_show_hidden_files() {
    let d = sample("browse");
    let (mut f, mut c) = window(&d, 900, 500);
    assert_eq!(names(&f), ["sub", "a.txt", "b.bin"], "folders first");
    assert_eq!(chosen(&f), Vec::<String>::new());
    ctrl(&mut f, 'h');
    assert_eq!(names(&f), ["sub", ".hidden", "a.txt", "b.bin"]);
    ctrl(&mut f, 'h');
    // A click on a title sorts by it; again, the other way.
    let header = |f: &Files, x: i32| Event::Down { x: f.list.rect.x + x, y: f.list.rect.y + 5, button: Button::Left, clicks: 1, mods: Mods::default() };
    let size = f.list.rect.w - 40 * rdui::cell().0;
    let click = header(&f, size);
    f.event(&click, &mut Context::default());
    assert_eq!((f.settings.order, f.settings.descending), (Order::Size, true));
    assert_eq!(names(&f), ["sub", "b.bin", "a.txt"]);
    f.event(&click, &mut Context::default());
    assert_eq!(names(&f), ["sub", "a.txt", "b.bin"]);
    // Typing goes to a name; the search field filters, and Escape ends it.
    write(&mut f, "b");
    assert_eq!(chosen(&f), ["b.bin"]);
    ctrl(&mut f, 'f');
    write(&mut f, "TXT");
    assert_eq!(names(&f), ["a.txt"]);
    f.paint(&mut c);
    key(&mut f, Key::Escape);
    assert_eq!(names(&f).len(), 3);
    f.paint(&mut c);
}

#[test]
fn history_goes_back_and_forward_and_up_selects_the_folder_left() {
    let d = sample("history");
    let (mut f, _) = window(&d, 900, 500);
    write(&mut f, "sub");
    key(&mut f, Key::Enter);
    assert_eq!(f.place, Place::Folder(d.join("sub")));
    assert_eq!(names(&f), ["deep", "inner-a.txt"]);
    let mut cx = Context::default();
    f.event(&Event::Focus(true), &mut cx);
    assert_eq!(f.title(), "sub");
    press(&mut f, Key::Left, false, false, true);
    assert_eq!((&f.place, chosen(&f)), (&Place::Folder(d.clone()), vec!["sub".into()]));
    press(&mut f, Key::Right, false, false, true);
    assert_eq!(f.place, Place::Folder(d.join("sub")));
    key(&mut f, Key::Backspace);
    assert_eq!((&f.place, chosen(&f)), (&Place::Folder(d.clone()), vec!["sub".into()]));
    // The path can be typed.
    ctrl(&mut f, 'l');
    write(&mut f, "sub/deep");
    key(&mut f, Key::Enter);
    assert_eq!(f.place, Place::Folder(d.join("sub/deep")));
    assert!(f.list.focused && names(&f).is_empty());
    // One that isn't there leaves the window where it is.
    ctrl(&mut f, 'l');
    write(&mut f, "/no/such/folder");
    key(&mut f, Key::Enter);
    assert!(f.dialog.is_some());
    assert_eq!(f.place, Place::Folder(d.join("sub/deep")));
    let (f, _) = window(&d.join("gone"), 640, 400);
    assert!(f.dialog.is_some());
}

#[test]
fn search_finds_names_below_the_folder() {
    let d = sample("search");
    std::fs::write(d.join("sub/deep/also.txt"), "x").unwrap();
    let (mut f, mut c) = window(&d, 900, 500);
    ctrl(&mut f, 'f');
    write(&mut f, "txt");
    key(&mut f, Key::Enter);
    finish(&mut f);
    assert_eq!(names(&f), ["a.txt", "also.txt", "inner-a.txt"]);
    assert_eq!(f.entries.iter().map(|e| e.place.as_str()).collect::<Vec<_>>(), ["", "sub/deep", "sub"]);
    f.paint(&mut c);
    // A folder's commands don't apply, but the files' own do.
    assert!(context_menu(&mut f, None).menu.is_none_or(|m| m.items.is_empty()));
    f.list.set_selected(1);
    let cx = key(&mut f, Key::Enter);
    assert_eq!(cx.open, [("notepad".into(), d.join("sub/deep/also.txt").to_string_lossy().into_owned())]);
    key(&mut f, Key::Escape);
    assert_eq!((&f.place, f.search.text()), (&Place::Folder(d), ""));
}

#[test]
fn search_and_trash_keep_only_the_selected_path_when_names_match() {
    let _one = empty_trash();
    let (d, mut f) = matching_names("same-name");
    f.list.set_selected(0);
    let selected = f.paths();
    assert_eq!(selected.len(), 1);
    let other = f.entries[f.shown[1]].path.clone();
    f.event(&Event::Focus(false), &mut Context::default());
    f.event(&Event::Focus(true), &mut Context::default());
    assert_eq!(f.paths(), selected);
    f.settings.order = Order::Size;
    f.rearrange();
    assert_eq!(f.paths(), selected);
    f.visit(Place::Folder(d));
    finish(&mut f);
    f.step(true);
    finish(&mut f);
    assert_eq!(f.paths(), selected);
    key(&mut f, Key::Delete);
    finish(&mut f);
    assert!(!selected[0].exists() && other.exists());

    super::trash::put(&other).unwrap();
    f.visit(Place::Trash);
    finish(&mut f);
    assert_eq!(names(&f), ["report.txt", "report.txt"]);
    f.list.set_selected(1);
    let stored = f.paths();
    f.reload();
    finish(&mut f);
    assert_eq!(f.paths(), stored);
}

fn matching_names(name: &str) -> (PathBuf, Files) {
    let d = dir(name);
    for sub in ["first", "second"] {
        std::fs::create_dir(d.join(sub)).unwrap();
        std::fs::write(d.join(sub).join("report.txt"), sub).unwrap();
    }
    let (mut f, _) = window(&d, 900, 500);
    ctrl(&mut f, 'f');
    write(&mut f, "report");
    key(&mut f, Key::Enter);
    finish(&mut f);
    assert_eq!(names(&f), ["report.txt", "report.txt"]);
    (d, f)
}

#[test]
fn archives_keep_both_search_results_with_the_same_name() {
    for (choice, suffix) in [(Choice::Tar, "tar.gz"), (Choice::Zip, "zip")] {
        let (d, mut f) = matching_names(&format!("archive-{suffix}"));
        if choice == Choice::Zip && !["zip", "unzip"].iter().all(|name| {
            std::process::Command::new(name).arg("-v").output().is_ok()
        }) {
            continue;
        }
        ctrl(&mut f, 'a');
        let selected = f.paths();
        let parent = selected[0].parent().unwrap();
        f.choose(choice, &mut Context::default());
        finish(&mut f);
        assert!(f.dialog.is_none());
        let archive = parent.join(format!("Archive.{suffix}"));
        f.start(Task::Extract { archive, to: d.clone() });
        finish(&mut f);
        for sub in ["first", "second"] {
            let file = d.join("Archive").join(sub).join("report.txt");
            assert_eq!(std::fs::read_to_string(file).unwrap(), sub);
        }
        // An entry can disappear between selecting it and running the worker.
        std::fs::rename(&selected[1], d.join("moved.txt")).unwrap();
        let partial = d.join(format!("Partial.{suffix}"));
        f.start(Task::Compress { from: selected, to: partial.clone() });
        finish(&mut f);
        assert!(matches!(f.dialog, Some((_, Ask::Message))));
        assert!(!partial.exists());
    }
}

#[test]
fn copy_cut_and_paste_work_between_windows_until_something_else_is_copied() {
    let _one = empty_trash();
    let d = sample("clipboard");
    let (mut f, _) = window(&d, 900, 500);
    let (mut g, _) = window(&d.join("sub"), 900, 500);
    ctrl(&mut f, 'a');
    let cx = ctrl(&mut f, 'c');
    assert!(cx.copy.is_none());
    assert_eq!(Clip::get().unwrap().paths, f.paths());
    let mut cx = Context::default();
    f.open_menu(0, 0, &mut cx);
    assert!(!cx.menu.unwrap().items.iter().any(|i| i.label == "Copy path"));
    // The folder itself can't go in; the others do.
    ctrl(&mut g, 'v');
    finish(&mut g);
    assert!(g.dialog.is_some());
    key(&mut g, Key::Enter);
    assert_eq!(listing(&d.join("sub")), ["a.txt", "b.bin", "deep", "inner-a.txt"]);
    assert_eq!(chosen(&g), ["a.txt", "b.bin"], "what was pasted is selected");
    // Again: the names are taken, so it asks.
    ctrl(&mut f, 'a');
    f.list.select([1, 2].into());
    assert!(ctrl(&mut f, 'x').copy.is_none());
    ctrl(&mut g, 'v');
    assert!(matches!(&g.dialog, Some((_, Ask::Clash(Task::Move { .. })))));
    key(&mut g, Key::Enter);
    finish(&mut g);
    assert_eq!(listing(&d.join("sub")), ["a (2).txt", "a.txt", "b (2).bin", "b.bin", "deep", "inner-a.txt"]);
    assert_eq!(listing(&d), [".hidden", "sub"]);
    assert_eq!(Clip::get(), None, "a cut pastes once");
    // Without files here, Ctrl+V takes them from the viewer.
    let cx = ctrl(&mut g, 'v');
    assert!(matches!(cx.files, Some(rdui::FileAction::Paste(to)) if to == d.join("sub")));
    g.event(&Event::FileFinished(Ok(())), &mut Context::default());
    g.list.set_selected(0);
    assert!(ctrl(&mut g, 'c').copy.is_none());
    let cx = context_menu(&mut g, Some(0));
    let copy = pick(&mut g, cx, "Copy path");
    assert_eq!(copy.copy.as_deref(), g.paths()[0].to_str());
    clipboard_changed();
    assert_eq!(Clip::get(), None);
}

#[test]
fn deleted_files_go_to_the_trash_and_come_back() {
    let _one = empty_trash();
    let d = sample("deleting");
    let (mut f, mut c) = window(&d, 900, 500);
    f.list.select([0, 1].into());
    key(&mut f, Key::Delete);
    finish(&mut f);
    assert_eq!(names(&f), ["b.bin"]);
    let trash = f.side_items.iter().position(|i| *i == SideItem::Trash).unwrap();
    f.open_side(trash);
    finish(&mut f);
    f.refresh(&mut Context::default());
    f.paint(&mut c);
    assert_eq!((f.title().as_str(), names(&f).len()), ("Trash", 2));
    assert!(f.entries.iter().all(|e| Path::new(&e.place) == d));
    let row = names(&f).iter().position(|n| *n == "sub").unwrap();
    let cx = context_menu(&mut f, Some(row));
    pick(&mut f, cx, "Restore");
    finish(&mut f);
    assert_eq!(listing(&d.join("sub")), ["deep", "inner-a.txt"]);
    assert_eq!(names(&f), ["a.txt"]);
    // For good only after a question, in the trash or with Shift.
    f.list.set_selected(0);
    key(&mut f, Key::Delete);
    assert!(matches!(&f.dialog, Some((_, Ask::Delete(Task::Erase(_))))));
    key(&mut f, Key::Escape);
    assert_eq!(names(&f).len(), 1);
    key(&mut f, Key::Delete);
    key(&mut f, Key::Enter);
    finish(&mut f);
    assert!(names(&f).is_empty() && listing(&super::trash::home().join("info")).is_empty());
    press(&mut f, Key::Left, false, false, true);
    finish(&mut f);
    write(&mut f, "b");
    press(&mut f, Key::Delete, false, true, false);
    assert!(matches!(&f.dialog, Some((_, Ask::Delete(Task::Delete(_))))));
    key(&mut f, Key::Enter);
    finish(&mut f);
    assert_eq!(listing(&d), [".hidden", "sub"]);
    assert!(super::trash::list().is_empty());
}

#[test]
fn new_folders_and_renames_keep_what_has_the_name() {
    let _one = empty_trash();
    let d = sample("names");
    let (mut f, _) = window(&d, 900, 500);
    press(&mut f, Key::Char('n'), true, true, false);
    write(&mut f, "docs");
    key(&mut f, Key::Enter);
    assert!(d.join("docs").is_dir());
    assert_eq!(chosen(&f), ["docs"]);
    // F2 selects the name without its extension.
    write(&mut f, "a.txt");
    key(&mut f, Key::F(2));
    write(&mut f, "b");
    key(&mut f, Key::Enter);
    assert_eq!((chosen(&f), listing(&d)), (vec!["b.txt".into()], [".hidden", "b.bin", "b.txt", "docs", "sub"].map(String::from).to_vec()));
    for (typed, kept) in [("../x", "slashes"), ("docs", "taken"), ("..", "dots")] {
        key(&mut f, Key::F(2));
        ctrl(&mut f, 'a');
        write(&mut f, typed);
        key(&mut f, Key::Enter);
        assert!(matches!(&f.dialog, Some((_, Ask::Message))), "{kept}");
        key(&mut f, Key::Enter);
    }
    assert!(d.join("b.txt").is_file());
    let cx = context_menu(&mut f, None);
    pick(&mut f, cx, "New file");
    key(&mut f, Key::Enter);
    assert!(d.join("New file.txt").is_file());
    ctrl(&mut f, 'd');
    finish(&mut f);
    assert_eq!(chosen(&f), ["New file (2).txt"]);
}

#[test]
fn properties_change_permissions_and_say_who_owns_it() {
    let _one = empty_trash();
    let d = sample("properties");
    let path = d.join("a.txt");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (mut f, mut c) = window(&d, 900, 500);
    write(&mut f, "a");
    press(&mut f, Key::Enter, false, false, true);
    f.paint(&mut c);
    assert!(matches!(&f.dialog, Some((_, Ask::Properties(p, 0o644))) if *p == path));
    ctrl(&mut f, 'a');
    write(&mut f, "600");
    key(&mut f, Key::Enter);
    assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    press(&mut f, Key::Enter, false, false, true);
    ctrl(&mut f, 'a');
    write(&mut f, "9");
    key(&mut f, Key::Enter);
    assert!(matches!(&f.dialog, Some((_, Ask::Message))));
}

#[test]
fn files_open_in_notepad_or_their_app_and_transfers_name_one_file() {
    let _one = empty_trash();
    let d = sample("open");
    let (mut f, _) = window(&d, 900, 500);
    let path = |n: &str| d.join(n).to_string_lossy().into_owned();
    write(&mut f, "a");
    assert_eq!(key(&mut f, Key::Enter).open, [("notepad".into(), path("a.txt"))]);
    write(&mut f, "b");
    assert_eq!(key(&mut f, Key::Enter).open, [("default".into(), path("b.bin"))]);
    let cx = context_menu(&mut f, Some(2));
    let app = |id: &str| FileApp { id: id.into(), name: id.to_uppercase(), icon: Icon::App, types: vec![] };
    set_apps(vec![app("one"), app("two")]);
    // None is for its type, so the menu goes on to all of them.
    let cx = pick(&mut f, cx, "Open with…");
    let cx = pick(&mut f, cx, "Another app…");
    let cx = pick(&mut f, cx, "TWO");
    assert_eq!(cx.open, [("app:two".into(), path("b.bin"))]);
    let cx = context_menu(&mut f, Some(2));
    let cx = pick(&mut f, cx, "Transfer to Client…");
    assert!(matches!(cx.files, Some(rdui::FileAction::Send(p)) if p == d.join("b.bin")));
    // One transfer at a time; Escape asks the viewer to stop it.
    f.choose(Choice::Upload, &mut Context::default());
    assert!(f.dialog.is_some());
    assert!(matches!(key(&mut f, Key::Escape).files, Some(rdui::FileAction::Cancel)));
    f.event(&Event::FileFinished(Err("Cancelled on your computer.".into())), &mut Context::default());
    assert!(!f.transferring && f.dialog.is_some());
    key(&mut f, Key::Enter);
    // A folder opens a window with the middle button.
    let r = f.list.row_rect(0).unwrap();
    let mut cx = Context::default();
    f.event(&Event::Down { x: r.x + 40, y: r.y + 4, button: Button::Middle, clicks: 1, mods: Mods::default() }, &mut cx);
    assert_eq!(cx.open, [("files".into(), path("sub"))]);
}

#[test]
fn changes_by_others_show_after_a_moment() {
    let d = sample("watching");
    let (mut f, _) = window(&d, 900, 500);
    write(&mut f, "b");
    std::fs::write(d.join("0-new.txt"), "new").unwrap();
    let mut cx = Context::default();
    f.event(&Event::Readable, &mut cx);
    assert!(cx.wake_after.is_some_and(|d| d <= Duration::from_millis(450)));
    std::thread::sleep(cx.wake_after.unwrap() + Duration::from_millis(5));
    f.event(&Event::Wake, &mut Context::default());
    finish(&mut f);
    assert_eq!(names(&f), ["sub", "0-new.txt", "a.txt", "b.bin"]);
    assert_eq!(chosen(&f), ["b.bin"], "the selection follows its file");
}

#[test]
fn settings_and_bookmarks_survive_a_round_trip() {
    let mut s = Settings::parse("");
    assert_eq!((s.hidden, s.side, s.order), (false, true, Order::Name));
    (s.hidden, s.side, s.order, s.descending) = (true, false, Order::Kind, true);
    s.bookmarks = vec!["/srv/a b".into(), "/tmp/中文".into()];
    assert_eq!(Settings::parse(&s.text()), s);
    s.bookmarks.push("/bad\nname".into());
    assert_eq!(Settings::parse(&s.text()).bookmarks.len(), 2);
    let d = sample("bookmarks");
    let (mut f, mut c) = window(&d, 900, 500);
    let cx = context_menu(&mut f, Some(0));
    pick(&mut f, cx, "Bookmark");
    let row = f.side_items.iter().position(|i| *i == SideItem::Bookmark(d.join("sub"))).unwrap();
    f.paint(&mut c);
    let at = f.side.row_rect(row).unwrap();
    let press = |button| Event::Down { x: at.x + 20, y: at.y + 5, button, clicks: 1, mods: Mods::default() };
    f.event(&press(Button::Left), &mut Context::default());
    assert_eq!(f.place, Place::Folder(d.join("sub")));
    assert_eq!(f.side.selected(), Some(row));
    let mut cx = Context::default();
    f.event(&press(Button::Right), &mut cx);
    pick(&mut f, cx, "Remove bookmark");
    assert!(f.settings.bookmarks.is_empty());
}

#[test]
fn a_dialog_dims_once_and_a_narrow_window_drops_the_side_pane() {
    let d = sample("painting");
    let (mut f, mut c) = window(&d, 900, 500);
    assert!(f.sided());
    press(&mut f, Key::Char('n'), true, true, false);
    f.paint(&mut c);
    let once = c.raw().to_vec();
    f.event(&Event::Move { x: 5, y: 60 }, &mut Context::default());
    f.paint(&mut c);
    assert!(c.raw() == once, "nothing behind it repaints");
    key(&mut f, Key::Escape);
    f.paint(&mut c);
    let mut fresh = Canvas::new(900, 500);
    f.event(&Event::Resize { width: 900, height: 500 }, &mut Context::default());
    f.paint(&mut fresh);
    assert!(c.raw() == fresh.raw(), "closing it repaints everything");
    f.event(&Event::Resize { width: 480, height: 300 }, &mut Context::default());
    assert!(!f.sided());
    c.restart(480, 300, Glass::Light);
    f.paint(&mut c);
    // The content hides what is behind the window; the frame doesn't.
    let step = c.raw().len() / (480 * 300);
    let alpha = |x: i32, y: i32| c.raw()[(y * 480 + x) as usize * step + 2];
    let card = f.opaque()[0];
    assert_eq!((alpha(card.x + 9, card.y + 9), alpha(2, 150)), (255, 0));
}
