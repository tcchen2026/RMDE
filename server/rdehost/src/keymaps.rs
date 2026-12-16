// SPDX-License-Identifier: Apache-2.0
use smithay::input::keyboard::xkb::{self, ffi::*};
use std::{
    cell::RefCell,
    ffi::{c_char, CStr},
};

macro_rules! keymap {
    ($layout:literal) => {
        (
            $layout,
            concat!(
                include_str!(concat!(env!("OUT_DIR"), "/", $layout, ".xkb")),
                "\0"
            ),
        )
    };
}
const MAPS: [(&str, &str); 9] = [
    keymap!("us"),
    keymap!("de"),
    keymap!("fr"),
    keymap!("gb"),
    keymap!("es"),
    keymap!("it"),
    keymap!("jp"),
    keymap!("ru"),
    keymap!("cn"),
];
thread_local! {
    static NOTICE: RefCell<Option<String>> = const { RefCell::new(None) };
}
pub(crate) fn take_notice() -> Option<String> {
    NOTICE.with(|note| note.borrow_mut().take())
}

extern "C" {
    fn __real_xkb_context_new(flags: u32) -> *mut xkb_context;
    fn __real_xkb_keymap_new_from_names(
        context: *mut xkb_context,
        names: *const xkb_rule_names,
        flags: u32,
    ) -> *mut xkb_keymap;
}

#[no_mangle]
unsafe extern "C" fn __wrap_xkb_context_new(flags: u32) -> *mut xkb_context {
    let context = __real_xkb_context_new(flags);
    if !context.is_null() {
        return context;
    }
    // Smithay assumes this succeeds even on hosts without any XKB include directory.
    __real_xkb_context_new(flags | xkb::CONTEXT_NO_DEFAULT_INCLUDES)
}

#[no_mangle]
unsafe extern "C" fn __wrap_xkb_keymap_new_from_names(
    context: *mut xkb_context,
    names: *const xkb_rule_names,
    flags: u32,
) -> *mut xkb_keymap {
    take_notice();
    if xkb_context_num_include_paths(context) != 0 {
        let map = __real_xkb_keymap_new_from_names(context, names, flags);
        if !map.is_null() {
            return map;
        }
    }
    unsafe fn name<'a>(value: *const c_char) -> &'a str {
        if value.is_null() {
            ""
        } else {
            CStr::from_ptr(value).to_str().unwrap_or("")
        }
    }
    let (layout, variant, model, options) = if names.is_null() {
        ("us", "", "pc105", "")
    } else {
        (
            name((*names).layout),
            name((*names).variant),
            name((*names).model),
            name((*names).options),
        )
    };
    let (chosen, text) = MAPS
        .iter()
        .find(|(id, _)| *id == layout)
        .unwrap_or(&MAPS[0]);
    let map = xkb_keymap_new_from_string(
        context,
        text.as_ptr().cast(),
        xkb::KEYMAP_FORMAT_TEXT_V1,
        flags,
    );
    if !map.is_null() && (layout != *chosen || !variant.is_empty() || !options.is_empty()) {
        NOTICE.with(|note| *note.borrow_mut() = Some(format!(
            "Keyboard configuration (layout='{layout}', variant='{variant}', model='{model}', options='{options}') isn't available on this host; using embedded '{chosen}'. Install xkb-data for variants and options."
        )));
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn context() -> xkb::Context {
        let context =
            xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES | xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        assert!(!context.get_raw_ptr().is_null());
        context
    }
    fn compile(context: &xkb::Context, layout: &str, variant: &str, options: &str) -> xkb::Keymap {
        xkb::Keymap::new_from_names(
            context,
            "evdev",
            "pc105",
            layout,
            variant,
            Some(options.into()),
            0,
        )
        .unwrap()
    }
    fn symbol(map: &xkb::Keymap, key: u32) -> String {
        xkb::keysym_get_name(map.key_get_syms_by_level(key.into(), 0, 0)[0])
    }

    #[test]
    fn static_startup_keeps_unwinding_working() {
        assert!(std::panic::catch_unwind(|| panic!("unwind probe")).is_err());
    }

    #[test]
    fn all_embedded_layouts_work_without_include_paths() {
        let context = context();
        for ((layout, _), expected) in MAPS.iter().zip([
            "English (US)",
            "German",
            "French",
            "English (UK)",
            "Spanish",
            "Italian",
            "Japanese",
            "Russian",
            "Chinese",
        ]) {
            let map = compile(&context, layout, "", "");
            assert_eq!(map.layout_get_name(0), expected);
            assert_eq!(map.key_get_name(29u32.into()), Some("AD06"));
            assert_eq!(
                symbol(&map, 29),
                match *layout {
                    "de" => "z",
                    "ru" => "Cyrillic_en",
                    _ => "y",
                }
            );
            assert!(take_notice().is_none(), "plain {layout} needs no warning");
        }
    }

    #[test]
    fn system_data_preserves_variants_and_options() {
        let mut context = context();
        assert!(context.include_path_append(Path::new("/usr/share/X11/xkb")));
        let map = compile(&context, "us", "dvorak", "caps:escape");
        assert_eq!(symbol(&map, 29), "f");
        assert_eq!(symbol(&map, 66), "Escape");
        assert!(take_notice().is_none());
    }

    #[test]
    fn fallback_reports_ignored_names_and_unknown_layout_uses_us() {
        let context = context();
        for (variant, options) in [
            ("nodeadkeys", ""),
            ("", "caps:escape"),
            ("nodeadkeys", "caps:escape"),
        ] {
            let map = compile(&context, "de", variant, options);
            assert_eq!(symbol(&map, 29), "z");
            assert_eq!(symbol(&map, 66), "Caps_Lock");
            let note = take_notice().unwrap();
            for text in [variant, options, "using embedded 'de'", "Install xkb-data"] {
                assert!(note.contains(text), "{note}");
            }
        }
        let map = compile(&context, "missing_rdehost_test_layout", "", "");
        assert_eq!(symbol(&map, 29), "y");
        assert!(take_notice().unwrap().contains("using embedded 'us'"));
        compile(&context, "us", "", "");
        assert!(take_notice().is_none());
    }
}
