// SPDX-License-Identifier: Apache-2.0
//! Prints the icons for the reference painter (clients/desktop/tests): by
//! size, then by number, each part's RGB565 colour or null and its coverage
//! as hex digits from 0 to f.
use rddraw::{Icon, ICON_SIZES};

fn main() {
    let list = |items: Vec<String>| format!("[{}]", items.join(","));
    let sizes = ICON_SIZES.map(|size| {
        let icon = |icon: &Icon| {
            let part = |(ink, mask): (Option<u16>, &[u8])| {
                let ink = ink.map_or("null".into(), |c| c.to_string());
                format!("[{ink},\"{}\"]", mask.iter().map(|b| format!("{b:02x}")).collect::<String>())
            };
            list(icon.parts(size).into_iter().flatten().map(part).collect())
        };
        format!("\"{size}\":{}", list(Icon::ALL.iter().map(icon).collect()))
    });
    println!("{{{}}}", sizes.join(","));
}
