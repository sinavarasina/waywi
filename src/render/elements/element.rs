use crate::arena::FrameSharedFn;
use crate::image::Image;
use crate::input::{CommonProps, ElementKey, IntoElementKey};
use crate::render::canvas::Canvas;
use crate::render::elements::container::Container;
use crate::render::memo::begin_memo_check;
use crate::sprite::Sprite;
use crate::text::Text;

/// Unified element tree node (6 compact variants: 4 leaf types + `Container` + `MemoHit`).
#[must_use]
#[derive(Clone)]
pub struct Element<M = ()> {
    pub(crate) kind: ElementKind<M>,
}

#[derive(Clone)]
pub(crate) enum ElementKind<M> {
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

impl<M: 'static> Element<M> {
    /// Keyed subtree memoization boundary.
    ///
    /// When `dep` equals the previous frame's value for `key`, `build` is not executed and the
    /// reconciler skips diffing this subtree in $O(1)$.
    pub fn memo<K, D, F>(key: K, dep: &D, build: F) -> Self
    where
        K: IntoElementKey,
        D: PartialEq + Clone + 'static,
        F: FnOnce(&D) -> Element<M>,
    {
        let el_key = key.into_element_key();
        if let Some(_build_guard) = begin_memo_check(el_key, dep) {
            let mut built = build(dep);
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
