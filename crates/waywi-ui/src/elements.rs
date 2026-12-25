//! Unified UI element tree (`Element<M>`, `Container<M>`), open composition trait
//! [`IntoElement<M>`], and symmetric declarative constructors.

pub mod container;
pub mod element;
pub mod into_element;

use waywi_core::asset::ImageAsset;
use waywi_core::geometry::{Axis, Size, Track};
use waywi_core::shared_str::SharedStr;

use crate::canvas::{Canvas, Painter};
use crate::image::Image;
use crate::input::IntoElementKey;
use crate::sprite::{Sprite, SpriteSheet};
use crate::text::Text;

pub use self::container::{Container, column, row, stack};
pub use self::element::{Element, ElementKind};
pub use self::into_element::IntoElement;

/// Declarative shorthand for [`Container::new()`].
#[inline]
pub fn container<M: 'static>() -> Container<M> {
    Container::new()
}

/// Declarative shorthand for [`Container::wrap`].
#[inline]
pub fn wrap<M: 'static>(axis: Axis) -> Container<M> {
    Container::wrap(axis)
}

/// Declarative shorthand for [`Container::grid`].
#[inline]
pub fn grid<M: 'static>(columns: impl IntoIterator<Item = Track>) -> Container<M> {
    Container::grid(columns)
}

/// Declarative shorthand for [`Text::new`].
#[inline]
pub fn text<M: 'static>(content: impl Into<SharedStr>) -> Text<M> {
    Text::new(content)
}

/// Declarative shorthand for [`Image::new`].
#[inline]
pub fn image<M: 'static>(asset: impl Into<ImageAsset>) -> Image<M> {
    Image::new(asset)
}

/// Declarative shorthand for [`Sprite::new`].
#[inline]
pub fn sprite<M: 'static>(sheet: impl Into<SpriteSheet>) -> Sprite<M> {
    Sprite::new(sheet)
}

/// Declarative shorthand for [`Canvas::new`].
#[inline]
pub fn canvas<M: 'static, F>(size: impl Into<Size>, draw: F) -> Canvas<M>
where
    F: Fn(&mut Painter<'_>) + 'static,
{
    Canvas::new(size, draw)
}

/// Declarative shorthand for [`Element::memo`].
#[inline]
pub fn memo<M, K, D, E, F>(key: K, dep: &D, build: F) -> Element<M>
where
    M: 'static,
    K: IntoElementKey,
    D: PartialEq + Clone + 'static,
    E: IntoElement<M>,
    F: FnOnce(&D) -> E,
{
    Element::memo(key, dep, build)
}
