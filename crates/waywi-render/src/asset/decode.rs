//! Bounded image loading, format sniffing, and per-format decoder dispatch.

#![deny(clippy::indexing_slicing)]

mod gif;
mod jpeg;
mod png;
mod svg;
mod webp;

use std::path::Path;

use waywi_core::error::{Error as WaywiError, Result};

use super::types::{DecodedImage, ImageFormat};

/// Maximum image file read size (64 MiB) to protect against malformed inputs.
const MAX_ASSET_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum raster image width/height (16,384 px).
const MAX_IMAGE_DIMENSION: u32 = 16_384;

/// Reads a bounded asset file from disk, rejecting files larger than 64 MiB.
///
/// # Blocking
///
/// Performs synchronous filesystem metadata and read I/O.
pub fn read_bounded_file(path: &Path) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if meta.len() > MAX_ASSET_FILE_BYTES {
        return Err(WaywiError::asset_decode(format!(
            "asset {} exceeds max size ({} > {} bytes)",
            path.display(),
            meta.len(),
            MAX_ASSET_FILE_BYTES
        )));
    }
    Ok(std::fs::read(path)?)
}

pub use waywi_core::hash::hash_bytes;

/// Sniffs an image format from magic headers, SVG markup, or an optional filename extension.
pub fn detect_format(bytes: &[u8], path: Option<&Path>) -> Result<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok(ImageFormat::Png);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok(ImageFormat::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok(ImageFormat::Gif);
    }
    if bytes.get(0..4) == Some(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Ok(ImageFormat::Webp);
    }
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let head_end = start.saturating_add(256).min(bytes.len());
    let head = bytes.get(start..head_end).unwrap_or(&[]);
    if contains_ascii_case_insensitive(head, b"<svg")
        || (starts_with_ascii_case_insensitive(head, b"<?xml")
            && contains_ascii_case_insensitive(head, b"svg"))
    {
        return Ok(ImageFormat::Svg);
    }
    if let Some(ext) = path.and_then(|p| p.extension()).and_then(|e| e.to_str()) {
        match ext.to_ascii_lowercase().as_str() {
            "png" => return Ok(ImageFormat::Png),
            "jpg" | "jpeg" => return Ok(ImageFormat::Jpeg),
            "svg" | "svgz" => return Ok(ImageFormat::Svg),
            "gif" => return Ok(ImageFormat::Gif),
            "webp" => return Ok(ImageFormat::Webp),
            other => {
                return Err(WaywiError::unsupported_asset_format(format!(
                    "unsupported image extension .{other}"
                )));
            }
        }
    }
    Err(WaywiError::unsupported_asset_format(
        "unrecognized image format".to_owned(),
    ))
}

/// Validates that image dimensions are non-zero and within the safety bound.
pub fn validate_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(WaywiError::asset_decode(
            "image dimensions must be non-zero".to_owned(),
        ));
    }
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(WaywiError::asset_decode(format!(
            "image dimensions {width}x{height} exceed safety limit {MAX_IMAGE_DIMENSION}"
        )));
    }
    Ok(())
}

/// Decodes raw image bytes into premultiplied RGBA8888 pixels.
pub fn decode_image_bytes(
    bytes: &[u8],
    format: ImageFormat,
    revision: u64,
) -> Result<DecodedImage> {
    decode_image_bytes_sized(bytes, format, 0, revision)
}

/// Decodes raw image bytes with an optional minimum raster dimension for vector assets.
pub fn decode_image_bytes_sized(
    bytes: &[u8],
    format: ImageFormat,
    min_svg_px: u32,
    revision: u64,
) -> Result<DecodedImage> {
    match format {
        ImageFormat::Png => png::decode(bytes, revision),
        ImageFormat::Jpeg => jpeg::decode(bytes, revision),
        ImageFormat::Svg => svg::decode_min_size(bytes, min_svg_px, revision),
        ImageFormat::Gif => gif::decode(bytes, revision),
        ImageFormat::Webp => webp::decode(bytes, revision),
    }
}

/// Converts packed straight RGBA8 or RGB8 rows into premultiplied RGBA8 pixels.
#[cfg(any(feature = "image-webp", feature = "image-jpeg"))]
pub(crate) fn premultiply_rgb_or_rgba(
    src: &[u8],
    width: u32,
    height: u32,
    has_alpha: bool,
) -> Result<Vec<u8>> {
    let px_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| WaywiError::asset_decode("image pixel count overflow".to_owned()))?;
    let expected_src = px_count
        .checked_mul(if has_alpha { 4 } else { 3 })
        .ok_or_else(|| WaywiError::asset_decode("image buffer size overflow".to_owned()))?;
    let Some(src_slice) = src.get(..expected_src) else {
        return Err(WaywiError::asset_decode(format!(
            "decoded pixel buffer too small ({} < {expected_src} bytes)",
            src.len()
        )));
    };
    let out_len = px_count
        .checked_mul(4)
        .ok_or_else(|| WaywiError::asset_decode("image RGBA output size overflow".to_owned()))?;
    let mut out = vec![0u8; out_len];
    if has_alpha {
        for (src_px, dst_px) in src_slice
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0.iter_mut())
        {
            premultiply_into(dst_px, src_px[0], src_px[1], src_px[2], src_px[3]);
        }
    } else {
        for (src_px, dst_px) in src_slice
            .as_chunks::<3>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0.iter_mut())
        {
            *dst_px = [src_px[0], src_px[1], src_px[2], 255];
        }
    }
    Ok(out)
}

#[inline]
fn starts_with_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

#[inline]
fn contains_ascii_case_insensitive(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
}

#[cfg(any(feature = "image-png", feature = "image-webp"))]
pub(crate) fn premultiply_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0.iter_mut() {
        let a = px[3];
        if a == 255 {
            continue;
        }
        if a == 0 {
            *px = [0, 0, 0, 0];
            continue;
        }
        let aa = u16::from(a);
        px[0] = ((u16::from(px[0]) * aa + 127) / 255) as u8;
        px[1] = ((u16::from(px[1]) * aa + 127) / 255) as u8;
        px[2] = ((u16::from(px[2]) * aa + 127) / 255) as u8;
    }
}

#[inline]
pub(crate) fn premultiply_into(dst: &mut [u8; 4], r: u8, g: u8, b: u8, a: u8) {
    if a == 255 {
        *dst = [r, g, b, 255];
    } else if a == 0 {
        *dst = [0, 0, 0, 0];
    } else {
        let aa = u16::from(a);
        *dst = [
            ((u16::from(r) * aa + 127) / 255) as u8,
            ((u16::from(g) * aa + 127) / 255) as u8,
            ((u16::from(b) * aa + 127) / 255) as u8,
            a,
        ];
    }
}
