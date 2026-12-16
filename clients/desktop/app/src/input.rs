// SPDX-License-Identifier: Apache-2.0

pub fn typing(text: &str) -> Result<Vec<(u16, bool)>, String> {
    let mut events = Vec::new();
    for byte in text.bytes() {
        let (key, shift) = match byte {
            b'\n' => (28, false),
            b' ' => (57, false),
            _ => {
                let plain = b"1234567890-=qwertyuiop[]asdfghjkl;'`\\zxcvbnm,./";
                let upper = b"!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"~|ZXCVBNM<>?";
                let codes = [
                    2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
                    26, 27, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 43, 44, 45, 46, 47, 48,
                    49, 50, 51, 52, 53,
                ];
                if let Some(i) = plain.iter().position(|b| *b == byte) {
                    (codes[i], false)
                } else if let Some(i) = upper.iter().position(|b| *b == byte) {
                    (codes[i], true)
                } else {
                    return Err("type accepts only printable ASCII and newline".into());
                }
            }
        };
        if shift {
            events.push((42, true));
        }
        events.extend([(key, true), (key, false)]);
        if shift {
            events.push((42, false));
        }
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn us_layout_covers_printable_ascii_and_rejects_other_text() {
        let text: String = (32..=126).map(char::from).collect();
        assert!(typing(&text).is_ok());
        assert_eq!(
            typing("xA!\n").unwrap(),
            [
                (45, true),
                (45, false),
                (42, true),
                (30, true),
                (30, false),
                (42, false),
                (42, true),
                (2, true),
                (2, false),
                (42, false),
                (28, true),
                (28, false)
            ]
        );
        for text in ["abc\0", "abc\t", "abc\r", "abc\x7f", "abcé"] {
            assert!(typing(text).is_err());
        }
    }
}
