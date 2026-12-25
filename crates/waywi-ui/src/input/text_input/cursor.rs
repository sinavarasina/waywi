use super::state::TextInputState;

impl TextInputState {
    /// Selects the entire buffer and returns `true` if cursor/selection changed.
    pub fn select_all(&mut self) -> bool {
        if self.text.is_empty() {
            return false;
        }
        let changed = self.selection_range() != Some((0, self.text.len()));
        self.anchor = Some(0);
        self.cursor = self.text.len();
        self.finish_external_edit(changed)
    }

    /// Collapses any active selection at the current cursor position without modifying text.
    pub fn clear_selection(&mut self) -> bool {
        let had = self.anchor.take().is_some_and(|a| a != self.cursor);
        self.finish_external_edit(had)
    }

    /// Moves the cursor to `byte_idx` (snapped down to a valid UTF-8 char boundary).
    pub fn set_cursor_bytes(&mut self, byte_idx: usize, keep_selection: bool) -> bool {
        let clamped = snap_char_boundary(&self.text, byte_idx);
        let prev_cursor = self.cursor;
        let prev_anchor = self.anchor;
        self.update_cursor_target(clamped, keep_selection);
        let changed = self.cursor != prev_cursor || self.anchor != prev_anchor;
        self.finish_external_edit(changed)
    }

    /// Moves the cursor one character left.
    pub fn move_left(&mut self, extend_selection: bool) -> bool {
        if !extend_selection && let Some((start, _)) = self.selection_range() {
            self.anchor = None;
            self.cursor = start;
            return self.finish_external_edit(true);
        }
        let target = prev_char_boundary(&self.text, self.cursor);
        self.apply_cursor_move(target, extend_selection)
    }

    /// Moves the cursor one character right.
    pub fn move_right(&mut self, extend_selection: bool) -> bool {
        if !extend_selection && let Some((_, end)) = self.selection_range() {
            self.anchor = None;
            self.cursor = end;
            return self.finish_external_edit(true);
        }
        let target = next_char_boundary(&self.text, self.cursor);
        self.apply_cursor_move(target, extend_selection)
    }

    /// Moves the cursor to the start of the previous word.
    pub fn move_word_left(&mut self, extend_selection: bool) -> bool {
        let target = prev_word_boundary(&self.text, self.cursor);
        self.apply_cursor_move(target, extend_selection)
    }

    /// Moves the cursor to the end of the next word.
    pub fn move_word_right(&mut self, extend_selection: bool) -> bool {
        let target = next_word_boundary(&self.text, self.cursor);
        self.apply_cursor_move(target, extend_selection)
    }

    /// Moves the cursor to the start of the buffer.
    pub fn move_home(&mut self, extend_selection: bool) -> bool {
        self.apply_cursor_move(0, extend_selection)
    }

    /// Moves the cursor to the end of the buffer.
    pub fn move_end(&mut self, extend_selection: bool) -> bool {
        self.apply_cursor_move(self.text.len(), extend_selection)
    }

    fn apply_cursor_move(&mut self, target: usize, extend_selection: bool) -> bool {
        let prev_cursor = self.cursor;
        let prev_anchor = self.anchor;
        self.update_cursor_target(target, extend_selection);
        let changed = self.cursor != prev_cursor || self.anchor != prev_anchor;
        self.finish_external_edit(changed)
    }

    fn update_cursor_target(&mut self, target: usize, extend_selection: bool) {
        if extend_selection {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
            self.cursor = target;
            if self.anchor == Some(self.cursor) {
                self.anchor = None;
            }
        } else {
            self.anchor = None;
            self.cursor = target;
        }
    }
}

/// Snaps `idx` downward to a valid UTF-8 character boundary within `s`.
#[must_use]
pub fn snap_char_boundary(s: &str, idx: usize) -> usize {
    let mut pos = idx.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

/// Snaps `idx` upward to a valid UTF-8 character boundary within `s`.
#[must_use]
pub fn snap_char_boundary_up(s: &str, idx: usize) -> usize {
    let mut pos = idx.min(s.len());
    while pos < s.len() && !s.is_char_boundary(pos) {
        pos += 1;
    }
    pos
}

pub(super) fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = snap_char_boundary(s, idx);
    s[..clamped]
        .char_indices()
        .next_back()
        .map_or(0, |(pos, _)| pos)
}

pub(super) fn next_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = snap_char_boundary(s, idx);
    match s[clamped..].chars().next() {
        Some(ch) => clamped + ch.len_utf8(),
        None => s.len(),
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(super) fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let clamped = snap_char_boundary(s, idx);
    let mut iter = s[..clamped].char_indices().rev().peekable();
    while let Some(&(_, c)) = iter.peek() {
        if is_word_char(c) {
            break;
        }
        iter.next();
    }
    let mut boundary = iter.peek().map_or(0, |&(pos, _)| pos);
    for (pos, c) in iter {
        if is_word_char(c) {
            boundary = pos;
        } else {
            break;
        }
    }
    boundary
}

pub(super) fn next_word_boundary(s: &str, idx: usize) -> usize {
    let clamped = snap_char_boundary(s, idx);
    let mut iter = s[clamped..].char_indices().peekable();
    while let Some(&(_, c)) = iter.peek() {
        if is_word_char(c) {
            break;
        }
        iter.next();
    }
    while let Some(&(rel, c)) = iter.peek() {
        if !is_word_char(c) {
            return clamped + rel;
        }
        iter.next();
    }
    s.len()
}
