//! Neutral text element descriptors (`Font`, `TextSpan`, `Text<M>`).

pub mod element;
pub mod font;

pub use self::element::Text;
pub use self::font::{
    Font, FontStyle, FontWeight, TextAlign, TextBoundsMode, TextOverflow, TextShadow, TextSpan,
};
pub use waywi_core::shared_str::SharedStr;
