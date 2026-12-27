use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use waywi_core::error::{Error as WaywiError, Result};

use super::decode::{
    decode_image_bytes_sized, detect_format, hash_bytes, premultiply_into, read_bounded_file,
    validate_dimensions,
};
use super::types::{
    AssetId, AssetRetention, AssetSource, CacheEntry, DecodedImage, ImageAsset, ImageFormat,
    RawPixelFormat,
};
use waywi_core::geometry::BufferRect;

/// Shared decoded asset store owned by `App`.
#[derive(Debug)]
pub struct AssetCache {
    pub(super) next_id: u64,
    pub(super) next_revision: u64,
    pub(super) entries: HashMap<AssetId, CacheEntry>,
    pub(super) path_index: HashMap<PathBuf, AssetId>,
    pub(super) sized_path_index: HashMap<(PathBuf, u32), AssetId>,
    pub(super) hash_index: HashMap<u64, AssetId>,
    pub(super) evicted_count: usize,
    pub(super) reclaimable_count: usize,
    pub(super) in_flight_redecodes: HashSet<AssetId>,
    pub(super) failed_redecodes: HashSet<AssetId>,
    pub(super) default_retention: AssetRetention,
}

impl Default for AssetCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AssetCache {
    pub fn new() -> Self {
        Self::with_default_retention(AssetRetention::KeepDecoded)
    }

    pub fn with_default_retention(default_retention: AssetRetention) -> Self {
        Self {
            next_id: 1,
            next_revision: 1,
            entries: HashMap::new(),
            path_index: HashMap::new(),
            sized_path_index: HashMap::new(),
            hash_index: HashMap::new(),
            evicted_count: 0,
            reclaimable_count: 0,
            in_flight_redecodes: HashSet::new(),
            failed_redecodes: HashSet::new(),
            default_retention,
        }
    }

    pub fn load_file(&mut self, path: impl AsRef<Path>) -> Result<ImageAsset> {
        self.load_file_sized(path, 0)
    }

    fn lookup_cached_path(&self, path: &Path, min_svg_px: u32) -> Option<ImageAsset> {
        if min_svg_px == 0 {
            if let Some(&existing_id) = self.path_index.get(path)
                && let Some(entry) = self.entries.get(&existing_id)
            {
                return Some(ImageAsset {
                    id: existing_id,
                    width: entry.width,
                    height: entry.height,
                });
            }
        } else {
            if let Some(&existing_id) = self.sized_path_index.get(&(path.to_path_buf(), min_svg_px))
                && let Some(entry) = self.entries.get(&existing_id)
            {
                return Some(ImageAsset {
                    id: existing_id,
                    width: entry.width,
                    height: entry.height,
                });
            }
            if let Some(&existing_id) = self.path_index.get(path)
                && let Some(entry) = self.entries.get(&existing_id)
                && (entry.format != Some(ImageFormat::Svg)
                    || entry.width.max(entry.height) >= min_svg_px)
            {
                return Some(ImageAsset {
                    id: existing_id,
                    width: entry.width,
                    height: entry.height,
                });
            }
        }
        None
    }

    pub fn load_file_sized(
        &mut self,
        path: impl AsRef<Path>,
        min_svg_px: u32,
    ) -> Result<ImageAsset> {
        let path_ref = path.as_ref();
        // Fast path: check already-cached path before paying a `canonicalize` filesystem syscall.
        if let Some(hit) = self.lookup_cached_path(path_ref, min_svg_px) {
            return Ok(hit);
        }

        let canonical = std::fs::canonicalize(path_ref).unwrap_or_else(|_| path_ref.to_path_buf());
        if canonical != path_ref
            && let Some(hit) = self.lookup_cached_path(&canonical, min_svg_px)
        {
            return Ok(hit);
        }

        let bytes = read_bounded_file(&canonical)?;
        let format = detect_format(&bytes, Some(&canonical))?;
        let base_hash = hash_bytes(&bytes);
        let (effective_svg_px, cache_hash) = svg_sized_hash(base_hash, format, min_svg_px);

        if let Some(&existing_id) = self.hash_index.get(&cache_hash)
            && let Some(entry) = self.entries.get(&existing_id)
        {
            if effective_svg_px > 0 {
                self.sized_path_index
                    .insert((canonical, effective_svg_px), existing_id);
            } else {
                self.path_index.insert(canonical, existing_id);
            }
            return Ok(ImageAsset {
                id: existing_id,
                width: entry.width,
                height: entry.height,
            });
        }

        let revision = self.alloc_revision();
        let decoded = decode_image_bytes_sized(&bytes, format, effective_svg_px, revision)?;
        let id = self.alloc_id();
        let asset = ImageAsset {
            id,
            width: decoded.width,
            height: decoded.height,
        };
        if effective_svg_px > 0 {
            self.sized_path_index
                .insert((canonical.clone(), effective_svg_px), id);
        } else {
            self.path_index.insert(canonical.clone(), id);
        }
        let retention = self.default_retention;
        if retention == AssetRetention::ReclaimAfterPresent {
            self.reclaimable_count += 1;
        }
        self.hash_index.insert(cache_hash, id);
        self.entries.insert(
            id,
            CacheEntry {
                width: decoded.width,
                height: decoded.height,
                revision,
                format: Some(format),
                image: Some(decoded),
                source: AssetSource::Path {
                    path: canonical,
                    min_svg_px: effective_svg_px,
                },
                content_hash: cache_hash,
                retention,
            },
        );
        Ok(asset)
    }

    pub fn load_bytes(&mut self, bytes: &[u8]) -> Result<ImageAsset> {
        self.load_bytes_sized(bytes, 0)
    }

    pub fn load_static_bytes(&mut self, bytes: &'static [u8]) -> Result<ImageAsset> {
        self.load_static_bytes_sized(bytes, 0)
    }

    pub fn load_static_bytes_sized(
        &mut self,
        bytes: &'static [u8],
        min_svg_px: u32,
    ) -> Result<ImageAsset> {
        let format = detect_format(bytes, None)?;
        let base_hash = hash_bytes(bytes);
        let (effective_svg_px, cache_hash) = svg_sized_hash(base_hash, format, min_svg_px);

        if let Some(&existing_id) = self.hash_index.get(&cache_hash)
            && let Some(entry) = self.entries.get(&existing_id)
        {
            return Ok(ImageAsset {
                id: existing_id,
                width: entry.width,
                height: entry.height,
            });
        }

        let revision = self.alloc_revision();
        let decoded = decode_image_bytes_sized(bytes, format, effective_svg_px, revision)?;
        let id = self.alloc_id();
        let asset = ImageAsset {
            id,
            width: decoded.width,
            height: decoded.height,
        };
        let retention = self.default_retention;
        if retention == AssetRetention::ReclaimAfterPresent {
            self.reclaimable_count += 1;
        }
        self.hash_index.insert(cache_hash, id);
        self.entries.insert(
            id,
            CacheEntry {
                width: decoded.width,
                height: decoded.height,
                revision,
                format: Some(format),
                image: Some(decoded),
                source: AssetSource::StaticBytes {
                    bytes,
                    format,
                    min_svg_px: effective_svg_px,
                },
                content_hash: cache_hash,
                retention,
            },
        );
        Ok(asset)
    }

    pub fn load_bytes_sized(&mut self, bytes: &[u8], min_svg_px: u32) -> Result<ImageAsset> {
        let format = detect_format(bytes, None)?;
        let base_hash = hash_bytes(bytes);
        let (effective_svg_px, cache_hash) = svg_sized_hash(base_hash, format, min_svg_px);

        if let Some(&existing_id) = self.hash_index.get(&cache_hash)
            && let Some(entry) = self.entries.get(&existing_id)
        {
            return Ok(ImageAsset {
                id: existing_id,
                width: entry.width,
                height: entry.height,
            });
        }

        let revision = self.alloc_revision();
        let decoded = decode_image_bytes_sized(bytes, format, effective_svg_px, revision)?;
        let id = self.alloc_id();
        let asset = ImageAsset {
            id,
            width: decoded.width,
            height: decoded.height,
        };
        let retention = self.default_retention;
        if retention == AssetRetention::ReclaimAfterPresent {
            self.reclaimable_count += 1;
        }
        self.hash_index.insert(cache_hash, id);
        self.entries.insert(
            id,
            CacheEntry {
                width: decoded.width,
                height: decoded.height,
                revision,
                format: Some(format),
                image: Some(decoded),
                source: AssetSource::EncodedBytes {
                    bytes: Arc::from(bytes),
                    format,
                    min_svg_px: effective_svg_px,
                },
                content_hash: cache_hash,
                retention,
            },
        );
        Ok(asset)
    }

    /// Inserts a pre-decoded image directly (useful for procedural test assets or worker completions).
    pub fn insert_decoded_rgba(
        &mut self,
        width: u32,
        height: u32,
        premultiplied_rgba: Vec<u8>,
    ) -> Result<ImageAsset> {
        validate_dimensions(width, height)?;
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| WaywiError::asset_decode("image byte size overflow".to_owned()))?;
        if premultiplied_rgba.len() != expected_len {
            return Err(WaywiError::asset_decode(format!(
                "expected {expected_len} RGBA bytes, got {}",
                premultiplied_rgba.len()
            )));
        }

        let content_hash =
            hash_bytes(&premultiplied_rgba) ^ ((u64::from(width) << 32) | u64::from(height));
        if let Some(&existing_id) = self.hash_index.get(&content_hash)
            && let Some(entry) = self.entries.get(&existing_id)
        {
            return Ok(ImageAsset {
                id: existing_id,
                width: entry.width,
                height: entry.height,
            });
        }

        let id = self.alloc_id();
        let revision = self.alloc_revision();
        let asset = ImageAsset { id, width, height };
        self.hash_index.insert(content_hash, id);
        self.entries.insert(
            id,
            CacheEntry {
                width,
                height,
                revision,
                format: None,
                image: Some(DecodedImage {
                    width,
                    height,
                    pixels: Arc::from(premultiplied_rgba),
                    revision,
                }),
                source: AssetSource::RawPixels,
                content_hash,
                retention: AssetRetention::KeepDecoded,
            },
        );
        Ok(asset)
    }

    /// Converts raw RGB/RGBA pixel data (such as XDG notification `image-data` hints) into a
    /// content-deduplicated premultiplied RGBA asset.
    pub fn insert_raw_pixels(
        &mut self,
        width: u32,
        height: u32,
        rowstride: usize,
        format: RawPixelFormat,
        data: &[u8],
    ) -> Result<ImageAsset> {
        validate_dimensions(width, height)?;
        let w = width as usize;
        let h = height as usize;
        let mut premul = vec![0u8; w * h * 4];
        convert_raw_rows_into(&mut premul, w * 4, width, height, data, rowstride, format)?;
        self.insert_decoded_rgba(width, height, premul)
    }

    /// Creates a mutable dynamic RGBA image asset owned by a unique [`AssetId`] that is never
    /// content-hashed or deduplicated against static assets.
    pub fn create_dynamic_rgba(
        &mut self,
        width: u32,
        height: u32,
        rowstride: usize,
        format: RawPixelFormat,
        data: &[u8],
    ) -> Result<ImageAsset> {
        validate_dimensions(width, height)?;
        let w = width as usize;
        let h = height as usize;
        let mut premul = vec![0u8; w * h * 4];
        convert_raw_rows_into(&mut premul, w * 4, width, height, data, rowstride, format)?;
        Ok(self.insert_dynamic_premultiplied(width, height, premul))
    }

    /// Creates a mutable dynamic image directly from owned premultiplied RGBA8 pixels without
    /// hashing or copying.
    pub fn insert_dynamic_premultiplied(
        &mut self,
        width: u32,
        height: u32,
        premultiplied_rgba: Vec<u8>,
    ) -> ImageAsset {
        let id = self.alloc_id();
        let revision = self.alloc_revision();
        let asset = ImageAsset { id, width, height };
        self.entries.insert(
            id,
            CacheEntry {
                width,
                height,
                revision,
                format: None,
                image: Some(DecodedImage {
                    width,
                    height,
                    pixels: Arc::from(premultiplied_rgba),
                    revision,
                }),
                source: AssetSource::DynamicRgba,
                content_hash: 0,
                retention: AssetRetention::KeepDecoded,
            },
        );
        asset
    }

    /// Updates an existing dynamic image asset in place, reusing its backing pixel buffer when
    /// dimensions are unchanged. Returns `(updated_asset, size_changed)`.
    pub fn update_dynamic_rgba(
        &mut self,
        id: AssetId,
        width: u32,
        height: u32,
        rowstride: usize,
        format: RawPixelFormat,
        data: &[u8],
    ) -> Result<(ImageAsset, bool)> {
        validate_dimensions(width, height)?;
        let Some(entry) = self.entries.get(&id) else {
            return Err(WaywiError::asset_decode(format!(
                "cannot update unknown or unloaded dynamic asset {id:?}"
            )));
        };
        if !entry.source.is_dynamic() {
            return Err(WaywiError::asset_decode(format!(
                "asset {id:?} is immutable; use create_dynamic_image for mutable updates"
            )));
        }

        let revision = self.alloc_revision();
        let w = width as usize;
        let h = height as usize;
        let dst_len = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| WaywiError::asset_decode("dynamic image size overflow".to_owned()))?;

        let entry = self
            .entries
            .get_mut(&id)
            .ok_or_else(|| WaywiError::asset_decode("dynamic asset missing".to_owned()))?;
        let size_changed = entry.width != width || entry.height != height;

        if !size_changed
            && let Some(img) = entry.image.as_mut()
            && let Some(dst_mut) = Arc::get_mut(&mut img.pixels)
            && dst_mut.len() == dst_len
        {
            convert_raw_rows_into(dst_mut, w * 4, width, height, data, rowstride, format)?;
            img.revision = revision;
            entry.revision = revision;
            return Ok((ImageAsset { id, width, height }, false));
        }

        let mut premul = vec![0u8; dst_len];
        convert_raw_rows_into(&mut premul, w * 4, width, height, data, rowstride, format)?;
        entry.width = width;
        entry.height = height;
        entry.revision = revision;
        entry.image = Some(DecodedImage {
            width,
            height,
            pixels: Arc::from(premul),
            revision,
        });
        Ok((ImageAsset { id, width, height }, size_changed))
    }

    /// Replaces a dynamic image asset's pixels with an already-premultiplied owned RGBA8 buffer
    /// (zero extra copy for background capture decoders). Returns `(updated_asset, size_changed)`.
    pub fn update_dynamic_premultiplied_owned(
        &mut self,
        id: AssetId,
        width: u32,
        height: u32,
        premultiplied_rgba: Vec<u8>,
    ) -> Result<(ImageAsset, bool)> {
        validate_dimensions(width, height)?;
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| WaywiError::asset_decode("dynamic image size overflow".to_owned()))?;
        if premultiplied_rgba.len() != expected_len {
            return Err(WaywiError::asset_decode(format!(
                "expected {expected_len} RGBA bytes, got {}",
                premultiplied_rgba.len()
            )));
        }
        let Some(entry) = self.entries.get(&id) else {
            return Err(WaywiError::asset_decode(format!(
                "cannot update unknown or unloaded dynamic asset {id:?}"
            )));
        };
        if !entry.source.is_dynamic() && !entry.source.is_gpu_external() {
            return Err(WaywiError::asset_decode(format!(
                "asset {id:?} is not a dynamic or live stream asset"
            )));
        }
        let revision = self.alloc_revision();
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or_else(|| WaywiError::asset_decode("dynamic asset missing".to_owned()))?;
        let size_changed = entry.width != width || entry.height != height;
        entry.width = width;
        entry.height = height;
        entry.revision = revision;
        entry.source = AssetSource::DynamicRgba;
        entry.image = Some(DecodedImage {
            width,
            height,
            pixels: Arc::from(premultiplied_rgba),
            revision,
        });
        Ok((ImageAsset { id, width, height }, size_changed))
    }

    /// Updates a sub-rectangle `rect` inside an existing dynamic image asset in place and returns
    /// its new revision counter.
    pub fn update_dynamic_rgba_region(
        &mut self,
        id: AssetId,
        rect: BufferRect,
        rowstride: usize,
        format: RawPixelFormat,
        data: &[u8],
    ) -> Result<u64> {
        if rect.x < 0 || rect.y < 0 || rect.width <= 0 || rect.height <= 0 {
            return Err(WaywiError::asset_decode(
                "dynamic image update region must have non-negative origin and positive size"
                    .to_owned(),
            ));
        }
        let Some(entry) = self.entries.get(&id) else {
            return Err(WaywiError::asset_decode(format!(
                "cannot update region on unknown or unloaded dynamic asset {id:?}"
            )));
        };
        if !entry.source.is_dynamic() {
            return Err(WaywiError::asset_decode(format!(
                "asset {id:?} is immutable; use create_dynamic_image for region updates"
            )));
        }
        let rx = rect.x as u32;
        let ry = rect.y as u32;
        let rw = rect.width as u32;
        let rh = rect.height as u32;
        if rx.saturating_add(rw) > entry.width || ry.saturating_add(rh) > entry.height {
            return Err(WaywiError::asset_decode(format!(
                "dynamic image region ({rx},{ry} {rw}x{rh}) exceeds asset bounds {}x{}",
                entry.width, entry.height
            )));
        }

        let revision = self.alloc_revision();
        let entry = self
            .entries
            .get_mut(&id)
            .ok_or_else(|| WaywiError::asset_decode("dynamic asset missing".to_owned()))?;
        let full_w = entry.width as usize;
        let img = entry
            .image
            .as_mut()
            .ok_or_else(|| WaywiError::asset_decode("dynamic asset pixel buffer missing"))?;

        if let Some(dst_mut) = Arc::get_mut(&mut img.pixels) {
            convert_raw_subrect_into(
                dst_mut,
                full_w * 4,
                rx as usize,
                ry as usize,
                rw,
                rh,
                data,
                rowstride,
                format,
            )?;
        } else {
            let mut owned = img.pixels.to_vec();
            convert_raw_subrect_into(
                &mut owned,
                full_w * 4,
                rx as usize,
                ry as usize,
                rw,
                rh,
                data,
                rowstride,
                format,
            )?;
            img.pixels = Arc::from(owned);
        }
        img.revision = revision;
        entry.revision = revision;
        Ok(revision)
    }

    /// Registers a GPU-resident external texture handle (zero CPU RAM allocation) owned by a
    /// unique [`AssetId`].
    pub fn register_gpu_external(&mut self, width: u32, height: u32) -> ImageAsset {
        let id = self.alloc_id();
        let revision = self.alloc_revision();
        let asset = ImageAsset { id, width, height };
        self.entries.insert(
            id,
            CacheEntry {
                width,
                height,
                revision,
                format: None,
                image: None,
                source: AssetSource::GpuExternal,
                content_hash: 0,
                retention: AssetRetention::KeepDecoded,
            },
        );
        asset
    }

    /// Updates dimensions and bumps revision for an existing GPU-resident external texture asset.
    /// Returns `Some((updated_asset, size_changed))` if `id` exists.
    pub fn update_gpu_external(
        &mut self,
        id: AssetId,
        width: u32,
        height: u32,
    ) -> Option<(ImageAsset, bool)> {
        if !self.entries.contains_key(&id) {
            return None;
        }
        let revision = self.alloc_revision();
        let entry = self.entries.get_mut(&id)?;
        let size_changed = entry.width != width || entry.height != height;
        entry.width = width;
        entry.height = height;
        entry.revision = revision;
        entry.source = AssetSource::GpuExternal;
        entry.image = None;
        Some((ImageAsset { id, width, height }, size_changed))
    }

    /// Returns `true` when `id` is a mutable dynamic RGBA asset.
    #[must_use]
    pub fn is_dynamic(&self, id: AssetId) -> bool {
        self.entries.get(&id).is_some_and(|e| e.source.is_dynamic())
    }

    /// Returns `true` when `id` is backed by a GPU-resident external texture with no CPU copy.
    #[must_use]
    pub fn is_gpu_external(&self, id: AssetId) -> bool {
        self.entries
            .get(&id)
            .is_some_and(|e| e.source.is_gpu_external())
    }

    /// Reloads an existing [`ImageAsset`] from `path`, updating its revision so dependent surfaces
    /// automatically redraw.
    pub fn reload(&mut self, asset: ImageAsset, path: impl AsRef<Path>) -> Result<ImageAsset> {
        if !self.entries.contains_key(&asset.id) {
            return Err(WaywiError::asset_decode(format!(
                "cannot reload unknown or unloaded asset {:?}",
                asset.id
            )));
        }
        let path_ref = path.as_ref();
        let canonical = std::fs::canonicalize(path_ref).unwrap_or_else(|_| path_ref.to_path_buf());
        let bytes = read_bounded_file(&canonical)?;
        let format = detect_format(&bytes, Some(&canonical))?;
        let new_hash = hash_bytes(&bytes);
        let revision = self.alloc_revision();
        let mut preserved_retention = AssetRetention::KeepDecoded;
        let mut preserved_min_svg_px = 0u32;
        if let Some(old_entry) = self.entries.get(&asset.id) {
            preserved_retention = old_entry.retention;
            preserved_min_svg_px = match old_entry.source {
                AssetSource::Path { min_svg_px, .. }
                | AssetSource::EncodedBytes { min_svg_px, .. }
                | AssetSource::StaticBytes { min_svg_px, .. } => min_svg_px,
                AssetSource::RawPixels | AssetSource::DynamicRgba | AssetSource::GpuExternal => 0,
            };
        }
        self.in_flight_redecodes.remove(&asset.id);
        self.failed_redecodes.remove(&asset.id);
        let decoded = decode_image_bytes_sized(&bytes, format, preserved_min_svg_px, revision)?;
        let updated = ImageAsset {
            id: asset.id,
            width: decoded.width,
            height: decoded.height,
        };

        if let Some(old_entry) = self.entries.get(&asset.id) {
            if old_entry.image.is_none() && !old_entry.source.is_gpu_external() {
                self.evicted_count = self.evicted_count.saturating_sub(1);
            }
            if old_entry.content_hash != 0 {
                self.hash_index.remove(&old_entry.content_hash);
            }
        }
        self.path_index.retain(|_, &mut cached| cached != asset.id);
        self.sized_path_index
            .retain(|_, &mut cached| cached != asset.id);
        if preserved_min_svg_px == 0 {
            self.path_index.insert(canonical.clone(), asset.id);
        } else {
            self.sized_path_index
                .insert((canonical.clone(), preserved_min_svg_px), asset.id);
        }
        self.hash_index.insert(new_hash, asset.id);
        self.entries.insert(
            asset.id,
            CacheEntry {
                width: decoded.width,
                height: decoded.height,
                revision,
                format: Some(format),
                image: Some(decoded),
                source: AssetSource::Path {
                    path: canonical,
                    min_svg_px: preserved_min_svg_px,
                },
                content_hash: new_hash,
                retention: preserved_retention,
            },
        );
        Ok(updated)
    }

    /// Removes an asset from the cache and frees its decoded pixel buffer (once unused).
    pub fn unload(&mut self, id: AssetId) -> bool {
        if let Some(entry) = self.entries.remove(&id) {
            if entry.image.is_none() && !entry.source.is_gpu_external() {
                self.evicted_count = self.evicted_count.saturating_sub(1);
            }
            if entry.retention == AssetRetention::ReclaimAfterPresent {
                self.reclaimable_count = self.reclaimable_count.saturating_sub(1);
            }
            if entry.content_hash != 0 {
                self.hash_index.remove(&entry.content_hash);
            }
            self.path_index.retain(|_, &mut cached| cached != id);
            self.sized_path_index.retain(|_, &mut cached| cached != id);
            self.in_flight_redecodes.remove(&id);
            self.failed_redecodes.remove(&id);
            true
        } else {
            false
        }
    }

    /// Stores a decoded image completed by a background worker thread under a fresh `AssetId`.
    pub fn commit_worker_decoded(
        &mut self,
        path: Option<PathBuf>,
        format: Option<ImageFormat>,
        content_hash: u64,
        mut decoded: DecodedImage,
    ) -> ImageAsset {
        let revision = self.alloc_revision();
        decoded.revision = revision;
        let id = self.alloc_id();
        let asset = ImageAsset {
            id,
            width: decoded.width,
            height: decoded.height,
        };
        if let Some(ref p) = path {
            self.path_index.insert(p.clone(), id);
        }
        self.hash_index.insert(content_hash, id);
        let source = path.map_or(AssetSource::RawPixels, |p| AssetSource::Path {
            path: p,
            min_svg_px: 0,
        });
        let retention = if source.is_reclaimable() {
            self.default_retention
        } else {
            AssetRetention::KeepDecoded
        };
        if retention == AssetRetention::ReclaimAfterPresent {
            self.reclaimable_count += 1;
        }
        self.entries.insert(
            id,
            CacheEntry {
                width: decoded.width,
                height: decoded.height,
                revision,
                format,
                image: Some(decoded),
                source,
                content_hash,
                retention,
            },
        );
        asset
    }
    #[must_use]
    pub fn get(&self, id: AssetId) -> Option<&DecodedImage> {
        self.entries.get(&id).and_then(|e| e.image.as_ref())
    }

    #[must_use]
    pub fn dimensions_of(&self, id: AssetId) -> Option<(u32, u32)> {
        self.entries.get(&id).map(|e| (e.width, e.height))
    }

    #[must_use]
    pub fn revision_of(&self, id: AssetId) -> u64 {
        self.entries.get(&id).map_or(0, |e| e.revision)
    }

    #[must_use]
    pub fn is_decoded(&self, id: AssetId) -> bool {
        self.entries.get(&id).is_some_and(|e| e.image.is_some())
    }

    #[must_use]
    pub fn decoded_pixel_bytes(&self) -> usize {
        self.entries
            .values()
            .filter_map(|e| e.image.as_ref())
            .map(|img| img.pixels.len())
            .sum()
    }

    fn alloc_id(&mut self) -> AssetId {
        let id = AssetId(self.next_id);
        self.next_id += 1;
        id
    }

    fn alloc_revision(&mut self) -> u64 {
        let rev = self.next_revision;
        self.next_revision += 1;
        rev
    }
}

fn convert_raw_rows_into(
    dst: &mut [u8],
    dst_stride: usize,
    width: u32,
    height: u32,
    data: &[u8],
    rowstride: usize,
    format: RawPixelFormat,
) -> Result<()> {
    convert_raw_subrect_into(
        dst, dst_stride, 0, 0, width, height, data, rowstride, format,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper shared by full and sub-rect raw pixel upload paths"
)]
fn convert_raw_subrect_into(
    dst: &mut [u8],
    dst_stride: usize,
    dst_x: usize,
    dst_y: usize,
    width: u32,
    height: u32,
    data: &[u8],
    rowstride: usize,
    format: RawPixelFormat,
) -> Result<()> {
    let w = width as usize;
    let h = height as usize;
    let src_channels = format.bytes_per_pixel();
    let min_row = w
        .checked_mul(src_channels)
        .ok_or_else(|| WaywiError::asset_decode("raw pixel row size overflow".to_owned()))?;
    let stride = rowstride.max(min_row);
    let needed = h
        .checked_sub(1)
        .and_then(|rows| rows.checked_mul(stride))
        .and_then(|off| off.checked_add(min_row))
        .ok_or_else(|| WaywiError::asset_decode("raw pixel buffer overflow".to_owned()))?;
    if data.len() < needed {
        return Err(WaywiError::asset_decode(format!(
            "raw pixel buffer too short: need {needed} bytes, got {}",
            data.len()
        )));
    }
    let dst_row_bytes = w
        .checked_mul(4)
        .ok_or_else(|| WaywiError::asset_decode("destination row overflow".to_owned()))?;

    for y in 0..h {
        let src_row = &data[y * stride..y * stride + min_row];
        let dst_off = (dst_y + y)
            .checked_mul(dst_stride)
            .and_then(|o| o.checked_add(dst_x * 4))
            .ok_or_else(|| WaywiError::asset_decode("destination offset overflow".to_owned()))?;
        let dst_row = dst
            .get_mut(dst_off..dst_off + dst_row_bytes)
            .ok_or_else(|| WaywiError::asset_decode("destination buffer out of bounds"))?;
        match format {
            RawPixelFormat::Rgba8Premultiplied => {
                dst_row.copy_from_slice(src_row);
            }
            RawPixelFormat::Rgba8Straight => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    premultiply_into(dst_px, src_px[0], src_px[1], src_px[2], src_px[3]);
                }
            }
            RawPixelFormat::Rgb8 => {
                for (src_px, dst_px) in src_row
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    *dst_px = [src_px[0], src_px[1], src_px[2], 255];
                }
            }
            _ => {
                return Err(WaywiError::asset_decode(
                    "unsupported raw pixel format".to_owned(),
                ));
            }
        }
    }
    Ok(())
}

fn svg_sized_hash(base_hash: u64, format: ImageFormat, min_svg_px: u32) -> (u32, u64) {
    let effective = if format == ImageFormat::Svg {
        min_svg_px
    } else {
        0
    };
    let hash = if effective > 0 {
        base_hash ^ u64::from(effective).wrapping_mul(0x9E37_79B9_7F4A_7C15)
    } else {
        base_hash
    };
    (effective, hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_counter_invariants(cache: &AssetCache) {
        let actual_evicted = cache
            .entries
            .values()
            .filter(|e| e.image.is_none() && !e.source.is_gpu_external())
            .count();
        let actual_reclaimable = cache
            .entries
            .values()
            .filter(|e| e.retention == AssetRetention::ReclaimAfterPresent)
            .count();
        assert_eq!(cache.evicted_count, actual_evicted);
        assert_eq!(cache.reclaimable_count, actual_reclaimable);
    }

    #[test]
    fn raw_pixel_assets_cannot_be_evicted_or_marked_reclaimable() {
        let mut cache = AssetCache::new();
        let raw = cache
            .insert_decoded_rgba(2, 2, vec![255; 16])
            .expect("raw rgba insert");
        assert_eq!(cache.retention(raw.id), Some(AssetRetention::KeepDecoded));
        assert!(!cache.set_retention(raw.id, AssetRetention::ReclaimAfterPresent));
        assert!(!cache.evict_decoded_pixels(raw.id));
        assert!(cache.is_decoded(raw.id));
        assert_eq!(cache.decoded_pixel_bytes(), 16);
        assert_counter_invariants(&cache);

        assert!(cache.unload(raw.id));
        assert_eq!(cache.decoded_pixel_bytes(), 0);
        assert_counter_invariants(&cache);
    }

    #[test]
    fn dynamic_rgba_and_gpu_external_assets_preserve_identity_and_invariants() {
        let mut cache = AssetCache::new();
        let px = [
            255u8, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let a = cache
            .create_dynamic_rgba(2, 2, 8, RawPixelFormat::Rgba8Premultiplied, &px)
            .expect("dynamic a");
        let b = cache
            .create_dynamic_rgba(2, 2, 8, RawPixelFormat::Rgba8Premultiplied, &px)
            .expect("dynamic b");
        // Identical dynamic frames must receive distinct AssetIds (no content deduplication).
        assert_ne!(a.id, b.id);
        assert!(cache.unload(a.id));
        assert!(cache.get(b.id).is_some());

        // Partial sub-rect update modifies only the targeted pixel without double-premultiplying.
        let rev_before = cache.revision_of(b.id);
        let rev_after = cache
            .update_dynamic_rgba_region(
                b.id,
                BufferRect {
                    x: 1,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                4,
                RawPixelFormat::Rgba8Premultiplied,
                &[100, 50, 25, 128],
            )
            .expect("region update");
        assert!(rev_after > rev_before);
        let decoded = cache.get(b.id).expect("b decoded");
        assert_eq!(&decoded.pixels[4..8], &[100, 50, 25, 128]);
        assert_eq!(&decoded.pixels[0..4], &[255, 0, 0, 255]);

        // GPU-external assets allocate zero CPU RAM and never skew evicted_count.
        let gpu = cache.register_gpu_external(1920, 1080);
        assert!(cache.is_gpu_external(gpu.id));
        assert!(cache.get(gpu.id).is_none());
        assert_counter_invariants(&cache);
        let (gpu2, resized) = cache
            .update_gpu_external(gpu.id, 1280, 720)
            .expect("update gpu meta");
        assert!(resized);
        assert_eq!(gpu2.width, 1280);
        assert_eq!(gpu2.height, 720);
        assert!(cache.unload(gpu.id));
        assert_counter_invariants(&cache);
    }

    #[cfg(feature = "image-svg")]
    #[test]
    fn eviction_redecode_and_unload_keep_revision_and_counters_consistent() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="6"><rect width="8" height="6" fill="red"/></svg>"#;
        let mut cache = AssetCache::new();
        let asset = cache.load_bytes_sized(svg, 24).expect("svg decode");
        let rev_before = cache.revision_of(asset.id);
        let dims_before = cache.dimensions_of(asset.id);
        assert_eq!(dims_before, Some((24, 18)));
        assert_eq!(cache.decoded_pixel_bytes(), 24 * 18 * 4);

        assert!(cache.set_retention(asset.id, AssetRetention::ReclaimAfterPresent));
        assert_counter_invariants(&cache);
        assert!(cache.evict_decoded_pixels(asset.id));
        assert!(!cache.evict_decoded_pixels(asset.id));
        assert!(!cache.is_decoded(asset.id));
        assert_eq!(cache.decoded_pixel_bytes(), 0);
        assert_eq!(cache.revision_of(asset.id), rev_before);
        assert_eq!(cache.dimensions_of(asset.id), dims_before);
        assert_counter_invariants(&cache);

        // Deduplication hit while evicted still returns accurate dimensions without re-decoding.
        let dedup = cache.load_bytes_sized(svg, 24).expect("dedup");
        assert_eq!(dedup, asset);
        assert!(!cache.is_decoded(asset.id));

        // On-demand re-decode restores exact pixels and keeps revision identical.
        cache.ensure_decoded(asset.id).expect("redecode");
        assert!(cache.is_decoded(asset.id));
        assert_eq!(cache.revision_of(asset.id), rev_before);
        assert_eq!(cache.decoded_pixel_bytes(), 24 * 18 * 4);
        assert_counter_invariants(&cache);

        // Switching retention back to KeepDecoded and unloading an evicted asset keeps counters clean.
        assert!(cache.evict_decoded_pixels(asset.id));
        assert!(cache.unload(asset.id));
        assert_counter_invariants(&cache);
    }
}
