use std::any::TypeId;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use waywi_core::arena::FrameSharedFn;
use waywi_core::geometry::Size;

use crate::input::{CommonProps, ElementProps, SealedElement};

use super::painter::Painter;

/// Shared, lifetime-safe handle invoking a [`Canvas`] draw closure (zero `unsafe`).
#[derive(Clone)]
pub struct CanvasDrawHandle {
    func: Rc<dyn Fn(&mut Painter<'_>)>,
}

const _: () = {
    assert!(std::mem::size_of::<CanvasDrawHandle>() == 16);
};

impl CanvasDrawHandle {
    /// Invokes the user's procedural drawing callback against `painter`.
    #[inline]
    pub fn draw(&self, painter: &mut Painter<'_>) {
        (self.func)(painter);
    }
}

impl PartialEq for CanvasDrawHandle {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.func, &other.func)
    }
}

impl std::fmt::Debug for CanvasDrawHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CanvasDrawHandle")
    }
}

/// Procedural drawing boundary isolating imperative 2D commands from `view`.
#[must_use]
#[derive(Clone)]
pub struct Canvas<M = ()> {
    pub(crate) common: CommonProps<M>,
    pub(crate) cache_key: Option<u64>,
    pub(crate) draw: CanvasDrawHandle,
}

impl<M> std::fmt::Debug for Canvas<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Canvas")
            .field("cache_key", &self.cache_key)
            .finish_non_exhaustive()
    }
}

impl<M: 'static> Canvas<M> {
    /// Creates an uncached procedural `Canvas` element with explicit `size` and draw closure.
    ///
    /// Use [`Self::cache_key`] for static or dependency-keyed drawings whose rasterized pixmap /
    /// vector commands should be cached across frames.
    pub fn new<F>(size: impl Into<Size>, draw: F) -> Self
    where
        F: Fn(&mut Painter<'_>) + 'static,
    {
        let mut common = CommonProps::default();
        common.layout.size = size.into();
        Self {
            common,
            cache_key: None,
            draw: CanvasDrawHandle {
                func: Rc::new(draw),
            },
        }
    }

    /// Associates a content cache key with this `Canvas` so unchanged frames skip re-running the
    /// draw closure and reuse the cached pixmap or recorded vector command list.
    pub fn cache_key<K: Hash + 'static>(mut self, key: K) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        TypeId::of::<K>().hash(&mut hasher);
        key.hash(&mut hasher);
        self.cache_key = Some(hasher.finish());
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> Canvas<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Canvas<N> {
        Canvas {
            common: self.common.map_with(mapper),
            cache_key: self.cache_key,
            draw: self.draw,
        }
    }
}

impl<M> SealedElement<M> for Canvas<M> {
    #[inline]
    fn common_props_mut(&mut self) -> &mut CommonProps<M> {
        &mut self.common
    }
}

impl<M: 'static> ElementProps<M> for Canvas<M> {}
