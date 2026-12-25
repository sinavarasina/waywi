//! Redacted, volatile-zeroized secret wrappers.
//!
//! Sensitive buffers (`SecretString`, `SecretBytes`) redact their contents in [`fmt::Debug`],
//! intentionally omit [`fmt::Display`] so secrets cannot be interpolated accidentally into logs
//! or UI strings, and overwrite heap storage with volatile zeroes followed by a `SeqCst` compiler
//! fence on [`Drop`].

use std::fmt;
use std::sync::atomic::{Ordering, compiler_fence};

/// Volatile-zeroizes a byte slice and inserts a `SeqCst` compiler fence to prevent dead-store
/// elimination.
pub fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: `byte` is a valid, aligned, uniquely borrowed `&mut u8`.
        unsafe {
            std::ptr::write_volatile(&raw mut *byte, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

/// Volatile-zeroizes a `String`'s owned buffer and clears its length.
pub fn zeroize_string(secret: &mut String) {
    // SAFETY: Writing `0u8` (valid ASCII/UTF-8 NUL) over the string's owned bytes preserves
    // UTF-8 validity before `clear()` sets length to 0.
    let bytes = unsafe { secret.as_bytes_mut() };
    zeroize_bytes(bytes);
    secret.clear();
}

/// Owned UTF-8 secret buffer (passwords, PAM responses, restore tokens, Wi-Fi passphrases).
///
/// Redacted in [`fmt::Debug`], intentionally does not implement [`fmt::Display`], and zeroizes
/// its backing memory via volatile writes on [`Drop`].
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretString(String);

impl SecretString {
    /// Wraps an owned or borrowed string as a zeroized secret.
    #[inline]
    #[must_use]
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    /// Exposes the underlying secret `&str` explicitly at the narrow boundary that requires it.
    #[inline]
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// Returns `true` if the secret string is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the UTF-8 byte length of the secret.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<String> for SecretString {
    #[inline]
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    #[inline]
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(<redacted>)")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        zeroize_string(&mut self.0);
    }
}

/// Owned binary secret buffer (keyring secrets, auth tokens, raw key material).
///
/// Redacted in [`fmt::Debug`], intentionally does not implement [`fmt::Display`], and zeroizes
/// its backing memory via volatile writes on [`Drop`].
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretBytes(Vec<u8>);

impl SecretBytes {
    /// Wraps owned bytes as a zeroized secret.
    #[inline]
    #[must_use]
    pub fn new(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    /// Exposes the underlying secret byte slice explicitly at the narrow boundary that requires it.
    #[inline]
    #[must_use]
    pub fn expose_secret(&self) -> &[u8] {
        &self.0
    }

    /// Returns `true` if the secret buffer is empty.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the length of the secret buffer in bytes.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl From<Vec<u8>> for SecretBytes {
    #[inline]
    fn from(value: Vec<u8>) -> Self {
        Self(value)
    }
}

impl From<&[u8]> for SecretBytes {
    #[inline]
    fn from(value: &[u8]) -> Self {
        Self(value.to_vec())
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBytes(<redacted>)")
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_and_bytes_redact_debug_and_zeroize_under_miri() {
        let s = SecretString::new("super-secret-password");
        assert_eq!(format!("{s:?}"), "SecretString(<redacted>)");
        assert_eq!(s.expose_secret(), "super-secret-password");
        assert_eq!(s.len(), 21);
        drop(s);

        let b = SecretBytes::new(vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(format!("{b:?}"), "SecretBytes(<redacted>)");
        assert_eq!(b.expose_secret(), &[0xDE, 0xAD, 0xBE, 0xEF]);
        drop(b);

        let mut buf = vec![1u8, 2, 3, 4];
        zeroize_bytes(&mut buf);
        assert_eq!(buf, vec![0, 0, 0, 0]);

        let mut raw = String::from("token");
        zeroize_string(&mut raw);
        assert!(raw.is_empty());
    }
}
