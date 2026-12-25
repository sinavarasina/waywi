//! RFC 8089 `file://` URI encoding/decoding and RFC 2483 `text/uri-list` parsing.
//!
//! Shared across `waywi-desktop`, `waywi-dbus` (`FileChooser`, `FileManager1`), and
//! `waywi-wayland` (Drag & Drop) with no external crate dependencies.

#![warn(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Percent-encodes an absolute POSIX path as an RFC 8089 `file://` URI.
pub fn path_to_file_uri(path: &Path) -> Result<String> {
    if !path.is_absolute() {
        return Err(Error::invalid_state(format!(
            "file URI requires an absolute path, got `{}`",
            path.display()
        )));
    }
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity("file://".len().saturating_add(bytes.len()));
    out.push_str("file://");
    percent_encode_path_bytes(bytes, &mut out);
    Ok(out)
}

/// Decodes a local RFC 8089 `file://` URI (`file:///...` or `file://localhost/...`) into a
/// [`PathBuf`], returning `None` for non-`file` schemes, remote hosts, malformed percent-escapes,
/// or embedded NUL bytes.
#[must_use]
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let trimmed = uri.trim();
    let rest = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"))?;
    let path_part = if rest.starts_with('/') {
        rest
    } else {
        // Reject remote hosts such as `file://example.com/share/doc.txt` per RFC 8089.
        let after_host = rest.strip_prefix("localhost/")?;
        let start = "localhost".len();
        let end = start.checked_add(1)?.checked_add(after_host.len())?;
        rest.get(start..end)?
    };

    // Strip any optional query or fragment (`?...` / `#...`).
    let clean = path_part
        .split(['?', '#'])
        .next()
        .filter(|s| s.starts_with('/'))?;
    let decoded = percent_decode_bytes(clean.as_bytes())?;
    if decoded.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsString::from_vec(decoded)))
}

/// Parses an RFC 2483 `text/uri-list` payload (used by Wayland DnD and clipboard), stripping
/// empty lines and `#` comment lines.
#[must_use]
pub fn parse_uri_list(payload: &str) -> Vec<String> {
    payload
        .lines()
        .map(|l| l.trim_end_matches('\r').trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Parses an RFC 2483 `text/uri-list` payload and decodes every valid local `file://` entry into
/// a [`PathBuf`].
#[must_use]
pub fn parse_file_uri_list(payload: &str) -> Vec<PathBuf> {
    parse_uri_list(payload)
        .into_iter()
        .filter_map(|uri| file_uri_to_path(&uri))
        .collect()
}

/// Percent-encodes raw POSIX path bytes into `out` (preserving `/` and RFC 3986 unreserved bytes).
pub fn percent_encode_path_bytes(bytes: &[u8], out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push('%');
            let hi = usize::from(b >> 4);
            let lo = usize::from(b & 0x0f);
            if let (Some(&h), Some(&l)) = (HEX.get(hi), HEX.get(lo)) {
                out.push(char::from(h));
                out.push(char::from(l));
            }
        }
    }
}

/// Percent-encodes an [`OsStr`] path segment into an ASCII string.
#[must_use]
pub fn percent_encode_os_str(os: &OsStr) -> String {
    let bytes = os.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    percent_encode_path_bytes(bytes, &mut out);
    out
}

/// Percent-decodes RFC 3986 `%XX` byte sequences, returning `None` on malformed escapes.
#[must_use]
pub fn percent_decode_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hi = hex_nibble(*bytes.get(i.checked_add(1)?)?)?;
            let lo = hex_nibble(*bytes.get(i.checked_add(2)?)?)?;
            out.push((hi << 4) | lo);
            i = i.checked_add(3)?;
        } else {
            out.push(b);
            i = i.checked_add(1)?;
        }
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_spaces_unicode_and_rejects_remote_or_nul() {
        let p = Path::new("/home/user/My Docs/café #1%.txt");
        let uri = path_to_file_uri(p).unwrap();
        assert_eq!(uri, "file:///home/user/My%20Docs/caf%C3%A9%20%231%25.txt");
        assert_eq!(file_uri_to_path(&uri).as_deref(), Some(p));
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/test.txt").as_deref(),
            Some(Path::new("/tmp/test.txt"))
        );
        assert!(file_uri_to_path("file://remote.host/tmp/test.txt").is_none());
        assert!(file_uri_to_path("file:///tmp/bad%00name").is_none());
        assert!(file_uri_to_path("file:///tmp/bad%ZZ").is_none());
        assert!(path_to_file_uri(Path::new("relative/path")).is_err());
    }
}
