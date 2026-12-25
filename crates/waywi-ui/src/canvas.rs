//! Backend-agnostic procedural 2D canvas primitives (`PathBuilder`, `Painter`, `Canvas<M>`).

pub mod element;
pub mod painter;
pub mod path;

pub use self::element::{Canvas, CanvasDrawHandle};
pub use self::painter::Painter;
pub use self::path::{PathBuilder, PathOp};
