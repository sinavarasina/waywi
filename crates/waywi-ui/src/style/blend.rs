//! Porter-Duff alpha compositing modes for procedural [`Canvas`](crate::canvas::Canvas) drawing.

/// Porter-Duff compositing operator applied to subsequent [`Painter`](crate::canvas::Painter)
/// drawing operations.
///
/// The default mode is [`BlendMode::SourceOver`]. Mode changes are scoped by
/// [`Painter::save`](crate::canvas::Painter::save) and
/// [`Painter::restore`](crate::canvas::Painter::restore).
///
/// Non-default blend modes inside a [`Canvas`](crate::canvas::Canvas) execute within an isolated
/// transparent canvas layer before compositing onto the parent surface, so cutout operators such
/// as [`BlendMode::DestinationOut`] erase only within the canvas rather than punching through
/// underlying UI elements or the compositor background.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum BlendMode {
    /// Draws the source over the destination (standard alpha blending).
    #[default]
    SourceOver,
    /// Keeps the source only where the destination is opaque.
    SourceIn,
    /// Keeps the source only where the destination is transparent.
    SourceOut,
    /// Draws the source over the destination where the destination is opaque, preserving
    /// destination alpha.
    SourceAtop,
    /// Draws the source behind the existing destination pixels.
    DestinationOver,
    /// Keeps the destination only where the source is opaque.
    DestinationIn,
    /// Keeps the destination only where the source is transparent (cutout / eraser).
    DestinationOut,
    /// Draws the destination over the source where the source is opaque, preserving source alpha.
    DestinationAtop,
    /// Adds source and destination color and alpha values (clamped to `[0, 1]`).
    Lighter,
    /// Replaces destination pixels with source pixels, ignoring destination alpha.
    Copy,
    /// Keeps non-overlapping portions of source and destination.
    Xor,
}
