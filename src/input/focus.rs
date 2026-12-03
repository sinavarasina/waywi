//! App-side keyboard focus mirror ([`FocusState`]) and [`FocusEvent`] helper pairing cleanly
//! with WayWi's runtime focus ring (`.focusable(true)`, `.on_focus(...)`, `.on_blur(...)`).

use super::keys::{ElementKey, IntoElementKey};

/// Focus transition event emitted by application `on_focus` / `on_blur` handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusEvent {
    Focused(ElementKey),
    Blurred(ElementKey),
}

/// App-side mirror tracking which keyed element currently holds keyboard focus on a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FocusState {
    focused: Option<ElementKey>,
}

impl FocusState {
    /// Creates an unfocused [`FocusState`].
    #[must_use]
    pub const fn new() -> Self {
        Self { focused: None }
    }

    /// Returns the currently focused [`ElementKey`], if any.
    #[inline]
    #[must_use]
    pub const fn focused(&self) -> Option<ElementKey> {
        self.focused
    }

    /// Returns `true` when `key` is the currently focused element.
    #[inline]
    #[must_use]
    pub fn is_focused(&self, key: impl IntoElementKey) -> bool {
        self.focused == Some(key.into_element_key())
    }

    /// Applies a [`FocusEvent`], returning `true` if the focused element changed.
    pub fn apply(&mut self, event: FocusEvent) -> bool {
        match event {
            FocusEvent::Focused(k) => self.set_focused(Some(k)),
            FocusEvent::Blurred(k) => {
                if self.focused == Some(k) {
                    self.focused = None;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Explicitly updates the focused key, returning `true` if it changed.
    pub fn set_focused(&mut self, key: Option<ElementKey>) -> bool {
        if self.focused != key {
            self.focused = key;
            true
        } else {
            false
        }
    }

    /// Clears focus, returning `true` if an element was previously focused.
    pub fn clear(&mut self) -> bool {
        self.set_focused(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_state_tracks_focus_and_stale_blur_safely() {
        let mut fs = FocusState::new();
        let a = "input-a".into_element_key();
        let b = "input-b".into_element_key();

        assert!(!fs.is_focused("input-a"));
        assert!(fs.apply(FocusEvent::Focused(a)));
        assert!(fs.is_focused("input-a"));
        assert!(fs.apply(FocusEvent::Focused(b)));
        assert!(fs.is_focused("input-b"));
        // Stale blur for `a` must not clear `b`.
        assert!(!fs.apply(FocusEvent::Blurred(a)));
        assert!(fs.is_focused("input-b"));
        assert!(fs.apply(FocusEvent::Blurred(b)));
        assert_eq!(fs.focused(), None);
    }
}
