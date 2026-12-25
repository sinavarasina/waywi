//! Freedesktop Thumbnail Managing Standard v0.9.0+ cache path calculation and staleness lookup.
//!
//! Computes standard `$XDG_CACHE_HOME/thumbnails/{normal,large,x-large,xx-large}/<md5(uri)>.png`
//! paths using a pure-Rust RFC 1321 MD5 implementation (zero external crates, zero `unsafe`) and
//! validates cached PNG `tEXt` metadata (`Thumb::MTime` / `Thumb::URI`) without decoding image
//! pixels or mutating `~/.cache/thumbnails`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::uri::path_to_file_uri;
use super::xdg::XdgBaseDirs;

/// Standard Freedesktop Thumbnail Managing Standard v0.9.0+ size tiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ThumbnailSize {
    /// Up to 128×128 px (`thumbnails/normal/`).
    #[default]
    Normal,
    /// Up to 256×256 px (`thumbnails/large/`).
    Large,
    /// Up to 512×512 px (`thumbnails/x-large/`, v0.9.0+).
    XLarge,
    /// Up to 1024×1024 px (`thumbnails/xx-large/`, v0.9.0+).
    XXLarge,
}

impl ThumbnailSize {
    /// All standard size tiers in ascending resolution order.
    pub const ALL: [Self; 4] = [Self::Normal, Self::Large, Self::XLarge, Self::XXLarge];

    /// Subdirectory name under `$XDG_CACHE_HOME/thumbnails/`.
    #[inline]
    #[must_use]
    pub const fn dir_name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Large => "large",
            Self::XLarge => "x-large",
            Self::XXLarge => "xx-large",
        }
    }

    /// Maximum pixel dimension (width or height) for this tier.
    #[inline]
    #[must_use]
    pub const fn pixel_extent(self) -> u32 {
        match self {
            Self::Normal => 128,
            Self::Large => 256,
            Self::XLarge => 512,
            Self::XXLarge => 1024,
        }
    }
}

/// Computes the lowercase 32-character RFC 1321 MD5 hex digest for a canonical `file://` URI.
#[must_use]
pub fn thumbnail_md5_hex(canonical_file_uri: &str) -> String {
    let digest = md5_digest(canonical_file_uri.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Computes the exact Freedesktop thumbnail cache PNG path for `canonical_file_uri` without
/// performing any filesystem I/O.
#[must_use]
pub fn thumbnail_cache_path(
    cache_home: &Path,
    canonical_file_uri: &str,
    size: ThumbnailSize,
) -> PathBuf {
    let hex = thumbnail_md5_hex(canonical_file_uri);
    cache_home
        .join("thumbnails")
        .join(size.dir_name())
        .join(format!("{hex}.png"))
}

/// Looks up a fresh cached Freedesktop thumbnail PNG for `source_path` in `$XDG_CACHE_HOME/thumbnails`
/// (starting at `preferred` and falling back to larger cached tiers), verifying `Thumb::MTime`
/// against `source_path`'s modification time.
///
/// # Blocking
/// Performs synchronous filesystem I/O (`canonicalize`, `metadata`, `fs::read`). In interactive
/// UIs, run inside `ctx.spawn_blocking(...)` and pass any returned path to `ctx.load_image_async`.
#[must_use]
pub fn resolve_thumbnail_path(source_path: &Path, preferred: ThumbnailSize) -> Option<PathBuf> {
    let base = XdgBaseDirs::from_env();
    let cache_home = base.cache_home.as_deref()?;
    resolve_thumbnail_path_in(cache_home, source_path, preferred)
}

/// Looks up a fresh cached Freedesktop thumbnail PNG for `source_path` inside an explicit
/// `cache_home` directory, verifying `Thumb::MTime` (and `Thumb::URI` when present).
///
/// # Blocking
/// Performs synchronous filesystem I/O. In interactive UIs, run inside `ctx.spawn_blocking(...)`.
#[must_use]
pub fn resolve_thumbnail_path_in(
    cache_home: &Path,
    source_path: &Path,
    preferred: ThumbnailSize,
) -> Option<PathBuf> {
    let canonical = fs::canonicalize(source_path).ok()?;
    let meta = fs::metadata(&canonical).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime_secs = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let uri = path_to_file_uri(&canonical).ok()?;

    // Check `preferred` first, then larger tiers (safe to downscale), and finally smaller tiers
    // only as a last resort if none of the >= preferred tiers exist.
    let mut tiers: Vec<ThumbnailSize> = ThumbnailSize::ALL
        .into_iter()
        .filter(|&s| s >= preferred)
        .collect();
    for s in ThumbnailSize::ALL.into_iter().rev() {
        if s < preferred {
            tiers.push(s);
        }
    }

    for tier in tiers {
        let candidate = thumbnail_cache_path(cache_home, &uri, tier);
        if is_fresh_thumbnail_png(&candidate, &uri, mtime_secs) {
            return Some(candidate);
        }
    }
    None
}

#[derive(Debug, Default, PartialEq, Eq)]
struct PngThumbMeta {
    uri: Option<String>,
    mtime: Option<i64>,
}

fn is_fresh_thumbnail_png(candidate: &Path, expected_uri: &str, expected_mtime: i64) -> bool {
    let Ok(bytes) = fs::read(candidate) else {
        return false;
    };
    let Some(meta) = parse_png_thumb_text_chunks(&bytes) else {
        return false;
    };
    if meta.mtime != Some(expected_mtime) {
        return false;
    }
    if let Some(ref uri) = meta.uri
        && uri != expected_uri
    {
        return false;
    }
    true
}

/// Scans PNG `tEXt` chunks for `Thumb::URI` and `Thumb::MTime` without decoding image pixels.
fn parse_png_thumb_text_chunks(bytes: &[u8]) -> Option<PngThumbMeta> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 8 || &bytes[..8] != PNG_SIG {
        return None;
    }
    let mut meta = PngThumbMeta::default();
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let chunk_type = &bytes[pos + 4..pos + 8];
        let data_start = pos + 8;
        let Some(data_end) = data_start.checked_add(len) else {
            break;
        };
        let Some(next_pos) = data_end.checked_add(4) else {
            break;
        };
        if next_pos > bytes.len() {
            break;
        }
        if chunk_type == b"tEXt" {
            let data = &bytes[data_start..data_end];
            if let Some(nul) = data.iter().position(|&b| b == 0) {
                let key = &data[..nul];
                let val = &data[nul + 1..];
                if key == b"Thumb::MTime"
                    && let Ok(s) = std::str::from_utf8(val)
                {
                    meta.mtime = s.trim().parse::<i64>().ok();
                } else if key == b"Thumb::URI"
                    && let Ok(s) = std::str::from_utf8(val)
                {
                    meta.uri = Some(s.to_owned());
                }
            }
        } else if chunk_type == b"IEND" {
            break;
        }
        pos = next_pos;
    }
    Some(meta)
}

/// Pure-Rust RFC 1321 MD5 digest (zero external crates, zero `unsafe`).
fn md5_digest(input: &[u8]) -> [u8; 16] {
    const SHIFT: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity((input.len() + 9 + 63) & !63);
    padded.extend_from_slice(input);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in padded.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let o = i * 4;
            *word = u32::from_le_bytes([chunk[o], chunk[o + 1], chunk[o + 2], chunk[o + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(sum.rotate_left(SHIFT[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_png_with_text(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        for &(k, v) in entries {
            let mut payload = Vec::new();
            payload.extend_from_slice(k.as_bytes());
            payload.push(0);
            payload.extend_from_slice(v.as_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(b"tEXt");
            out.extend_from_slice(&payload);
            out.extend_from_slice(&[0u8; 4]);
        }
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(b"IEND");
        out.extend_from_slice(&[0u8; 4]);
        out
    }

    #[test]
    fn md5_matches_rfc1321_vectors_and_builds_xdg_thumbnail_paths() {
        assert_eq!(thumbnail_md5_hex(""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(thumbnail_md5_hex("a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(thumbnail_md5_hex("abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            thumbnail_md5_hex("message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            thumbnail_md5_hex("abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );

        let p = thumbnail_cache_path(
            Path::new("/home/u/.cache"),
            "file:///home/u/pic.png",
            ThumbnailSize::XLarge,
        );
        assert!(p.starts_with("/home/u/.cache/thumbnails/x-large"));
        assert!(p.extension().and_then(|e| e.to_str()) == Some("png"));
        assert_eq!(ThumbnailSize::XXLarge.pixel_extent(), 1024);
    }

    #[test]
    fn parses_png_thumb_metadata_and_validates_freshness() {
        let png = build_minimal_png_with_text(&[
            ("Thumb::URI", "file:///tmp/photo.jpg"),
            ("Thumb::MTime", "1700000123"),
        ]);
        let meta = parse_png_thumb_text_chunks(&png).unwrap();
        assert_eq!(meta.uri.as_deref(), Some("file:///tmp/photo.jpg"));
        assert_eq!(meta.mtime, Some(1_700_000_123));

        let base = std::env::temp_dir().join(format!("waywi-thumb-test-{}", std::process::id()));
        let _removed = fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let src = base.join("photo.jpg");
        fs::create_dir_all(&base).unwrap();
        fs::write(&src, b"jpeg-bytes").unwrap();

        let canonical = fs::canonicalize(&src).unwrap();
        let mtime = fs::metadata(&canonical)
            .unwrap()
            .modified()
            .unwrap()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let uri = path_to_file_uri(&canonical).unwrap();

        let thumb_path = thumbnail_cache_path(&cache, &uri, ThumbnailSize::Large);
        fs::create_dir_all(thumb_path.parent().unwrap()).unwrap();

        // Stale mtime is rejected.
        fs::write(
            &thumb_path,
            build_minimal_png_with_text(&[
                ("Thumb::URI", uri.as_str()),
                ("Thumb::MTime", &(mtime - 10).to_string()),
            ]),
        )
        .unwrap();
        assert_eq!(
            resolve_thumbnail_path_in(&cache, &src, ThumbnailSize::Normal),
            None
        );

        // Matching mtime in `large` satisfies a `normal` request.
        fs::write(
            &thumb_path,
            build_minimal_png_with_text(&[
                ("Thumb::URI", uri.as_str()),
                ("Thumb::MTime", &mtime.to_string()),
            ]),
        )
        .unwrap();
        assert_eq!(
            resolve_thumbnail_path_in(&cache, &src, ThumbnailSize::Normal).as_deref(),
            Some(thumb_path.as_path())
        );

        let _removed = fs::remove_dir_all(&base);
    }
}
