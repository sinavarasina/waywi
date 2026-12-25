//! Scoped bump-arena vector falling back cleanly to `Vec<T>` outside active frame scopes.

use std::alloc::Layout;
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::rc::Rc;

use super::pool::{FrameSlab, current_slab};

/// Vector-like container backed by the active scoped frame arena inside `App` and normal `Vec<T>`
/// when constructed outside `App` (e.g. unit tests).
pub struct FrameVec<T> {
    inner: FrameVecInner<T>,
}

enum FrameVecInner<T> {
    Heap(Vec<T>),
    Arena {
        ptr: NonNull<T>,
        len: usize,
        cap: usize,
        // Keep slab alive for the entire lifetime of `ptr` (dropped after `Drop::drop` clears elements).
        _slab: Rc<FrameSlab>,
    },
}

impl<T> FrameVec<T> {
    #[must_use]
    pub fn new() -> Self {
        if let Some(slab) = current_slab() {
            Self {
                inner: FrameVecInner::Arena {
                    ptr: NonNull::dangling(),
                    len: 0,
                    cap: if size_of::<T>() == 0 { usize::MAX } else { 0 },
                    _slab: slab,
                },
            }
        } else {
            Self {
                inner: FrameVecInner::Heap(Vec::new()),
            }
        }
    }

    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        if capacity == 0 {
            return Self::new();
        }
        if let Some(slab) = current_slab() {
            if size_of::<T>() == 0 {
                return Self {
                    inner: FrameVecInner::Arena {
                        ptr: NonNull::dangling(),
                        len: 0,
                        cap: usize::MAX,
                        _slab: slab,
                    },
                };
            }
            if let Ok(layout) = Layout::array::<T>(capacity)
                && let Some(raw) = slab.alloc_layout(layout)
            {
                return Self {
                    inner: FrameVecInner::Arena {
                        ptr: raw.cast::<T>(),
                        len: 0,
                        cap: capacity,
                        _slab: slab,
                    },
                };
            }
        }
        Self {
            inner: FrameVecInner::Heap(Vec::with_capacity(capacity)),
        }
    }

    pub fn push(&mut self, value: T) {
        match &mut self.inner {
            FrameVecInner::Heap(v) => v.push(value),
            FrameVecInner::Arena {
                ptr,
                len,
                cap,
                _slab: slab,
            } => {
                if *len == *cap {
                    let new_cap = if *cap == 0 { 4 } else { cap.saturating_mul(2) };
                    let layout = Layout::array::<T>(new_cap).expect("FrameVec capacity overflow");
                    let new_ptr = slab
                        .alloc_layout(layout)
                        .expect("arena allocation failed")
                        .cast::<T>();
                    if *len > 0 {
                        // SAFETY: Old `ptr` is valid for `*len` initialized elements and `new_ptr`
                        // is freshly allocated and non-overlapping.
                        unsafe {
                            std::ptr::copy_nonoverlapping(ptr.as_ptr(), new_ptr.as_ptr(), *len);
                        }
                    }
                    *ptr = new_ptr;
                    *cap = new_cap;
                }
                // SAFETY: `*len < *cap`, so `ptr.as_ptr().add(*len)` stays within the allocated array.
                let slot = unsafe { ptr.as_ptr().add(*len) };
                // SAFETY: `slot` points to an aligned, uninitialized element slot within capacity.
                unsafe {
                    slot.write(value);
                }
                *len += 1;
            }
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[must_use]
    pub fn len(&self) -> usize {
        match &self.inner {
            FrameVecInner::Heap(v) => v.len(),
            FrameVecInner::Arena { len, .. } => *len,
        }
    }

    pub fn clear(&mut self) {
        match &mut self.inner {
            FrameVecInner::Heap(v) => v.clear(),
            FrameVecInner::Arena { ptr, len, .. } => {
                let count = *len;
                *len = 0;
                if count > 0 {
                    let slice = std::ptr::slice_from_raw_parts_mut(ptr.as_ptr(), count);
                    // SAFETY: `slice` points to `count` initialized elements; `len` was reset to 0
                    // first for panic safety.
                    unsafe {
                        std::ptr::drop_in_place(slice);
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn is_arena_backed(&self) -> bool {
        matches!(self.inner, FrameVecInner::Arena { .. })
    }
}

impl<T> Default for FrameVec<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Deref for FrameVec<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        match &self.inner {
            FrameVecInner::Heap(v) => v.as_slice(),
            FrameVecInner::Arena { ptr, len, .. } => {
                // SAFETY: `ptr` is non-null, aligned, and initialized for `*len` items.
                unsafe { std::slice::from_raw_parts(ptr.as_ptr(), *len) }
            }
        }
    }
}

impl<T> DerefMut for FrameVec<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match &mut self.inner {
            FrameVecInner::Heap(v) => v.as_mut_slice(),
            FrameVecInner::Arena { ptr, len, .. } => {
                // SAFETY: Exclusive `&mut self` guarantees unique mutable access to `*len` items.
                unsafe { std::slice::from_raw_parts_mut(ptr.as_ptr(), *len) }
            }
        }
    }
}

impl<T> Drop for FrameVec<T> {
    fn drop(&mut self) {
        if matches!(self.inner, FrameVecInner::Arena { .. }) {
            self.clear();
        }
    }
}

impl<T> FromIterator<T> for FrameVec<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        let iter = iter.into_iter();
        let (low, _) = iter.size_hint();
        let mut out = Self::with_capacity(low);
        for item in iter {
            out.push(item);
        }
        out
    }
}

impl<T: Clone> Clone for FrameVec<T> {
    fn clone(&self) -> Self {
        let mut out = Self::with_capacity(self.len());
        for item in self.iter() {
            out.push(item.clone());
        }
        out
    }
}

impl<T: fmt::Debug> fmt::Debug for FrameVec<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.deref().fmt(f)
    }
}

/// Draining iterator for [`FrameVec<T>`].
#[doc(hidden)]
pub struct FrameVecIntoIter<T> {
    inner: FrameVec<T>,
    index: usize,
}

impl<T: fmt::Debug> fmt::Debug for FrameVecIntoIter<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameVecIntoIter")
            .field("remaining", &self.inner.len().saturating_sub(self.index))
            .finish()
    }
}

impl<T> Iterator for FrameVecIntoIter<T> {
    type Item = T;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.inner.inner {
            FrameVecInner::Heap(v) => {
                if self.index < v.len() {
                    // SAFETY: `self.index < v.len()` stays within the initialized buffer.
                    let elem_ptr = unsafe { v.as_ptr().add(self.index) };
                    // SAFETY: Element at `self.index` has not yet been moved out; `Drop` skips `[0..self.index]`.
                    let item = unsafe { std::ptr::read(elem_ptr) };
                    self.index += 1;
                    Some(item)
                } else {
                    None
                }
            }
            FrameVecInner::Arena { ptr, len, .. } => {
                if self.index < *len {
                    // SAFETY: `self.index < *len` stays within the initialized arena slice.
                    let elem_ptr = unsafe { ptr.as_ptr().add(self.index) };
                    // SAFETY: Element at `self.index` has not yet been moved out; `Drop` skips `[0..self.index]`.
                    let item = unsafe { std::ptr::read(elem_ptr) };
                    self.index += 1;
                    Some(item)
                } else {
                    None
                }
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.inner.len().saturating_sub(self.index);
        (rem, Some(rem))
    }
}

impl<T> Drop for FrameVecIntoIter<T> {
    fn drop(&mut self) {
        match &mut self.inner.inner {
            FrameVecInner::Heap(v) => {
                let len = v.len();
                // SAFETY: Setting len to 0 prevents `Vec::drop` from double-dropping elements
                // already yielded by `next()`.
                unsafe {
                    v.set_len(0);
                }
                if self.index < len {
                    // SAFETY: `self.index < len` stays within `v`'s allocation.
                    let tail_ptr = unsafe { v.as_mut_ptr().add(self.index) };
                    let tail = std::ptr::slice_from_raw_parts_mut(tail_ptr, len - self.index);
                    // SAFETY: Unconsumed elements `[self.index..len]` are still initialized and owned.
                    unsafe {
                        std::ptr::drop_in_place(tail);
                    }
                }
            }
            FrameVecInner::Arena { ptr, len, .. } => {
                let total = *len;
                *len = 0;
                if self.index < total {
                    // SAFETY: `self.index < total` stays within the arena allocation.
                    let tail_ptr = unsafe { ptr.as_ptr().add(self.index) };
                    let tail = std::ptr::slice_from_raw_parts_mut(tail_ptr, total - self.index);
                    // SAFETY: Only unconsumed tail elements `[self.index..total]` remain initialized.
                    unsafe {
                        std::ptr::drop_in_place(tail);
                    }
                }
            }
        }
    }
}

impl<T> IntoIterator for FrameVec<T> {
    type Item = T;
    type IntoIter = FrameVecIntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        FrameVecIntoIter {
            inner: self,
            index: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arena::FrameArenaPool;

    #[test]
    fn frame_vec_partial_into_iter_drops_remaining_cleanly_under_miri() {
        let mut pool = FrameArenaPool::new();
        let _guard = pool.enter_scope();
        let mut v = FrameVec::new();
        for i in 0..8 {
            v.push(format!("item-{i}"));
        }
        let mut iter = v.into_iter();
        assert_eq!(iter.next().as_deref(), Some("item-0"));
        assert_eq!(iter.next().as_deref(), Some("item-1"));
        drop(iter);
    }
}
