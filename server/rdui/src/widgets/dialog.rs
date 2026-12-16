// SPDX-License-Identifier: Apache-2.0
//! A modal panel inside the window: a heading, a message, an optional text
//! field, and buttons. The app paints it last and sends it events first.
use super::{bar_height, frame, scrollbar, Button, Field, FieldAction, PAD, SCROLLBAR};
use crate::{cell, fit, theme, width, Canvas, Context, Event, Key, Mods, Rect};

pub struct Dialog {
    pub rect: Rect,
    heading: String,
    message: String,
    field: Option<Field>,
    preview: Option<Preview>,
    buttons: Vec<Button>,
    /// The focused control: the field (if any) is 0, buttons follow.
    focus: usize,
    dirty: bool,
}

/// Read-only, with line numbers to distinguish line breaks from soft wraps.
struct Preview {
    rect: Rect,
    rows: Vec<(usize, String)>,
    top: usize,
    visible: usize,
    digits: usize,
    dirty: bool,
}

impl Preview {
    fn new(text: &str, width: i32, available: i32) -> Self {
        let (cw, ch) = cell();
        let text = text.replace("\r\n", "\n").replace(['\r', '\u{85}', '\u{2028}', '\u{2029}'], "\n");
        let digits = text.split('\n').count().to_string().len();
        let cols = ((width - SCROLLBAR - 2 * PAD) / cw - digits as i32 - 1).max(2);
        let mut rows = Vec::new();
        for (i, line) in text.split('\n').enumerate() {
            let shown = super::editor::shown(line);
            let mut rest = shown.as_str();
            let mut number = i + 1;
            loop {
                let (part, _) = fit(rest, cols);
                rows.push((number, part.to_owned()));
                rest = &rest[part.len()..];
                if rest.is_empty() {
                    break;
                }
                number = 0;
            }
        }
        let visible = rows.len().min(((available - 2 * PAD) / ch).clamp(1, 12) as usize);
        let rect = Rect::new(0, 0, width, visible as i32 * ch + 2 * PAD);
        Self { rect, rows, top: 0, visible, digits, dirty: true }
    }

    fn event(&mut self, e: &Event) {
        let max = self.rows.len() - self.visible;
        let top = match *e {
            Event::Wheel { lines, .. } => self.top.saturating_add_signed(lines as isize),
            Event::Key { key, .. } => match key {
                Key::Up => self.top.saturating_sub(1),
                Key::Down => self.top + 1,
                Key::PageUp => self.top.saturating_sub(self.visible),
                Key::PageDown => self.top + self.visible,
                Key::Home => 0,
                Key::End => max,
                _ => return,
            },
            Event::Down { x, y, button: crate::Button::Left, .. }
                if self.rect.contains(x, y) && x >= self.rect.x + self.rect.w - SCROLLBAR =>
                (y - self.rect.y) as usize * max / (self.rect.h - 1) as usize,
            _ => return,
        }.min(max);
        self.dirty |= self.top != top;
        self.top = top;
    }

    fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let r = self.rect;
        let (cw, ch) = cell();
        c.fill(r, theme::BACKGROUND);
        let left = r.x + PAD;
        for (i, (number, line)) in self.rows[self.top..self.top + self.visible].iter().enumerate() {
            let y = r.y + PAD + i as i32 * ch;
            if *number > 0 {
                c.text(left, y, theme::MUTED, &format!("{number:>width$}", width = self.digits));
            }
            c.text(left + (self.digits as i32 + 1) * cw, y, theme::TEXT, line);
        }
        let track = Rect::new(r.x + r.w - SCROLLBAR, r.y, SCROLLBAR, r.h);
        scrollbar(c, track, self.top, self.visible, self.rows.len());
        frame(c, r, 1, theme::STRONG);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogAction {
    /// A button's index, and the field's text.
    Answer(usize, String),
    /// Escape: the last button's answer.
    Cancel,
}

impl Dialog {
    /// `buttons[0]` is the default (Enter); the last one answers Escape.
    pub fn new(heading: &str, message: &str, field: Option<&str>, buttons: &[&str]) -> Self {
        let mut d = Self {
            rect: Rect::default(),
            heading: heading.into(),
            message: message.into(),
            field: field.map(Field::new),
            preview: None,
            buttons: buttons.iter().enumerate().map(|(i, b)| Button::new(b, i == 0)).collect(),
            focus: 0,
            dirty: true,
        };
        d.set_focus(0);
        d
    }

    fn controls(&self) -> usize {
        self.buttons.len() + usize::from(self.field.is_some())
    }

    fn set_focus(&mut self, focus: usize) {
        self.focus = focus % self.controls();
        let offset = usize::from(self.field.is_some());
        if let Some(f) = &mut self.field {
            f.set_focused(self.focus == 0);
        }
        for (i, b) in self.buttons.iter_mut().enumerate() {
            b.set_focused(self.focus == i + offset);
        }
    }

    /// Centres the panel in the window.
    pub fn layout(&mut self, window: Rect) {
        self.place(window, None);
    }

    /// Show a scrollable copy of the text without changing the caller's input.
    pub fn layout_preview(&mut self, window: Rect, text: &str) {
        self.place(window, Some(text));
    }

    fn place(&mut self, window: Rect, text: Option<&str>) {
        let (cw, ch) = cell();
        let w = (window.w - 4 * cw).clamp(20 * cw, 60 * cw);
        let lines = wrap(&self.message, w / cw - 4).len() as i32;
        let field_h = if self.field.is_some() { bar_height() + 2 * PAD } else { 0 };
        let mut h = 2 * ch + lines * ch + field_h + bar_height() + 6 * PAD;
        self.preview = text.map(|s| Preview::new(s, w - 4 * cw, window.h - h));
        h += self.preview.as_ref().map_or(0, |p| p.rect.h);
        self.rect = Rect::new(window.x + (window.w - w) / 2, window.y + (window.h - h) / 2, w, h);
        let inner_x = self.rect.x + 2 * cw;
        if let Some(preview) = &mut self.preview {
            preview.rect.x = inner_x;
            preview.rect.y = self.rect.y + 2 * PAD + ch * (2 + lines) + field_h;
        }
        if let Some(f) = &mut self.field {
            f.place(Rect::new(inner_x, self.rect.y + 2 * PAD + ch * (2 + lines), w - 4 * cw, bar_height()));
        }
        let mut x = self.rect.x + w - 2 * cw;
        let y = self.rect.y + h - bar_height() - 2 * PAD;
        for b in self.buttons.iter_mut().rev() {
            let bw = b.natural_width().max(10 * cw);
            x -= bw;
            b.place(Rect::new(x, y, bw, bar_height()));
            x -= cw;
        }
        self.dirty = true;
    }

    pub fn ime_rect(&self) -> Option<Rect> {
        self.field.as_ref()?.ime_rect()
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let (cw, ch) = cell();
        if std::mem::take(&mut self.dirty) {
            super::window(c, self.rect, &self.heading);
            // Windows 8's command area: the buttons on a pale row.
            let row = self.rect.y + self.rect.h - bar_height() - 3 * PAD;
            c.fill(Rect::new(self.rect.x + 2, row, self.rect.w - 4, self.rect.y + self.rect.h - 2 - row), theme::PANEL);
            let x = self.rect.x + 2 * cw;
            for (i, line) in wrap(&self.message, self.rect.w / cw - 4).iter().enumerate() {
                c.text(x, self.rect.y + 2 * PAD + ch * (i as i32 + 1) + PAD, theme::TEXT, line);
            }
            if let Some(f) = &mut self.field {
                f.place(f.rect);
            }
            for b in &mut self.buttons {
                b.invalidate();
            }
        }
        if let Some(f) = &mut self.field {
            f.paint(c);
        }
        if let Some(preview) = &mut self.preview {
            preview.paint(c);
        }
        for b in &mut self.buttons {
            b.paint(c);
        }
    }

    pub fn event(&mut self, e: &Event, cx: &mut Context) -> Option<DialogAction> {
        if let Some(preview) = &mut self.preview {
            preview.event(e);
        }
        let answer = |d: &Self, i| DialogAction::Answer(i, d.field.as_ref().map_or(String::new(), |f| f.text().to_string()));
        if let Event::Key { key: Key::Tab, mods, .. } = e {
            let n = self.controls();
            self.set_focus(if mods.shift { self.focus + n - 1 } else { self.focus + 1 });
            return None;
        }
        if let Some(f) = &mut self.field {
            match f.event(e, cx) {
                Some(FieldAction::Enter) => return Some(answer(self, 0)),
                Some(FieldAction::Escape) => return Some(DialogAction::Cancel),
                Some(FieldAction::Changed) => return None,
                None => {}
            }
        }
        for i in 0..self.buttons.len() {
            if self.buttons[i].event(e) {
                return Some(answer(self, i));
            }
        }
        match e {
            Event::Key { key: Key::Enter, mods: Mods { ctrl: false, .. }, .. } => Some(answer(self, 0)),
            Event::Key { key: Key::Escape, .. } => Some(DialogAction::Cancel),
            _ => None,
        }
    }
}

/// Breaks text into lines of at most `cells`, at spaces where possible.
pub fn wrap(text: &str, cells: i32) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for word in paragraph.split(' ') {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if width(&candidate) <= cells {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            let mut rest = word;
            while width(rest) > cells {
                let (head, _) = fit(rest, cells);
                lines.push(head.to_string());
                rest = &rest[head.len()..];
            }
            line = rest.to_string();
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_spaces_blank_lines_and_wide_characters_across_soft_wraps() {
        let text = "  one  \r\n\r界界界界界\n\tlast\n";
        let p = Preview::new(text, 11 * cell().0 + SCROLLBAR + 2 * PAD, 300);
        assert_eq!(p.rows, [
            (1, "  one  ".into()), (2, String::new()),
            (3, "界界界界".into()), (0, "界".into()),
            (4, "        l".into()), (0, "ast".into()), (5, String::new()),
        ]);
    }

    #[test]
    fn preview_scrolls_to_the_end_without_answering_or_modifying_the_text() {
        let mut d = Dialog::new("Paste?", "Check the text.", None, &["Cancel", "Paste"]);
        let source = "abc".repeat(20000) + "\nlast";
        d.layout_preview(Rect::new(0, 0, 640, 480), &source);
        let mut cx = Context::default();
        let key = |key| Event::Key { key, mods: Mods::default(), text: None };
        let mut c = Canvas::new(640, 480);
        d.paint(&mut c);
        let first = c.raw().to_vec();
        for e in [key(Key::PageDown), key(Key::End), Event::Input("change".into())] {
            assert_eq!(d.event(&e, &mut cx), None);
        }
        let p = d.preview.as_ref().unwrap();
        assert_eq!(p.top + p.visible, p.rows.len());
        assert_eq!(p.rows.last().unwrap().1, "last");
        d.paint(&mut c);
        assert!(c.raw() != first);
        d.event(&Event::Wheel { x: 150, y: 180, lines: -10000 }, &mut cx);
        d.paint(&mut c);
        assert!(c.raw() == first);
        assert_eq!(d.event(&key(Key::Enter), &mut cx), Some(DialogAction::Answer(0, String::new())));
    }

    #[test]
    fn enter_answers_the_default_and_the_field_text_comes_back() {
        let mut d = Dialog::new("Rename", "New name:", Some("old.txt"), &["Rename", "Cancel"]);
        d.layout(Rect::new(0, 0, 640, 480));
        let mut cx = Context::default();
        d.event(&Event::Input("x".into()), &mut cx);
        let enter = Event::Key { key: Key::Enter, mods: Mods::default(), text: None };
        assert_eq!(d.event(&enter, &mut cx), Some(DialogAction::Answer(0, "old.txtx".into())));
        let esc = Event::Key { key: Key::Escape, mods: Mods::default(), text: None };
        assert_eq!(d.event(&esc, &mut cx), Some(DialogAction::Cancel));
        assert_eq!(wrap("aaa bbb ccc", 7), vec!["aaa bbb", "ccc"]);
        let mut c = Canvas::new(640, 480);
        d.paint(&mut c);
        assert!(d.ime_rect().is_some());
    }
}
