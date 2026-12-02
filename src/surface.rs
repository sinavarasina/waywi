pub mod builder;
pub mod collection;
pub(crate) mod spec;
pub mod types;

pub use builder::Surface;
pub use collection::Surfaces;
pub(crate) use spec::SurfaceSpec;
pub(crate) use types::RetainedSurfaceKey;
pub use types::{
    Anchor, BackgroundBlur, BufferRetention, ColorSpace, InputMode, IntoSurfaceKey,
    KeyboardInteractivity, Layer, PopupAnchor, PopupConstraintAdjustment, PopupGravity,
    PopupPositioner, SurfaceKey, SurfaceKind, WindowDecoration, WindowIcon,
};
