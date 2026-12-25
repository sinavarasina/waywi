//! Resolved compositor surface configuration derived from declarative [`Surface`](super::Surface).

use waywi_core::color::Color;
use waywi_core::display::OutputId;
use waywi_core::geometry::{Edges, LogicalSize};
use waywi_core::memory::BufferRetention;
use waywi_core::shared_str::SharedStr;

use crate::input::{AccessibleProps, CursorShape, ImeConfig, PointerConstraintMode};

use super::types::{
    Anchor, BackgroundBlur, ColorSpace, InputMode, KeyboardInteractivity, Layer, PopupSpec,
    SurfaceKind, WindowDecoration, WindowIcon,
};

/// Desired compositor surface configuration derived from `Surface<M>`.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceSpec {
    pub kind: SurfaceKind,
    pub output_id: Option<OutputId>,
    pub layer: Layer,
    pub anchor: Anchor,
    pub margin: Edges,
    pub logical_size: LogicalSize,
    pub exclusive_zone: i32,
    pub keyboard_interactivity: KeyboardInteractivity,
    pub input_mode: InputMode,
    pub buffer_retention: BufferRetention,
    pub popup: Option<PopupSpec>,
    pub background: Color,
    pub title: SharedStr,
    pub namespace: SharedStr,
    pub cursor: CursorShape,
    pub decoration: WindowDecoration,
    pub background_blur: BackgroundBlur,
    pub window_icon: Option<WindowIcon>,
    pub color_space: ColorSpace,
    pub inhibit_idle: bool,
    pub pointer_constraint: PointerConstraintMode,
    pub accepts_dnd: bool,
    pub dnd_mime_types: Vec<String>,
    pub a11y: AccessibleProps,
    pub ime: ImeConfig,
}
