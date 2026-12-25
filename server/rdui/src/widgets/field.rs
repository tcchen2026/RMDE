// SPDX-License-Identifier: Apache-2.0
//! A one-line text field.
use super::{Look, CURVE, GAP, PAPER};
use crate::{cell, theme, width, Button, Canvas, Context, Event, Icon, Key, Mods, Rect};

pub struct Field {
    pub rect: Rect,
    pub focused: bool,
    pub password: bool,
    /// Shown, muted, while the field is empty.
    pub hint: String,
    pub icon: Option<Icon>,
    /// What shows around its round corners: a frame's ground, or white.
    pub look: Option<Look>,
    text: String,
    /// The cursor, as a byte offset into `text` on a character boundary.
    cursor: usize,
    /// The selection's other end.
    anchor: Option<usize>,
    /// The first cell shown, so the cursor stays visible.
    scroll: i32,
    dragging: bool,
    dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FieldAction {
    /// The text changed.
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
            icon: None,
            look: None,
            text: text.into(),
            cursor: text.len(),
            anchor: None,
            scroll: 0,
            dragging: false,
            dirty: true,
        }
    }

    /// In a window's frame, such as beside a toolbar.
    pub fn on_frame(mut self, look: Look) -> Self {
        self.look = Some(look);
        self
    }

    pub fn with_hint(mut self, icon: Icon, hint: &str) -> Self {
        (self.icon, self.hint) = (Some(icon), hint.into());
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: &str) {
        self.text = text.into();
        self.cursor = text.len();
        self.anchor = None;
        self.dirty = true;
    }

    /// Selects `from..to`, with the cursor at `to`, so typing replaces it.
    pub fn select(&mut self, from: usize, to: usize) {
        (self.anchor, self.cursor) = (Some(from), to);
        self.dirty = true;
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    pub fn set_focused(&mut self, focused: bool) {
        if self.focused != focused {
            self.focused = focused;
            self.dragging = false;
            if !focused {
                self.anchor = None;
            }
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
        let left = if self.icon.is_some() { GAP + 16 + 6 } else { GAP };
        Rect::new(self.rect.x + left, self.rect.y + (self.rect.h - cell().1) / 2, self.rect.w - left - GAP, cell().1)
    }

    /// The cells before the byte offset `at`.
    fn cells(&self, at: usize) -> i32 {
        if self.password {
            self.text[..at].chars().count() as i32
        } else {
            width(&self.text[..at])
        }
    }

    /// The byte offset nearest to pixel `x`.
    fn at(&self, x: i32) -> usize {
        let cw = cell().0;
        let target = x - self.inner().x + self.scroll * cw;
        let ends = self.text.char_indices().map(|(i, _)| i).chain([self.text.len()]);
        ends.min_by_key(|&i| (self.cells(i) * cw - target).abs()).unwrap_or(0)
    }

    fn selection(&self) -> Option<(usize, usize)> {
        self.anchor.filter(|&a| a != self.cursor).map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }

    /// Where an input method should place its candidates, while focused.
    pub fn ime_rect(&self) -> Option<Rect> {
        let (cw, ch) = cell();
        let inner = self.inner();
        self.focused.then(|| Rect::new(inner.x + (self.cells(self.cursor) - self.scroll) * cw, inner.y, 2, ch))
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (cw, ch) = cell();
        let inner = self.inner();
        let columns = (inner.w / cw).max(1);
        let at = self.cells(self.cursor);
        // Show the end of a long text, not a gap after it.
        self.scroll = self.scroll.min((self.cells(self.text.len()) - columns + 1).max(0));
        if at < self.scroll {
            self.scroll = at;
        } else if at >= self.scroll + columns {
            self.scroll = at - columns + 1;
        }
        let look = self.look.unwrap_or(PAPER);
        if self.look.is_some() {
            c.surface(self.rect, look.ground);
        } else {
            c.fill(self.rect, look.ground);
        }
        if self.focused {
            c.bordered(self.rect, CURVE, 2, theme::ACCENT, look.field);
        } else {
            c.bordered(self.rect, CURVE, 1, look.edge, look.field);
        }
        if let Some(icon) = self.icon {
            c.icon(self.rect.x + GAP, self.rect.y + (self.rect.h - 16) / 2, 16, icon, look.muted);
        }
        c.clip(inner);
        if let Some((a, b)) = self.selection() {
            let (a, b) = (self.cells(a) - self.scroll, self.cells(b) - self.scroll);
            c.fill(Rect::new(inner.x + a * cw, inner.y, (b - a) * cw, ch), look.select);
        }
        if self.text.is_empty() {
            c.text(inner.x, inner.y, look.muted, &self.hint);
        } else {
            c.text(inner.x - self.scroll * cw, inner.y, look.text, &self.shown());
        }
        c.unclip();
        if let Some(r) = self.ime_rect() {
            c.fill(r, theme::ACCENT);
        }
    }

    /// Moves the cursor, extending the selection or dropping it.
    fn go(&mut self, to: usize, extend: bool) {
        self.anchor = if extend { self.anchor.or(Some(self.cursor)) } else { None };
        self.cursor = to;
    }

    fn cut_selection(&mut self) -> Option<String> {
        let (a, b) = self.selection()?;
        let text = self.text[a..b].to_owned();
        self.text.replace_range(a..b, "");
        self.cursor = a;
        self.anchor = None;
        Some(text)
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<FieldAction> {
        // The owner decides the focus; a press here moves the cursor too.
        match *e {
            Event::Down { x, y, button: Button::Left, clicks, mods } if self.rect.contains(x, y) && self.focused => {
                let at = self.at(x);
                match clicks {
                    1 => {
                        self.go(at, mods.shift);
                        self.dragging = true;
                    }
                    2 => {
                        let (a, b) = word_at(&self.text, at);
                        self.select(a, b);
                    }
                    _ => self.select_all(),
                }
                self.dirty = true;
                return None;
            }
            Event::Move { x, .. } if self.dragging => {
                let at = self.at(x);
                self.dirty |= at != self.cursor;
                self.go(at, true);
                return None;
            }
            Event::Up { .. } => {
                self.dragging = false;
                return None;
            }
            _ => {}
        }
        if !self.focused {
            return None;
        }
        let before = self.text.len();
        match e {
            Event::Key { key, mods, text } => match key {
                Key::Enter => return Some(FieldAction::Enter),
                Key::Escape => return Some(FieldAction::Escape),
                _ => self.key(*key, *mods, text.as_deref(), cx)?,
            },
            Event::Paste(t) | Event::Input(t) => self.insert(&t.trim_end_matches(['\n', '\r']).replace(['\n', '\r'], " ")),
            _ => return None,
        }
        self.dirty = true;
        // Moving within the text isn't a change; replacing it by as much is.
        let typed = matches!(e, Event::Paste(_) | Event::Input(_) | Event::Key { text: Some(_), .. });
        (typed || self.text.len() != before).then_some(FieldAction::Changed)
    }

    fn key(&mut self, key: Key, m: Mods, text: Option<&str>, cx: &mut Context) -> Option<()> {
        let left = |f: &Self| if m.ctrl { word_left(&f.text, f.cursor) } else { prev(&f.text, f.cursor) };
        let right = |f: &Self| if m.ctrl { word_right(&f.text, f.cursor) } else { next(&f.text, f.cursor) };
        match key {
            Key::Left => {
                let to = self.selection().filter(|_| !m.shift && !m.ctrl).map_or_else(|| left(self), |s| s.0);
                self.go(to, m.shift);
            }
            Key::Right => {
                let to = self.selection().filter(|_| !m.shift && !m.ctrl).map_or_else(|| right(self), |s| s.1);
                self.go(to, m.shift);
            }
            Key::Home => self.go(0, m.shift),
            Key::End => self.go(self.text.len(), m.shift),
            Key::Backspace | Key::Delete => {
                if self.cut_selection().is_none() {
                    let to = if key == Key::Backspace { left(self) } else { right(self) };
                    self.text.replace_range(to.min(self.cursor)..to.max(self.cursor), "");
                    self.cursor = self.cursor.min(to);
                }
                self.anchor = None;
            }
            Key::Char('a') if m.ctrl => self.select_all(),
            Key::Char('v') if m.ctrl => cx.paste = true,
            Key::Char('c') if m.ctrl && !self.password => {
                cx.copy = Some(self.selection().map_or(self.text.as_str(), |(a, b)| &self.text[a..b]).to_owned());
            }
            Key::Char('x') if m.ctrl && !self.password => cx.copy = self.cut_selection(),
            _ if !m.ctrl && !m.alt => match text {
                Some(t) if !t.chars().any(char::is_control) => self.insert(t),
                _ => return None,
            },
            _ => return None,
        }
        Some(())
    }

    fn insert(&mut self, t: &str) {
        self.cut_selection();
        self.anchor = None;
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

/// Blanks, words and punctuation, as moving by words tells them apart.
/// Each wide character is a word of its own: scripts such as Chinese put
/// no blanks between words.
fn kind(c: char) -> u32 {
    if c.is_whitespace() {
        0
    } else if rddraw::strike().cells(c) == 2 {
        3 + c as u32
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// The start of the word before `at`.
pub(crate) fn word_left(s: &str, at: usize) -> usize {
    let head = s[..at].trim_end();
    let Some(last) = head.chars().next_back() else {
        return 0;
    };
    head.char_indices().rev().take_while(|&(_, c)| kind(c) == kind(last)).last().map_or(0, |(i, _)| i)
}

/// The start of the word after `at`, or the end.
pub(crate) fn word_right(s: &str, at: usize) -> usize {
    let tail = &s[at..];
    let Some(first) = tail.chars().next() else {
        return at;
    };
    let word = tail.find(|c| kind(c) != kind(first)).unwrap_or(tail.len());
    let rest = &tail[word..];
    at + word + (rest.len() - rest.trim_start().len())
}

/// The word, blanks or punctuation around `at`.
pub(crate) fn word_at(s: &str, at: usize) -> (usize, usize) {
    let Some(here) = s[at..].chars().next().or_else(|| s[..at].chars().next_back()) else {
        return (at, at);
    };
    let start = s[..at].char_indices().rev().take_while(|&(_, c)| kind(c) == kind(here)).last().map_or(at, |(i, _)| i);
    let end = s[at..].find(|c| kind(c) != kind(here)).map_or(s.len(), |i| at + i);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: Key, text: Option<&str>) -> Event {
        Event::Key { key, mods: Mods::default(), text: text.map(str::to_string) }
    }

    fn with(key: Key, ctrl: bool, shift: bool) -> Event {
        Event::Key { key, mods: Mods { ctrl, shift, alt: false }, text: None }
    }

    #[test]
    fn typing_editing_and_input_method_text() {
        let mut f = Field::new("");
        f.place(Rect::new(0, 0, 200, 28));
        f.set_focused(true);
        let mut cx = Context::default();
        for ch in ["a", "b", "c"] {
            assert_eq!(f.event(&key(Key::Char(ch.chars().next().unwrap()), Some(ch)), &mut cx), Some(FieldAction::Changed));
        }
        assert_eq!(f.event(&key(Key::Left, None), &mut cx), None);
        assert_eq!(f.event(&key(Key::Backspace, None), &mut cx), Some(FieldAction::Changed));
        f.event(&Event::Input("中文".into()), &mut cx);
        assert_eq!(f.text(), "a中文c");
        assert_eq!(f.event(&key(Key::Enter, None), &mut cx), Some(FieldAction::Enter));
        assert_eq!(f.ime_rect().unwrap().x, GAP + 5 * cell().0);
        let mut c = Canvas::new(200, 28);
        f.paint(&mut c);
        assert!(!c.take().0.is_empty());
    }

    #[test]
    fn selections_replace_cut_and_follow_the_mouse() {
        let mut f = Field::new("one two.txt");
        f.place(Rect::new(0, 0, 300, 28));
        f.set_focused(true);
        let mut cx = Context::default();
        f.select(0, 7);
        f.event(&key(Key::Char('x'), Some("x")), &mut cx);
        assert_eq!(f.text(), "x.txt");
        f.event(&with(Key::Char('a'), true, false), &mut cx);
        f.event(&with(Key::Char('x'), true, false), &mut cx);
        assert_eq!((f.text(), cx.copy.as_deref()), ("", Some("x.txt")));
        f.set_text("alpha beta");
        f.event(&with(Key::Left, true, true), &mut cx);
        f.event(&with(Key::Char('c'), true, false), &mut cx);
        assert_eq!(cx.copy.as_deref(), Some("beta"));
        // A press puts the cursor there, a drag selects, two presses a word.
        let cw = cell().0;
        let down = |x, clicks| Event::Down { x, y: 5, button: Button::Left, clicks, mods: Mods::default() };
        f.event(&down(GAP + cw, 1), &mut cx);
        f.event(&Event::Move { x: GAP + 3 * cw, y: 90 }, &mut cx);
        f.event(&Event::Up { x: 0, y: 0, button: Button::Left }, &mut cx);
        f.event(&key(Key::Backspace, None), &mut cx);
        assert_eq!(f.text(), "aha beta");
        f.event(&down(GAP + 6 * cw, 2), &mut cx);
        f.event(&key(Key::Delete, None), &mut cx);
        assert_eq!(f.text(), "aha ");
    }

    #[test]
    fn words_end_at_blanks_punctuation_and_wide_characters() {
        let s = "let a_1 = 中文;";
        assert_eq!(word_right(s, 0), 4);
        assert_eq!(word_right(s, 4), 8);
        assert_eq!(word_left(s, 8), 4);
        assert_eq!(word_left(s, s.len()), s.len() - 1);
        assert_eq!(word_at(s, 5), (4, 7));
        assert_eq!(word_at(s, 10), (10, 13));
        assert_eq!((word_left("", 0), word_right("", 0), word_at("", 0)), (0, 0, (0, 0)));
    }
}
