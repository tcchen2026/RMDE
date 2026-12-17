// SPDX-License-Identifier: Apache-2.0
pub use rdproto::wire::*;
use serde_json::json;

pub fn hello(target: &crate::Target) -> Vec<u8> {
    let mut value = json!({"version":PROTOCOL_VERSION,"action":"attach","max_bps":target.max_bps,"profile":target.profile.name(),
        "credit_bytes":4194304,"render_mode":RENDER_MODE,"window_cache_bytes":CACHE_BYTES,
        "extensions":["wheel-v1","keymap-v1","repeat-v1","resize-v1","pacing-v1","lanes-v1","draw-v1","ime-v1","cursor-v1","shadow-v1",PROFILE_EXTENSION],
        "draw_font":rddraw::STRIKE_SHA256, "keyboard": target.keyboard.json()});
    if target.vp8 {
        value["extensions"].as_array_mut().unwrap().push(json!(rdproto::video::EXTENSION));
    }
    if target.askpass.is_some() {
        value["interactive"] = json!(true);
        if target.clipboard {
            value["extensions"].as_array_mut().unwrap().extend([
                json!(CLIPBOARD_EXTENSION), json!(rdproto::files::EXTENSION),
            ]);
        }
    }
    if target.glass {
        value["extensions"].as_array_mut().unwrap().push(json!(rdproto::scene::GLASS_EXTENSION));
    }
    if let Some(size) = target.desktop_size {
        value["desktop_size"] = size.json();
    }
    message(HELLO, 0, value).expect("HELLO fits RDH1")
}
