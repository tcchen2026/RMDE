// SPDX-License-Identifier: Apache-2.0
//! A one-line text field.
use super::PAD;
use crate::{cell, theme, width, Canvas, Context, Event, Key, Rect};

pub struct Field {
    pub rect: Rect,
    pub focused: bool,
    pub password: bool,
    /// Shown, muted, while the field is empty.
    pub hint: String,
    text: String,
    /// The cursor, as a byte offset into `text` on a character boundary.
    cursor: usize,
    /// The first cell shown, so the cursor stays visible.
    scroll: i32,
    dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldAction {
    Changed,
    Enter,
    Escape,
}

impl Field {
    pub fn new(text: &str) -> Self {
        Self {
            rect: Rect::default(),
            focused: false,
            password: false,
            hint: String::new(),
            text: text.into(),
            cursor: text.len(),
            scroll: 0,
            dirty: true,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = text.into();
        self.cursor = text.len();
        self.dirty = true;
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dirty = true;
        }
    }

    fn shown(&self) -> String {
        if self.password {
            "•".repeat(self.text.chars().count())
        } else {
            self.text.clone()
        }
    }

    fn inner(&self) -> Rect {
        Rect::new(self.rect.x + PAD, self.rect.y + (self.rect.h - cell().1) / 2, self.rect.w - 2 * PAD, cell().1)
    }

    /// The cursor's cell, relative to the field's text start.
    fn cursor_cells(&self) -> i32 {
        if self.password {
            self.text[..self.cursor].chars().count() as i32
        } else {
            width(&self.text[..self.cursor])
        }
    }

    /// Where an input method should place its candidates, while focused.
    pub fn ime_rect(&self) -> Option<Rect> {
        let (cw, ch) = cell();
        let inner = self.inner();
        self.focused.then(|| Rect::new(inner.x + (self.cursor_cells() - self.scroll) * cw, inner.y, 2, ch))
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (cw, _) = cell();
        let inner = self.inner();
        let columns = (inner.w / cw).max(1);
        let at = self.cursor_cells();
        if at < self.scroll {
            self.scroll = at;
        } else if at >= self.scroll + columns {
            self.scroll = at - columns + 1;
        }
        c.fill(self.rect, theme::BACKGROUND);
        super::frame(c, self.rect, 1, if self.focused { theme::ACCENT } else { theme::STRONG });
        c.clip(inner);
        if self.text.is_empty() {
            c.text(inner.x + cw, inner.y, theme::MUTED, &self.hint);
        } else {
            c.text(inner.x - self.scroll * cw, inner.y, theme::TEXT, &self.shown());
        }
        c.unclip();
        if let Some(r) = self.ime_rect() {
            c.fill(r, theme::TEXT);
        }
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<FieldAction> {
        if !self.focused {
            return None;
        }
        match e {
            Event::Key { key, mods, text } => match key {
                Key::Enter => return Some(FieldAction::Enter),
                Key::Escape => return Some(FieldAction::Escape),
                Key::Left => self.cursor = prev(&self.text, self.cursor),
                Key::Right => self.cursor = next(&self.text, self.cursor),
                Key::Home => self.cursor = 0,
                Key::End => self.cursor = self.text.len(),
                Key::Backspace if self.cursor > 0 => {
                    let start = prev(&self.text, self.cursor);
                    self.text.replace_range(start..self.cursor, "");
                    self.cursor = start;
                }
                Key::Delete if self.cursor < self.text.len() => {
                    let end = next(&self.text, self.cursor);
                    self.text.replace_range(self.cursor..end, "");
                }
                Key::Char('v') if mods.ctrl => {
                    cx.paste = true;
                    return None;
                }
                Key::Char('c') if mods.ctrl && !self.password => {
                    cx.copy = Some(self.text.clone());
                    return None;
                }
                _ if !mods.ctrl && !mods.alt => match text {
                    Some(t) if !t.chars().any(char::is_control) => self.insert(t),
                    _ => return None,
                },
                _ => return None,
            },
            Event::Paste(t) | Event::Input(t) => self.insert(&t.replace(['\n', '\r'], " ")),
            _ => return None,
        }
        self.dirty = true;
        Some(FieldAction::Changed)
    }

    fn insert(&mut self, t: &str) {
        self.text.insert_str(self.cursor, t);
        self.cursor += t.len();
    }
}

pub(crate) fn prev(s: &str, at: usize) -> usize {
    s[..at].char_indices().next_back().map_or(0, |(i, _)| i)
}

pub(crate) fn next(s: &str, at: usize) -> usize {
    s[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Mods;

    fn key(key: Key, text: Option<&str>) -> Event {
        Event::Key { key, mods: Mods::default(), text: text.map(str::to_string) }
    }

    #[test]
    fn typing_editing_and_input_method_text() {
        let mut f = Field::new("");
        f.place(Rect::new(0, 0, 200, 25));
        f.set_focused(true);
        let mut cx = Context::default();
        for ch in ["a", "b", "c"] {
            f.event(&key(Key::Char(ch.chars().next().unwrap()), Some(ch)), &mut cx);
        }
        f.event(&key(Key::Left, None), &mut cx);
        f.event(&key(Key::Backspace, None), &mut cx);
        f.event(&Event::Input("中文".into()), &mut cx);
        assert_eq!(f.text(), "a中文c");
        assert_eq!(f.event(&key(Key::Enter, None), &mut cx), Some(FieldAction::Enter));
        let r = f.ime_rect().unwrap();
        assert_eq!(r.x, PAD + 5 * cell().0);
        let mut c = Canvas::new(200, 25);
        f.paint(&mut c);
        assert!(!c.take().0.is_empty());
    }
}
