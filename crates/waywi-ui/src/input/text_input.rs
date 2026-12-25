//! Headless UTF-8 single-line text input controller split cleanly across state queries,
//! cursor/selection navigation, and key/IME editing.

mod cursor;
mod editing;
mod state;

pub use self::cursor::{snap_char_boundary, snap_char_boundary_up};
pub use self::state::{TextInputOutcome, TextInputState};

#[cfg(test)]
mod tests {
    use waywi_core::shared_str::SharedStr;

    use super::*;
    use crate::input::ime::{ImeEvent, ImePreedit};
    use crate::input::keys::{Key, KeyEvent, Modifiers};

    fn key(k: Key, modifiers: Modifiers, utf8: Option<&str>) -> KeyEvent {
        KeyEvent {
            key: k,
            modifiers,
            repeat: false,
            utf8: utf8.map(SharedStr::from_str_inline_or_arc),
        }
    }

    #[test]
    fn text_input_utf8_editing_cursor_word_ops_and_selection() {
        let mut input = TextInputState::new();
        assert_eq!(
            input.handle_key(&key(Key::H, Modifiers::empty(), Some("h"))),
            TextInputOutcome::Edited
        );
        assert_eq!(
            input.handle_key(&key(Key::I, Modifiers::empty(), Some("i "))),
            TextInputOutcome::Edited
        );
        assert_eq!(
            input.handle_key(&key(Key::Other(0), Modifiers::empty(), Some("日本語"))),
            TextInputOutcome::Edited
        );
        assert_eq!(input.text(), "hi 日本語");
        assert_eq!(input.len_chars(), 6);
        assert_eq!(input.cursor_chars(), 6);

        assert_eq!(
            input.handle_key(&key(Key::Backspace, Modifiers::empty(), Some("\u{8}"))),
            TextInputOutcome::Edited
        );
        assert_eq!(input.text(), "hi 日本");
        assert_eq!(input.before_cursor(), "hi 日本");
        assert_eq!(input.after_cursor(), "");

        assert_eq!(
            input.handle_key(&key(Key::Left, Modifiers::empty(), None)),
            TextInputOutcome::CursorMoved
        );
        assert_eq!(
            input.handle_key(&key(Key::Left, Modifiers::empty(), None)),
            TextInputOutcome::CursorMoved
        );
        assert_eq!(input.before_cursor(), "hi ");
        assert_eq!(input.after_cursor(), "日本");

        assert_eq!(
            input.handle_key(&key(Key::Backspace, Modifiers::CTRL, None)),
            TextInputOutcome::Edited
        );
        assert_eq!(input.text(), "日本");
        assert_eq!(input.before_cursor(), "");

        assert_eq!(
            input.handle_key(&key(Key::A, Modifiers::CTRL, Some("\u{1}"))),
            TextInputOutcome::CursorMoved
        );
        assert_eq!(input.selected_text(), Some("日本"));
        assert_eq!(
            input.handle_key(&key(Key::W, Modifiers::empty(), Some("wifi"))),
            TextInputOutcome::Edited
        );
        assert_eq!(input.text(), "wifi");
        assert_eq!(input.masked('•'), "••••");
    }

    #[test]
    fn text_input_respects_max_chars_navigation_submit_and_cancel() {
        let mut input = TextInputState::new().with_max_chars(5);
        assert!(input.insert_str("abcdefg"));
        assert_eq!(input.text(), "abcde");

        assert_eq!(
            input.handle_key(&key(Key::Up, Modifiers::empty(), None)),
            TextInputOutcome::Unchanged
        );
        assert_eq!(
            input.handle_key(&key(Key::Enter, Modifiers::empty(), Some("\r"))),
            TextInputOutcome::Submitted
        );
        assert_eq!(
            input.handle_key(&key(Key::Escape, Modifiers::empty(), Some("\u{1b}"))),
            TextInputOutcome::Cancelled
        );
        assert_eq!(
            input.handle_key(&key(Key::Space, Modifiers::empty(), None)),
            TextInputOutcome::Unchanged
        );
    }

    #[test]
    fn text_input_ime_preedit_commit_delete_surrounding_and_leave() {
        let mut input = TextInputState::with_text("hello 世界!");
        let seq_init = input.external_change_seq();
        assert_eq!(
            input.handle_key(&key(Key::Left, Modifiers::empty(), None)),
            TextInputOutcome::CursorMoved
        );
        assert!(input.external_change_seq() > seq_init);
        let seq_before_ime = input.external_change_seq();

        assert_eq!(
            input.handle_ime(&ImeEvent::Update {
                delete_before: 0,
                delete_after: 0,
                commit: None,
                preedit: Some(ImePreedit {
                    text: "にほん".into(),
                    cursor_begin: Some(0),
                    cursor_end: Some("にほん".len()),
                }),
            }),
            TextInputOutcome::Edited
        );
        assert_eq!(input.text(), "hello 世界!");
        assert_eq!(input.display_segments(), ("hello 世界", "にほん", "!"));
        assert_eq!(input.display_text(), "hello 世界にほん!");
        assert_eq!(
            input.display_cursor_bytes(),
            input.cursor_bytes() + "にほん".len()
        );
        assert_eq!(input.external_change_seq(), seq_before_ime);

        assert_eq!(
            input.handle_ime(&ImeEvent::Update {
                delete_before: 6,
                delete_after: 0,
                commit: Some("日本".into()),
                preedit: None,
            }),
            TextInputOutcome::Edited
        );
        assert_eq!(input.text(), "hello 日本!");
        assert!(!input.has_preedit());
        assert_eq!(input.external_change_seq(), seq_before_ime);

        assert_eq!(
            input.handle_ime(&ImeEvent::Update {
                delete_before: 0,
                delete_after: 0,
                commit: None,
                preedit: Some(ImePreedit {
                    text: "かな".into(),
                    cursor_begin: None,
                    cursor_end: None,
                }),
            }),
            TextInputOutcome::Edited
        );
        assert!(input.has_preedit());
        assert_eq!(input.handle_ime(&ImeEvent::Leave), TextInputOutcome::Edited);
        assert!(!input.has_preedit());
        assert_eq!(
            input.handle_ime(&ImeEvent::Leave),
            TextInputOutcome::Unchanged
        );
    }
}
