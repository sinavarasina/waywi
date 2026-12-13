//! RFC 8089 `file://` URI encoding/decoding and RFC 2483 `text/uri-list` parsing.
//!
//! Works without D-Bus (`--no-default-features`) and bridges XDG Desktop Portal `FileChooser`
//! replies, `org.freedesktop.FileManager1` calls, Wayland Drag-and-Drop `text/uri-list` payloads,
//! XDG Trash `.trashinfo` paths, and Freedesktop Thumbnail Managing Standard canonical URIs.

use std::ffi::OsStr;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::error::{Result, WaywiError};

/// Percent-encodes an absolute POSIX path as an RFC 8089 `file://` URI.
pub fn path_to_file_uri(path: &Path) -> Result<String> {
    if !path.is_absolute() {
        return Err(WaywiError::InvalidState(format!(
            "file URI requires an absolute path, got `{}`",
            path.display()
        )));
    }
    let bytes = path.as_os_str().as_bytes();
    let mut out = String::with_capacity("file://".len() + bytes.len());
    out.push_str("file://");
    percent_encode_path_bytes(bytes, &mut out);
    Ok(out)
}

/// Decodes a local RFC 8089 `file://` URI (`file:///...` or `file://localhost/...`) into a
/// [`PathBuf`], returning `None` for non-`file` schemes, remote hosts, malformed percent-escapes,
/// or embedded NUL bytes.
#[must_use]
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .trim()
        .strip_prefix("file://")
        .or_else(|| uri.trim().strip_prefix("FILE://"))?;
    let path_part = if rest.starts_with('/') {
        rest
    } else {
        // Reject remote hosts such as `file://example.com/share/doc.txt` per RFC 8089.
        let after_host = rest.strip_prefix("localhost/")?;
        // Keep the leading `/` of the absolute path.
        &rest["localhost".len()..("localhost".len() + 1 + after_host.len())]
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
    Some(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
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

pub(crate) fn percent_encode_path_bytes(bytes: &[u8], out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
}

pub(crate) fn percent_encode_os_str(os: &OsStr) -> String {
    let bytes = os.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    percent_encode_path_bytes(bytes, &mut out);
    out
}

pub(crate) fn percent_decode_bytes(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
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
    fn roundtrips_local_file_uris_and_rejects_remote_or_malformed() {
        let original = Path::new("/home/user/My Docs/report 100% #1 café.pdf");
        let uri = path_to_file_uri(original).unwrap();
        assert_eq!(
            uri,
            "file:///home/user/My%20Docs/report%20100%25%20%231%20caf%C3%A9.pdf"
        );
        assert_eq!(file_uri_to_path(&uri).as_deref(), Some(original));
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/hello%20world.txt").as_deref(),
            Some(Path::new("/tmp/hello world.txt"))
        );

        assert!(path_to_file_uri(Path::new("relative/doc.txt")).is_err());
        assert_eq!(file_uri_to_path("file://remotehost/share/doc.txt"), None);
        assert_eq!(file_uri_to_path("https://example.com/file.txt"), None);
        assert_eq!(file_uri_to_path("file:///tmp/bad%2"), None);
        assert_eq!(file_uri_to_path("file:///tmp/nul%00byte"), None);
    }

    #[test]
    fn parses_rfc2483_uri_list_with_comments_and_crlf() {
        let payload = "# comment line\r\nfile:///home/u/a%20b.png\r\n\r\nhttps://example.org\r\nfile://localhost/tmp/c.txt\r\n";
        assert_eq!(
            parse_uri_list(payload),
            vec![
                "file:///home/u/a%20b.png",
                "https://example.org",
                "file://localhost/tmp/c.txt"
            ]
        );
        assert_eq!(
            parse_file_uri_list(payload),
            vec![
                PathBuf::from("/home/u/a b.png"),
                PathBuf::from("/tmp/c.txt")
            ]
        );
    }
}
