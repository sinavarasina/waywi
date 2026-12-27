use smithay_client_toolkit::activation::RequestDataExt;
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::LayerSurface;
use smithay_client_toolkit::shell::xdg::popup::Popup;
use smithay_client_toolkit::shell::xdg::window::Window;
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_seat, wl_surface};

#[cfg(feature = "fractional-scale")]
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1;
#[cfg(feature = "fractional-scale")]
use wayland_protocols::wp::viewporter::client::wp_viewport;

use crate::shm_pool::SurfaceShmPool;
use waywi_core::geometry::{LogicalSize, ScaleFactor};
#[cfg(feature = "pointer-gestures")]
use waywi_ui::input::GestureEvent;
#[cfg(feature = "tablet")]
use waywi_ui::input::TabletEvent;
use waywi_ui::input::{Key, Modifiers, MouseButton, ScrollSource, TouchEvent};
use waywi_ui::surface::{RetainedSurfaceKey, SurfaceSpec};

/// Tracked per-contact state for an active `wl_touch` contact point.
#[derive(Debug, Clone)]
pub(crate) struct ActiveTouch {
    pub(crate) seat_id: Option<ObjectId>,
    pub(crate) key: RetainedSurfaceKey,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) shape: Option<(f32, f32)>,
    pub(crate) orientation: Option<f32>,
}

/// User data attached to each `xdg_activation_token_v1` request.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct ActivationRequestData {
    pub(crate) request_id: u64,
    pub(crate) app_id: Option<String>,
    pub(crate) seat_and_serial: Option<(wl_seat::WlSeat, u32)>,
    pub(crate) surface: Option<wl_surface::WlSurface>,
}

impl RequestDataExt for ActivationRequestData {
    fn app_id(&self) -> Option<&str> {
        self.app_id.as_deref()
    }

    fn seat_and_serial(&self) -> Option<(&wl_seat::WlSeat, u32)> {
        self.seat_and_serial
            .as_ref()
            .map(|(s, serial)| (s, *serial))
    }

    fn surface(&self) -> Option<&wl_surface::WlSurface> {
        self.surface.as_ref()
    }
}

/// Wayland compositor role backing a retained surface.
pub(crate) enum SurfaceRole {
    Layer(LayerSurface),
    Xdg(Window),
    Popup(Popup),
    #[cfg(feature = "session-lock")]
    SessionLock(crate::session_lock::SessionLockRole),
}

impl SurfaceRole {
    pub(crate) fn wl_surface(&self) -> &wl_surface::WlSurface {
        match self {
            Self::Layer(l) => l.wl_surface(),
            Self::Xdg(w) => w.wl_surface(),
            Self::Popup(p) => p.wl_surface(),
            #[cfg(feature = "session-lock")]
            Self::SessionLock(sl) => sl.wl_surface(),
        }
    }
}

/// Live Wayland resources associated with a single [`RetainedSurfaceKey`].
pub struct LiveWaylandSurface {
    // DROP ORDER MATTERS:
    // `pool`, `fractional_scale`, and `viewport` MUST drop before `role` (which owns `wl_surface`).
    pub(crate) pool: SurfaceShmPool,
    #[cfg(feature = "fractional-scale")]
    pub(crate) fractional_scale: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    #[cfg(feature = "fractional-scale")]
    pub(crate) viewport: Option<wp_viewport::WpViewport>,
    pub(crate) role: SurfaceRole,
    pub(crate) wl_surface_id: ObjectId,
    pub configured: bool,
    pub(crate) configured_size: Option<LogicalSize>,
    pub(crate) scale: ScaleFactor,
    /// Last applied `(buffer_scale, viewport_dest_wh)` so `configure_surface_scale` skips redundant
    /// wire requests on unchanged frames.
    pub(crate) applied_scale_state: Option<(i32, Option<(i32, i32)>)>,
    pub frame_pending: bool,
    pub pending_redraw: bool,
    /// `true` once a GPU swapchain (`wgpu::Surface`) has bound to this `wl_surface`; prevents
    /// mixing `wl_shm` buffer attaches onto the same `wl_surface` under Vulkan/EGL WSI.
    pub(crate) gpu_bound: bool,
    pub(crate) reposition_token: u32,
    pub spec: SurfaceSpec,
}

impl std::fmt::Debug for LiveWaylandSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveWaylandSurface")
            .field("wl_surface_id", &self.wl_surface_id)
            .field("configured", &self.configured)
            .field("configured_size", &self.configured_size)
            .field("scale", &self.scale)
            .field("frame_pending", &self.frame_pending)
            .field("pending_redraw", &self.pending_redraw)
            .field("gpu_bound", &self.gpu_bound)
            .finish_non_exhaustive()
    }
}

impl Drop for LiveWaylandSurface {
    fn drop(&mut self) {
        self.pool.shrink_and_unmap();
        #[cfg(feature = "fractional-scale")]
        if let Some(fs) = self.fractional_scale.take() {
            fs.destroy();
        }
        #[cfg(feature = "fractional-scale")]
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }
}

/// Discrete events produced by the Wayland queue for the runtime event loop.
#[derive(Debug)]
pub enum WaylandEvent {
    OutputsChanged,
    CapabilitiesChanged,
    SurfaceConfigured {
        key: RetainedSurfaceKey,
        size: LogicalSize,
    },
    SurfaceScaleChanged {
        key: RetainedSurfaceKey,
        scale: ScaleFactor,
    },
    WindowCloseRequested {
        key: RetainedSurfaceKey,
    },
    PopupDismissed {
        key: RetainedSurfaceKey,
    },
    LayerClosed {
        key: RetainedSurfaceKey,
    },
    SurfaceFrame {
        key: RetainedSurfaceKey,
    },
    BufferReleased {
        key: RetainedSurfaceKey,
    },
    ActivationToken {
        request_id: u64,
        token: String,
    },
    PointerEnter {
        key: RetainedSurfaceKey,
        x: f32,
        y: f32,
        modifiers: Modifiers,
    },
    PointerLeave {
        key: RetainedSurfaceKey,
    },
    PointerMotion {
        key: RetainedSurfaceKey,
        x: f32,
        y: f32,
        modifiers: Modifiers,
    },
    PointerButton {
        key: RetainedSurfaceKey,
        x: f32,
        y: f32,
        button: MouseButton,
        pressed: bool,
        modifiers: Modifiers,
    },
    PointerScroll {
        key: RetainedSurfaceKey,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        discrete_x: i32,
        discrete_y: i32,
        source: ScrollSource,
        stop_x: bool,
        stop_y: bool,
        modifiers: Modifiers,
    },
    Touch {
        key: RetainedSurfaceKey,
        event: TouchEvent,
    },
    #[cfg(feature = "pointer-gestures")]
    Gesture {
        key: RetainedSurfaceKey,
        event: GestureEvent,
    },
    #[cfg(feature = "tablet")]
    Tablet {
        key: RetainedSurfaceKey,
        event: TabletEvent,
    },
    KeyboardKey {
        key: RetainedSurfaceKey,
        pressed: bool,
        repeat: bool,
        logical_key: Key,
        modifiers: Modifiers,
        text: Option<String>,
    },
    KeyboardLayoutChanged(waywi_ui::input::KeyboardLayoutInfo),
    #[cfg(feature = "idle-notify")]
    Idle {
        timeout: std::time::Duration,
        input_only: bool,
        idle: bool,
    },
    #[cfg(feature = "clipboard")]
    Clipboard(crate::clipboard::ClipboardEvent),
    #[cfg(feature = "ime")]
    Ime {
        key: RetainedSurfaceKey,
        event: waywi_ui::input::ImeEvent,
    },
    Dnd {
        key: RetainedSurfaceKey,
        event: waywi_ui::input::DndEvent,
    },
    #[cfg(feature = "session-lock")]
    SessionLock(crate::ext::SessionLockEvent),
    #[cfg(feature = "output-power")]
    OutputPower(crate::ext::OutputPowerEvent),
    #[cfg(feature = "input-method")]
    InputMethod(crate::ext::InputMethodEvent),
    #[cfg(feature = "screencopy")]
    ScreencopyReady {
        request_id: u64,
        raw: crate::screencopy::RawScreencopyBuffer,
    },
    #[cfg(feature = "screencopy")]
    ScreencopyDone {
        request_id: u64,
        result: waywi_core::error::Result<crate::ext::ScreencopyFrame>,
    },
    #[cfg(feature = "screencopy")]
    CaptureStreamDmabufSlots {
        stream_id: u64,
        generation: u64,
        slots: Vec<(u32, waywi_core::capture::DmabufBufferSpec)>,
    },
    #[cfg(feature = "screencopy")]
    CaptureStreamDmabufReady {
        stream_id: u64,
        slot_id: u32,
        width: u32,
        height: u32,
        transform: waywi_core::display::OutputTransform,
        crop_uv: [f32; 4],
        damage: Vec<waywi_core::geometry::BufferRect>,
        presentation_time_ns: Option<u64>,
    },
    #[cfg(feature = "screencopy")]
    CaptureStreamShmReady {
        stream_id: u64,
        slot_id: u32,
        frame: crate::screencopy::RawShmStreamFrame,
    },
    #[cfg(feature = "screencopy")]
    CaptureStreamStopped {
        stream_id: u64,
    },
    #[cfg(feature = "screencopy")]
    CaptureStreamError {
        stream_id: u64,
        error: waywi_core::error::Error,
    },
    #[cfg(feature = "pointer-constraints")]
    RelativePointer {
        key: RetainedSurfaceKey,
        event: waywi_ui::input::RelativePointerEvent,
    },
}
