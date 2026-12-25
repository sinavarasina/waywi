#[cfg(feature = "image-gif")]
use std::sync::Arc;

use crate::asset::types::DecodedImage;
use waywi_core::error::{Error as WaywiError, Result};

#[cfg(feature = "image-gif")]
use super::{premultiply_into, validate_dimensions};

#[cfg(feature = "image-gif")]
pub(super) fn decode(bytes: &[u8], revision: u64) -> Result<DecodedImage> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options
        .read_info(std::io::Cursor::new(bytes))
        .map_err(|e| WaywiError::asset_decode(format!("GIF decode failed: {e}")))?;
    let width = u32::from(decoder.width());
    let height = u32::from(decoder.height());
    validate_dimensions(width, height)?;

    let frame = decoder
        .read_next_frame()
        .map_err(|e| WaywiError::asset_decode(format!("GIF frame decode failed: {e}")))?
        .ok_or_else(|| WaywiError::asset_decode("GIF contained no image frames".to_owned()))?;

    let out_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| WaywiError::asset_decode("GIF pixel buffer overflow".to_owned()))?;
    let mut canvas = vec![0u8; out_len];
    let fx = usize::from(frame.left);
    let fy = usize::from(frame.top);
    let fw = usize::from(frame.width);
    let fh = usize::from(frame.height);
    let (src_pixels, _) = frame.buffer.as_chunks::<4>();
    let (dst_pixels, _) = canvas.as_chunks_mut::<4>();
    let w_usize = width as usize;
    let h_usize = height as usize;

    for row in 0..fh {
        let cy = fy.saturating_add(row);
        if cy >= h_usize {
            continue;
        }
        for col in 0..fw {
            let cx = fx.saturating_add(col);
            if cx >= w_usize {
                continue;
            }
            let Some(&[r, g, b, a]) = row
                .checked_mul(fw)
                .and_then(|o| o.checked_add(col))
                .and_then(|idx| src_pixels.get(idx))
            else {
                continue;
            };
            if a == 0 {
                continue;
            }
            if let Some(dst_px) = cy
                .checked_mul(w_usize)
                .and_then(|o| o.checked_add(cx))
                .and_then(|idx| dst_pixels.get_mut(idx))
            {
                premultiply_into(dst_px, r, g, b, a);
            }
        }
    }

    Ok(DecodedImage {
        width,
        height,
        pixels: Arc::from(canvas),
        revision,
    })
}

#[cfg(not(feature = "image-gif"))]
pub(super) fn decode(_bytes: &[u8], _revision: u64) -> Result<DecodedImage> {
    Err(WaywiError::unsupported_asset_format(
        "GIF support requires the `image-gif` feature".to_owned(),
    ))
}
