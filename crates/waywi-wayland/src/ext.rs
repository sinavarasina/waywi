//! Cross-compositor Wayland desktop extension data types:
//! - `ext_session_lock_v1` (`session-lock`)
//! - `ext_image_copy_capture_v1` / `zwlr_screencopy_manager_v1` (`screencopy`)
//! - `zwlr_foreign_toplevel_management_v1` / `ext_foreign_toplevel_list_v1` (`foreign-toplevel`)
//! - `ext_workspace_v1` (`ext-workspace`)
//! - `zwlr_gamma_control_manager_v1` (`gamma-control`)
//! - `zwlr_output_power_management_v1` (`output-power`)
//! - `zwp_input_method_v2` (`input-method`)

#[cfg(feature = "screencopy")]
use std::time::Duration;

#[cfg(any(feature = "foreign-toplevel", feature = "ext-workspace"))]
use bitflags::bitflags;

#[cfg(feature = "screencopy")]
use waywi_core::asset::RawPixelFormat;
#[cfg(feature = "screencopy")]
pub use waywi_core::capture::{
    CaptureAlpha, CaptureFrameMeta, CaptureOutputMode, CaptureTransport, CaptureTransportPreference,
};
#[cfg(feature = "screencopy")]
use waywi_core::color::Color;
#[cfg(feature = "screencopy")]
use waywi_core::display::Output;
#[cfg(any(
    feature = "foreign-toplevel",
    feature = "ext-workspace",
    feature = "output-power"
))]
use waywi_core::display::OutputId;
#[cfg(feature = "gamma-control")]
use waywi_core::error::{Error as WaywiError, Result};
#[cfg(feature = "screencopy")]
use waywi_core::geometry::Bounds;
#[cfg(feature = "input-method")]
use waywi_ui::input::{ImeContentHint, ImeContentPurpose};

/// Lifecycle events emitted by the Wayland `ext_session_lock_v1` session lock protocol.
#[cfg(feature = "session-lock")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionLockEvent {
    /// The compositor has locked all outputs and is displaying WayWi's lock surfaces.
    Locked,
    /// The compositor rejected or terminated the lock session (e.g., another client already holds
    /// the lock). Applications should remove their lock surfaces or exit.
    Finished,
}

/// Power management (DPMS) mode for a Wayland output via `zwlr_output_power_management_v1`.
#[cfg(feature = "output-power")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputPowerMode {
    /// Output is powered off (DPMS standby/off).
    Off,
    /// Output is powered on and active.
    On,
}

/// Lifecycle and state events emitted by `zwlr_output_power_management_v1`.
#[cfg(feature = "output-power")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputPowerEvent {
    /// The compositor reported or applied a power mode transition for `output`.
    ModeChanged {
        output: OutputId,
        mode: OutputPowerMode,
    },
    /// Power management failed or became invalid for `output` (for example after hotplug removal
    /// or unsupported hardware mode).
    Failed { output: OutputId },
}

/// Target area requested for screen capture (`screencopy`).
#[cfg(feature = "screencopy")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum ScreencopyTarget {
    /// Capture an entire Wayland output.
    Output(Output),
    /// Capture a logical sub-region of a Wayland output.
    Region { output: Output, bounds: Bounds },
    /// Capture a single foreign toplevel window.
    #[cfg(feature = "foreign-toplevel")]
    Toplevel(ForeignToplevelId),
    /// Capture a single foreign toplevel window by its compositor-assigned
    /// `ext_foreign_toplevel_list_v1` unique identifier string.
    #[cfg(feature = "foreign-toplevel")]
    ToplevelIdentifier(String),
}

/// Options controlling a one-shot Wayland screen capture.
#[cfg(feature = "screencopy")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ScreencopyOptions {
    /// Composite the hardware/software pointer cursor onto the captured frame.
    pub overlay_cursor: bool,
    /// Optional aspect-preserving maximum `(width, height)` bounding box for downscaling.
    pub max_size: Option<(u32, u32)>,
}

#[cfg(feature = "screencopy")]
impl ScreencopyOptions {
    /// Creates default capture options (cursor omitted, native capture resolution).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            overlay_cursor: false,
            max_size: None,
        }
    }

    /// Controls whether the compositor paints the cursor onto the captured frame.
    #[must_use]
    pub const fn overlay_cursor(mut self, enabled: bool) -> Self {
        self.overlay_cursor = enabled;
        self
    }

    /// Sets an optional aspect-preserving maximum `(width, height)` bounding box for downscaling.
    #[must_use]
    pub const fn max_size(mut self, max_width: u32, max_height: u32) -> Self {
        self.max_size = if max_width > 0 && max_height > 0 {
            Some((max_width, max_height))
        } else {
            None
        };
        self
    }
}

/// Configuration for a persistent damage-tracked screen capture stream (`Screencopy::stream`).
#[cfg(feature = "screencopy")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CaptureStreamConfig {
    /// Composite the pointer cursor onto captured frames.
    pub overlay_cursor: bool,
    /// Deliver frames as a reusable live `ImageAsset` or as decoded CPU pixel buffers.
    pub output_mode: CaptureOutputMode,
    /// Preferred capture buffer transport (`Auto` prefers zero-copy DMA-BUF with SHM fallback).
    pub transport: CaptureTransportPreference,
    /// Optional aspect-preserving maximum `(width, height)` bounding box for GPU/CPU downscaling.
    pub max_size: Option<(u32, u32)>,
    /// Optional minimum interval between capture submissions (`None` = compositor damage-driven).
    pub min_frame_interval: Option<Duration>,
}

#[cfg(feature = "screencopy")]
impl CaptureStreamConfig {
    /// Creates a default persistent capture stream configuration (`LiveImage`, `Auto` transport,
    /// compositor damage-driven with no polling timer).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            overlay_cursor: false,
            output_mode: CaptureOutputMode::LiveImage,
            transport: CaptureTransportPreference::Auto,
            max_size: None,
            min_frame_interval: None,
        }
    }

    /// Controls whether the compositor paints the pointer cursor onto captured frames.
    #[must_use]
    pub const fn overlay_cursor(mut self, enabled: bool) -> Self {
        self.overlay_cursor = enabled;
        self
    }

    /// Selects whether captured frames update a reusable live `ImageAsset` or emit CPU pixels.
    #[must_use]
    pub const fn output_mode(mut self, mode: CaptureOutputMode) -> Self {
        self.output_mode = mode;
        self
    }

    /// Selects the buffer transport preference (`Auto`, `DmabufOnly`, or `ShmOnly`).
    #[must_use]
    pub const fn transport(mut self, transport: CaptureTransportPreference) -> Self {
        self.transport = transport;
        self
    }

    /// Sets an optional aspect-preserving maximum `(width, height)` bounding box for downscaling.
    #[must_use]
    pub const fn max_size(mut self, max_width: u32, max_height: u32) -> Self {
        self.max_size = if max_width > 0 && max_height > 0 {
            Some((max_width, max_height))
        } else {
            None
        };
        self
    }

    /// Sets an optional minimum interval between consecutive frame captures.
    #[must_use]
    pub const fn min_frame_interval(mut self, interval: Duration) -> Self {
        self.min_frame_interval = if interval.is_zero() {
            None
        } else {
            Some(interval)
        };
        self
    }
}

/// Decoded RGBA8 screen capture frame returned asynchronously by Wayland screencopy.
///
/// Pixels are normalized to top-to-bottom RGBA8 (`4` bytes per pixel, `stride == width * 4`)
/// regardless of compositor SHM format (`Xrgb8888`, `Argb8888`, `Xbgr8888`, `Abgr8888`) or
/// output transform. Inspect [`Self::alpha`] (or [`Self::raw_pixel_format`]) when uploading raw
/// pixels so premultiplied alpha is never multiplied twice.
#[cfg(feature = "screencopy")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreencopyFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub alpha: CaptureAlpha,
    pub rgba: Vec<u8>,
}

#[cfg(feature = "screencopy")]
impl ScreencopyFrame {
    /// Constructs a [`ScreencopyFrame`] from top-to-bottom packed RGBA8 bytes (`stride = width * 4`).
    #[must_use]
    pub fn from_rgba(width: u32, height: u32, alpha: CaptureAlpha, rgba: Vec<u8>) -> Self {
        Self {
            width,
            height,
            stride: width.saturating_mul(4),
            alpha,
            rgba,
        }
    }

    /// Returns the [`RawPixelFormat`] matching this frame's alpha encoding.
    #[inline]
    #[must_use]
    pub const fn raw_pixel_format(&self) -> RawPixelFormat {
        self.alpha.to_raw_pixel_format()
    }

    /// Converts this frame's pixel bytes into straight (unpremultiplied) RGBA8.
    #[must_use]
    pub fn to_straight_rgba(&self) -> Vec<u8> {
        if matches!(self.alpha, CaptureAlpha::Straight | CaptureAlpha::Opaque) {
            return self.rgba.clone();
        }
        let mut out = self.rgba.clone();
        for px in out.as_chunks_mut::<4>().0 {
            let a = px[3];
            if a > 0 && a < 255 {
                let aa = u16::from(a);
                px[0] = ((u16::from(px[0]) * 255 + aa / 2) / aa).min(255) as u8;
                px[1] = ((u16::from(px[1]) * 255 + aa / 2) / aa).min(255) as u8;
                px[2] = ((u16::from(px[2]) * 255 + aa / 2) / aa).min(255) as u8;
            } else if a == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            }
        }
        out
    }

    /// Returns `[r, g, b, a]` at pixel coordinate `(x, y)`, or `None` if out of bounds.
    #[must_use]
    pub fn pixel_rgba(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let off = (y as usize)
            .checked_mul(self.stride as usize)?
            .checked_add((x as usize).checked_mul(4)?)?;
        let slice = self.rgba.get(off..off + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }

    /// Returns a [`Color`] at pixel coordinate `(x, y)`, or `None` if out of bounds.
    #[must_use]
    pub fn pixel_color(&self, x: u32, y: u32) -> Option<Color> {
        let [r, g, b, a] = self.pixel_rgba(x, y)?;
        Some(Color::rgba(r, g, b, a))
    }

    /// Borrows the raw top-to-bottom RGBA8 pixel slice.
    #[must_use]
    pub fn as_rgba_bytes(&self) -> &[u8] {
        &self.rgba
    }
}

/// Stable runtime handle ID identifying a foreign toplevel window.
#[cfg(feature = "foreign-toplevel")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ForeignToplevelId(pub u64);

#[cfg(feature = "foreign-toplevel")]
bitflags! {
    /// State flags reported for a foreign toplevel window (`zwlr_foreign_toplevel_management_v1`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct ForeignToplevelState: u8 {
        const ACTIVATED  = 1 << 0;
        const MAXIMIZED  = 1 << 1;
        const MINIMIZED  = 1 << 2;
        const FULLSCREEN = 1 << 3;
    }
}

/// Snapshot metadata for a single foreign toplevel window.
#[cfg(feature = "foreign-toplevel")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignToplevelInfo {
    pub id: ForeignToplevelId,
    /// Compositor-provided unique string identifier (`ext_foreign_toplevel_list_v1`, when present).
    pub identifier: Option<String>,
    pub title: String,
    pub app_id: String,
    pub state: ForeignToplevelState,
    pub outputs: Vec<OutputId>,
    pub parent: Option<ForeignToplevelId>,
    /// `true` when this handle supports control actions (`activate`, `close`, `minimize`, etc.).
    pub can_control: bool,
}

/// Atomic snapshot of all foreign toplevel windows reported by the compositor.
#[cfg(feature = "foreign-toplevel")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForeignToplevelSnapshot {
    pub toplevels: Vec<ForeignToplevelInfo>,
    /// `true` when the compositor backs this list with `zwlr_foreign_toplevel_management_v1`.
    pub can_control: bool,
}

/// Stable runtime handle ID identifying an `ext_workspace_v1` workspace.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExtWorkspaceId(pub u64);

/// Stable runtime handle ID identifying an `ext_workspace_v1` workspace group.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExtWorkspaceGroupId(pub u64);

#[cfg(feature = "ext-workspace")]
bitflags! {
    /// State flags for an `ext_workspace_v1` workspace.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct ExtWorkspaceState: u8 {
        const ACTIVE = 1 << 0;
        const URGENT = 1 << 1;
        const HIDDEN = 1 << 2;
    }
}

#[cfg(feature = "ext-workspace")]
bitflags! {
    /// Allowed mutations advertised by the compositor for an `ext_workspace_v1` workspace.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct ExtWorkspaceCapabilities: u8 {
        const ACTIVATE   = 1 << 0;
        const DEACTIVATE = 1 << 1;
        const REMOVE     = 1 << 2;
        const ASSIGN     = 1 << 3;
    }
}

/// Snapshot metadata for one workspace in `ext_workspace_v1`.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtWorkspaceInfo {
    pub id: ExtWorkspaceId,
    /// Optional stable compositor-assigned string ID.
    pub protocol_id: Option<String>,
    pub name: String,
    pub coordinates: Vec<u32>,
    pub state: ExtWorkspaceState,
    pub capabilities: ExtWorkspaceCapabilities,
    pub group: Option<ExtWorkspaceGroupId>,
}

/// Snapshot metadata for one workspace group in `ext_workspace_v1`.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtWorkspaceGroupInfo {
    pub id: ExtWorkspaceGroupId,
    pub can_create_workspace: bool,
    pub outputs: Vec<OutputId>,
    pub workspaces: Vec<ExtWorkspaceId>,
}

/// Atomic snapshot of all groups and workspaces committed on `ext_workspace_manager_v1.done`.
#[cfg(feature = "ext-workspace")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtWorkspaceSnapshot {
    pub groups: Vec<ExtWorkspaceGroupInfo>,
    pub workspaces: Vec<ExtWorkspaceInfo>,
}

/// Hardware RGB gamma lookup table uploaded via `zwlr_gamma_control_manager_v1`.
#[cfg(feature = "gamma-control")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GammaRamp {
    pub red: Vec<u16>,
    pub green: Vec<u16>,
    pub blue: Vec<u16>,
}

#[cfg(feature = "gamma-control")]
impl GammaRamp {
    /// Builds a neutral linear identity gamma ramp of `size` entries (`0..=65535`).
    #[must_use]
    pub fn identity(size: usize) -> Self {
        Self::from_rgb_scales(size, 1.0, 1.0, 1.0)
    }

    /// Builds a color-temperature + brightness gamma ramp using a smooth Planckian/Tanner
    /// whitepoint approximation (`kelvin` clamped to `1000..=25000`, `brightness` clamped to
    /// `0.05..=1.0`).
    #[must_use]
    pub fn from_temperature(size: usize, kelvin: u32, brightness: f32) -> Self {
        let (r, g, b) = kelvin_to_rgb_multipliers(kelvin);
        let br = if brightness.is_finite() {
            brightness.clamp(0.05, 1.0)
        } else {
            1.0
        };
        Self::from_rgb_scales(size, r * br, g * br, b * br)
    }

    /// Builds a linear gamma ramp scaled by per-channel multipliers (`0.0..=1.0`).
    #[must_use]
    pub fn from_rgb_scales(size: usize, r_scale: f32, g_scale: f32, b_scale: f32) -> Self {
        let len = size.max(2);
        let denom = (len - 1) as f32;
        let rs = r_scale.clamp(0.0, 1.0);
        let gs = g_scale.clamp(0.0, 1.0);
        let bs = b_scale.clamp(0.0, 1.0);

        let mut red = Vec::with_capacity(len);
        let mut green = Vec::with_capacity(len);
        let mut blue = Vec::with_capacity(len);
        for i in 0..len {
            let t = i as f32 / denom;
            red.push((t * rs * 65535.0).round().clamp(0.0, 65535.0) as u16);
            green.push((t * gs * 65535.0).round().clamp(0.0, 65535.0) as u16);
            blue.push((t * bs * 65535.0).round().clamp(0.0, 65535.0) as u16);
        }
        Self { red, green, blue }
    }

    /// Validates that all three channels are non-empty and have equal length.
    pub fn validate(&self) -> Result<()> {
        if self.red.is_empty()
            || self.red.len() != self.green.len()
            || self.red.len() != self.blue.len()
        {
            return Err(WaywiError::invalid_state(
                "gamma ramp red/green/blue tables must be non-empty and equal length".to_owned(),
            ));
        }
        Ok(())
    }

    /// Resamples this ramp to `target_size` entries using linear interpolation when the
    /// compositor's hardware LUT size differs from the caller's table length.
    #[must_use]
    pub fn resample(&self, target_size: usize) -> Self {
        let target = target_size.max(2);
        if self.red.len() == target && self.green.len() == target && self.blue.len() == target {
            return self.clone();
        }
        Self {
            red: resample_channel(&self.red, target),
            green: resample_channel(&self.green, target),
            blue: resample_channel(&self.blue, target),
        }
    }
}

#[cfg(feature = "gamma-control")]
fn resample_channel(src: &[u16], target: usize) -> Vec<u16> {
    if src.is_empty() {
        return vec![0; target];
    }
    if src.len() == 1 {
        return vec![src[0]; target];
    }
    let max_src = (src.len() - 1) as f32;
    let denom = (target - 1) as f32;
    (0..target)
        .map(|i| {
            let pos = (i as f32 / denom) * max_src;
            let lo = pos.floor() as usize;
            let hi = (lo + 1).min(src.len() - 1);
            let frac = pos - lo as f32;
            let v = f32::from(src[lo]) * (1.0 - frac) + f32::from(src[hi]) * frac;
            v.round().clamp(0.0, 65535.0) as u16
        })
        .collect()
}

/// Converts a correlated color temperature in Kelvin (`1000..=25000`) into normalized RGB channel
/// multipliers (`0.0..=1.0`), calibrated so `6500 K` is neutral `(1.0, 1.0, 1.0)`.
#[cfg(feature = "gamma-control")]
#[must_use]
pub fn kelvin_to_rgb_multipliers(kelvin: u32) -> (f32, f32, f32) {
    let k = kelvin.clamp(1000, 25000);
    if (6450..=6550).contains(&k) {
        return (1.0, 1.0, 1.0);
    }
    let temp = f64::from(k) / 100.0;
    let r = if temp <= 66.0 {
        255.0
    } else {
        (329.698727446 * (temp - 60.0).powf(-0.1332047592)).clamp(0.0, 255.0)
    };
    let g = if temp <= 66.0 {
        (99.4708025861 * temp.ln() - 161.1195681661).clamp(0.0, 255.0)
    } else {
        (288.1221695283 * (temp - 60.0).powf(-0.0755148492)).clamp(0.0, 255.0)
    };
    let b = if temp >= 66.0 {
        255.0
    } else if temp <= 19.0 {
        0.0
    } else {
        (138.5177312231 * (temp - 10.0).ln() - 305.0447927307).clamp(0.0, 255.0)
    };
    let max_c = r.max(g).max(b).max(1.0);
    ((r / max_c) as f32, (g / max_c) as f32, (b / max_c) as f32)
}

/// Cause of a surrounding-text change reported by `zwp_input_method_v2.text_change_cause`.
#[cfg(feature = "input-method")]
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InputMethodTextChangeCause {
    /// Text changed due to the input method itself (`change_cause::input_method`).
    InputMethod,
    /// Text changed for an external reason (`change_cause::other`).
    #[default]
    Other,
}

/// Double-buffered text-field context delivered atomically by `zwp_input_method_v2.done` when a
/// focused client requests an on-screen keyboard / input method.
#[cfg(feature = "input-method")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputMethodState {
    /// Whether the input method is currently active for a focused text field.
    pub active: bool,
    /// UTF-8 plain text surrounding the cursor (excluding active preedit text).
    pub surrounding_text: String,
    /// Byte offset of the cursor within `surrounding_text`.
    pub cursor_byte: usize,
    /// Byte offset of the selection anchor within `surrounding_text`.
    pub anchor_byte: usize,
    /// Reason `surrounding_text` changed.
    pub text_change_cause: InputMethodTextChangeCause,
    /// Content behavior hint bitflags reused from [`ImeContentHint`].
    pub content_hint: ImeContentHint,
    /// Semantic field purpose reused from [`ImeContentPurpose`] (e.g. `Password`, `Number`, `Email`).
    pub content_purpose: ImeContentPurpose,
    /// Number of `zwp_input_method_v2.done` events received on the current input-method object.
    pub serial: u32,
}

/// Lifecycle and state events emitted by `zwp_input_method_v2`.
#[cfg(feature = "input-method")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputMethodEvent {
    /// A focused text field activated or updated the input method (`done` while active).
    Activated(InputMethodState),
    /// No focused text field currently requests an input method (`done` after `deactivate`).
    Deactivated,
    /// The seat's input-method slot is unavailable (for example another IME/OSK already claimed
    /// `zwp_input_method_v2` on this seat).
    Unavailable,
}

/// Atomic double-buffered commit payload sent via `zwp_input_method_v2`.
#[cfg(feature = "input-method")]
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputMethodUpdate {
    /// Bytes before the cursor to delete (`delete_surrounding_text.before_length`).
    pub delete_before_bytes: u32,
    /// Bytes after the cursor to delete (`delete_surrounding_text.after_length`).
    pub delete_after_bytes: u32,
    /// Final UTF-8 text to insert at the cursor (`commit_string`).
    pub commit_string: Option<String>,
    /// Composing preedit UTF-8 text (`set_preedit_string`).
    pub preedit_text: Option<String>,
    /// Start cursor byte offset inside `preedit_text` (`-1` hides cursor).
    pub preedit_cursor_begin: i32,
    /// End cursor byte offset inside `preedit_text` (`-1` hides cursor).
    pub preedit_cursor_end: i32,
}

#[cfg(feature = "input-method")]
impl InputMethodUpdate {
    /// Creates an empty atomic input-method update.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Requests deleting `before_bytes` before and `after_bytes` after the cursor.
    #[must_use]
    pub fn delete_surrounding(mut self, before_bytes: u32, after_bytes: u32) -> Self {
        self.delete_before_bytes = before_bytes;
        self.delete_after_bytes = after_bytes;
        self
    }

    /// Sets final UTF-8 text to commit (`zwp_input_method_v2.commit_string`).
    #[must_use]
    pub fn commit_string(mut self, text: impl Into<String>) -> Self {
        self.commit_string = Some(text.into());
        self
    }

    /// Sets composing preedit text and cursor span (`zwp_input_method_v2.set_preedit_string`).
    #[must_use]
    pub fn preedit(mut self, text: impl Into<String>, cursor_begin: i32, cursor_end: i32) -> Self {
        self.preedit_text = Some(text.into());
        self.preedit_cursor_begin = cursor_begin;
        self.preedit_cursor_end = cursor_end;
        self
    }

    /// Returns `true` when no delete, commit, or preedit operation is populated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.delete_before_bytes == 0
            && self.delete_after_bytes == 0
            && self.commit_string.is_none()
            && self.preedit_text.is_none()
    }
}

#[cfg(all(test, feature = "gamma-control"))]
mod tests {
    use super::*;

    #[test]
    fn gamma_ramp_temperature_and_resampling_behave_monotonically() {
        let neutral = GammaRamp::from_temperature(256, 6500, 1.0);
        assert_eq!(neutral.red.len(), 256);
        assert_eq!(neutral.red[0], 0);
        assert_eq!(neutral.red[255], 65535);
        assert_eq!(neutral.red, neutral.green);
        assert_eq!(neutral.red, neutral.blue);

        let warm = GammaRamp::from_temperature(256, 3200, 0.8);
        assert!(warm.red[255] > warm.green[255]);
        assert!(warm.green[255] > warm.blue[255]);
        assert!(warm.red[255] <= (0.81 * 65535.0) as u16);

        let resampled = warm.resample(1024);
        assert_eq!(resampled.red.len(), 1024);
        assert_eq!(resampled.red[0], warm.red[0]);
        assert_eq!(resampled.red[1023], warm.red[255]);
    }
}
