// SPDX-License-Identifier: Apache-2.0
//! Where the window is: the path as buttons, or as text to edit after a
//! click beside them or Ctrl+L. Tab completes a folder's name.
use rdui::widgets::{resolve, Field, FieldAction, CURVE, LIGHT};
use rdui::{cell, theme, width, Button, Canvas, Context, Event, Icon, Key, Rect};
use std::path::{Path, PathBuf};

pub struct PathBar {
    pub rect: Rect,
    pub field: Field,
    editing: bool,
    icon: Icon,
    /// Each folder on the way, by name, from the root or home.
    crumbs: Vec<(String, PathBuf)>,
    base: PathBuf,
    hover: Option<usize>,
    dirty: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PathAction {
    Go(PathBuf),
    /// Editing ended without going anywhere.
    Left,
    /// Editing began, so the keys are the bar's.
    Editing,
}

impl PathBar {
    pub fn new() -> Self {
        Self { rect: Rect::default(), field: Field::new("").on_frame(LIGHT), editing: false, icon: Icon::Drive, crumbs: vec![], base: "/".into(), hover: None, dirty: true }
    }

    pub fn editing(&self) -> bool {
        self.editing
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.field.place(r);
        self.dirty = true;
    }

    /// Shows a folder.
    pub fn show(&mut self, dir: &Path) {
        let home = std::env::var_os("HOME").map(PathBuf::from).filter(|h| h.as_path() != Path::new("/") && dir.starts_with(h));
        let (icon, name, start) = match home {
            Some(home) => (Icon::Home, "Home", home),
            None => (Icon::Drive, "/", PathBuf::from("/")),
        };
        self.crumbs = vec![(name.into(), start.clone())];
        let mut at = start.clone();
        for part in dir.strip_prefix(&start).into_iter().flat_map(Path::iter) {
            at.push(part);
            self.crumbs.push((part.to_string_lossy().into_owned(), at.clone()));
        }
        self.icon = icon;
        self.base = dir.into();
        self.leave();
    }

    /// Shows a name that isn't a folder, such as the trash.
    pub fn show_name(&mut self, icon: Icon, name: &str) {
        self.icon = icon;
        self.crumbs = vec![(name.into(), PathBuf::new())];
        self.leave();
    }

    pub fn edit(&mut self) {
        self.field.set_text(&self.base.to_string_lossy());
        self.field.set_focused(true);
        self.field.select_all();
        self.editing = true;
        self.dirty = true;
    }

    pub fn leave(&mut self) {
        self.editing = false;
        self.field.set_focused(false);
        self.hover = None;
        self.dirty = true;
    }

    /// The crumbs that fit, the last ones first to stay.
    fn layout(&self) -> Vec<(usize, Rect)> {
        let cw = cell().0;
        let size = |i: usize| width(&self.crumbs[i].0) * cw + 12;
        let room = self.rect.w - 30 - 12;
        let mut first = self.crumbs.len().saturating_sub(1);
        let mut used = self.crumbs.last().map_or(0, |_| size(first));
        while first > 0 && used + size(first - 1) + 14 <= room {
            first -= 1;
            used += size(first) + 14;
        }
        let mut x = self.rect.x + 28;
        (first..self.crumbs.len()).map(|i| {
            let r = Rect::new(x, self.rect.y + 3, size(i).min(self.rect.x + self.rect.w - x - 4), self.rect.h - 6);
            x += r.w + 14;
            (i, r)
        }).collect()
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        self.layout().into_iter().find(|(_, r)| r.contains(x, y)).map(|(i, _)| i).filter(|&i| !self.crumbs[i].1.as_os_str().is_empty())
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if self.editing {
            return self.field.paint(c);
        }
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (r, (cw, ch)) = (self.rect, cell());
        c.surface(r, LIGHT.ground);
        c.bordered(r, CURVE, 1, theme::STRONG, theme::BACKGROUND);
        c.icon(r.x + 8, r.y + (r.h - 16) / 2, 16, self.icon, theme::MUTED);
        let crumbs = self.layout();
        for &(i, b) in &crumbs {
            if self.hover == Some(i) {
                c.tint(b, CURVE - 1, LIGHT.hover.0, LIGHT.hover.1);
            }
            let last = i + 1 == self.crumbs.len();
            let text = rdui::widgets::cut(&self.crumbs[i].0, (b.w - 12) / cw);
            c.text(b.x + 6, r.y + (r.h - ch) / 2, if last { theme::TEXT } else { theme::MUTED }, &text);
            if !last {
                c.icon(b.x + b.w - 1, r.y + (r.h - 16) / 2, 16, Icon::ChevronRight, theme::FAINT);
            }
        }
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<PathAction> {
        if self.editing {
            if let Event::Key { key: Key::Tab, .. } = e {
                self.complete();
                return None;
            }
            if let Event::Down { x, y, .. } = *e {
                if !self.rect.contains(x, y) {
                    self.leave();
                    return Some(PathAction::Left);
                }
            }
            return match self.field.event(e, cx)? {
                FieldAction::Enter => Some(PathAction::Go(resolve(self.field.text().trim(), &self.base))),
                FieldAction::Escape => {
                    self.leave();
                    Some(PathAction::Left)
                }
                FieldAction::Changed => None,
            };
        }
        match *e {
            Event::Move { x, y } => {
                let hover = self.at(x, y);
                self.dirty |= hover != self.hover;
                self.hover = hover;
            }
            Event::Leave => self.dirty |= self.hover.take().is_some(),
            Event::Down { x, y, button: Button::Left, .. } if self.rect.contains(x, y) => {
                if let Some(i) = self.at(x, y) {
                    return Some(PathAction::Go(self.crumbs[i].1.clone()));
                }
                self.edit();
                return Some(PathAction::Editing);
            }
            _ => {}
        }
        None
    }

    /// Adds what every folder that starts with the text has in common.
    fn complete(&mut self) {
        let text = self.field.text().to_owned();
        let (folder, start) = text.rsplit_once('/').map_or(("", text.as_str()), |(f, s)| (f, s));
        let base = resolve(&if text.starts_with('/') && folder.is_empty() { "/".into() } else { folder.to_owned() }, &self.base);
        let mut names: Vec<String> = std::fs::read_dir(base).into_iter().flatten().flatten()
            .filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with(start) && (!n.starts_with('.') || start.starts_with('.'))).collect();
        names.sort();
        let (Some(first), Some(last)) = (names.first(), names.last()) else { return };
        let common: String = first.chars().zip(last.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a).collect();
        let slash = if names.len() == 1 { "/" } else { "" };
        self.field.set_text(&format!("{}{common}{slash}", &text[..text.len() - start.len()]));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::dir;
    use super::*;

    #[test]
    fn crumbs_go_to_their_folder_and_tab_completes_names() {
        let d = dir("pathbar");
        for name in ["documents", "downloads", "music"] {
            std::fs::create_dir(d.join(name)).unwrap();
        }
        let mut bar = PathBar::new();
        bar.place(Rect::new(0, 0, 600, 28));
        bar.show(&d);
        let mut cx = Context::default();
        let click = |x| Event::Down { x, y: 14, button: Button::Left, clicks: 1, mods: Default::default() };
        let crumbs = bar.layout();
        let (i, r) = crumbs[crumbs.len() - 2];
        assert_eq!(bar.event(&click(r.x + 2), &mut cx), Some(PathAction::Go(bar.crumbs[i].1.clone())));
        assert_eq!(d.parent(), Some(bar.crumbs[i].1.as_path()));
        assert_eq!(bar.event(&click(595), &mut cx), Some(PathAction::Editing));
        let key = |key| Event::Key { key, mods: Default::default(), text: None };
        for (typed, completed) in [("m", "music/"), ("do", "do"), ("doc", "documents/"), ("none", "none")] {
            bar.field.set_text(typed);
            bar.event(&key(Key::Tab), &mut cx);
            assert_eq!(bar.field.text(), completed);
        }
        bar.field.set_text("music");
        assert_eq!(bar.event(&key(Key::Enter), &mut cx), Some(PathAction::Go(d.join("music"))));
        assert_eq!(bar.event(&key(Key::Escape), &mut cx), Some(PathAction::Left));
        // A narrow bar keeps the last folders.
        bar.place(Rect::new(0, 0, 160, 28));
        assert_eq!(bar.layout().last().unwrap().0, bar.crumbs.len() - 1);
        bar.paint(&mut Canvas::new(600, 28));
    }
}
