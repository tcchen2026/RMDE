// SPDX-License-Identifier: Apache-2.0
//! A modal panel inside the window: a heading, a message, an optional text
//! field, and buttons. The app paints it last and sends it events first.
use super::{Button, Field, FieldAction, Look, Scrollbar, CONTROL, CURVE, GAP, PANEL, PAPER, SCROLLBAR};
use crate::{cell, fit, theme, width, Canvas, Context, Event, Key, Mods, Rect, BOLD};

pub struct Dialog {
    pub rect: Rect,
    /// The window it dims, or None when it is a window of its own.
    over: Option<Rect>,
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
    scrollbar: Scrollbar,
    dirty: bool,
}

impl Preview {
    fn new(text: &str, width: i32, available: i32) -> Self {
        let (cw, ch) = cell();
        let text = text.replace("\r\n", "\n").replace(['\r', '\u{85}', '\u{2028}', '\u{2029}'], "\n");
        let digits = text.split('\n').count().to_string().len();
        let cols = ((width - SCROLLBAR - 2 * GAP) / cw - digits as i32 - 1).max(2);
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
        let visible = rows.len().min(((available - 2 * GAP) / ch).clamp(1, 12) as usize);
        let rect = Rect::new(0, 0, width, visible as i32 * ch + 2 * GAP);
        Self { rect, rows, top: 0, visible, digits, scrollbar: Scrollbar::default(), dirty: true }
    }

    fn place(&mut self, x: i32, y: i32) {
        (self.rect.x, self.rect.y) = (x, y);
        let r = self.rect;
        self.scrollbar.place(Rect::new(r.x + r.w - SCROLLBAR - 2, r.y + 4, SCROLLBAR, r.h - 8));
        self.dirty = true;
    }

    fn event(&mut self, e: &Event) {
        let max = self.rows.len() - self.visible;
        self.scrollbar.set(self.top, self.visible, self.rows.len());
        let top = match (self.scrollbar.event(e), e) {
            (Some(top), _) => top,
            (_, Event::Wheel { lines, .. }) => self.top.saturating_add_signed(*lines as isize),
            (_, Event::Key { key, .. }) => match key {
                Key::Up => self.top.saturating_sub(1),
                Key::Down => self.top + 1,
                Key::PageUp => self.top.saturating_sub(self.visible),
                Key::PageDown => self.top + self.visible,
                Key::Home => 0,
                Key::End => max,
                _ => return,
            },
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
        c.bordered(r, CURVE, 1, theme::STRONG, theme::PANEL);
        let left = r.x + GAP;
        for (i, (number, line)) in self.rows[self.top..self.top + self.visible].iter().enumerate() {
            let y = r.y + GAP + i as i32 * ch;
            if *number > 0 {
                c.text(left, y, theme::MUTED, &format!("{number:>width$}", width = self.digits));
            }
            c.text(left + (self.digits as i32 + 1) * cw, y, theme::TEXT, line);
        }
        self.scrollbar.set(self.top, self.visible, self.rows.len());
        self.scrollbar.place(self.scrollbar.track);
        self.scrollbar.paint(c, Look { ground: theme::PANEL, ..PAPER }, false);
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
            over: Some(Rect::default()),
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

    /// The first button does something that can't be undone.
    pub fn with_danger(mut self) -> Self {
        self.buttons[0].danger = true;
        self
    }

    /// Fills a window of its own, `cells` wide.
    pub fn as_window(mut self, cells: i32) -> Self {
        self.over = None;
        self.place(Rect::new(0, 0, cells * cell().0, 0), None);
        self
    }

    /// The text field, to select a part of it.
    pub fn field(&mut self) -> Option<&mut Field> {
        self.field.as_mut()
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
        let w = if self.over.is_some() { (window.w - 6 * cw).clamp(22 * cw, 58 * cw).min(window.w) } else { window.w };
        let inner = w - 2 * SIDE;
        let lines = wrap(&self.message, inner / cw).len() as i32;
        let above = SIDE + ch + 10 + lines * ch;
        let field = if self.field.is_some() { 12 + CONTROL } else { 0 };
        let below = 20 + CONTROL + SIDE - 2;
        self.preview = text.map(|s| Preview::new(s, inner, window.h - above - field - 12 - below));
        let preview = self.preview.as_ref().map_or(0, |p| 12 + p.rect.h);
        let h = above + field + preview + below;
        self.rect = match &mut self.over {
            Some(over) => {
                *over = window;
                Rect::new(window.x + (window.w - w) / 2, window.y + ((window.h - h) / 2).max(0), w, h)
            }
            None => Rect::new(window.x, window.y, w, h),
        };
        let r = self.rect;
        if let Some(f) = &mut self.field {
            f.place(Rect::new(r.x + SIDE, r.y + above + 12, inner, CONTROL));
        }
        if let Some(p) = &mut self.preview {
            p.place(r.x + SIDE, r.y + above + field + 12);
        }
        let mut x = r.x + w - SIDE;
        for b in self.buttons.iter_mut().rev() {
            let bw = b.natural_width().max(11 * cw);
            x -= bw;
            b.place(Rect::new(x, r.y + h - SIDE + 2 - CONTROL, bw, CONTROL));
            x -= GAP;
        }
        self.dirty = true;
    }

    pub fn ime_rect(&self) -> Option<Rect> {
        self.field.as_ref()?.ime_rect()
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        let (cw, ch) = cell();
        if std::mem::take(&mut self.dirty) {
            let r = self.rect;
            match self.over {
                Some(over) => panel(c, over, r),
                None => c.fill(r, theme::BACKGROUND),
            }
            let x = r.x + SIDE;
            c.styled(x, r.y + SIDE, theme::TEXT, BOLD, fit(&self.heading, (r.w - 2 * SIDE) / cw).0);
            for (i, line) in wrap(&self.message, (r.w - 2 * SIDE) / cw).iter().enumerate() {
                c.text(x, r.y + SIDE + 10 + ch * (i as i32 + 1), theme::TEXT, line);
            }
            if let Some(f) = &mut self.field {
                f.place(f.rect);
            }
            if let Some(p) = &mut self.preview {
                p.dirty = true;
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
        if let Event::Down { x, y, .. } = e {
            if self.field.as_ref().is_some_and(|f| f.rect.contains(*x, *y)) {
                self.set_focus(0);
            }
        }
        // The arrows move between the buttons.
        let first = usize::from(self.field.is_some());
        if let Event::Key { key: key @ (Key::Left | Key::Right), .. } = e {
            if self.focus >= first {
                let to = if *key == Key::Left { self.focus.saturating_sub(1).max(first) } else { (self.focus + 1).min(self.controls() - 1) };
                self.set_focus(to);
                return None;
            }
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

/// The space inside a dialog's edges.
const SIDE: i32 = 20;

/// Dims the window and draws a panel over it, with a soft shadow.
pub(super) fn panel(c: &mut Canvas, over: Rect, r: Rect) {
    c.tint(over, 0, theme::SHELL, 96);
    for (reach, fall) in [(14, 8), (9, 6), (5, 3), (2, 1)] {
        let shadow = Rect::new(r.x - reach, r.y - reach + fall, r.w + 2 * reach, r.h + 2 * reach);
        c.tint(shadow, PANEL + reach, theme::SHELL, 18);
    }
    c.round(r, PANEL, theme::BACKGROUND);
}

/// Breaks text into lines of at most `cells`, at spaces where possible.
pub fn wrap(text: &str, cells: i32) -> Vec<String> {
    // Any character fits, even in a window that has no size yet.
    let cells = cells.max(2);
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
    fn a_dialog_can_open_before_its_window_has_a_size() {
        assert_eq!(wrap("a 中文", -5), ["a", "中", "文"]);
        let mut d = Dialog::new("Files", "It isn't a folder.", None, &["OK"]);
        d.layout(Rect::default());
        d.layout(Rect::new(0, 0, 600, 400));
        d.paint(&mut Canvas::new(600, 400));
    }

    #[test]
    fn preview_keeps_spaces_blank_lines_and_wide_characters_across_soft_wraps() {
        let text = "  one  \r\n\r界界界界界\n\tlast\n";
        let p = Preview::new(text, 11 * cell().0 + SCROLLBAR + 2 * GAP, 300);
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
        d.event(&Event::Wheel { x: 150, y: 180, lines: -10000, mods: Mods::default() }, &mut cx);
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
        // Tab to the buttons, where the arrows move too.
        let key = |key| Event::Key { key, mods: Mods::default(), text: None };
        d.event(&key(Key::Tab), &mut cx);
        d.event(&key(Key::Right), &mut cx);
        assert_eq!(d.event(&key(Key::Enter), &mut cx), Some(DialogAction::Answer(1, "old.txtx".into())));
        let d = Dialog::new("Log off?", "Unsaved work will be lost.", None, &["Log off", "Cancel"]).with_danger().as_window(50);
        assert_eq!((d.rect.x, d.rect.y, d.rect.w), (0, 0, 50 * cell().0));
        assert!(d.rect.h > 100);
    }
}
