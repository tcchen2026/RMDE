// SPDX-License-Identifier: Apache-2.0
//! A row of commands: icons, or words such as a menu bar's.
use super::{Look, CONTROL, CURVE, GAP, LIGHT};
use crate::{cell, width, Button, Canvas, Event, Icon, Rect};

enum Item {
    Tool(Tool),
    Separator,
    /// Pushes what follows to the right end.
    Spring,
}

struct Tool {
    icon: Option<Icon>,
    label: String,
    /// What it does and its keys, for the status bar.
    hint: String,
    enabled: bool,
    on: bool,
}

/// Tools are numbered from 0 in the order they were added; separators and
/// the spring have no number.
pub struct Toolbar {
    pub rect: Rect,
    items: Vec<Item>,
    look: Look,
    hover: Option<usize>,
    pressed: Option<usize>,
    dirty: bool,
}

impl Toolbar {
    pub fn new() -> Self {
        Self { rect: Rect::default(), items: Vec::new(), look: LIGHT, hover: None, pressed: None, dirty: true }
    }

    pub fn with_look(mut self, look: Look) -> Self {
        self.look = look;
        self
    }

    fn push(mut self, icon: Option<Icon>, label: &str, hint: &str) -> Self {
        self.items.push(Item::Tool(Tool { icon, label: label.into(), hint: hint.into(), enabled: true, on: false }));
        self
    }

    pub fn icon(self, icon: Icon, hint: &str) -> Self {
        self.push(Some(icon), "", hint)
    }

    pub fn word(self, label: &str, hint: &str) -> Self {
        self.push(None, label, hint)
    }

    pub fn labelled(self, icon: Icon, label: &str, hint: &str) -> Self {
        self.push(Some(icon), label, hint)
    }

    pub fn separator(mut self) -> Self {
        self.items.push(Item::Separator);
        self
    }

    pub fn spring(mut self) -> Self {
        self.items.push(Item::Spring);
        self
    }

    pub fn place(&mut self, r: Rect) {
        self.rect = r;
        self.dirty = true;
    }

    fn tools(&self) -> impl Iterator<Item = &Tool> {
        self.items.iter().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None })
    }

    fn tool(&mut self, index: usize) -> &mut Tool {
        self.items.iter_mut().filter_map(|i| if let Item::Tool(t) = i { Some(t) } else { None }).nth(index).expect("a tool")
    }

    pub fn set_enabled(&mut self, index: usize, enabled: bool) {
        let tool = self.tool(index);
        if tool.enabled != enabled {
            tool.enabled = enabled;
            self.dirty = true;
        }
    }

    /// A toggle's state.
    pub fn set_on(&mut self, index: usize, on: bool) {
        let tool = self.tool(index);
        if tool.on != on {
            tool.on = on;
            self.dirty = true;
        }
    }

    /// What the tool under the pointer does.
    pub fn hint(&self) -> Option<&str> {
        self.hover.and_then(|i| self.tools().nth(i)).map(|t| t.hint.as_str())
    }

    fn width(item: &Item) -> i32 {
        match item {
            Item::Tool(t) => {
                let icon = if t.icon.is_some() { CONTROL + 2 } else { 0 };
                let label = width(&t.label) * cell().0;
                if label == 0 { icon } else if icon == 0 { label + 20 } else { icon + label + 6 }
            }
            Item::Separator => 9,
            Item::Spring => 0,
        }
    }

    /// The room its items need, for a bar that shares its row.
    pub fn natural_width(&self) -> i32 {
        self.items.iter().filter(|i| !matches!(i, Item::Spring)).map(|i| Self::width(i) + 2).sum()
    }

    /// Where each item is, in order.
    fn layout(&self) -> Vec<Rect> {
        let r = self.rect;
        let spare = (r.w - self.natural_width()).max(0);
        let mut x = r.x;
        self.items.iter().map(|item| {
            let w = Self::width(item);
            let place = Rect::new(x, r.y + (r.h - CONTROL) / 2, w, CONTROL);
            x += if matches!(item, Item::Spring) { spare } else { w + 2 };
            place
        }).collect()
    }

    /// Where the tool is, to open its menu there.
    pub fn place_of(&self, index: usize) -> Rect {
        self.layout().into_iter().zip(&self.items).filter(|(_, i)| matches!(i, Item::Tool(_))).nth(index).map_or(self.rect, |(r, _)| r)
    }

    fn at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.rect.contains(x, y) {
            return None;
        }
        let places = self.layout();
        let mut tools = places.iter().zip(&self.items).filter_map(|(r, i)| if let Item::Tool(t) = i { Some((r, t)) } else { None });
        tools.position(|(r, t)| t.enabled && r.contains(x, y))
    }

    pub fn paint(&mut self, c: &mut Canvas) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let (look, ch) = (self.look, cell().1);
        c.surface(self.rect, look.ground);
        let mut index = 0;
        for (r, item) in self.layout().into_iter().zip(&self.items) {
            if r.x + r.w > self.rect.x + self.rect.w {
                break;
            }
            match item {
                Item::Tool(t) => {
                    if self.pressed == Some(index) || t.on {
                        c.tint(r, CURVE, look.press.0, look.press.1);
                    } else if self.hover == Some(index) {
                        c.tint(r, CURVE, look.hover.0, look.hover.1);
                    }
                    let ink = if t.enabled { look.text } else { look.faint };
                    let mut x = r.x + 10;
                    if let Some(icon) = t.icon {
                        let left = if t.label.is_empty() { (r.w - 16) / 2 } else { GAP };
                        c.icon(r.x + left, r.y + (r.h - 16) / 2, 16, icon, ink);
                        x = r.x + left + 16 + 6;
                    }
                    c.text(x, r.y + (r.h - ch) / 2, ink, &t.label);
                    index += 1;
                }
                Item::Separator => c.fill(Rect::new(r.x + 4, r.y + 6, 1, r.h - 12), look.line),
                Item::Spring => {}
            }
        }
    }

    /// The number of a clicked tool.
    pub fn event(&mut self, e: &Event) -> Option<usize> {
        match *e {
            Event::Move { x, y } => {
                let hover = self.at(x, y);
                self.dirty |= hover != self.hover;
                self.hover = hover;
                None
            }
            Event::Leave => {
                self.dirty |= self.hover.take().is_some();
                None
            }
            Event::Down { x, y, button: Button::Left, .. } => {
                self.pressed = self.at(x, y);
                self.dirty |= self.pressed.is_some();
                None
            }
            Event::Up { x, y, button: Button::Left } => {
                let pressed = self.pressed.take()?;
                self.dirty = true;
                (self.at(x, y) == Some(pressed)).then_some(pressed)
            }
            _ => None,
        }
    }
}

impl Default for Toolbar {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_are_numbered_past_separators_and_disabled_ones_do_nothing() {
        let mut t = Toolbar::new().icon(Icon::Back, "Back").separator().word("File", "").spring().icon(Icon::Search, "Find  Ctrl+F");
        t.place(Rect::new(0, 32, 400, 38));
        assert_eq!(t.place_of(2).x + t.place_of(2).w + 2, 400, "the spring pushes it right");
        let click = |t: &mut Toolbar, i: usize| {
            let r = t.place_of(i);
            let (x, y) = (r.x + 3, r.y + 3);
            t.event(&Event::Move { x, y });
            t.event(&Event::Down { x, y, button: Button::Left, clicks: 1, mods: Default::default() });
            t.event(&Event::Up { x, y, button: Button::Left })
        };
        assert_eq!(click(&mut t, 0), Some(0));
        assert_eq!(click(&mut t, 1), Some(1));
        assert_eq!(click(&mut t, 2), Some(2));
        assert_eq!(t.hint(), Some("Find  Ctrl+F"));
        t.set_enabled(0, false);
        assert_eq!(click(&mut t, 0), None);
        let mut c = Canvas::new(400, 80);
        t.paint(&mut c);
        t.event(&Event::Leave);
        assert_eq!(t.hint(), None);
    }
}
