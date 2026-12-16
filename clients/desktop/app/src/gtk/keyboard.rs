// SPDX-License-Identifier: Apache-2.0
//! The local XKB layout for keymap-v1.
use gtk::prelude::*;
use gtk4 as gtk;
use rdcore::Keyboard;

const RULES: &str = "/usr/share/X11/xkb/rules/evdev.lst";

/// GTK 4.18 exposes the active layout as a description on X11 and Wayland.
/// Older GDK versions have no layout properties.
pub fn local(display: &gtk::gdk::Display) -> Keyboard {
    let mut keyboard = Keyboard::default();
    if let Some((layout, variant)) = active_layout(display) {
        (keyboard.layout, keyboard.variant) = (layout, variant);
    } else if let Ok(layout) = std::env::var("XKB_DEFAULT_LAYOUT") {
        keyboard.layout = layout;
        keyboard.variant = std::env::var("XKB_DEFAULT_VARIANT").unwrap_or_default();
        if keyboard.validate().is_err() {
            return Keyboard::default();
        }
    }
    keyboard
}

fn active_layout(display: &gtk::gdk::Display) -> Option<(String, String)> {
    if gtk::minor_version() < 18 {
        return None;
    }
    let device = display.default_seat()?.keyboard()?;
    let names = device.property::<gtk::glib::StrV>("layout-names");
    let active = usize::try_from(device.property::<i32>("active-layout-index")).ok()?;
    lookup(&std::fs::read_to_string(RULES).ok()?, names.get(active)?)
}

fn lookup(list: &str, description: &str) -> Option<(String, String)> {
    let mut section = "";
    for line in list.lines() {
        if let Some(name) = line.strip_prefix("! ") {
            section = name.trim();
            continue;
        }
        let Some((name, text)) = line.trim().split_once(char::is_whitespace) else {
            continue;
        };
        let text = text.trim();
        match section {
            "layout" if text == description => return Some((name.into(), String::new())),
            "variant" => match text.split_once(": ") {
                Some((layout, text)) if text == description => {
                    return Some((layout.into(), name.into()))
                }
                _ => {}
            },
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn descriptions_map_to_layout_and_variant_names() {
        let list = "! model\n  pc105           Generic 105-key PC\n\n! layout\n  us              English (US)\n  de              German\n\n! variant\n  nodeadkeys      de: German (no dead keys)\n";
        let names = |d| super::lookup(list, d).unwrap();
        assert_eq!(names("English (US)"), ("us".into(), "".into()));
        assert_eq!(names("German"), ("de".into(), "".into()));
        assert_eq!(
            names("German (no dead keys)"),
            ("de".into(), "nodeadkeys".into())
        );
        assert_eq!(super::lookup(list, "Generic 105-key PC"), None);
        assert_eq!(super::lookup(list, "Klingon"), None);
    }
}
