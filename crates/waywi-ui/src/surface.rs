//! Declarative Wayland surface builders with compile-time role safety (`LayerSurface`,
//! `WindowSurface`, `PopupSurface`, `LockSurface`), shared [`SurfaceProps`], and
//! expression-oriented [`Surfaces`] collections.

pub mod builder;
pub mod collection;
pub mod spec;
pub mod types;

pub use self::builder::{
    LayerSurface, LockSurface, PopupSurface, SealedSurface, Surface, SurfaceCold, SurfaceProps,
    WindowSurface,
};
pub use self::collection::Surfaces;
pub use self::spec::SurfaceSpec;
pub use self::types::{
    Anchor, BackgroundBlur, BufferRetention, ColorSpace, InputMode, IntoSurfaceKey,
    KeyboardInteractivity, Layer, PopupAnchor, PopupConstraintAdjustment, PopupGravity,
    PopupPositioner, PopupSpec, RetainedSurfaceKey, SurfaceKey, SurfaceKind, WindowDecoration,
    WindowIcon,
};
