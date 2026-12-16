// SPDX-License-Identifier: Apache-2.0
//! Windows message scan codes to evdev, independent of the typed character.
use rdcore::Keyboard;

/// `scan` is bits 16..23 and `extended` bit 24 of a keyboard message's lParam.
pub fn evdev(scan: u16, extended: bool) -> Option<u16> {
    if extended {
        Some(match scan {
            0x10 => 165,
            0x19 => 163,
            0x1c => 96,
            0x1d => 97,
            0x20 => 113,
            0x21 => 140,
            0x22 => 164,
            0x24 => 166,
            0x2e => 114,
            0x30 => 115,
            0x32 => 172,
            0x35 => 98,
            0x37 => 99,
            0x38 => 100,
            0x45 => 69,
            0x46 => 119,
            0x47 => 102,
            0x48 => 103,
            0x49 => 104,
            0x4b => 105,
            0x4d => 106,
            0x4f => 107,
            0x50 => 108,
            0x51 => 109,
            0x52 => 110,
            0x53 => 111,
            0x5b => 125,
            0x5c => 126,
            0x5d => 127,
            0x5e => 116,
            0x5f => 142,
            0x63 => 143,
            0x65 => 217,
            0x66 => 156,
            0x67 => 173,
            0x68 => 128,
            0x69 => 159,
            0x6a => 158,
            0x6b => 157,
            0x6c => 155,
            0x6d => 226,
            _ => return None,
        })
    } else {
        Some(match scan {
            // Windows reports Pause as 45 without E0, NumLock with E0.
            0x45 => 119,
            0x01..=0x53 | 0x56..=0x58 => scan,
            0x54 => 99,
            0x64..=0x6e => scan - 0x64 + 183,
            0x70 => 93,
            0x73 => 89,
            0x76 => 194,
            0x79 => 92,
            0x7b => 94,
            0x7d => 124,
            0x7e => 121,
            _ => return None,
        })
    }
}

/// KLIDs identify layouts, including variants; unknown IDs are not guessed.
pub fn layout(id: u32) -> Option<Keyboard> {
    let (layout, variant) = match id {
        0x00000409 | 0x00000804 | 0x00001004 | 0x00000404 | 0x00000c04 | 0x00001404 => ("us", ""),
        0x00010409 => ("us", "dvorak"),
        0x00020409 => ("us", "intl"),
        0x00000809 => ("gb", ""),
        0x00000407 => ("de", ""),
        0x0000040c => ("fr", ""),
        0x0000040a => ("es", ""),
        0x0000080a => ("latam", ""),
        0x00000410 => ("it", ""),
        0x00000411 => ("jp", ""),
        0x00000412 => ("kr", ""),
        0x00000419 => ("ru", ""),
        0x00000413 => ("nl", ""),
        0x00000416 | 0x00010416 => ("br", ""),
        0x00000816 => ("pt", ""),
        0x00000415 => ("pl", ""),
        0x00000406 => ("dk", ""),
        0x0000040b => ("fi", ""),
        0x00000414 => ("no", ""),
        0x0000041d => ("se", ""),
        _ => return None,
    };
    Some(Keyboard {
        layout: layout.into(),
        variant: variant.into(),
        ..Keyboard::default()
    })
}

/// Call on the UI thread, including after WM_INPUTLANGCHANGE.
#[cfg(windows)]
pub fn local() -> Keyboard {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutNameW;
    let mut name = [0u16; 9];
    let id = unsafe { GetKeyboardLayoutNameW(&mut name) }
        .ok()
        .and_then(|_| String::from_utf16(&name[..8]).ok())
        .and_then(|name| u32::from_str_radix(&name, 16).ok());
    // As on Linux, unavailable layout names leave keymap-v1 at US.
    id.and_then(layout).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_keys_distinguish_navigation_keypad_and_right_modifiers() {
        for (scan, plain, extended) in [
            (0x1c, 28, 96),
            (0x1d, 29, 97),
            (0x38, 56, 100),
            (0x47, 71, 102),
            (0x53, 83, 111),
            (0x45, 119, 69),
        ] {
            assert_eq!(evdev(scan, false), Some(plain));
            assert_eq!(evdev(scan, true), Some(extended));
        }
        assert_eq!(evdev(0x15, false), Some(21)); // Physical Y on US, Z on German.
        assert_eq!(evdev(0x37, true), Some(99));
        assert_eq!(evdev(0x54, false), Some(99));
        assert_eq!(evdev(0x46, true), Some(119));
        assert_eq!(evdev(0x7d, false), Some(124));
        assert_eq!(evdev(0x64, false), Some(183));
        assert_eq!(evdev(0x76, false), Some(194));
        for scan in [0, 0x80, 0xff, 0x100] {
            assert_eq!(evdev(scan, false), None);
        }
        assert_eq!(evdev(0x2a, true), None); // PrintScreen's synthetic shift.
    }

    #[test]
    fn windows_layout_ids_preserve_variants_and_reject_unknowns() {
        for (id, expected, variant) in [
            (0x409, "us", ""),
            (0x804, "us", ""),
            (0x809, "gb", ""),
            (0x407, "de", ""),
            (0x40c, "fr", ""),
            (0x411, "jp", ""),
            (0x419, "ru", ""),
            (0x20409, "us", "intl"),
            (0x10409, "us", "dvorak"),
        ] {
            let names = layout(id).unwrap();
            assert_eq!(names.layout, expected);
            assert_eq!(names.variant, variant);
            names.validate().unwrap();
        }
        assert_eq!(layout(0x12340409), None);
        assert_eq!(layout(0), None);
    }
}
