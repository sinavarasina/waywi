//! GPU texture and recorded canvas caches backed by `femtovg::ImageId`s.

use std::collections::HashMap;
#[cfg(feature = "text")]
use std::hash::{Hash, Hasher};

use femtovg::renderer::WGPURenderer;
use femtovg::rgb::FromSlice;
use femtovg::{Canvas, ImageFlags, ImageId, ImageSource};

use crate::asset::{AssetCache, AssetId};
#[cfg(feature = "text")]
use crate::text::engine::{TextDrawParams, TextEngine, TextRasterTarget};
use waywi_core::asset::ImageFilter;
use waywi_core::geometry::LogicalSize;
#[cfg(feature = "text")]
use waywi_core::geometry::{LogicalPx, ScaleFactor};
use waywi_ui::canvas::CanvasDrawHandle;
use waywi_ui::canvas::Painter;
use waywi_ui::input::NodeId;
#[cfg(feature = "text")]
use waywi_ui::style::Color;
use waywi_ui::traits::{CanvasOp, RecordingCanvasSink};

/// Default cumulative RGBA GPU upload budget tracked across cached assets, sprites, and text.
const DEFAULT_MAX_IMAGE_CACHE_BYTES: usize = 32 * 1024 * 1024;
const MAX_ASSET_IMAGES: usize = 256;
const MAX_SPRITE_IMAGES: usize = 256;
#[cfg(feature = "text")]
const MAX_TEXT_IMAGES: usize = 512;
const MAX_CACHED_CANVASES: usize = 256;
const DEFAULT_STALE_IMAGE_AGE_FRAMES: u64 = 120;
#[cfg(feature = "text")]
const MAX_TEXT_SCRATCH_RETAIN_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub(crate) struct CachedImageMeta<I = ImageId> {
    pub(crate) id: I,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) last_used_frame: u64,
}

impl<I> CachedImageMeta<I> {
    fn byte_size(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }
}

pub(crate) type CachedGpuImage = CachedImageMeta<ImageId>;

pub(crate) struct CachedCanvasOps {
    pub(crate) cache_key: u64,
    pub(crate) width_px: u32,
    pub(crate) height_px: u32,
    pub(crate) last_used_frame: u64,
    pub(crate) ops: Vec<CanvasOp>,
}

#[derive(Clone, Copy)]
enum OldestCandidate {
    Asset(AssetCacheKey),
    Sprite(SpriteCacheKey),
    #[cfg(feature = "text")]
    Text(u64),
}

type AssetCacheKey = (AssetId, u64, ImageFilter);
type SpriteCacheKey = (AssetId, u64, u32, u32, u32, u32, ImageFilter);

struct GpuImageStore<I: Copy> {
    assets: HashMap<AssetCacheKey, CachedImageMeta<I>>,
    sprites: HashMap<SpriteCacheKey, CachedImageMeta<I>>,
    #[cfg(feature = "text")]
    texts: HashMap<u64, CachedImageMeta<I>>,
    total_bytes: usize,
    max_bytes: usize,
    stale_age_frames: u64,
}

impl<I: Copy> Default for GpuImageStore<I> {
    fn default() -> Self {
        Self::with_limits(
            DEFAULT_MAX_IMAGE_CACHE_BYTES,
            DEFAULT_STALE_IMAGE_AGE_FRAMES,
        )
    }
}

impl<I: Copy> GpuImageStore<I> {
    #[cfg(test)]
    fn with_max_bytes(max_bytes: usize) -> Self {
        Self::with_limits(max_bytes, 240)
    }

    fn with_limits(max_bytes: usize, stale_age_frames: u64) -> Self {
        Self {
            assets: HashMap::new(),
            sprites: HashMap::new(),
            #[cfg(feature = "text")]
            texts: HashMap::new(),
            total_bytes: 0,
            max_bytes,
            stale_age_frames: stale_age_frames.max(1),
        }
    }

    fn prune_map_stale<K: Eq + std::hash::Hash + Copy>(
        map: &mut HashMap<K, CachedImageMeta<I>>,
        total_bytes: &mut usize,
        frame_seq: u64,
        stale_age: u64,
        evicted: &mut Vec<I>,
    ) {
        let stale: Vec<_> = map
            .iter()
            .filter(|(_, v)| frame_seq.saturating_sub(v.last_used_frame) >= stale_age)
            .map(|(k, _)| *k)
            .collect();
        for k in stale {
            if let Some(old) = map.remove(&k) {
                *total_bytes = total_bytes.saturating_sub(old.byte_size());
                evicted.push(old.id);
            }
        }
    }

    fn oldest_key_in<K: Eq + std::hash::Hash + Copy>(
        map: &HashMap<K, CachedImageMeta<I>>,
    ) -> Option<(K, u64)> {
        map.iter()
            .min_by_key(|(_, v)| v.last_used_frame)
            .map(|(k, v)| (*k, v.last_used_frame))
    }

    fn evict_map_for_cap<K: Eq + std::hash::Hash + Copy>(
        map: &mut HashMap<K, CachedImageMeta<I>>,
        total_bytes: &mut usize,
        cap: usize,
        frame_seq: u64,
        stale_age: u64,
        evicted: &mut Vec<I>,
    ) {
        if map.len() < cap {
            return;
        }
        Self::prune_map_stale(map, total_bytes, frame_seq, stale_age, evicted);
        while map.len() >= cap {
            let Some((oldest_key, _)) = Self::oldest_key_in(map) else {
                break;
            };
            if let Some(old) = map.remove(&oldest_key) {
                *total_bytes = total_bytes.saturating_sub(old.byte_size());
                evicted.push(old.id);
            }
        }
    }

    fn evict_asset(&mut self, asset_id: AssetId) -> Vec<I> {
        let mut evicted = Vec::new();
        let asset_keys: Vec<_> = self
            .assets
            .keys()
            .filter(|(id, _, _)| *id == asset_id)
            .copied()
            .collect();
        for k in asset_keys {
            if let Some(old) = self.assets.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(old.byte_size());
                evicted.push(old.id);
            }
        }
        let sprite_keys: Vec<_> = self
            .sprites
            .keys()
            .filter(|(id, _, _, _, _, _, _)| *id == asset_id)
            .copied()
            .collect();
        for k in sprite_keys {
            if let Some(old) = self.sprites.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(old.byte_size());
                evicted.push(old.id);
            }
        }
        evicted
    }

    fn clear_all(&mut self) -> Vec<I> {
        let mut evicted = Vec::new();
        evicted.extend(self.assets.drain().map(|(_, v)| v.id));
        evicted.extend(self.sprites.drain().map(|(_, v)| v.id));
        #[cfg(feature = "text")]
        evicted.extend(self.texts.drain().map(|(_, v)| v.id));
        self.assets.shrink_to_fit();
        self.sprites.shrink_to_fit();
        #[cfg(feature = "text")]
        self.texts.shrink_to_fit();
        self.total_bytes = 0;
        evicted
    }

    fn evict_oldest_global(&mut self) -> Option<I> {
        let mut best: Option<(OldestCandidate, u64)> = None;
        if let Some((k, f)) = Self::oldest_key_in(&self.assets) {
            best = Some((OldestCandidate::Asset(k), f));
        }
        if let Some((k, f)) = Self::oldest_key_in(&self.sprites)
            && best.is_none_or(|(_, bf)| f < bf)
        {
            best = Some((OldestCandidate::Sprite(k), f));
        }
        #[cfg(feature = "text")]
        if let Some((k, f)) = Self::oldest_key_in(&self.texts)
            && best.is_none_or(|(_, bf)| f < bf)
        {
            best = Some((OldestCandidate::Text(k), f));
        }
        match best?.0 {
            OldestCandidate::Asset(k) => {
                let old = self.assets.remove(&k)?;
                self.total_bytes = self.total_bytes.saturating_sub(old.byte_size());
                Some(old.id)
            }
            OldestCandidate::Sprite(k) => {
                let old = self.sprites.remove(&k)?;
                self.total_bytes = self.total_bytes.saturating_sub(old.byte_size());
                Some(old.id)
            }
            #[cfg(feature = "text")]
            OldestCandidate::Text(k) => {
                let old = self.texts.remove(&k)?;
                self.total_bytes = self.total_bytes.saturating_sub(old.byte_size());
                Some(old.id)
            }
        }
    }

    fn prepare_budget(&mut self, incoming_bytes: usize, frame_seq: u64, evicted: &mut Vec<I>) {
        if self.total_bytes.saturating_add(incoming_bytes) <= self.max_bytes {
            return;
        }
        let stale_age = self.stale_age_frames;
        Self::prune_map_stale(
            &mut self.assets,
            &mut self.total_bytes,
            frame_seq,
            stale_age,
            evicted,
        );
        Self::prune_map_stale(
            &mut self.sprites,
            &mut self.total_bytes,
            frame_seq,
            stale_age,
            evicted,
        );
        #[cfg(feature = "text")]
        Self::prune_map_stale(
            &mut self.texts,
            &mut self.total_bytes,
            frame_seq,
            stale_age,
            evicted,
        );
        while self.total_bytes.saturating_add(incoming_bytes) > self.max_bytes {
            let Some(id) = self.evict_oldest_global() else {
                break;
            };
            evicted.push(id);
        }
    }

    fn insert_asset(
        &mut self,
        key: AssetCacheKey,
        entry: CachedImageMeta<I>,
        frame_seq: u64,
    ) -> Vec<I> {
        let mut evicted = Vec::new();
        let stale_age = self.stale_age_frames;
        Self::evict_map_for_cap(
            &mut self.assets,
            &mut self.total_bytes,
            MAX_ASSET_IMAGES,
            frame_seq,
            stale_age,
            &mut evicted,
        );
        self.prepare_budget(entry.byte_size(), frame_seq, &mut evicted);
        self.total_bytes = self.total_bytes.saturating_add(entry.byte_size());
        if let Some(prev) = self.assets.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.byte_size());
            evicted.push(prev.id);
        }
        evicted
    }

    fn insert_sprite(
        &mut self,
        key: SpriteCacheKey,
        entry: CachedImageMeta<I>,
        frame_seq: u64,
    ) -> Vec<I> {
        let mut evicted = Vec::new();
        let stale_age = self.stale_age_frames;
        Self::evict_map_for_cap(
            &mut self.sprites,
            &mut self.total_bytes,
            MAX_SPRITE_IMAGES,
            frame_seq,
            stale_age,
            &mut evicted,
        );
        self.prepare_budget(entry.byte_size(), frame_seq, &mut evicted);
        self.total_bytes = self.total_bytes.saturating_add(entry.byte_size());
        if let Some(prev) = self.sprites.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.byte_size());
            evicted.push(prev.id);
        }
        evicted
    }

    #[cfg(feature = "text")]
    fn insert_text(&mut self, key: u64, entry: CachedImageMeta<I>, frame_seq: u64) -> Vec<I> {
        let mut evicted = Vec::new();
        let stale_age = self.stale_age_frames;
        Self::evict_map_for_cap(
            &mut self.texts,
            &mut self.total_bytes,
            MAX_TEXT_IMAGES,
            frame_seq,
            stale_age,
            &mut evicted,
        );
        self.prepare_budget(entry.byte_size(), frame_seq, &mut evicted);
        self.total_bytes = self.total_bytes.saturating_add(entry.byte_size());
        if let Some(prev) = self.texts.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.byte_size());
            evicted.push(prev.id);
        }
        evicted
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SpriteCellSpec {
    pub(crate) asset_id: AssetId,
    pub(crate) asset_rev: u64,
    pub(crate) src_rect: (u32, u32, u32, u32),
    pub(crate) filter: ImageFilter,
}

fn gpu_cache_filter_and_flags(filter: ImageFilter) -> (ImageFilter, ImageFlags) {
    match filter {
        ImageFilter::Nearest => (
            ImageFilter::Nearest,
            ImageFlags::PREMULTIPLIED | ImageFlags::NEAREST,
        ),
        // GPU hardware sampling maps both Bilinear and Bicubic to linear filtering + mipmaps,
        // normalizing the cache key so identical textures are not uploaded twice.
        ImageFilter::Bilinear | ImageFilter::Bicubic => (
            ImageFilter::Bilinear,
            ImageFlags::PREMULTIPLIED | ImageFlags::GENERATE_MIPMAPS,
        ),
    }
}

#[derive(Default)]
pub(crate) struct GpuTextureCache {
    images: GpuImageStore<ImageId>,
    canvases: HashMap<NodeId, CachedCanvasOps>,
    #[cfg(feature = "text")]
    text_scratch_rgba: Vec<u8>,
}

impl GpuTextureCache {
    pub(crate) fn with_limits(max_bytes: usize, stale_age_frames: u64) -> Self {
        Self {
            images: GpuImageStore::with_limits(max_bytes, stale_age_frames),
            canvases: HashMap::new(),
            #[cfg(feature = "text")]
            text_scratch_rgba: Vec::new(),
        }
    }

    pub(crate) fn drop_nodes(&mut self, node_ids: &[NodeId]) {
        for id in node_ids {
            self.canvases.remove(id);
        }
    }

    pub(crate) fn evict_asset(&mut self, canvas: &mut Canvas<WGPURenderer>, asset_id: AssetId) {
        for old_id in self.images.evict_asset(asset_id) {
            canvas.delete_image(old_id);
        }
    }

    pub(crate) fn trim(&mut self, canvas: &mut Canvas<WGPURenderer>) {
        for old_id in self.images.clear_all() {
            canvas.delete_image(old_id);
        }
        self.canvases.clear();
        self.canvases.shrink_to_fit();
        #[cfg(feature = "text")]
        {
            self.text_scratch_rgba.clear();
            self.text_scratch_rgba.shrink_to_fit();
        }
    }

    pub(crate) fn resolve_asset_image(
        &mut self,
        canvas: &mut Canvas<WGPURenderer>,
        assets: &AssetCache,
        asset: &crate::asset::ImageAsset,
        asset_rev: u64,
        filter: ImageFilter,
        frame_seq: u64,
    ) -> Option<CachedGpuImage> {
        let (cache_filter, flags) = gpu_cache_filter_and_flags(filter);
        let key = (asset.id, asset_rev, cache_filter);
        if let Some(entry) = self.images.assets.get_mut(&key) {
            entry.last_used_frame = frame_seq;
            return Some(*entry);
        }

        let decoded = assets.get(asset.id)?;
        let (w, h, pixels) = (decoded.width, decoded.height, decoded.pixels.as_ref());
        if w == 0 || h == 0 {
            return None;
        }
        let id = upload_premultiplied_rgba_with_flags(canvas, pixels, w, h, flags)?;
        let entry = CachedGpuImage {
            id,
            width: w,
            height: h,
            last_used_frame: frame_seq,
        };
        for old_id in self.images.insert_asset(key, entry, frame_seq) {
            canvas.delete_image(old_id);
        }
        Some(entry)
    }

    pub(crate) fn resolve_sprite_cell(
        &mut self,
        canvas: &mut Canvas<WGPURenderer>,
        assets: &AssetCache,
        spec: SpriteCellSpec,
        frame_seq: u64,
    ) -> Option<CachedGpuImage> {
        let (sx, sy, sw, sh) = spec.src_rect;
        let (cache_filter, flags) = gpu_cache_filter_and_flags(spec.filter);
        let key = (spec.asset_id, spec.asset_rev, sx, sy, sw, sh, cache_filter);
        if let Some(entry) = self.images.sprites.get_mut(&key) {
            entry.last_used_frame = frame_seq;
            return Some(*entry);
        }

        let decoded = assets.get(spec.asset_id)?;
        let full_w = decoded.width;
        let full_h = decoded.height;
        let cw = sw.min(full_w.saturating_sub(sx));
        let ch = sh.min(full_h.saturating_sub(sy));
        if cw == 0 || ch == 0 {
            return None;
        }

        let id = if sx == 0 && sy == 0 && cw == full_w && ch == full_h {
            upload_premultiplied_rgba_with_flags(canvas, &decoded.pixels, cw, ch, flags)?
        } else {
            let mut sub = Vec::with_capacity((cw as usize) * (ch as usize) * 4);
            let src = decoded.pixels.as_ref();
            for row in 0..ch {
                let s_off = (((sy + row) * full_w + sx) as usize) * 4;
                let len = (cw as usize) * 4;
                if s_off + len <= src.len() {
                    sub.extend_from_slice(&src[s_off..s_off + len]);
                } else {
                    sub.resize(sub.len() + len, 0);
                }
            }
            upload_premultiplied_rgba_with_flags(canvas, &sub, cw, ch, flags)?
        };

        let entry = CachedGpuImage {
            id,
            width: cw,
            height: ch,
            last_used_frame: frame_seq,
        };
        for old_id in self.images.insert_sprite(key, entry, frame_seq) {
            canvas.delete_image(old_id);
        }
        Some(entry)
    }

    #[cfg(feature = "text")]
    #[must_use]
    pub(crate) fn text_quad_padding_px(
        font_size: LogicalPx,
        scale: ScaleFactor,
        shadow: waywi_ui::text::TextShadow,
    ) -> u32 {
        let scale_f = scale.as_f32();
        let base = ((font_size.0 * scale_f) * 0.45).ceil().clamp(4.0, 32.0);
        let extra = if shadow.is_visible() {
            ((shadow.offset_x.0.abs().max(shadow.offset_y.0.abs())
                + shadow.blur_radius.0.max(0.0) * 1.5)
                * scale_f)
                .ceil()
        } else {
            0.0
        };
        (base + extra).clamp(4.0, 128.0) as u32
    }

    #[cfg(feature = "text")]
    pub(crate) fn resolve_text_quad(
        &mut self,
        canvas: &mut Canvas<WGPURenderer>,
        text_engine: &mut TextEngine,
        params: TextDrawParams<'_>,
        color: Color,
        box_px: (u32, u32),
        frame_seq: u64,
    ) -> Option<CachedGpuImage> {
        let (box_w_px, box_h_px) = box_px;
        if params.content.is_empty() || box_w_px == 0 || box_h_px == 0 {
            return None;
        }
        let s = params.style;
        let pad_px = Self::text_quad_padding_px(s.font_size, params.scale, params.shadow);
        let tex_w = box_w_px.saturating_add(pad_px.saturating_mul(2));
        let tex_h = box_h_px.saturating_add(pad_px.saturating_mul(2));

        let mut h = std::collections::hash_map::DefaultHasher::new();
        params.content.as_str().hash(&mut h);
        ((s.font_size.0 * 100.0).round() as u32).hash(&mut h);
        ((s.line_height_multiplier * 100.0).round() as u32).hash(&mut h);
        s.max_width
            .map(|w| (w.0 * 100.0).round() as u32)
            .hash(&mut h);
        params.wrap_to_width.hash(&mut h);
        color.r.hash(&mut h);
        color.g.hash(&mut h);
        color.b.hash(&mut h);
        color.a.hash(&mut h);
        s.font.hash(&mut h);
        s.align.hash(&mut h);
        s.bounds_mode.hash(&mut h);
        s.overflow.hash(&mut h);
        s.max_lines.hash(&mut h);
        s.spans.hash(&mut h);
        s.underline.hash(&mut h);
        s.strikethrough.hash(&mut h);
        (s.letter_spacing.0 * 100.0).round().to_bits().hash(&mut h);
        if params.shadow.is_visible() {
            true.hash(&mut h);
            ((params.shadow.offset_x.0 * 100.0).round() as i32).hash(&mut h);
            ((params.shadow.offset_y.0 * 100.0).round() as i32).hash(&mut h);
            ((params.shadow.blur_radius.0 * 100.0).round() as u32).hash(&mut h);
            params.shadow.color.r.hash(&mut h);
            params.shadow.color.g.hash(&mut h);
            params.shadow.color.b.hash(&mut h);
            params.shadow.color.a.hash(&mut h);
        } else {
            false.hash(&mut h);
        }
        text_engine.custom_font_revision().hash(&mut h);
        params.scale.as_120ths().hash(&mut h);
        tex_w.hash(&mut h);
        tex_h.hash(&mut h);
        pad_px.hash(&mut h);
        let key = h.finish();

        if let Some(entry) = self.images.texts.get_mut(&key) {
            entry.last_used_frame = frame_seq;
            return Some(*entry);
        }

        let needed = (tex_w as usize) * (tex_h as usize) * 4;
        self.text_scratch_rgba.clear();
        self.text_scratch_rgba.resize(needed, 0);
        let mut target = TextRasterTarget {
            dst: &mut self.text_scratch_rgba,
            width: tex_w,
            height: tex_h,
            clip: waywi_core::geometry::BufferRect {
                x: 0,
                y: 0,
                width: tex_w as i32,
                height: tex_h as i32,
            },
        };
        let pad_logical = pad_px as f32 / params.scale.as_f32();
        text_engine.draw_text_premultiplied_rgba(
            &mut target,
            (pad_logical, pad_logical),
            params,
            color,
            1.0,
            frame_seq,
        );
        let id = upload_premultiplied_rgba_with_flags(
            canvas,
            &self.text_scratch_rgba,
            tex_w,
            tex_h,
            ImageFlags::PREMULTIPLIED | ImageFlags::NEAREST,
        );
        if self.text_scratch_rgba.capacity() > MAX_TEXT_SCRATCH_RETAIN_BYTES
            && needed <= MAX_TEXT_SCRATCH_RETAIN_BYTES
        {
            self.text_scratch_rgba.clear();
            self.text_scratch_rgba
                .shrink_to(MAX_TEXT_SCRATCH_RETAIN_BYTES);
        }
        let id = id?;
        let entry = CachedGpuImage {
            id,
            width: tex_w,
            height: tex_h,
            last_used_frame: frame_seq,
        };
        for old_id in self.images.insert_text(key, entry, frame_seq) {
            canvas.delete_image(old_id);
        }
        Some(entry)
    }

    pub(crate) fn record_uncached_ops(
        &self,
        logical_size: LogicalSize,
        _scale_f: f32,
        draw: &CanvasDrawHandle,
    ) -> Vec<CanvasOp> {
        let mut sink = RecordingCanvasSink::new();
        let mut painter = Painter::new(logical_size, &mut sink);
        draw.draw(&mut painter);
        sink.into_ops()
    }

    pub(crate) fn resolve_canvas_ops(
        &mut self,
        node_id: NodeId,
        cache_key: u64,
        logical_size: LogicalSize,
        scale_f: f32,
        draw: &CanvasDrawHandle,
        frame_seq: u64,
    ) -> &[CanvasOp] {
        let px_w = (logical_size.width.0 * scale_f).ceil().max(1.0) as u32;
        let px_h = (logical_size.height.0 * scale_f).ceil().max(1.0) as u32;
        if let Some(cached) = self.canvases.get_mut(&node_id)
            && cached.cache_key == cache_key
            && cached.width_px == px_w
            && cached.height_px == px_h
        {
            cached.last_used_frame = frame_seq;
            return &self.canvases[&node_id].ops;
        }
        if !self.canvases.contains_key(&node_id)
            && self.canvases.len() >= MAX_CACHED_CANVASES
            && let Some(oldest_id) = self
                .canvases
                .iter()
                .min_by_key(|(_, c)| c.last_used_frame)
                .map(|(k, _)| *k)
        {
            self.canvases.remove(&oldest_id);
        }
        let ops = self.record_uncached_ops(logical_size, scale_f, draw);
        self.canvases.insert(
            node_id,
            CachedCanvasOps {
                cache_key,
                width_px: px_w,
                height_px: px_h,
                last_used_frame: frame_seq,
                ops,
            },
        );
        &self.canvases[&node_id].ops
    }
}

fn upload_premultiplied_rgba_with_flags(
    canvas: &mut Canvas<WGPURenderer>,
    rgba_bytes: &[u8],
    w: u32,
    h: u32,
    flags: ImageFlags,
) -> Option<ImageId> {
    let pixel_count = (w as usize).checked_mul(h as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    let slice = rgba_bytes.get(..byte_len)?;
    let img = femtovg::imgref::Img::new(slice.as_rgba(), w as usize, h as usize);
    canvas.create_image(ImageSource::Rgba(img), flags).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpu_image_store_enforces_global_byte_budget_lru() {
        // 16x16 RGBA = 1024 bytes each; cap at 2048 bytes (2 images).
        let mut store = GpuImageStore::<u32>::with_max_bytes(2048);
        let mk = |id, frame_seq| CachedImageMeta {
            id,
            width: 16,
            height: 16,
            last_used_frame: frame_seq,
        };

        assert!(
            store
                .insert_asset((AssetId::new(1), 1, ImageFilter::Bilinear), mk(1, 1), 1)
                .is_empty()
        );
        assert!(
            store
                .insert_sprite(
                    (AssetId::new(2), 1, 0, 0, 16, 16, ImageFilter::Bilinear),
                    mk(2, 2),
                    2,
                )
                .is_empty()
        );
        assert_eq!(store.total_bytes, 2048);

        // Touch asset 1 at frame 5 so sprite 2 (frame 2) becomes globally oldest.
        if let Some(a) = store
            .assets
            .get_mut(&(AssetId::new(1), 1, ImageFilter::Bilinear))
        {
            a.last_used_frame = 5;
        }

        let evicted = store.insert_asset((AssetId::new(3), 1, ImageFilter::Bilinear), mk(3, 6), 6);
        assert_eq!(evicted, vec![2]);
        assert_eq!(store.total_bytes, 2048);
        assert!(
            store
                .assets
                .contains_key(&(AssetId::new(1), 1, ImageFilter::Bilinear))
        );
        assert!(
            store
                .assets
                .contains_key(&(AssetId::new(3), 1, ImageFilter::Bilinear))
        );
        assert!(store.sprites.is_empty());
    }

    #[test]
    fn gpu_image_store_prunes_stale_entries_before_recent_ones() {
        let mut store = GpuImageStore::<u32>::with_max_bytes(2048);
        let mk = |id, frame_seq| CachedImageMeta {
            id,
            width: 16,
            height: 16,
            last_used_frame: frame_seq,
        };

        assert!(
            store
                .insert_asset((AssetId::new(1), 1, ImageFilter::Bilinear), mk(10, 1), 1)
                .is_empty()
        );
        assert!(
            store
                .insert_sprite(
                    (AssetId::new(2), 1, 0, 0, 16, 16, ImageFilter::Bilinear),
                    mk(20, 250),
                    250,
                )
                .is_empty()
        );

        let evicted = store.insert_asset(
            (AssetId::new(3), 1, ImageFilter::Bilinear),
            mk(30, 260),
            260,
        );
        assert_eq!(evicted, vec![10]);
        assert_eq!(store.total_bytes, 2048);
    }

    #[cfg(feature = "text")]
    #[test]
    fn text_quad_padding_gives_margin_for_glyph_overhang_and_shadows() {
        use waywi_ui::text::TextShadow;

        assert_eq!(
            GpuTextureCache::text_quad_padding_px(
                LogicalPx(12.0),
                ScaleFactor::ONE,
                TextShadow::NONE,
            ),
            6
        );
        assert_eq!(
            GpuTextureCache::text_quad_padding_px(
                LogicalPx(6.0),
                ScaleFactor::ONE,
                TextShadow::NONE,
            ),
            4
        );
        assert_eq!(
            GpuTextureCache::text_quad_padding_px(
                LogicalPx(64.0),
                ScaleFactor::from_integer(2),
                TextShadow::NONE,
            ),
            32
        );
        let with_shadow = GpuTextureCache::text_quad_padding_px(
            LogicalPx(12.0),
            ScaleFactor::ONE,
            TextShadow::new(LogicalPx(6.0), LogicalPx(8.0), LogicalPx(4.0), Color::BLACK),
        );
        assert_eq!(with_shadow, 20);
    }
}
