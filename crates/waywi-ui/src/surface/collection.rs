use std::ops::Deref;

use waywi_core::arena::{FrameSharedFn, FrameVec, FrameVecIntoIter};

use super::builder::{LayerSurface, LockSurface, PopupSurface, Surface, WindowSurface};

/// Collection of declared surfaces returned by `view(state)`.
#[must_use]
#[derive(Clone)]
pub struct Surfaces<M = ()> {
    pub(crate) items: FrameVec<Surface<M>>,
}

impl<M> std::fmt::Debug for Surfaces<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Surfaces")
            .field("len", &self.items.len())
            .finish()
    }
}

impl<M: 'static> Default for Surfaces<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: 'static> Surfaces<M> {
    pub fn new() -> Self {
        Self {
            items: FrameVec::new(),
        }
    }

    /// Empty surface collection.
    pub fn none() -> Self {
        Self::new()
    }

    /// Creates a collection containing a single surface expression.
    pub fn one(surface: impl Into<Surface<M>>) -> Self {
        let mut s = Self::new();
        s.items.push(surface.into());
        s
    }

    /// Expression-oriented builder appending `surface`.
    pub fn surface(mut self, surface: impl Into<Surface<M>>) -> Self {
        self.items.push(surface.into());
        self
    }

    /// Expression-oriented builder appending `surface` only when `Some`.
    pub fn maybe_surface(mut self, surface: Option<impl Into<Surface<M>>>) -> Self {
        if let Some(s) = surface {
            self.items.push(s.into());
        }
        self
    }

    /// Lazily constructs and appends a surface only when `condition` is `true`.
    pub fn surface_if<S>(mut self, condition: bool, build: impl FnOnce() -> S) -> Self
    where
        S: Into<Surface<M>>,
    {
        if condition {
            self.items.push(build().into());
        }
        self
    }

    /// Conditionally transforms `self` inline without `let mut`.
    #[inline]
    pub fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if condition { f(self) } else { self }
    }

    /// Transforms `self` with the unwrapped `Option<T>` value when `Some`.
    #[inline]
    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        if let Some(value) = option {
            f(self, value)
        } else {
            self
        }
    }

    /// Applies an arbitrary modifier closure inline.
    #[inline]
    pub fn apply(self, f: impl FnOnce(Self) -> Self) -> Self {
        f(self)
    }

    pub fn push(&mut self, surface: impl Into<Surface<M>>) {
        self.items.push(surface.into());
    }

    pub fn extend<I, S>(&mut self, surfaces: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<Surface<M>>,
    {
        for s in surfaces {
            self.items.push(s.into());
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Maps all contained surfaces into parent message type `N`.
    pub fn map<N: 'static, F>(self, f: F) -> Surfaces<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        let mut out = FrameVec::with_capacity(self.items.len());
        for s in self.items {
            out.push(s.map_with(&mapper));
        }
        Surfaces { items: out }
    }
}

impl<M: 'static> From<Surface<M>> for Surfaces<M> {
    #[inline]
    fn from(surface: Surface<M>) -> Self {
        Self::one(surface)
    }
}

impl<M: 'static> From<LayerSurface<M>> for Surfaces<M> {
    #[inline]
    fn from(surface: LayerSurface<M>) -> Self {
        Self::one(surface)
    }
}

impl<M: 'static> From<WindowSurface<M>> for Surfaces<M> {
    #[inline]
    fn from(surface: WindowSurface<M>) -> Self {
        Self::one(surface)
    }
}

impl<M: 'static> From<PopupSurface<M>> for Surfaces<M> {
    #[inline]
    fn from(surface: PopupSurface<M>) -> Self {
        Self::one(surface)
    }
}

impl<M: 'static> From<LockSurface<M>> for Surfaces<M> {
    #[inline]
    fn from(surface: LockSurface<M>) -> Self {
        Self::one(surface)
    }
}

impl<M: 'static> Deref for Surfaces<M> {
    type Target = [Surface<M>];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl<M: 'static, S: Into<Surface<M>>> FromIterator<S> for Surfaces<M> {
    fn from_iter<T: IntoIterator<Item = S>>(iter: T) -> Self {
        Self {
            items: iter.into_iter().map(Into::into).collect(),
        }
    }
}

impl<M: 'static> IntoIterator for Surfaces<M> {
    type Item = Surface<M>;
    type IntoIter = FrameVecIntoIter<Surface<M>>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}
