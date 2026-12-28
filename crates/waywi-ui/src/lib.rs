//! Headless UI engine for `waywi`:
//! - Neutral box, text, image, sprite, and canvas elements with declarative combinators
//! - Role-typed Wayland surface builders (`LayerSurface`, `WindowSurface`, `PopupSurface`,
//!   `LockSurface`) sharing [`SurfaceProps`](surface::SurfaceProps)
//! - Pure-mechanism animations (`Easing`, `Lerp`, `Spring`, `Tween`, `Keyframes`, `Motion`,
//!   `Animated`, `TransitionSpec`)
//! - Headless input controllers (`TextInputState`, `ScrollState`, `SliderState`,
//!   `ListSelectionState`)
//! - Safe-Rust Struct-of-Arrays flat generational [`NodeArena`](reconcile::NodeArena) and
//!   three-pass retained reconciler
//! - Backend-decoupling traits [`CanvasSink`](traits::CanvasSink),
//!   [`TextMeasurer`](traits::TextMeasurer), and [`AssetMetadata`](traits::AssetMetadata)

pub mod animation;
pub mod canvas;
pub mod elements;
pub mod image;
pub mod input;
pub mod memo;
pub mod reconcile;
pub mod sprite;
pub mod style;
pub mod surface;
pub mod text;
pub mod traits;

// Compile-time structural size assertions for hot arena and element types.
const _: () = {
    use std::mem::size_of;
    assert!(size_of::<reconcile::TreeSlot>() <= 64);
    assert!(size_of::<input::NodeId>() == 8);
    assert!(size_of::<Option<input::NodeId>>() == 8);
    assert!(size_of::<reconcile::RetainedVisual>() <= 128);
    assert!(size_of::<Option<reconcile::RetainedVisual>>() <= 128);
    assert!(size_of::<style::BoxStyle>() <= 128);
    assert!(size_of::<canvas::CanvasDrawHandle>() == 16);
    assert!(size_of::<input::CommonProps<()>>() <= 256);
    assert!(size_of::<elements::Element<()>>() <= 400);
};
