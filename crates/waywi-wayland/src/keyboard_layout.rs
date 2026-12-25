//! XKB keymap layout-name parsing for Wayland `wl_keyboard::keymap` events.

pub use waywi_ui::input::keyboard_layout::{KeyboardLayoutInfo, short_label_from_name};

/// Parses XKB layout group names from a Wayland `wl_keyboard::keymap` text string.
#[must_use]
pub fn parse_xkb_layouts(keymap_str: &str) -> Vec<String> {
    let sanitized: String = keymap_str
        .trim_end_matches('\0')
        .chars()
        .filter(|&c| c != '\0')
        .collect();
    if sanitized.is_empty() {
        return Vec::new();
    }

    let ctx = xkbcommon::xkb::Context::new(xkbcommon::xkb::CONTEXT_NO_FLAGS);
    let Some(keymap) = xkbcommon::xkb::Keymap::new_from_string(
        &ctx,
        sanitized,
        xkbcommon::xkb::KEYMAP_FORMAT_TEXT_V1,
        xkbcommon::xkb::KEYMAP_COMPILE_NO_FLAGS,
    ) else {
        return Vec::new();
    };

    let count = keymap.num_layouts();
    (0..count)
        .map(|idx| keymap.layout_get_name(idx).to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_xkb_layouts_handles_invalid_and_empty_safely() {
        assert!(parse_xkb_layouts("").is_empty());
        assert!(parse_xkb_layouts("\0\0\0").is_empty());
        assert!(parse_xkb_layouts("not valid\0keymap").is_empty());
    }
}
