use super::super::ime::ImePreedit;

/// Result returned by [`TextInputState::handle_key`] and [`TextInputState::handle_ime`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInputOutcome {
    /// Text content changed (`insert`, `backspace`, `delete`, etc.).
    Edited,
    /// Cursor or selection changed without modifying text.
    CursorMoved,
    /// User pressed `Enter`.
    Submitted,
    /// User pressed `Escape`.
    Cancelled,
    /// Key or IME event was not handled by the text buffer.
    Unchanged,
}

impl TextInputOutcome {
    /// Returns `true` when the text content was modified (for triggering search/filtering).
    #[inline]
    #[must_use]
    pub const fn text_changed(self) -> bool {
        matches!(self, Self::Edited)
    }

    /// Returns `true` when text, cursor, or selection changed and the UI should redraw.
    #[inline]
    #[must_use]
    pub const fn needs_redraw(self) -> bool {
        matches!(self, Self::Edited | Self::CursorMoved)
    }
}

/// Headless UTF-8 single-line text input state controller.
///
/// Manages text storage, char-boundary cursor movement, selection, word-level editing, and
/// masking without imposing any visual styling or element layout.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TextInputState {
    pub(super) text: String,
    pub(super) cursor: usize,
    pub(super) anchor: Option<usize>,
    pub(super) max_len_chars: Option<usize>,
    pub(super) preedit: Option<ImePreedit>,
    pub(super) external_change_seq: u64,
}

impl TextInputState {
    /// Creates an empty text input buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a text input initialized with `text` and cursor placed at the end.
    #[must_use]
    pub fn with_text(text: impl Into<String>) -> Self {
        let mut s = Self::new();
        s.set_text(text);
        s
    }

    /// Sets an optional maximum scalar character limit (`None` = unlimited).
    #[must_use]
    pub fn with_max_chars(mut self, max_chars: usize) -> Self {
        self.max_len_chars = Some(max_chars);
        self.truncate_to_max_chars();
        self
    }

    /// Full text contents.
    #[inline]
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns `true` when the buffer is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Length in Unicode scalar values.
    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    /// Current cursor position in UTF-8 byte offset (`0..=self.text().len()`).
    #[inline]
    #[must_use]
    pub const fn cursor_bytes(&self) -> usize {
        self.cursor
    }

    /// Current selection anchor position in UTF-8 byte offset (equals [`Self::cursor_bytes`] when
    /// no selection is active).
    #[inline]
    #[must_use]
    pub const fn anchor_bytes(&self) -> usize {
        match self.anchor {
            Some(a) => a,
            None => self.cursor,
        }
    }

    /// Monotonic counter incremented when buffer text, cursor, or selection changes externally
    /// (outside Wayland IME updates).
    #[inline]
    #[must_use]
    pub const fn external_change_seq(&self) -> u64 {
        self.external_change_seq
    }

    /// Active un-committed Wayland IME composition string (`preedit`), if any.
    #[inline]
    #[must_use]
    pub const fn preedit(&self) -> Option<&ImePreedit> {
        self.preedit.as_ref()
    }

    /// Returns `true` when an active IME preedit string is currently displayed.
    #[inline]
    #[must_use]
    pub const fn has_preedit(&self) -> bool {
        self.preedit.is_some()
    }

    /// Returns `(before_cursor, active_preedit, after_cursor)` slices without allocating.
    #[must_use]
    pub fn display_segments(&self) -> (&str, &str, &str) {
        let pre = self.preedit.as_ref().map_or("", |p| p.text.as_str());
        (self.before_cursor(), pre, self.after_cursor())
    }

    /// Returns the combined text with any active IME preedit inserted at the cursor.
    #[must_use]
    pub fn display_text(&self) -> String {
        let (before, pre, after) = self.display_segments();
        if pre.is_empty() {
            return self.text.clone();
        }
        let mut out = String::with_capacity(before.len() + pre.len() + after.len());
        out.push_str(before);
        out.push_str(pre);
        out.push_str(after);
        out
    }

    /// Returns the cursor byte offset inside [`Self::display_text`].
    #[must_use]
    pub fn display_cursor_bytes(&self) -> usize {
        match self.preedit {
            Some(ref p) => {
                let in_preedit = p.cursor_end.or(p.cursor_begin).unwrap_or(p.text.len());
                self.cursor + in_preedit.min(p.text.len())
            }
            None => self.cursor,
        }
    }

    /// Current cursor position measured in Unicode scalar values.
    #[must_use]
    pub fn cursor_chars(&self) -> usize {
        self.text[..self.cursor].chars().count()
    }

    /// Text slice before the cursor.
    #[inline]
    #[must_use]
    pub fn before_cursor(&self) -> &str {
        &self.text[..self.cursor]
    }

    /// Text slice after the cursor.
    #[inline]
    #[must_use]
    pub fn after_cursor(&self) -> &str {
        &self.text[self.cursor..]
    }

    /// Active normalized selection byte range `(start, end)`, or `None` if collapsed.
    #[must_use]
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.cursor {
            None
        } else if anchor < self.cursor {
            Some((anchor, self.cursor))
        } else {
            Some((self.cursor, anchor))
        }
    }

    /// Currently selected text slice, if any.
    #[must_use]
    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection_range()?;
        Some(&self.text[start..end])
    }

    /// Returns a masked representation (e.g. `'*'` or `'•'`) matching the scalar character count.
    #[must_use]
    pub fn masked(&self, mask_char: char) -> String {
        let count = self.len_chars();
        let mut out = String::with_capacity(count * mask_char.len_utf8());
        for _ in 0..count {
            out.push(mask_char);
        }
        out
    }

    pub(super) fn bump_external_change_seq(&mut self) {
        self.external_change_seq = self.external_change_seq.wrapping_add(1);
    }

    pub(super) fn finish_external_edit(&mut self, changed: bool) -> bool {
        if changed {
            self.bump_external_change_seq();
        }
        changed
    }

    pub(super) fn truncate_to_max_chars(&mut self) {
        if let Some(max_chars) = self.max_len_chars
            && let Some((cut, _)) = self.text.char_indices().nth(max_chars)
        {
            self.text.truncate(cut);
            self.cursor = self.cursor.min(self.text.len());
            self.anchor = self.anchor.map(|a| a.min(self.text.len()));
        }
    }
}
