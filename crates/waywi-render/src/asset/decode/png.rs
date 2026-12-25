#[cfg(feature = "image-png")]
use std::sync::Arc;

use crate::asset::types::DecodedImage;
use waywi_core::error::{Error as WaywiError, Result};

#[cfg(feature = "image-png")]
use super::{premultiply_into, premultiply_rgba_in_place, validate_dimensions};

#[cfg(feature = "image-png")]
pub(super) fn decode(bytes: &[u8], revision: u64) -> Result<DecodedImage> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| WaywiError::asset_decode(format!("PNG header decode failed: {e}")))?;
    let info = reader.info();
    let width = info.width;
    let height = info.height;
    validate_dimensions(width, height)?;

    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| WaywiError::asset_decode("PNG output buffer size overflow".to_owned()))?;
    let mut raw = vec![0u8; buf_size];
    let frame_info = reader
        .next_frame(&mut raw)
        .map_err(|e| WaywiError::asset_decode(format!("PNG frame decode failed: {e}")))?;
    let used_len = frame_info.buffer_size();
    let px_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| WaywiError::asset_decode("PNG pixel count overflow".to_owned()))?;
    let out_bytes = px_count
        .checked_mul(4)
        .ok_or_else(|| WaywiError::asset_decode("PNG RGBA output overflow".to_owned()))?;
    let src = raw
        .get(..used_len)
        .ok_or_else(|| WaywiError::asset_decode("PNG frame exceeded output buffer".to_owned()))?;

    let out = match frame_info.color_type {
        png::ColorType::Rgba => {
            raw.truncate(out_bytes);
            premultiply_rgba_in_place(&mut raw);
            raw
        }
        png::ColorType::Rgb => {
            let mut out = vec![0u8; out_bytes];
            for (&[r, g, b], dst_px) in src
                .as_chunks::<3>()
                .0
                .iter()
                .take(px_count)
                .zip(out.as_chunks_mut::<4>().0.iter_mut())
            {
                *dst_px = [r, g, b, 255];
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let mut out = vec![0u8; out_bytes];
            for (&[g, a], dst_px) in src
                .as_chunks::<2>()
                .0
                .iter()
                .take(px_count)
                .zip(out.as_chunks_mut::<4>().0.iter_mut())
            {
                premultiply_into(dst_px, g, g, g, a);
            }
            out
        }
        png::ColorType::Grayscale => {
            let mut out = vec![0u8; out_bytes];
            for (&g, dst) in src
                .iter()
                .take(px_count)
                .zip(out.as_chunks_mut::<4>().0.iter_mut())
            {
                *dst = [g, g, g, 255];
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(WaywiError::asset_decode(
                "unexpected indexed PNG after EXPAND transformation".to_owned(),
            ));
        }
    };

    Ok(DecodedImage {
        width,
        height,
        pixels: Arc::from(out),
        revision,
    })
}

#[cfg(not(feature = "image-png"))]
pub(super) fn decode(_bytes: &[u8], _revision: u64) -> Result<DecodedImage> {
    Err(WaywiError::unsupported_asset_format(
        "PNG support requires the `image-png` feature".to_owned(),
    ))
}
