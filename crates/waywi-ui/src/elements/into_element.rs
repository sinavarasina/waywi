//! Open declarative composition trait [`IntoElement<M>`].
//!
//! Applications can implement [`IntoElement<M>`] for their own view-component structs so custom
//! components plug directly into `.child()`, `.maybe_child()`, `.child_if()`, `.children()`, and
//! `Element::memo()` while keeping the toolkit completely unopinionated.

use crate::canvas::Canvas;
use crate::image::Image;
use crate::sprite::Sprite;
use crate::text::Text;

use super::container::Container;
use super::element::Element;

/// Conversion into a declarative [`Element<M>`] tree node.
pub trait IntoElement<M: 'static> {
    /// Converts `self` into an [`Element<M>`].
    fn into_element(self) -> Element<M>;
}

impl<M: 'static> IntoElement<M> for Element<M> {
    #[inline]
    fn into_element(self) -> Element<M> {
        self
    }
}

impl<M: 'static> IntoElement<M> for Container<M> {
    #[inline]
    fn into_element(self) -> Element<M> {
        Element::from(self)
    }
}

impl<M: 'static> IntoElement<M> for Text<M> {
    #[inline]
    fn into_element(self) -> Element<M> {
        Element::from(self)
    }
}

impl<M: 'static> IntoElement<M> for Image<M> {
    #[inline]
    fn into_element(self) -> Element<M> {
        Element::from(self)
    }
}

impl<M: 'static> IntoElement<M> for Sprite<M> {
    #[inline]
    fn into_element(self) -> Element<M> {
        Element::from(self)
    }
}

impl<M: 'static> IntoElement<M> for Canvas<M> {
    #[inline]
    fn into_element(self) -> Element<M> {
        Element::from(self)
    }
}
