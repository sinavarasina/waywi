//! Resolved compositor surface configuration derived from declarative [`Surface`](super::Surface).

use crate::display::OutputId;
use crate::geometry::{Edges, LogicalSize};
use crate::input::{AccessibleProps, CursorShape, ImeConfig, PointerConstraintMode};
use crate::memory::BufferRetention;
use crate::render::Color;
use crate::text::SharedStr;

use super::types::{
    Anchor, BackgroundBlur, ColorSpace, InputMode, KeyboardInteractivity, Layer, PopupSpec,
    SurfaceKind, WindowDecoration, WindowIcon,
};

/// Desired compositor surface configuration derived from `Surface<M>`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SurfaceSpec {
    pub(crate) kind: SurfaceKind,
    pub(crate) output_id: Option<OutputId>,
    pub(crate) layer: Layer,
    pub(crate) anchor: Anchor,
    pub(crate) margin: Edges,
    pub(crate) logical_size: LogicalSize,
    pub(crate) exclusive_zone: i32,
    pub(crate) keyboard_interactivity: KeyboardInteractivity,
    pub(crate) input_mode: InputMode,
    pub(crate) buffer_retention: BufferRetention,
    pub(crate) popup: Option<PopupSpec>,
    pub(crate) background: Color,
    pub(crate) title: SharedStr,
    pub(crate) namespace: SharedStr,
    pub(crate) cursor: CursorShape,
    pub(crate) decoration: WindowDecoration,
    pub(crate) background_blur: BackgroundBlur,
    pub(crate) window_icon: Option<WindowIcon>,
    pub(crate) color_space: ColorSpace,
    pub(crate) inhibit_idle: bool,
    pub(crate) pointer_constraint: PointerConstraintMode,
    pub(crate) accepts_dnd: bool,
    pub(crate) dnd_mime_types: Vec<String>,
    pub(crate) a11y: AccessibleProps,
    pub(crate) ime: ImeConfig,
}
