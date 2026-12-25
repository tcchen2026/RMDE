// SPDX-License-Identifier: Apache-2.0
//! A vertical scroll bar: drag its thumb, or click beside it for a page.
use super::Look;
use crate::{Button, Canvas, Event, Rect};

/// The track's width. The thumb is thinner, but all of it takes clicks.
pub const SCROLLBAR: i32 = 14;
const THUMB: i32 = 6;

#[derive(Default)]
pub struct Scrollbar {
    pub track: Rect,
    first: usize,
    visible: usize,
    total: usize,
    /// Where in the thumb it was grabbed.
    grab: Option<i32>,
    painted: Option<(Rect, bool)>,
}

impl Scrollbar {
    pub fn place(&mut self, track: Rect) {
        self.track = track;
        self.painted = None;
    }

    /// Shows rows `first` on, `visible` at a time, of `total`.
    pub fn set(&mut self, first: usize, visible: usize, total: usize) {
        (self.first, self.visible, self.total) = (first, visible, total);
    }

    fn thumb(&self) -> Option<Rect> {
        let t = self.track;
        if self.total <= self.visible || t.h <= 0 {
            return None;
        }
        let h = ((i64::from(t.h) * self.visible as i64 / self.total as i64) as i32).max(28).min(t.h);
        let y = i64::from(t.h - h) * self.first.min(self.total - self.visible) as i64 / (self.total - self.visible) as i64;
        Some(Rect::new(t.x + (t.w - THUMB) / 2, t.y + y as i32, THUMB, h))
    }

    /// Whether the thumb is being dragged.
    pub fn grabbed(&self) -> bool {
        self.grab.is_some()
    }

    /// The row to show first, when the user scrolls here.
    pub fn event(&mut self, e: &Event) -> Option<usize> {
        let thumb = self.thumb()?;
        let last = self.total - self.visible;
        match *e {
            Event::Down { x, y, button: Button::Left, .. } if self.track.contains(x, y) => {
                if (thumb.y..thumb.y + thumb.h).contains(&y) {
                    self.grab = Some(y - thumb.y);
                    None
                } else if y < thumb.y {
                    Some(self.first.saturating_sub(self.visible))
                } else {
                    Some((self.first + self.visible).min(last))
                }
            }
            Event::Move { y, .. } => {
                let room = i64::from((self.track.h - thumb.h).max(1));
                let at = i64::from(y - self.grab? - self.track.y).clamp(0, room);
                Some(((at * last as i64 + room / 2) / room) as usize)
            }
            Event::Up { button: Button::Left, .. } => {
                self.grab = None;
                None
            }
            _ => None,
        }
    }

    /// `frame`: it belongs to the window's frame, which may be glass.
    pub fn paint(&mut self, c: &mut Canvas, look: Look, frame: bool) {
        let state = (self.thumb().unwrap_or_default(), self.grabbed());
        if self.painted == Some(state) {
            return;
        }
        self.painted = Some(state);
        if frame {
            c.surface(self.track, look.ground);
        } else {
            c.fill(self.track, look.ground);
        }
        let (thumb, grabbed) = state;
        if !thumb.is_empty() {
            c.tint(thumb, THUMB / 2, look.text, if grabbed { 150 } else { 72 });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_and_paging_reach_both_ends() {
        let mut s = Scrollbar::default();
        s.place(Rect::new(100, 10, SCROLLBAR, 200));
        s.set(0, 10, 10);
        let down = |y| Event::Down { x: 105, y, button: Button::Left, clicks: 1, mods: Default::default() };
        assert_eq!(s.event(&down(50)), None, "nothing to scroll");
        s.set(0, 10, 100);
        assert_eq!(s.event(&down(200)), Some(10));
        assert_eq!(s.event(&down(12)), None);
        assert!(s.grabbed());
        assert_eq!(s.event(&Event::Move { x: 0, y: 500 }), Some(90));
        s.set(90, 10, 100);
        assert_eq!(s.event(&Event::Move { x: 0, y: -50 }), Some(0));
        s.event(&Event::Up { x: 0, y: 0, button: Button::Left });
        assert_eq!(s.event(&Event::Move { x: 105, y: 100 }), None);
        let mut c = Canvas::new(120, 220);
        let _ = c.take();
        s.paint(&mut c, super::super::PAPER, false);
        assert_eq!(c.take().0.len(), 2);
        s.paint(&mut c, super::super::PAPER, false);
        assert!(c.take().0.is_empty(), "unchanged");
    }
}
