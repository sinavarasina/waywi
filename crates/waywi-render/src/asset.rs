//! Decoded image asset cache, retention/eviction policy, and bounded multi-format decoders.

pub mod cache;
pub mod decode;
pub mod retention;
pub mod types;

pub use self::cache::AssetCache;
pub use self::decode::{
    decode_image_bytes, decode_image_bytes_sized, detect_format, hash_bytes, read_bounded_file,
};
pub use self::types::{AssetSource, DecodedImage, ImageFormat};
pub use waywi_core::asset::{AssetId, ImageAsset, RawPixelFormat};
pub use waywi_core::memory::AssetRetention;

impl waywi_ui::traits::AssetMetadata for AssetCache {
    fn revision_of(&self, id: AssetId) -> u64 {
        AssetCache::revision_of(self, id)
    }

    fn dimensions_of(&self, id: AssetId) -> Option<(u32, u32)> {
        AssetCache::dimensions_of(self, id)
    }
}
