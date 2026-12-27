//! Dedicated GPU live-texture store isolated from the static UI [`GpuTextureCache`].
//!
//! Dynamic RGBA assets (`AssetSource::DynamicRgba`) update in place via `femtovg::Canvas::update_image`
//! without regenerating mipmaps or evicting cached UI icons and text glyph quads. Zero-copy
//! DMA-BUF capture streams import single-plane `wgpu::Texture`s and normalize them on the GPU
//! into persistent `Rgba8Unorm` native textures wrapped in `femtovg`.

use std::collections::HashMap;

use femtovg::renderer::WGPURenderer;
use femtovg::rgb::FromSlice;
use femtovg::{Canvas, ImageFlags, ImageId, ImageInfo, ImageSource, PixelFormat};

use waywi_core::asset::{AssetId, ImageFilter};
use waywi_core::capture::DmabufBufferSpec;
use waywi_core::error::{Error, Result};
use waywi_core::geometry::BufferRect;

use crate::backend::DmabufPresentParams;

use super::dmabuf::{BlitSpec, DmabufBlitter, import_dmabuf_texture};
use super::textures::CachedGpuImage;

struct LiveGpuEntry {
    image_id: ImageId,
    width: u32,
    height: u32,
    filter: ImageFilter,
    /// Present when backed by an owned `wgpu::Texture` updated via the GPU DMA-BUF blitter.
    native_tex: Option<wgpu::Texture>,
}

struct ImportedDmabufSlot {
    texture: wgpu::Texture,
    force_opaque: bool,
}

#[derive(Default)]
pub(crate) struct LiveTextureStore {
    entries: HashMap<AssetId, LiveGpuEntry>,
    dmabuf_slots: HashMap<u64, HashMap<u32, ImportedDmabufSlot>>,
    blitter: Option<DmabufBlitter>,
}

fn live_image_flags(filter: ImageFilter) -> ImageFlags {
    match filter {
        ImageFilter::Nearest => ImageFlags::PREMULTIPLIED | ImageFlags::NEAREST,
        // Intentionally omit GENERATE_MIPMAPS on live/streaming textures so per-frame updates
        // never pay full mipmap chain regeneration overhead.
        ImageFilter::Bilinear | ImageFilter::Bicubic => ImageFlags::PREMULTIPLIED,
    }
}

/// Borrowed premultiplied RGBA8 pixels and optional sub-rect damage for in-place GPU upload.
#[derive(Clone, Copy)]
pub(crate) struct DynamicRgbaUpload<'a> {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: &'a [u8],
    pub(crate) damage: Option<BufferRect>,
    pub(crate) filter: ImageFilter,
}

impl LiveTextureStore {
    #[must_use]
    pub(crate) fn get(&self, asset_id: AssetId) -> Option<CachedGpuImage> {
        self.entries.get(&asset_id).map(|e| CachedGpuImage {
            id: e.image_id,
            width: e.width,
            height: e.height,
            last_used_frame: 0,
        })
    }

    /// Uploads or updates a dynamic RGBA8 premultiplied texture in place (`canvas.update_image`)
    /// without entering the 32 MiB static UI texture cache.
    pub(crate) fn sync_dynamic_rgba(
        &mut self,
        canvas: &mut Canvas<WGPURenderer>,
        asset_id: AssetId,
        upload: DynamicRgbaUpload<'_>,
    ) {
        let DynamicRgbaUpload {
            width,
            height,
            rgba,
            damage,
            filter,
        } = upload;
        if width == 0 || height == 0 {
            return;
        }
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4));
        let Some(expected_len) = expected_len else {
            return;
        };
        if rgba.len() < expected_len {
            return;
        }
        let full_slice = &rgba[..expected_len];

        let norm_filter = if filter == ImageFilter::Nearest {
            ImageFilter::Nearest
        } else {
            ImageFilter::Bilinear
        };

        if let Some(existing) = self.entries.get(&asset_id)
            && existing.width == width
            && existing.height == height
            && existing.filter == norm_filter
            && existing.native_tex.is_none()
        {
            if let Some(rect) = damage
                && rect.x >= 0
                && rect.y >= 0
                && rect.width > 0
                && rect.height > 0
                && (rect.x as u32).saturating_add(rect.width as u32) <= width
                && (rect.y as u32).saturating_add(rect.height as u32) <= height
            {
                let rx = rect.x as usize;
                let ry = rect.y as usize;
                let rw = rect.width as usize;
                let rh = rect.height as usize;
                let full_stride = (width as usize) * 4;
                if rx == 0 && rw == width as usize {
                    let start = ry * full_stride;
                    let end = start + rh * full_stride;
                    let img = femtovg::imgref::Img::new(full_slice[start..end].as_rgba(), rw, rh);
                    // Best-effort sub-rect upload; failure falls back on next full sync.
                    let _ = canvas.update_image(existing.image_id, ImageSource::Rgba(img), rx, ry);
                } else {
                    let mut sub = Vec::with_capacity(rw * rh * 4);
                    for row in 0..rh {
                        let off = (ry + row) * full_stride + rx * 4;
                        sub.extend_from_slice(&full_slice[off..off + rw * 4]);
                    }
                    let img = femtovg::imgref::Img::new(sub.as_rgba(), rw, rh);
                    // Best-effort sub-rect upload; failure falls back on next full sync.
                    let _ = canvas.update_image(existing.image_id, ImageSource::Rgba(img), rx, ry);
                }
            } else {
                let img = femtovg::imgref::Img::new(
                    full_slice.as_rgba(),
                    width as usize,
                    height as usize,
                );
                // Best-effort full in-place upload on existing GPU image.
                let _ = canvas.update_image(existing.image_id, ImageSource::Rgba(img), 0, 0);
            }
            return;
        }

        if let Some(old) = self.entries.remove(&asset_id) {
            canvas.delete_image(old.image_id);
        }
        let img = femtovg::imgref::Img::new(full_slice.as_rgba(), width as usize, height as usize);
        if let Ok(image_id) =
            canvas.create_image(ImageSource::Rgba(img), live_image_flags(norm_filter))
        {
            self.entries.insert(
                asset_id,
                LiveGpuEntry {
                    image_id,
                    width,
                    height,
                    filter: norm_filter,
                    native_tex: None,
                },
            );
        }
    }

    /// Imports a capture stream's DMA-BUF ring slots into Vulkan `wgpu::Texture`s.
    pub(crate) fn register_dmabuf_slots(
        &mut self,
        device: &wgpu::Device,
        stream_id: u64,
        slots: Vec<(u32, DmabufBufferSpec)>,
    ) -> Result<()> {
        let mut imported = HashMap::with_capacity(slots.len());
        for (slot_id, spec) in slots {
            let force_opaque = DmabufBufferSpec::is_opaque_fourcc(spec.drm_fourcc);
            let texture = import_dmabuf_texture(device, spec)?;
            imported.insert(
                slot_id,
                ImportedDmabufSlot {
                    texture,
                    force_opaque,
                },
            );
        }
        self.dmabuf_slots.insert(stream_id, imported);
        Ok(())
    }

    /// Releases all imported DMA-BUF slot textures owned by `stream_id`.
    pub(crate) fn drop_dmabuf_slots(&mut self, stream_id: u64) {
        self.dmabuf_slots.remove(&stream_id);
    }

    /// Normalizes a ready DMA-BUF slot on the GPU into a persistent `Rgba8Unorm` live texture
    /// bound to `asset_id`.
    #[expect(
        clippy::too_many_arguments,
        reason = "coordinates wgpu device/queue, femtovg canvas, stream slot, and target asset"
    )]
    pub(crate) fn present_dmabuf_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        canvas: &mut Canvas<WGPURenderer>,
        stream_id: u64,
        slot_id: u32,
        asset_id: AssetId,
        params: DmabufPresentParams,
    ) -> Result<()> {
        if params.dst_width == 0 || params.dst_height == 0 {
            return Err(Error::render("DMA-BUF destination size must be non-zero"));
        }
        let slot = self
            .dmabuf_slots
            .get(&stream_id)
            .and_then(|map| map.get(&slot_id))
            .ok_or_else(|| {
                Error::render(format!(
                    "missing imported DMA-BUF slot {slot_id} for stream {stream_id}"
                ))
            })?;

        let needs_alloc = self.entries.get(&asset_id).is_none_or(|e| {
            e.width != params.dst_width || e.height != params.dst_height || e.native_tex.is_none()
        });
        if needs_alloc {
            if let Some(old) = self.entries.remove(&asset_id) {
                canvas.delete_image(old.image_id);
            }
            let dst_tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("waywi-live-dmabuf-display"),
                size: wgpu::Extent3d {
                    width: params.dst_width,
                    height: params.dst_height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            let info = ImageInfo::new(
                ImageFlags::PREMULTIPLIED,
                params.dst_width as usize,
                params.dst_height as usize,
                PixelFormat::Rgba8,
            );
            let image_id = canvas
                .create_image_from_native_texture(dst_tex.clone(), info)
                .map_err(|err| {
                    Error::render(format!("femtovg native texture wrap failed: {err:?}"))
                })?;
            self.entries.insert(
                asset_id,
                LiveGpuEntry {
                    image_id,
                    width: params.dst_width,
                    height: params.dst_height,
                    filter: ImageFilter::Bilinear,
                    native_tex: Some(dst_tex),
                },
            );
        }

        let dst_tex = self
            .entries
            .get(&asset_id)
            .and_then(|e| e.native_tex.as_ref())
            .ok_or_else(|| Error::render("live GPU texture unavailable after allocation"))?;

        let blitter = self
            .blitter
            .get_or_insert_with(|| DmabufBlitter::new(device));
        blitter.blit(
            device,
            queue,
            &slot.texture,
            dst_tex,
            BlitSpec {
                crop_uv: params.crop_uv,
                transform: params.transform,
                force_opaque: slot.force_opaque,
            },
        );
        Ok(())
    }

    pub(crate) fn remove_asset(&mut self, canvas: &mut Canvas<WGPURenderer>, asset_id: AssetId) {
        if let Some(old) = self.entries.remove(&asset_id) {
            canvas.delete_image(old.image_id);
        }
    }

    pub(crate) fn clear_all(&mut self, canvas: &mut Canvas<WGPURenderer>) {
        for (_, entry) in self.entries.drain() {
            canvas.delete_image(entry.image_id);
        }
        self.dmabuf_slots.clear();
        self.blitter = None;
    }
}
