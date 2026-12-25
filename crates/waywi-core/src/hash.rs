//! Content and typed-key hashing helpers.

use std::any::{Any, TypeId};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

/// Hashes `value` with its concrete `TypeId` unless `value` already has type `K`,
/// preventing double-hashing when a pre-hashed `*Key` is passed to `Into*Key`.
#[inline]
#[must_use]
pub fn hash_typed_key<T: Hash + 'static, K: Copy + 'static>(value: &T, raw: fn(&K) -> u64) -> u64 {
    if let Some(existing) = (value as &dyn Any).downcast_ref::<K>() {
        return raw(existing);
    }
    let mut hasher = DefaultHasher::new();
    TypeId::of::<T>().hash(&mut hasher);
    value.hash(&mut hasher);
    hasher.finish()
}

/// Computes a fast 64-bit content hash for asset/sound deduplication.
#[inline]
#[must_use]
pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.len().hash(&mut hasher);
    bytes.hash(&mut hasher);
    hasher.finish()
}
