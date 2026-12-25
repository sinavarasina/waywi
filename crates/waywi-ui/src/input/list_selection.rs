//! Headless single-item list selection controller ([`ListSelectionState`]) with keyboard
//! navigation, wrap/clamp policy, and [`ScrollState`] synchronization.

use waywi_core::geometry::LogicalPx;

use super::keys::{Key, KeyEvent};
use super::scroll::ScrollState;

/// Headless index selection tracker for launchers, menus, dropdowns, and item lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListSelectionState {
    len: usize,
    selected: Option<usize>,
    wrap: bool,
}

impl Default for ListSelectionState {
    fn default() -> Self {
        Self::new(0)
    }
}

impl ListSelectionState {
    /// Creates a selection state for `len` items (initially selecting `Some(0)` if `len > 0`,
    /// with wrap-around navigation enabled).
    #[must_use]
    pub const fn new(len: usize) -> Self {
        Self {
            len,
            selected: if len > 0 { Some(0) } else { None },
            wrap: true,
        }
    }

    /// Configures whether stepping past the start/end wraps around (`true`) or clamps (`false`).
    #[must_use]
    pub const fn with_wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    #[inline]
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[inline]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    #[must_use]
    pub const fn selected(&self) -> Option<usize> {
        self.selected
    }

    #[inline]
    #[must_use]
    pub const fn wrap(&self) -> bool {
        self.wrap
    }

    /// Updates the item count, clamping the active selection into `0..len` (or clearing to `None`
    /// when `len == 0`).
    pub fn set_len(&mut self, len: usize) {
        self.len = len;
        if len == 0 {
            self.selected = None;
        } else if let Some(idx) = self.selected {
            if idx >= len {
                self.selected = Some(len - 1);
            }
        } else {
            self.selected = Some(0);
        }
    }

    /// Explicitly sets the selected index (clamped if out of range when `len > 0`, or `None` when
    /// empty). Returns `true` if the selection changed.
    pub fn select(&mut self, index: Option<usize>) -> bool {
        let next = match index {
            Some(i) if self.len > 0 => Some(i.min(self.len - 1)),
            _ => None,
        };
        if next != self.selected {
            self.selected = next;
            true
        } else {
            false
        }
    }

    /// Moves selection by `delta` items, respecting [`Self::wrap`]. Returns `true` if changed.
    pub fn move_by(&mut self, delta: isize) -> bool {
        if self.len == 0 || delta == 0 {
            return false;
        }
        let len_i = self.len as isize;
        let next = match self.selected {
            None => {
                if delta > 0 {
                    0
                } else {
                    self.len - 1
                }
            }
            Some(cur) => {
                let raw = cur as isize + delta;
                if self.wrap {
                    raw.rem_euclid(len_i) as usize
                } else {
                    raw.clamp(0, len_i - 1) as usize
                }
            }
        };
        self.select(Some(next))
    }

    /// Selects the first item (`0`) when non-empty. Returns `true` if changed.
    pub fn select_first(&mut self) -> bool {
        if self.len == 0 {
            false
        } else {
            self.select(Some(0))
        }
    }

    /// Selects the last item (`len - 1`) when non-empty. Returns `true` if changed.
    pub fn select_last(&mut self) -> bool {
        if self.len == 0 {
            false
        } else {
            self.select(Some(self.len - 1))
        }
    }

    /// Applies standard vertical list navigation keys (`Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End`).
    pub fn apply_key(&mut self, ev: &KeyEvent, page_size: usize) -> bool {
        if self.len == 0 {
            return false;
        }
        let page = page_size.max(1) as isize;
        match ev.key {
            Key::Down => self.move_by(1),
            Key::Up => self.move_by(-1),
            Key::PageDown => {
                let cur = self.selected.unwrap_or(0);
                self.select(Some((cur + page as usize).min(self.len - 1)))
            }
            Key::PageUp => {
                let cur = self.selected.unwrap_or(0);
                self.select(Some(cur.saturating_sub(page as usize)))
            }
            Key::Home => self.select_first(),
            Key::End => self.select_last(),
            _ => false,
        }
    }

    /// Scrolls `scroll` by the minimum amount required to bring the currently selected uniform-height
    /// item (`item_extent`) fully inside the viewport. Returns `true` if the scroll offset changed.
    pub fn sync_scroll(&self, scroll: &mut ScrollState, item_extent: LogicalPx) -> bool {
        let Some(idx) = self.selected else {
            return false;
        };
        if !item_extent.0.is_finite() || item_extent.0 <= 0.0 {
            return false;
        }
        let start = LogicalPx(idx as f32 * item_extent.0);
        let end = LogicalPx((idx + 1) as f32 * item_extent.0);
        scroll.ensure_visible(start, end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Modifiers;

    #[test]
    fn list_selection_wraps_clamps_and_syncs_scroll() {
        let key_ev = |k: Key| KeyEvent {
            key: k,
            modifiers: Modifiers::empty(),
            repeat: false,
            utf8: None,
        };

        let mut list = ListSelectionState::new(5);
        assert_eq!(list.selected(), Some(0));
        assert!(list.apply_key(&key_ev(Key::Up), 3));
        assert_eq!(list.selected(), Some(4)); // wrapped
        assert!(list.apply_key(&key_ev(Key::Down), 3));
        assert_eq!(list.selected(), Some(0));

        // Clamp mode.
        let mut clamped = ListSelectionState::new(3).with_wrap(false);
        assert!(!clamped.apply_key(&key_ev(Key::Up), 2));
        assert_eq!(clamped.selected(), Some(0));
        assert!(clamped.select_last());
        assert!(!clamped.apply_key(&key_ev(Key::Down), 2));
        assert_eq!(clamped.selected(), Some(2));

        // Scroll sync.
        let mut scroll = ScrollState::new(LogicalPx(60.0), LogicalPx(150.0));
        assert!(list.select(Some(4))); // item 4 = 120..150
        assert!(list.sync_scroll(&mut scroll, LogicalPx(30.0)));
        assert_eq!(scroll.offset(), LogicalPx(90.0));

        // Empty list clears selection cleanly.
        list.set_len(0);
        assert_eq!(list.selected(), None);
        assert!(!list.move_by(1));
    }
}
