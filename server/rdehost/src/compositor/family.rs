// SPDX-License-Identifier: Apache-2.0
//! A toplevel can own other toplevels (dialogs and toolboxes) and popups.
//! The taskbar represents the family, the keyboard belongs to one surface,
//! and frame buttons address the window inside that frame.

use super::{compositor, Compositor, Resource, Role, Window, XdgToplevelSurfaceData};
use std::collections::BTreeSet;

impl Compositor {
    /// Popups, frame pieces and shell surfaces have no window controls.
    pub(super) fn app_toplevel(&self, w: &Window) -> bool {
        w.mapped && !self.desktop_shell.windows.contains_key(&w.key) && !self.is_frame(w.key)
            && self.managed.get(&w.key).map_or_else(
                || self.builtins.contains_key(&w.key), |m| m.role.is_toplevel())
    }

    pub(crate) fn taskbar_window(&self, w: &Window) -> bool {
        w.parent.is_none() && self.app_toplevel(w)
    }

    pub(super) fn family_root(&self, key: u64) -> u64 {
        let mut root = key;
        for _ in 0..self.windows.len() {
            let Some(parent) = self.windows.iter().find(|w| w.key == root).and_then(|w| w.parent)
                else { break };
            root = parent;
        }
        root
    }

    /// Include the owner. A parent usually precedes its children in the stack.
    pub(super) fn family(&self, owner: u64) -> BTreeSet<u64> {
        let mut keys = BTreeSet::from([owner]);
        loop {
            let before = keys.len();
            for w in &self.windows {
                if w.parent.is_some_and(|p| keys.contains(&p)) {
                    keys.insert(w.key);
                }
            }
            if before == keys.len() {
                return keys;
            }
        }
    }

    /// xdg_toplevel.set_parent gives a disappearing owner's children to
    /// its own parent. Keep Smithay's state in sync so a later surface
    /// commit or parent change cannot bring back the stale relationship.
    pub(super) fn detach_toplevel(&mut self, key: u64) {
        let parent = self.windows.iter().find(|w| w.key == key).and_then(|w| w.parent);
        let ancestor = parent.and_then(|id| self.managed.get(&id)).map(|m| m.root.clone());
        for w in &mut self.windows {
            if w.parent != Some(key) && w.key != key { continue; }
            let Some(m) = self.managed.get(&w.key) else { continue };
            match &m.role {
                Role::Toplevel(_) => {
                    w.parent = if w.key == key { None } else { parent };
                    if m.root.is_alive() {
                        compositor::with_states(&m.root, |s| {
                            let data = s.data_map.get::<XdgToplevelSurfaceData>().unwrap();
                            data.lock().unwrap().parent = w.parent.and(ancestor.clone());
                        });
                    }
                }
                Role::X11(_) => w.parent = None,
                Role::Popup(_) => {}
            }
        }
    }

    /// Raise the whole family and then the selected branch, preserving
    /// parent-before-child order even when the parent itself was clicked.
    pub(super) fn raise_family(&mut self, key: u64) {
        let root = self.family_root(key);
        let family = self.family(root);
        let branch = (key != root).then(|| self.family(key));
        self.windows.sort_by_key(|w| {
            if !family.contains(&w.key) { 0 }
            else if w.key == root { 1 }
            else if w.key == key { 3 }
            else if branch.as_ref().is_some_and(|b| b.contains(&w.key)) { 4 }
            else { 2 }
        });
        for w in &mut self.windows {
            if family.contains(&w.key) && !matches!(self.managed.get(&w.key).map(|m| &m.role), Some(Role::Popup(_))) {
                w.minimized = false;
            }
        }
    }

    /// A taskbar or Alt+Tab activation returns to the topmost dialog.
    /// A direct click can still focus a parent with a modeless toolbox.
    pub(super) fn activate_family(&mut self, key: u64) {
        let family = self.family(key);
        if let Some(target) = self.windows.iter().rev()
            .find(|w| family.contains(&w.key) && self.app_toplevel(w))
        {
            self.focus(target.key);
        }
    }

    /// A dialog has no separate restore button. Minimize the family as
    /// one task and dismiss its menus so they cannot reappear on restore.
    pub(super) fn minimize_family(&mut self, key: u64) {
        let family = self.family(self.family_root(key));
        let mut focused = false;
        for w in self.windows.iter_mut().rev() {
            if !family.contains(&w.key) { continue; }
            if let Some(Role::Popup(popup)) = self.managed.get(&w.key).map(|m| &m.role) {
                if !w.minimized { popup.send_popup_done(); }
            }
            w.minimized = true;
            focused |= w.focused;
        }
        if self.popup_grab.is_some_and(|k| family.contains(&k)) {
            self.popup_grab = None;
        }
        if focused { self.focus_next(); }
    }
}
