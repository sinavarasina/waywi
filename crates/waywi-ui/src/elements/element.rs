use waywi_core::arena::FrameSharedFn;

use crate::canvas::Canvas;
use crate::image::Image;
use crate::input::{CommonProps, ElementKey, IntoElementKey};
use crate::memo::begin_memo_check;
use crate::sprite::Sprite;
use crate::text::Text;

use super::container::Container;
use super::into_element::IntoElement;

/// Unified element tree node (6 compact variants: 4 leaf types + `Container` + `MemoHit`).
#[must_use]
#[derive(Clone)]
pub struct Element<M = ()> {
    pub(crate) kind: ElementKind<M>,
}

impl<M> std::fmt::Debug for Element<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            ElementKind::Text(t) => f.debug_tuple("Element::Text").field(t).finish(),
            ElementKind::Image(i) => f.debug_tuple("Element::Image").field(i).finish(),
            ElementKind::Sprite(_) => f.write_str("Element::Sprite(..)"),
            ElementKind::Canvas(c) => f.debug_tuple("Element::Canvas").field(c).finish(),
            ElementKind::Container(_) => f.write_str("Element::Container(..)"),
            ElementKind::MemoHit { key } => f
                .debug_struct("Element::MemoHit")
                .field("key", key)
                .finish(),
        }
    }
}

#[doc(hidden)]
#[derive(Clone)]
pub enum ElementKind<M> {
    Text(Text<M>),
    Image(Image<M>),
    Sprite(Sprite<M>),
    Canvas(Canvas<M>),
    Container(Container<M>),
    /// $O(1)$ memoization hit emitted by `Element::memo`; skips subtree evaluation and diffing.
    MemoHit {
        key: ElementKey,
    },
}

impl<M> std::fmt::Debug for ElementKind<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Text(t) => f.debug_tuple("Text").field(t).finish(),
            Self::Image(i) => f.debug_tuple("Image").field(i).finish(),
            Self::Sprite(_) => f.write_str("Sprite(..)"),
            Self::Canvas(c) => f.debug_tuple("Canvas").field(c).finish(),
            Self::Container(c) => f.debug_tuple("Container").field(c).finish(),
            Self::MemoHit { key } => f.debug_struct("MemoHit").field("key", key).finish(),
        }
    }
}

impl<M: 'static> Element<M> {
    /// Keyed subtree memoization boundary.
    ///
    /// When `dep` equals the previous frame's value for `key`, `build` is not executed and the
    /// reconciler skips diffing this subtree in $O(1)$.
    pub fn memo<K, D, E, F>(key: K, dep: &D, build: F) -> Self
    where
        K: IntoElementKey,
        D: PartialEq + Clone + 'static,
        E: IntoElement<M>,
        F: FnOnce(&D) -> E,
    {
        let el_key = key.into_element_key();
        if let Some(_build_guard) = begin_memo_check(el_key, dep) {
            let mut built = build(dep).into_element();
            if let Some(common) = built.common_mut() {
                common.key = Some(el_key);
            }
            built
        } else {
            Self {
                kind: ElementKind::MemoHit { key: el_key },
            }
        }
    }

    /// Conditionally transforms `self` inline inside a declarative expression.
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

    /// Maps emitted messages into a parent message type `N`.
    pub fn map<N: 'static, F>(self, f: F) -> Element<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Element<N> {
        let kind = match self.kind {
            ElementKind::Text(t) => ElementKind::Text(t.map_with(mapper)),
            ElementKind::Image(img) => ElementKind::Image(img.map_with(mapper)),
            ElementKind::Sprite(sp) => ElementKind::Sprite(sp.map_with(mapper)),
            ElementKind::Canvas(c) => ElementKind::Canvas(c.map_with(mapper)),
            ElementKind::Container(c) => ElementKind::Container(c.map_with(mapper)),
            ElementKind::MemoHit { key } => ElementKind::MemoHit { key },
        };
        Element { kind }
    }

    #[inline]
    pub(crate) fn kind_tag(&self) -> u8 {
        match &self.kind {
            ElementKind::Text(_) => 1,
            ElementKind::Image(_) => 2,
            ElementKind::Sprite(_) => 3,
            ElementKind::Canvas(_) => 4,
            ElementKind::Container(_) => 5,
            ElementKind::MemoHit { .. } => 6,
        }
    }

    pub(crate) fn common(&self) -> Option<&CommonProps<M>> {
        match &self.kind {
            ElementKind::Text(t) => Some(&t.common),
            ElementKind::Image(i) => Some(&i.common),
            ElementKind::Sprite(s) => Some(&s.common),
            ElementKind::Canvas(c) => Some(&c.common),
            ElementKind::Container(c) => Some(&c.common),
            ElementKind::MemoHit { .. } => None,
        }
    }

    pub(crate) fn common_mut(&mut self) -> Option<&mut CommonProps<M>> {
        match &mut self.kind {
            ElementKind::Text(t) => Some(&mut t.common),
            ElementKind::Image(i) => Some(&mut i.common),
            ElementKind::Sprite(s) => Some(&mut s.common),
            ElementKind::Canvas(c) => Some(&mut c.common),
            ElementKind::Container(c) => Some(&mut c.common),
            ElementKind::MemoHit { .. } => None,
        }
    }
}

impl<M: 'static> From<Text<M>> for Element<M> {
    fn from(value: Text<M>) -> Self {
        Self {
            kind: ElementKind::Text(value),
        }
    }
}

impl<M: 'static> From<Image<M>> for Element<M> {
    fn from(value: Image<M>) -> Self {
        Self {
            kind: ElementKind::Image(value),
        }
    }
}

impl<M: 'static> From<Sprite<M>> for Element<M> {
    fn from(value: Sprite<M>) -> Self {
        Self {
            kind: ElementKind::Sprite(value),
        }
    }
}

impl<M: 'static> From<Canvas<M>> for Element<M> {
    fn from(value: Canvas<M>) -> Self {
        Self {
            kind: ElementKind::Canvas(value),
        }
    }
}

impl<M: 'static> From<Container<M>> for Element<M> {
    fn from(value: Container<M>) -> Self {
        Self {
            kind: ElementKind::Container(value),
        }
    }
}
