//! Neutral box paint styling primitives (`Fill`, `Border`, `CornerRadius`, `BoxShadow`,
//! `BoxStyle`, `StrokeStyle`, and `BlendMode`).

pub mod blend;
pub mod border;
pub mod box_style;
pub mod fill;
pub mod shadow;
pub mod stroke;

pub use self::blend::BlendMode;
pub use self::border::{Border, BorderSides, CornerRadius, Outline};
pub use self::box_style::{BoxDecorations, BoxStyle};
pub use self::fill::{Fill, GradientStop, LinearGradient, RadialGradient};
pub use self::shadow::{BoxShadow, BoxShadows};
pub use self::stroke::{Dash, LineCap, LineJoin, StrokeStyle};
pub use waywi_core::color::{Color, NormalizedPoint, Oklab};
pub use waywi_core::geometry::{Align, Justify};
