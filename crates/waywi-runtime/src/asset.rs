//! Decoded image asset cache, retention/eviction policy, and bounded decoders.

pub(crate) use waywi_render::asset::{
    AssetCache, decode, decode_image_bytes, detect_format, hash_bytes, read_bounded_file, types,
};
pub(crate) use waywi_render::asset::{AssetId, AssetRetention, DecodedImage};
