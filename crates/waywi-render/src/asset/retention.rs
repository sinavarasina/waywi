//! Asset retention, eviction, and on-demand/background re-decoding policies for [`AssetCache`].

use waywi_core::error::{Error as WaywiError, Result};
use waywi_ui::reconcile::{DrawCommand, PaintPayload};

use super::cache::AssetCache;
use super::decode::{decode_image_bytes_sized, detect_format, read_bounded_file};
use super::types::{AssetId, AssetRetention, AssetSource, DecodedImage, ImageFormat};

impl AssetCache {
    /// Updates the memory retention policy for `id`.
    ///
    /// Returns `false` if `id` is unknown or if [`AssetRetention::ReclaimAfterPresent`] is
    /// requested for a raw-pixel asset (`load_rgba_image`) that cannot be re-decoded.
    pub fn set_retention(&mut self, id: AssetId, retention: AssetRetention) -> bool {
        let Some(entry) = self.entries.get_mut(&id) else {
            return false;
        };
        if retention == AssetRetention::ReclaimAfterPresent && !entry.source.is_reclaimable() {
            return false;
        }
        if entry.retention != retention {
            match retention {
                AssetRetention::ReclaimAfterPresent => {
                    self.reclaimable_count += 1;
                }
                AssetRetention::KeepDecoded => {
                    self.reclaimable_count = self.reclaimable_count.saturating_sub(1);
                }
            }
            entry.retention = retention;
        }
        true
    }

    #[must_use]
    pub fn retention(&self, id: AssetId) -> Option<AssetRetention> {
        self.entries.get(&id).map(|e| e.retention)
    }

    /// Releases the decoded RGBA8 pixel buffer for `id` while preserving its handle, dimensions,
    /// revision, and backing source so future redraws transparently re-decode on demand.
    ///
    /// Returns `true` if decoded pixels were resident and freed; returns `false` if `id` is
    /// unknown, already evicted, or backed by raw pixels with no encoded/file source.
    pub fn evict_decoded_pixels(&mut self, id: AssetId) -> bool {
        let Some(entry) = self.entries.get_mut(&id) else {
            return false;
        };
        if !entry.source.is_reclaimable() || entry.image.is_none() {
            return false;
        }
        entry.image = None;
        self.evicted_count += 1;
        true
    }

    /// Re-decodes `id` from its backing disk path or compressed bytes if its decoded pixels were
    /// previously evicted, preserving its original `revision`.
    pub fn ensure_decoded(&mut self, id: AssetId) -> Result<()> {
        let Some(entry) = self.entries.get_mut(&id) else {
            return Err(WaywiError::asset_decode(format!(
                "cannot decode unknown asset {id:?}"
            )));
        };
        if entry.image.is_some() {
            return Ok(());
        }
        let decoded = match &entry.source {
            AssetSource::Path { path, min_svg_px } => {
                let bytes = read_bounded_file(path)?;
                let format = detect_format(&bytes, Some(path))?;
                let effective_svg_px = if format == ImageFormat::Svg {
                    *min_svg_px
                } else {
                    0
                };
                decode_image_bytes_sized(&bytes, format, effective_svg_px, entry.revision)?
            }
            AssetSource::EncodedBytes {
                bytes,
                format,
                min_svg_px,
            } => {
                let effective_svg_px = if *format == ImageFormat::Svg {
                    *min_svg_px
                } else {
                    0
                };
                decode_image_bytes_sized(bytes, *format, effective_svg_px, entry.revision)?
            }
            AssetSource::StaticBytes {
                bytes,
                format,
                min_svg_px,
            } => {
                let effective_svg_px = if *format == ImageFormat::Svg {
                    *min_svg_px
                } else {
                    0
                };
                decode_image_bytes_sized(bytes, *format, effective_svg_px, entry.revision)?
            }
            AssetSource::RawPixels | AssetSource::DynamicRgba | AssetSource::GpuExternal => {
                return Err(WaywiError::asset_decode(format!(
                    "asset {id:?} has no re-decodable backing source"
                )));
            }
        };
        entry.width = decoded.width;
        entry.height = decoded.height;
        entry.image = Some(decoded);
        self.evicted_count = self.evicted_count.saturating_sub(1);
        Ok(())
    }

    /// Evicts decoded pixel buffers for every reclaimable asset currently resident in RAM.
    pub fn trim_reclaimable(&mut self) -> Vec<AssetId> {
        let mut evicted = Vec::new();
        for (&id, entry) in &mut self.entries {
            if entry.source.is_reclaimable() && entry.image.is_some() {
                entry.image = None;
                self.evicted_count += 1;
                evicted.push(id);
            }
        }
        evicted
    }

    /// Collects evicted reclaimable assets referenced by `commands` that need background
    /// re-decoding on the live Wayland path, deduplicating already in-flight jobs.
    ///
    /// Returns `(jobs_to_submit, waiting_on_redecode)`. When `waiting_on_redecode` is `true`, the
    /// caller can defer presenting the surface until the background decode completes (preventing
    /// a 1-frame blank flicker without blocking the UI thread). Assets whose re-decode previously
    /// failed are skipped so a missing/corrupt backing file never stalls presentation.
    ///
    /// Fast path: single branch (`O(1)`, zero allocations) when `evicted_count == 0`.
    pub fn collect_evicted_for_commands(
        &mut self,
        commands: &[DrawCommand],
    ) -> (Vec<(AssetId, AssetSource, u64)>, bool) {
        if self.evicted_count == 0 {
            return (Vec::new(), false);
        }
        let mut to_submit = Vec::new();
        let mut waiting = false;
        for cmd in commands {
            let PaintPayload::Image { asset, .. } = &cmd.payload else {
                continue;
            };
            let id = asset.id;
            let Some(entry) = self.entries.get(&id) else {
                continue;
            };
            if entry.image.is_some()
                || !entry.source.is_reclaimable()
                || self.failed_redecodes.contains(&id)
            {
                continue;
            }
            waiting = true;
            if self.in_flight_redecodes.insert(id) {
                to_submit.push((id, entry.source.clone(), entry.revision));
            }
        }
        (to_submit, waiting)
    }

    /// Commits a background re-decode completion for an existing `AssetId`.
    ///
    /// Returns `Some(revision)` when surfaces referencing `id` should be marked dirty for
    /// immediate presentation (either because pixels are now resident or because decoding failed
    /// and deferred surfaces should proceed without waiting indefinitely).
    pub fn commit_redecoded(&mut self, id: AssetId, decoded: Result<DecodedImage>) -> Option<u64> {
        self.in_flight_redecodes.remove(&id);
        let entry = self.entries.get_mut(&id)?;
        match decoded {
            Ok(img) => {
                self.failed_redecodes.remove(&id);
                if entry.image.is_none() {
                    self.evicted_count = self.evicted_count.saturating_sub(1);
                }
                entry.width = img.width;
                entry.height = img.height;
                entry.image = Some(img);
                Some(entry.revision)
            }
            Err(_) => {
                self.failed_redecodes.insert(id);
                Some(entry.revision)
            }
        }
    }

    /// Ensures every evicted `Image` asset referenced by `commands` has its decoded
    /// RGBA8 pixels resident before constructing a `FrameScene`.
    ///
    /// Fast path: single branch (`O(1)`) when no cached assets are currently evicted.
    pub fn ensure_decoded_for_commands(&mut self, commands: &[DrawCommand]) {
        if self.evicted_count == 0 {
            return;
        }
        for cmd in commands {
            let PaintPayload::Image { asset, .. } = &cmd.payload else {
                continue;
            };
            let id = asset.id;
            if self
                .entries
                .get(&id)
                .is_some_and(|e| e.image.is_none() && !e.source.is_gpu_external())
            {
                if let Err(err) = self.ensure_decoded(id) {
                    tracing::debug!(?id, error = %err, "on-demand asset redecode failed");
                }
                if self.evicted_count == 0 {
                    break;
                }
            }
        }
    }

    /// Collects resident [`AssetRetention::ReclaimAfterPresent`] asset IDs referenced by
    /// `commands` so callers can reclaim them once all dirty surfaces in the pass have committed.
    ///
    /// Fast path: single branch (`O(1)`) when no assets use `ReclaimAfterPresent`.
    pub fn collect_reclaimable_from_commands(
        &self,
        commands: &[DrawCommand],
        out: &mut Vec<AssetId>,
    ) {
        if self.reclaimable_count == 0 {
            return;
        }
        for cmd in commands {
            let PaintPayload::Image { asset, .. } = &cmd.payload else {
                continue;
            };
            let id = asset.id;
            if self.entries.get(&id).is_some_and(|e| {
                e.retention == AssetRetention::ReclaimAfterPresent && e.image.is_some()
            }) && !out.contains(&id)
            {
                out.push(id);
            }
        }
    }

    /// Evicts decoded pixel buffers for every `ReclaimAfterPresent` asset listed in `ids`.
    pub fn reclaim_assets(&mut self, ids: &[AssetId]) {
        for &id in ids {
            if self
                .entries
                .get(&id)
                .is_some_and(|e| e.retention == AssetRetention::ReclaimAfterPresent)
            {
                self.evict_decoded_pixels(id);
            }
        }
    }
}
