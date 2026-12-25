use std::borrow::Cow;

use super::super::ime::{ImeEvent, ImePreedit};
use super::super::keys::{Key, KeyEvent, Modifiers};
use super::cursor::{
    next_char_boundary, next_word_boundary, prev_char_boundary, prev_word_boundary,
    snap_char_boundary, snap_char_boundary_up,
};
use super::state::{TextInputOutcome, TextInputState};

impl TextInputState {
    /// Replaces the entire buffer contents, resets selection, clears preedit, and moves the cursor
    /// to the end.
    pub fn set_text(&mut self, text: impl Into<String>) {
        let raw = text.into();
        self.text = match sanitize_single_line(&raw) {
            Cow::Borrowed(_) => raw,
            Cow::Owned(cleaned) => cleaned,
        };
        self.truncate_to_max_chars();
        self.cursor = self.text.len();
        self.anchor = None;
        self.preedit = None;
        self.bump_external_change_seq();
    }

    /// Clears the buffer, preedit, and cursor/selection. Returns `true` if any state cleared.
    pub fn clear(&mut self) -> bool {
        let changed = !self.text.is_empty() || self.preedit.take().is_some();
        self.text.clear();
        self.cursor = 0;
        self.anchor = None;
        self.finish_external_edit(changed)
    }

    /// Deletes the active selection range if one exists. Returns `true` if text was removed.
    pub fn delete_selection(&mut self) -> bool {
        let deleted = self.delete_selection_internal();
        self.finish_external_edit(deleted)
    }

    /// Inserts `s` (stripping control chars/newlines) at the cursor, replacing any active selection.
    pub fn insert_str(&mut self, s: &str) -> bool {
        let changed = self.insert_str_internal(s);
        self.finish_external_edit(changed)
    }

    fn insert_str_internal(&mut self, s: &str) -> bool {
        let clean = sanitize_single_line(s);
        let had_selection = self.delete_selection_internal();
        if clean.is_empty() {
            return had_selection;
        }

        let to_insert = if let Some(max_chars) = self.max_len_chars {
            let remaining = max_chars.saturating_sub(self.len_chars());
            if remaining == 0 {
                return had_selection;
            }
            let end_byte = clean
                .char_indices()
                .nth(remaining)
                .map_or(clean.len(), |(idx, _)| idx);
            &clean[..end_byte]
        } else {
            clean.as_ref()
        };

        if to_insert.is_empty() {
            return had_selection;
        }
        self.text.insert_str(self.cursor, to_insert);
        self.cursor += to_insert.len();
        self.anchor = None;
        true
    }

    /// Deletes the active selection or the character immediately before the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.delete_selection_internal() {
            return self.finish_external_edit(true);
        }
        if self.cursor == 0 {
            return false;
        }
        let prev = prev_char_boundary(&self.text, self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        self.finish_external_edit(true)
    }

    /// Deletes the active selection or the character immediately after the cursor.
    pub fn delete_forward(&mut self) -> bool {
        if self.delete_selection_internal() {
            return self.finish_external_edit(true);
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, self.cursor);
        self.text.drain(self.cursor..next);
        self.finish_external_edit(true)
    }

    /// Deletes from the start of the previous word to the cursor (or deletes the active selection).
    pub fn delete_word_backward(&mut self) -> bool {
        if self.delete_selection_internal() {
            return self.finish_external_edit(true);
        }
        if self.cursor == 0 {
            return false;
        }
        let start = prev_word_boundary(&self.text, self.cursor);
        self.text.drain(start..self.cursor);
        self.cursor = start;
        self.finish_external_edit(true)
    }

    /// Deletes from the cursor to the end of the next word (or deletes the active selection).
    pub fn delete_word_forward(&mut self) -> bool {
        if self.delete_selection_internal() {
            return self.finish_external_edit(true);
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        let end = next_word_boundary(&self.text, self.cursor);
        self.text.drain(self.cursor..end);
        self.finish_external_edit(true)
    }

    /// Applies a keyboard [`KeyEvent`].
    pub fn handle_key(&mut self, ev: &KeyEvent) -> TextInputOutcome {
        let ctrl = ev.modifiers.contains(Modifiers::CTRL);
        let shift = ev.modifiers.contains(Modifiers::SHIFT);
        let alt_or_super = ev.modifiers.intersects(Modifiers::ALT | Modifiers::SUPER);

        if alt_or_super {
            return TextInputOutcome::Unchanged;
        }

        match ev.key {
            Key::Enter if !ctrl => TextInputOutcome::Submitted,
            Key::Escape if !ctrl => TextInputOutcome::Cancelled,
            Key::Backspace => {
                let changed = if ctrl {
                    self.delete_word_backward()
                } else {
                    self.backspace()
                };
                if changed {
                    TextInputOutcome::Edited
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            Key::Delete => {
                let changed = if ctrl {
                    self.delete_word_forward()
                } else {
                    self.delete_forward()
                };
                if changed {
                    TextInputOutcome::Edited
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            Key::Left => {
                let moved = if ctrl {
                    self.move_word_left(shift)
                } else {
                    self.move_left(shift)
                };
                if moved {
                    TextInputOutcome::CursorMoved
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            Key::Right => {
                let moved = if ctrl {
                    self.move_word_right(shift)
                } else {
                    self.move_right(shift)
                };
                if moved {
                    TextInputOutcome::CursorMoved
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            Key::Home => {
                if self.move_home(shift) {
                    TextInputOutcome::CursorMoved
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            Key::End => {
                if self.move_end(shift) {
                    TextInputOutcome::CursorMoved
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            Key::A if ctrl => {
                if self.select_all() {
                    TextInputOutcome::CursorMoved
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            _ if !ctrl => {
                if let Some(ref utf8) = ev.utf8 {
                    if self.insert_str(utf8.as_str()) {
                        return TextInputOutcome::Edited;
                    }
                } else if ev.key == Key::Space && self.insert_str(" ") {
                    return TextInputOutcome::Edited;
                }
                TextInputOutcome::Unchanged
            }
            _ => TextInputOutcome::Unchanged,
        }
    }

    /// Applies a Wayland IME [`ImeEvent`] (`zwp_text_input_v3`) in protocol evaluation order
    /// without bumping [`Self::external_change_seq`].
    pub fn handle_ime(&mut self, ev: &ImeEvent) -> TextInputOutcome {
        match ev {
            ImeEvent::Enter => TextInputOutcome::Unchanged,
            ImeEvent::Leave => {
                if self.preedit.take().is_some() {
                    TextInputOutcome::Edited
                } else {
                    TextInputOutcome::Unchanged
                }
            }
            ImeEvent::Update {
                delete_before,
                delete_after,
                commit,
                preedit,
            } => {
                let prev_text_len = self.text.len();
                let prev_cursor = self.cursor;
                let prev_anchor = self.anchor;
                let prev_preedit = self.preedit.take();

                let mut text_changed = false;

                let del_b = *delete_before as usize;
                let del_a = *delete_after as usize;
                if del_b > 0 || del_a > 0 {
                    let start = snap_char_boundary(&self.text, self.cursor.saturating_sub(del_b));
                    let end = snap_char_boundary_up(
                        &self.text,
                        self.cursor.saturating_add(del_a).min(self.text.len()),
                    );
                    if start < end {
                        self.text.drain(start..end);
                        self.cursor = start;
                        self.anchor = None;
                        text_changed = true;
                    }
                }

                if let Some(commit_str) = commit
                    && !commit_str.is_empty()
                    && self.insert_str_internal(commit_str)
                {
                    text_changed = true;
                }

                self.preedit = preedit
                    .as_ref()
                    .filter(|p| !p.text.is_empty())
                    .map(|p| {
                        let clean = sanitize_single_line(&p.text);
                        ImePreedit {
                            cursor_begin: p.cursor_begin.map(|b| snap_char_boundary(&clean, b)),
                            cursor_end: p.cursor_end.map(|e| snap_char_boundary(&clean, e)),
                            text: clean.into_owned(),
                        }
                    })
                    .filter(|p| !p.text.is_empty());

                if text_changed
                    || self.text.len() != prev_text_len
                    || self.cursor != prev_cursor
                    || self.anchor != prev_anchor
                    || prev_preedit != self.preedit
                {
                    TextInputOutcome::Edited
                } else {
                    TextInputOutcome::Unchanged
                }
            }
        }
    }

    fn delete_selection_internal(&mut self) -> bool {
        let Some((start, end)) = self.selection_range() else {
            self.anchor = None;
            return false;
        };
        self.text.drain(start..end);
        self.cursor = start;
        self.anchor = None;
        true
    }
}

fn sanitize_single_line(raw: &str) -> Cow<'_, str> {
    if !raw.chars().any(char::is_control) {
        Cow::Borrowed(raw)
    } else {
        Cow::Owned(raw.chars().filter(|c| !c.is_control()).collect())
    }
}
