//! Real `wayland-server` `socketpair` wire-protocol integration tests for all 10 Wayland
//! desktop extension protocols:
//! 1. `wp_cursor_shape_v1` (+ `CursorShape::Hidden`)
//! 2. `ext_session_lock_v1` (atomic `ack_configure` on buffer commit, zero `commit_before_first_ack`)
//! 3. `ext_image_copy_capture_v1` + `ext_output_image_capture_source_manager_v1` (with `Transform`)
//! 4. `zwlr_screencopy_manager_v1` (with `y_invert` + pixel format swizzle)
//! 5. `zwlr_foreign_toplevel_management_v1` (coalesced snapshot + control actions)
//! 6. `ext_foreign_toplevel_list_v1` (read-only fallback)
//! 7. `ext_workspace_v1` (coalesced `done` + batched single-`commit` mutations)
//! 8. `wl_data_device_manager` Drag & Drop (zero-thread calloop `finish`-after-EOF + strict MIME rejection)
//! 9. `zxdg_decoration_manager_v1` (default `Server` + CSD/SSD negotiation)
//! 10. `zwp_idle_inhibit_manager_v1` (per-surface inhibitor lifecycle)
//! 11. `zwp_virtual_keyboard_v1` (rewound XKB keymap memfd + key + modifiers)
//! 12. `zwp_pointer_constraints_v1` & `zwp_relative_pointer_v1`

use std::collections::HashMap;
#[cfg(any(feature = "virtual-keyboard", feature = "gamma-control"))]
use std::io::Read;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(feature = "screencopy")]
use crate::common::write_shm_buffer;
use crate::common::{BufferInfo, DummyClientData, PoolInfo, bind_mock_output};
use wayland_client::Connection;
#[cfg(feature = "background-effect")]
use wayland_protocols::ext::background_effect::v1::server::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
#[cfg(feature = "foreign-toplevel")]
use wayland_protocols::ext::foreign_toplevel_list::v1::server::{
    ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1,
};
#[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
use wayland_protocols::ext::image_capture_source::v1::server::ext_foreign_toplevel_image_capture_source_manager_v1;
#[cfg(feature = "screencopy")]
use wayland_protocols::ext::image_capture_source::v1::server::{
    ext_image_capture_source_v1, ext_output_image_capture_source_manager_v1,
};
#[cfg(feature = "screencopy")]
use wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_frame_v1, ext_image_copy_capture_manager_v1,
    ext_image_copy_capture_session_v1,
};
#[cfg(feature = "session-lock")]
use wayland_protocols::ext::session_lock::v1::server::{
    ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1,
};
#[cfg(feature = "ext-workspace")]
use wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1, ext_workspace_handle_v1, ext_workspace_manager_v1,
};
#[cfg(feature = "color-management")]
use wayland_protocols::wp::color_management::v1::server::{
    wp_color_management_surface_v1, wp_color_manager_v1, wp_image_description_creator_params_v1,
    wp_image_description_v1,
};
#[cfg(feature = "cursor-shape")]
use wayland_protocols::wp::cursor_shape::v1::server::{
    wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1,
};
#[cfg(feature = "idle-inhibit")]
use wayland_protocols::wp::idle_inhibit::zv1::server::{
    zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1,
};
#[cfg(feature = "pointer-constraints")]
use wayland_protocols::wp::pointer_constraints::zv1::server::{
    zwp_confined_pointer_v1, zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
#[cfg(feature = "pointer-constraints")]
use wayland_protocols::wp::relative_pointer::zv1::server::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
#[cfg(feature = "input-method")]
use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ChangeCause as ServerChangeCause, ContentHint as ServerContentHint,
    ContentPurpose as ServerContentPurpose,
};
use wayland_protocols::xdg::decoration::zv1::server::{
    zxdg_decoration_manager_v1, zxdg_toplevel_decoration_v1,
};
use wayland_protocols::xdg::shell::server::{xdg_surface, xdg_toplevel, xdg_wm_base};
#[cfg(feature = "toplevel-icon")]
use wayland_protocols::xdg::toplevel_icon::v1::server::{
    xdg_toplevel_icon_manager_v1, xdg_toplevel_icon_v1,
};
#[cfg(feature = "input-method")]
use wayland_protocols_misc::zwp_input_method_v2::server::{
    zwp_input_method_manager_v2, zwp_input_method_v2,
};
#[cfg(feature = "virtual-keyboard")]
use wayland_protocols_misc::zwp_virtual_keyboard_v1::server::{
    zwp_virtual_keyboard_manager_v1, zwp_virtual_keyboard_v1,
};
#[cfg(feature = "foreign-toplevel")]
use wayland_protocols_wlr::foreign_toplevel::v1::server::{
    zwlr_foreign_toplevel_handle_v1, zwlr_foreign_toplevel_manager_v1,
};
#[cfg(feature = "gamma-control")]
use wayland_protocols_wlr::gamma_control::v1::server::{
    zwlr_gamma_control_manager_v1, zwlr_gamma_control_v1,
};
use wayland_protocols_wlr::layer_shell::v1::server::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
#[cfg(feature = "output-power")]
use wayland_protocols_wlr::output_power_management::v1::server::{
    zwlr_output_power_manager_v1, zwlr_output_power_v1,
};
#[cfg(feature = "screencopy")]
use wayland_protocols_wlr::screencopy::v1::server::{
    zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1,
};
use wayland_server::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_data_device, wl_data_device_manager, wl_data_offer,
    wl_data_source, wl_keyboard, wl_output, wl_pointer, wl_region, wl_seat, wl_shm, wl_shm_pool,
    wl_surface,
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use waywi::prelude::*;

#[derive(Default, Clone, Copy)]
struct ExtServerCfg {
    enable_xdg_decoration: bool,
    enable_dnd: bool,
    send_dnd_drop: bool,
    dnd_offer_mime: Option<&'static str>,
    send_cursor_motion: bool,
    #[cfg(feature = "cursor-shape")]
    enable_cursor_shape: bool,
    #[cfg(feature = "session-lock")]
    enable_session_lock: bool,
    #[cfg(feature = "screencopy")]
    enable_ext_screencopy: bool,
    #[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
    enable_ext_toplevel_screencopy: bool,
    #[cfg(feature = "screencopy")]
    ext_fail_first_buffer_constraints: bool,
    #[cfg(feature = "screencopy")]
    ext_fail_constraints_on_frame: Option<usize>,
    #[cfg(feature = "screencopy")]
    ext_stream_stop_after_frames: Option<usize>,
    #[cfg(feature = "screencopy")]
    ext_stream_send_damage: bool,
    #[cfg(feature = "screencopy")]
    ext_screencopy_transform: Option<wl_output::Transform>,
    #[cfg(feature = "screencopy")]
    enable_wlr_screencopy: bool,
    #[cfg(feature = "foreign-toplevel")]
    enable_wlr_foreign_toplevel: bool,
    #[cfg(feature = "foreign-toplevel")]
    enable_ext_foreign_toplevel: bool,
    #[cfg(feature = "ext-workspace")]
    enable_ext_workspace: bool,
    #[cfg(feature = "idle-inhibit")]
    enable_idle_inhibit: bool,
    #[cfg(feature = "virtual-keyboard")]
    enable_virtual_keyboard: bool,
    #[cfg(feature = "input-method")]
    enable_input_method: bool,
    #[cfg(feature = "input-method")]
    im_send_unavailable: bool,
    #[cfg(feature = "pointer-constraints")]
    enable_pointer_constraints: bool,
    #[cfg(feature = "pointer-constraints")]
    send_relative_motion: bool,
    #[cfg(feature = "background-effect")]
    enable_background_effect: bool,
    #[cfg(feature = "toplevel-icon")]
    enable_toplevel_icon: bool,
    #[cfg(feature = "gamma-control")]
    enable_gamma_control: bool,
    #[cfg(feature = "output-power")]
    enable_output_power: bool,
    #[cfg(feature = "color-management")]
    enable_color_management: bool,
}

#[allow(dead_code)]
#[derive(Default, Debug)]
struct ExtTrace {
    decoration_modes: Vec<u32>,
    cursor_shapes: Vec<u32>,
    cursor_hidden_count: usize,
    session_locks_created: usize,
    session_lock_surfaces_acked: usize,
    session_lock_commit_before_ack: usize,
    session_unlock_and_destroy: usize,
    idle_inhibitors_created: usize,
    idle_inhibitors_destroyed: usize,
    pointer_locks_created: usize,
    pointer_locks_destroyed: usize,
    pointer_confines_created: usize,
    vk_keymaps_received: usize,
    vk_keymap_starts_with_xkb: bool,
    vk_keys_received: Vec<(u32, u32)>,
    vk_modifiers_received: Vec<(u32, u32, u32, u32)>,
    im_created: usize,
    im_destroyed: usize,
    im_committed_strings: Vec<String>,
    im_preedits: Vec<(String, i32, i32)>,
    im_deletes: Vec<(u32, u32)>,
    im_commit_serials: Vec<u32>,
    dnd_accepted_mimes: Vec<Option<String>>,
    dnd_receives: usize,
    dnd_finished: usize,
    dnd_finished_after_pipe_closed: bool,
    ft_activated: usize,
    ft_maximized: usize,
    ft_closed: usize,
    ext_toplevel_sources_created: usize,
    ext_buffer_constraints_failures: usize,
    ext_sessions_created: usize,
    ext_sessions_destroyed: usize,
    ext_sources_destroyed: usize,
    ext_frames_captured: usize,
    ext_damage_buffer_requests: usize,
    shm_pools_created: usize,
    wlr_copy_requests: usize,
    wlr_copy_with_damage_requests: usize,
    ws_activated: usize,
    ws_created: Vec<String>,
    ws_commits: usize,
    bg_blur_surfaces_created: usize,
    bg_blur_regions_set: usize,
    bg_blur_surfaces_destroyed: usize,
    toplevel_icon_names: Vec<String>,
    toplevel_icon_set_calls: usize,
    gamma_controls_created: usize,
    gamma_table_bytes: Vec<usize>,
    gamma_controls_destroyed: usize,
    output_powers_created: usize,
    output_power_modes_set: Vec<u32>,
    output_powers_destroyed: usize,
    color_surfaces_created: usize,
    color_descs_applied: usize,
    color_surfaces_destroyed: usize,
}

struct ExtMockCompositor {
    cfg: ExtServerCfg,
    trace: Arc<Mutex<ExtTrace>>,
    last_wl_surface: Option<wl_surface::WlSurface>,
    wl_pointer: Option<wl_pointer::WlPointer>,
    data_device: Option<wl_data_device::WlDataDevice>,
    pending_frame_cbs: Vec<wl_callback::WlCallback>,
    pools: HashMap<wayland_server::backend::ObjectId, PoolInfo>,
    buffers: HashMap<wayland_server::backend::ObjectId, BufferInfo>,
    cursor_motion_sent: bool,
    dnd_sent: bool,
    dnd_pipe_closed: bool,
    #[cfg(feature = "session-lock")]
    lock_wl_surface_id: Option<wayland_server::backend::ObjectId>,
    #[cfg(feature = "session-lock")]
    lock_acked: bool,
    #[cfg(feature = "pointer-constraints")]
    rel_pointer: Option<zwp_relative_pointer_v1::ZwpRelativePointerV1>,
    #[cfg(feature = "pointer-constraints")]
    rel_motion_sent: bool,
    #[cfg(feature = "screencopy")]
    ext_attached_buf: Option<wayland_server::backend::ObjectId>,
    #[cfg(feature = "screencopy")]
    ext_last_session: Option<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1>,
    #[cfg(feature = "screencopy")]
    ext_constraints_failed_once: bool,
    #[cfg(feature = "screencopy")]
    ext_capture_count: usize,
}

// --- Core globals (shared boilerplate via tests/common/mod.rs macros) ---

impl_simple_global!(ExtMockCompositor, wl_compositor::WlCompositor);
impl_simple_global!(ExtMockCompositor, zwlr_layer_shell_v1::ZwlrLayerShellV1);
impl_simple_global!(ExtMockCompositor, xdg_wm_base::XdgWmBase);
impl_simple_global!(
    ExtMockCompositor,
    zxdg_decoration_manager_v1::ZxdgDecorationManagerV1
);
impl_simple_global!(
    ExtMockCompositor,
    wl_data_device_manager::WlDataDeviceManager
);

impl_noop_dispatch!(ExtMockCompositor, wl_callback::WlCallback);
impl_noop_dispatch!(ExtMockCompositor, wl_region::WlRegion);
impl_noop_dispatch!(ExtMockCompositor, wl_buffer::WlBuffer);
impl_noop_dispatch!(ExtMockCompositor, wl_output::WlOutput);
impl_noop_dispatch!(ExtMockCompositor, wl_keyboard::WlKeyboard);
impl_noop_dispatch!(ExtMockCompositor, zwlr_layer_surface_v1::ZwlrLayerSurfaceV1);
impl_noop_dispatch!(ExtMockCompositor, xdg_toplevel::XdgToplevel);
impl_noop_dispatch!(ExtMockCompositor, wl_data_device::WlDataDevice);
impl_noop_dispatch!(ExtMockCompositor, wl_data_source::WlDataSource);

impl Dispatch<wl_compositor::WlCompositor, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _c: &Client,
        _r: &wl_compositor::WlCompositor,
        req: wl_compositor::Request,
        _: &(),
        _dh: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_compositor::Request::CreateSurface { id } => {
                state.last_wl_surface = Some(di.init(id, ()));
            }
            wl_compositor::Request::CreateRegion { id } => {
                di.init(id, ());
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_surface::WlSurface, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &wl_surface::WlSurface,
        req: wl_surface::Request,
        _: &(),
        dh: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_surface::Request::Frame { callback } => {
                state.pending_frame_cbs.push(di.init(callback, ()));
            }
            wl_surface::Request::Commit => {
                #[cfg(feature = "session-lock")]
                if state.lock_wl_surface_id.as_ref() == Some(&resource.id()) && !state.lock_acked {
                    state.trace.lock().unwrap().session_lock_commit_before_ack += 1;
                }
                if state.cfg.send_cursor_motion
                    && !state.cursor_motion_sent
                    && let Some(ptr) = state.wl_pointer.clone()
                {
                    state.cursor_motion_sent = true;
                    ptr.enter(10, resource, 15.0, 15.0);
                    ptr.frame();
                    ptr.motion(11, 120.0, 15.0);
                    ptr.frame();
                    ptr.motion(12, 220.0, 15.0);
                    ptr.frame();
                }
                if state.cfg.send_dnd_drop
                    && !state.dnd_sent
                    && let Some(dd) = state.data_device.clone()
                {
                    state.dnd_sent = true;
                    let mime = state.cfg.dnd_offer_mime.unwrap_or("text/uri-list");
                    if let Ok(offer) =
                        client.create_resource::<wl_data_offer::WlDataOffer, _, Self>(dh, 3, ())
                    {
                        dd.data_offer(&offer);
                        offer.offer(mime.into());
                        offer.source_actions(wl_data_device_manager::DndAction::Copy);
                        offer.action(wl_data_device_manager::DndAction::Copy);
                        dd.enter(55, resource, 24.0, 32.0, Some(&offer));
                        dd.motion(56, 30.0, 40.0);
                        dd.drop();
                    }
                }
                #[cfg(feature = "pointer-constraints")]
                if state.cfg.send_relative_motion
                    && !state.rel_motion_sent
                    && let (Some(ptr), Some(rp)) =
                        (state.wl_pointer.clone(), state.rel_pointer.clone())
                {
                    state.rel_motion_sent = true;
                    ptr.enter(77, resource, 10.0, 10.0);
                    ptr.frame();
                    rp.relative_motion(0, 123456, 4.5, -2.5, 9.0, -5.0);
                }
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<wl_shm::WlShm, ()> for ExtMockCompositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<wl_shm::WlShm>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let shm = di.init(r, ());
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Xrgb8888);
    }
}
impl Dispatch<wl_shm::WlShm, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wl_shm::WlShm,
        req: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, .. } = req {
            let pool = di.init(id, ());
            state.pools.insert(pool.id(), PoolInfo { fd });
            state.trace.lock().unwrap().shm_pools_created += 1;
        }
    }
}
impl Dispatch<wl_shm_pool::WlShmPool, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &wl_shm_pool::WlShmPool,
        req: wl_shm_pool::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer {
            id,
            offset,
            width,
            height,
            stride,
            ..
        } = req
        {
            let buf = di.init(id, ());
            state.buffers.insert(
                buf.id(),
                BufferInfo {
                    pool_id: resource.id(),
                    offset: offset as usize,
                    width: width as u32,
                    height: height as u32,
                    stride: stride as u32,
                },
            );
        }
    }
}

impl GlobalDispatch<wl_output::WlOutput, ()> for ExtMockCompositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<wl_output::WlOutput>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        bind_mock_output(r, di);
    }
}

impl GlobalDispatch<wl_seat::WlSeat, ()> for ExtMockCompositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        r: New<wl_seat::WlSeat>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let seat = di.init(r, ());
        seat.capabilities(wl_seat::Capability::Pointer | wl_seat::Capability::Keyboard);
        if seat.version() >= 2 {
            seat.name("seat0".into());
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wl_seat::WlSeat,
        req: wl_seat::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_seat::Request::GetPointer { id } => {
                state.wl_pointer = Some(di.init(id, ()));
            }
            wl_seat::Request::GetKeyboard { id } => {
                di.init(id, ());
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wl_pointer::WlPointer,
        req: wl_pointer::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wl_pointer::Request::SetCursor { surface: None, .. } = req {
            state.trace.lock().unwrap().cursor_hidden_count += 1;
        }
    }
}

impl Dispatch<zwlr_layer_shell_v1::ZwlrLayerShellV1, ()> for ExtMockCompositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &zwlr_layer_shell_v1::ZwlrLayerShellV1,
        req: zwlr_layer_shell_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_layer_shell_v1::Request::GetLayerSurface { id, .. } = req {
            let ls = di.init(id, ());
            ls.configure(1, 300, 100);
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ExtMockCompositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &xdg_wm_base::XdgWmBase,
        req: xdg_wm_base::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let xdg_wm_base::Request::GetXdgSurface { id, .. } = req {
            let xs = di.init(id, ());
            xs.configure(1);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, ()> for ExtMockCompositor {
    fn request(
        _: &mut Self,
        _: &Client,
        resource: &xdg_surface::XdgSurface,
        req: xdg_surface::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let xdg_surface::Request::GetToplevel { id } = req {
            let tl = di.init(id, ());
            tl.configure(400, 300, Vec::new());
            resource.configure(2);
        }
    }
}
impl Dispatch<zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, ()> for ExtMockCompositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
        req: zxdg_decoration_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zxdg_decoration_manager_v1::Request::GetToplevelDecoration { id, .. } = req {
            let d = di.init(id, ());
            d.configure(zxdg_toplevel_decoration_v1::Mode::ServerSide);
        }
    }
}
impl Dispatch<zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1,
        req: zxdg_toplevel_decoration_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zxdg_toplevel_decoration_v1::Request::SetMode { mode } = req
            && let WEnum::Value(m) = mode
        {
            state.trace.lock().unwrap().decoration_modes.push(m as u32);
        }
    }
}

// --- wl_data_device DnD ---

impl Dispatch<wl_data_device_manager::WlDataDeviceManager, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wl_data_device_manager::WlDataDeviceManager,
        req: wl_data_device_manager::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_data_device_manager::Request::GetDataDevice { id, .. } => {
                state.data_device = Some(di.init(id, ()));
            }
            wl_data_device_manager::Request::CreateDataSource { id } => {
                di.init(id, ());
            }
            _ => {}
        }
    }
}
impl Dispatch<wl_data_offer::WlDataOffer, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wl_data_offer::WlDataOffer,
        req: wl_data_offer::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            wl_data_offer::Request::Accept { mime_type, .. } => {
                state
                    .trace
                    .lock()
                    .unwrap()
                    .dnd_accepted_mimes
                    .push(mime_type);
            }
            wl_data_offer::Request::Receive { fd, .. } => {
                state.trace.lock().unwrap().dnd_receives += 1;
                {
                    let mut f = std::fs::File::from(fd);
                    let _ = f.write_all(b"file:///tmp/waywi-dnd-ok.txt");
                }
                state.dnd_pipe_closed = true;
            }
            wl_data_offer::Request::Finish => {
                let mut tr = state.trace.lock().unwrap();
                tr.dnd_finished += 1;
                tr.dnd_finished_after_pipe_closed = state.dnd_pipe_closed;
            }
            _ => {}
        }
    }
}

// --- wp_cursor_shape_v1 ---

#[cfg(feature = "cursor-shape")]
impl_simple_global!(
    ExtMockCompositor,
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1
);
#[cfg(feature = "cursor-shape")]
impl Dispatch<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1, ()> for ExtMockCompositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
        req: wp_cursor_shape_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let wp_cursor_shape_manager_v1::Request::GetPointer {
            cursor_shape_device,
            ..
        } = req
        {
            di.init(cursor_shape_device, ());
        }
    }
}
#[cfg(feature = "cursor-shape")]
impl Dispatch<wp_cursor_shape_device_v1::WpCursorShapeDeviceV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
        req: wp_cursor_shape_device_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let wp_cursor_shape_device_v1::Request::SetShape { shape, .. } = req
            && let WEnum::Value(sh) = shape
        {
            state.trace.lock().unwrap().cursor_shapes.push(sh as u32);
        }
    }
}

// --- ext_session_lock_v1 ---

#[cfg(feature = "session-lock")]
impl_simple_global!(
    ExtMockCompositor,
    ext_session_lock_manager_v1::ExtSessionLockManagerV1
);
#[cfg(feature = "session-lock")]
impl Dispatch<ext_session_lock_manager_v1::ExtSessionLockManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_session_lock_manager_v1::ExtSessionLockManagerV1,
        req: ext_session_lock_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let ext_session_lock_manager_v1::Request::Lock { id } = req {
            let lock = di.init(id, ());
            state.trace.lock().unwrap().session_locks_created += 1;
            lock.locked();
        }
    }
}
#[cfg(feature = "session-lock")]
impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        req: ext_session_lock_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            ext_session_lock_v1::Request::GetLockSurface { id, surface, .. } => {
                state.lock_wl_surface_id = Some(surface.id());
                state.lock_acked = false;
                let ls = di.init(id, ());
                ls.configure(42, 1920, 1080);
            }
            ext_session_lock_v1::Request::UnlockAndDestroy => {
                state.trace.lock().unwrap().session_unlock_and_destroy += 1;
            }
            _ => {}
        }
    }
}
#[cfg(feature = "session-lock")]
impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        req: ext_session_lock_surface_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_session_lock_surface_v1::Request::AckConfigure { .. } = req {
            state.lock_acked = true;
            state.trace.lock().unwrap().session_lock_surfaces_acked += 1;
        }
    }
}

// --- ext_image_copy_capture_v1 & zwlr_screencopy_manager_v1 ---

#[cfg(feature = "screencopy")]
impl_simple_global!(
    ExtMockCompositor,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1
);
#[cfg(feature = "screencopy")]
impl_simple_global!(
    ExtMockCompositor,
    ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1
);
#[cfg(feature = "screencopy")]
impl_simple_global!(
    ExtMockCompositor,
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1
);
#[cfg(feature = "screencopy")]
impl Dispatch<ext_image_capture_source_v1::ExtImageCaptureSourceV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        req: ext_image_capture_source_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_capture_source_v1::Request::Destroy = req {
            state.trace.lock().unwrap().ext_sources_destroyed += 1;
        }
    }
}

#[cfg(feature = "screencopy")]
impl Dispatch<ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, ()>
    for ExtMockCompositor
{
    fn request(
        _: &mut Self,
        _: &Client,
        _: &ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
        req: ext_output_image_capture_source_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let ext_output_image_capture_source_manager_v1::Request::CreateSource {
            source, ..
        } = req
        {
            di.init(source, ());
        }
    }
}
#[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
impl_simple_global!(
    ExtMockCompositor,
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1
);
#[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
impl Dispatch<
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    (),
> for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
        req: ext_foreign_toplevel_image_capture_source_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let ext_foreign_toplevel_image_capture_source_manager_v1::Request::CreateSource {
            source,
            ..
        } = req
        {
            di.init(source, ());
            state.trace.lock().unwrap().ext_toplevel_sources_created += 1;
        }
    }
}

#[cfg(feature = "screencopy")]
impl Dispatch<ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
        req: ext_image_copy_capture_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let ext_image_copy_capture_manager_v1::Request::CreateSession { session, .. } = req {
            let s = di.init(session, ());
            state.trace.lock().unwrap().ext_sessions_created += 1;
            s.buffer_size(2, 2);
            s.shm_format(wl_shm::Format::Xrgb8888);
            s.done();
            state.ext_last_session = Some(s);
        }
    }
}
#[cfg(feature = "screencopy")]
impl Dispatch<ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
        req: ext_image_copy_capture_session_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            ext_image_copy_capture_session_v1::Request::CreateFrame { frame } => {
                di.init(frame, ());
            }
            ext_image_copy_capture_session_v1::Request::Destroy => {
                state.trace.lock().unwrap().ext_sessions_destroyed += 1;
            }
            _ => {}
        }
    }
}
#[cfg(feature = "screencopy")]
impl Dispatch<ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
        req: ext_image_copy_capture_frame_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            ext_image_copy_capture_frame_v1::Request::AttachBuffer { buffer } => {
                state.ext_attached_buf = Some(buffer.id());
            }
            ext_image_copy_capture_frame_v1::Request::DamageBuffer { .. } => {
                state.trace.lock().unwrap().ext_damage_buffer_requests += 1;
            }
            ext_image_copy_capture_frame_v1::Request::Capture => {
                let should_fail_constraints = (state.cfg.ext_fail_first_buffer_constraints
                    && !state.ext_constraints_failed_once)
                    || (state.cfg.ext_fail_constraints_on_frame == Some(state.ext_capture_count)
                        && !state.ext_constraints_failed_once);
                if should_fail_constraints {
                    state.ext_constraints_failed_once = true;
                    state.ext_attached_buf = None;
                    state.trace.lock().unwrap().ext_buffer_constraints_failures += 1;
                    if let Some(ref s) = state.ext_last_session {
                        s.buffer_size(3, 2);
                        s.shm_format(wl_shm::Format::Xrgb8888);
                        s.done();
                    }
                    resource
                        .failed(ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints);
                    return;
                }
                let frame_idx = state.ext_capture_count;
                state.ext_capture_count += 1;
                state.trace.lock().unwrap().ext_frames_captured += 1;
                if let Some(bid) = state.ext_attached_buf.take() {
                    // XRGB8888 little-endian memory bytes: [B, G, R, X]
                    let r_val = if state.cfg.ext_stream_send_damage {
                        10u8.wrapping_add((frame_idx as u8).saturating_mul(5))
                    } else {
                        10
                    };
                    write_shm_buffer(&state.pools, &state.buffers, &bid, |x, y| {
                        [30 + x as u8, 20 + y as u8, r_val, 0]
                    });
                }
                if let Some(t) = state.cfg.ext_screencopy_transform {
                    resource.transform(t);
                }
                if state.cfg.ext_stream_send_damage {
                    resource.damage(1, 0, 1, 1);
                }
                resource.ready();
                if state.cfg.ext_stream_stop_after_frames == Some(state.ext_capture_count)
                    && let Some(ref s) = state.ext_last_session
                {
                    s.stopped();
                }
            }
            _ => {}
        }
    }
}

#[cfg(feature = "screencopy")]
impl Dispatch<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, ()> for ExtMockCompositor {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
        req: zwlr_screencopy_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        let frame = match req {
            zwlr_screencopy_manager_v1::Request::CaptureOutput { frame, .. }
            | zwlr_screencopy_manager_v1::Request::CaptureOutputRegion { frame, .. } => {
                di.init(frame, ())
            }
            _ => return,
        };
        frame.buffer(wl_shm::Format::Argb8888, 2, 2, 8);
        frame.buffer_done();
    }
}
#[cfg(feature = "screencopy")]
impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        resource: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1,
        req: zwlr_screencopy_frame_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        let (buf_id, is_with_damage) = match req {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                state.trace.lock().unwrap().wlr_copy_requests += 1;
                (buffer.id(), false)
            }
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                state.trace.lock().unwrap().wlr_copy_with_damage_requests += 1;
                (buffer.id(), true)
            }
            _ => return,
        };
        write_shm_buffer(&state.pools, &state.buffers, &buf_id, |_x, y| {
            if y == 1 {
                [0, 0, 200, 255]
            } else {
                [200, 0, 0, 255]
            }
        });
        resource.flags(zwlr_screencopy_frame_v1::Flags::YInvert);
        if is_with_damage {
            resource.damage(0, 0, 1, 1);
        }
        resource.ready(0, 1, 0);
    }
}

// --- Foreign toplevel (wlr + ext) ---

#[cfg(feature = "foreign-toplevel")]
impl_noop_dispatch!(
    ExtMockCompositor,
    zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1
);
#[cfg(feature = "foreign-toplevel")]
impl_noop_dispatch!(
    ExtMockCompositor,
    ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1
);
#[cfg(feature = "foreign-toplevel")]
impl_noop_dispatch!(
    ExtMockCompositor,
    ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1
);

#[cfg(feature = "foreign-toplevel")]
impl GlobalDispatch<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, ()>
    for ExtMockCompositor
{
    fn bind(
        _: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        r: New<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let mgr = di.init(r, ());
        if let Ok(h) = client
            .create_resource::<zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, _, Self>(
                dh,
                3,
                (),
            )
        {
            mgr.toplevel(&h);
            h.title("Terminal".into());
            h.app_id("foot".into());
            let activated = (zwlr_foreign_toplevel_handle_v1::State::Activated as u32)
                .to_ne_bytes()
                .to_vec();
            h.state(activated);
            h.done();
        }
    }
}
#[cfg(feature = "foreign-toplevel")]
impl Dispatch<zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1,
        req: zwlr_foreign_toplevel_handle_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            zwlr_foreign_toplevel_handle_v1::Request::Activate { .. } => {
                state.trace.lock().unwrap().ft_activated += 1;
            }
            zwlr_foreign_toplevel_handle_v1::Request::SetMaximized => {
                state.trace.lock().unwrap().ft_maximized += 1;
            }
            zwlr_foreign_toplevel_handle_v1::Request::Close => {
                state.trace.lock().unwrap().ft_closed += 1;
            }
            _ => {}
        }
    }
}

#[cfg(feature = "foreign-toplevel")]
impl GlobalDispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()>
    for ExtMockCompositor
{
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        r: New<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let list = di.init(r, ());
        if let Ok(h) = client
            .create_resource::<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, _, Self>(
                dh,
                1,
                (),
            )
        {
            list.toplevel(&h);
            h.identifier("ext-win-42".into());
            h.title("Browser".into());
            h.app_id("firefox".into());
            h.done();
        }
        if state.cfg.enable_wlr_foreign_toplevel
            && let Ok(h2) = client
                .create_resource::<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, _, Self>(
                    dh,
                    1,
                    (),
                )
        {
            list.toplevel(&h2);
            h2.identifier("ext-term-1".into());
            h2.title("Terminal".into());
            h2.app_id("foot".into());
            h2.done();
        }
    }
}

// --- ext_workspace_v1 ---

#[cfg(feature = "ext-workspace")]
impl GlobalDispatch<ext_workspace_manager_v1::ExtWorkspaceManagerV1, ()> for ExtMockCompositor {
    fn bind(
        _: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        r: New<ext_workspace_manager_v1::ExtWorkspaceManagerV1>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let mgr = di.init(r, ());
        if let (Ok(g), Ok(w)) = (
            client.create_resource::<ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1, _, Self>(
                dh, 1, (),
            ),
            client.create_resource::<ext_workspace_handle_v1::ExtWorkspaceHandleV1, _, Self>(
                dh, 1, (),
            ),
        ) {
            mgr.workspace_group(&g);
            mgr.workspace(&w);
            g.capabilities(ext_workspace_group_handle_v1::GroupCapabilities::CreateWorkspace);
            g.workspace_enter(&w);
            w.id("ws-1".into());
            w.name("1".into());
            w.state(ext_workspace_handle_v1::State::Active);
            w.capabilities(
                ext_workspace_handle_v1::WorkspaceCapabilities::Activate
                    | ext_workspace_handle_v1::WorkspaceCapabilities::Remove,
            );
            mgr.done();
        }
    }
}
#[cfg(feature = "ext-workspace")]
impl Dispatch<ext_workspace_manager_v1::ExtWorkspaceManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_workspace_manager_v1::ExtWorkspaceManagerV1,
        req: ext_workspace_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_manager_v1::Request::Commit = req {
            state.trace.lock().unwrap().ws_commits += 1;
        }
    }
}
#[cfg(feature = "ext-workspace")]
impl Dispatch<ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_workspace_group_handle_v1::ExtWorkspaceGroupHandleV1,
        req: ext_workspace_group_handle_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_group_handle_v1::Request::CreateWorkspace { workspace } = req {
            state.trace.lock().unwrap().ws_created.push(workspace);
        }
    }
}
#[cfg(feature = "ext-workspace")]
impl Dispatch<ext_workspace_handle_v1::ExtWorkspaceHandleV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_workspace_handle_v1::ExtWorkspaceHandleV1,
        req: ext_workspace_handle_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_handle_v1::Request::Activate = req {
            state.trace.lock().unwrap().ws_activated += 1;
        }
    }
}

// --- zwp_idle_inhibit_manager_v1 ---

#[cfg(feature = "idle-inhibit")]
impl_simple_global!(
    ExtMockCompositor,
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1
);
#[cfg(feature = "idle-inhibit")]
impl Dispatch<zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        req: zwp_idle_inhibit_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwp_idle_inhibit_manager_v1::Request::CreateInhibitor { id, .. } = req {
            di.init(id, ());
            state.trace.lock().unwrap().idle_inhibitors_created += 1;
        }
    }
}
#[cfg(feature = "idle-inhibit")]
impl Dispatch<zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
        req: zwp_idle_inhibitor_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwp_idle_inhibitor_v1::Request::Destroy = req {
            state.trace.lock().unwrap().idle_inhibitors_destroyed += 1;
        }
    }
}

// --- zwp_virtual_keyboard_v1 ---

#[cfg(feature = "virtual-keyboard")]
impl_simple_global!(
    ExtMockCompositor,
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1
);
#[cfg(feature = "virtual-keyboard")]
impl Dispatch<zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, ()>
    for ExtMockCompositor
{
    fn request(
        _: &mut Self,
        _: &Client,
        _: &zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
        req: zwp_virtual_keyboard_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwp_virtual_keyboard_manager_v1::Request::CreateVirtualKeyboard { id, .. } = req {
            di.init(id, ());
        }
    }
}
#[cfg(feature = "virtual-keyboard")]
impl Dispatch<zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
        req: zwp_virtual_keyboard_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            zwp_virtual_keyboard_v1::Request::Keymap { fd, size, .. } => {
                assert!(size > 16);
                let mut text = String::new();
                let mut f = std::fs::File::from(fd);
                let _ = f.read_to_string(&mut text);
                let mut tr = state.trace.lock().unwrap();
                tr.vk_keymaps_received += 1;
                tr.vk_keymap_starts_with_xkb = text.trim_start().starts_with("xkb_keymap");
            }
            zwp_virtual_keyboard_v1::Request::Key { key, state: st, .. } => {
                state.trace.lock().unwrap().vk_keys_received.push((key, st));
            }
            zwp_virtual_keyboard_v1::Request::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            } => {
                state.trace.lock().unwrap().vk_modifiers_received.push((
                    mods_depressed,
                    mods_latched,
                    mods_locked,
                    group,
                ));
            }
            _ => {}
        }
    }
}

// --- zwp_input_method_v2 ---

#[cfg(feature = "input-method")]
impl_simple_global!(
    ExtMockCompositor,
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2
);
#[cfg(feature = "input-method")]
impl Dispatch<zwp_input_method_manager_v2::ZwpInputMethodManagerV2, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
        req: zwp_input_method_manager_v2::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwp_input_method_manager_v2::Request::GetInputMethod { input_method, .. } = req {
            let im = di.init(input_method, ());
            state.trace.lock().unwrap().im_created += 1;
            if state.cfg.im_send_unavailable {
                im.unavailable();
            } else {
                im.activate();
                im.surrounding_text("hello ".to_owned(), 6, 6);
                im.text_change_cause(ServerChangeCause::Other);
                im.content_type(
                    ServerContentHint::SensitiveData,
                    ServerContentPurpose::Email,
                );
                im.done();
            }
        }
    }
}
#[cfg(feature = "input-method")]
impl Dispatch<zwp_input_method_v2::ZwpInputMethodV2, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_input_method_v2::ZwpInputMethodV2,
        req: zwp_input_method_v2::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            zwp_input_method_v2::Request::CommitString { text } => {
                state.trace.lock().unwrap().im_committed_strings.push(text);
            }
            zwp_input_method_v2::Request::SetPreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                state
                    .trace
                    .lock()
                    .unwrap()
                    .im_preedits
                    .push((text, cursor_begin, cursor_end));
            }
            zwp_input_method_v2::Request::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                state
                    .trace
                    .lock()
                    .unwrap()
                    .im_deletes
                    .push((before_length, after_length));
            }
            zwp_input_method_v2::Request::Commit { serial } => {
                state.trace.lock().unwrap().im_commit_serials.push(serial);
            }
            zwp_input_method_v2::Request::Destroy => {
                state.trace.lock().unwrap().im_destroyed += 1;
            }
            _ => {}
        }
    }
}

// --- zwp_pointer_constraints_v1 & zwp_relative_pointer_v1 ---

#[cfg(feature = "pointer-constraints")]
impl_simple_global!(
    ExtMockCompositor,
    zwp_pointer_constraints_v1::ZwpPointerConstraintsV1
);
#[cfg(feature = "pointer-constraints")]
impl_simple_global!(
    ExtMockCompositor,
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1
);
#[cfg(feature = "pointer-constraints")]
impl_noop_dispatch!(
    ExtMockCompositor,
    zwp_confined_pointer_v1::ZwpConfinedPointerV1
);
#[cfg(feature = "pointer-constraints")]
impl_noop_dispatch!(
    ExtMockCompositor,
    zwp_relative_pointer_v1::ZwpRelativePointerV1
);

#[cfg(feature = "pointer-constraints")]
impl Dispatch<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
        req: zwp_pointer_constraints_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            zwp_pointer_constraints_v1::Request::LockPointer { id, .. } => {
                let lp = di.init(id, ());
                state.trace.lock().unwrap().pointer_locks_created += 1;
                lp.locked();
            }
            zwp_pointer_constraints_v1::Request::ConfinePointer { id, .. } => {
                let cp = di.init(id, ());
                state.trace.lock().unwrap().pointer_confines_created += 1;
                cp.confined();
            }
            _ => {}
        }
    }
}
#[cfg(feature = "pointer-constraints")]
impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        req: zwp_locked_pointer_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let zwp_locked_pointer_v1::Request::Destroy = req {
            state.trace.lock().unwrap().pointer_locks_destroyed += 1;
        }
    }
}
#[cfg(feature = "pointer-constraints")]
impl Dispatch<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        req: zwp_relative_pointer_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwp_relative_pointer_manager_v1::Request::GetRelativePointer { id, .. } = req {
            state.rel_pointer = Some(di.init(id, ()));
        }
    }
}

#[cfg(feature = "background-effect")]
impl GlobalDispatch<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ()>
    for ExtMockCompositor
{
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        res: New<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let mgr = di.init(res, ());
        mgr.capabilities(ext_background_effect_manager_v1::Capability::Blur);
    }
}
#[cfg(feature = "background-effect")]
impl Dispatch<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
        req: ext_background_effect_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let ext_background_effect_manager_v1::Request::GetBackgroundEffect { id, .. } = req {
            let _ = di.init(id, ());
            state.trace.lock().unwrap().bg_blur_surfaces_created += 1;
        }
    }
}
#[cfg(feature = "background-effect")]
impl Dispatch<ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
        req: ext_background_effect_surface_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            ext_background_effect_surface_v1::Request::SetBlurRegion { region: Some(_) } => {
                state.trace.lock().unwrap().bg_blur_regions_set += 1;
            }
            ext_background_effect_surface_v1::Request::Destroy => {
                state.trace.lock().unwrap().bg_blur_surfaces_destroyed += 1;
            }
            _ => {}
        }
    }
}

#[cfg(feature = "toplevel-icon")]
impl_simple_global!(
    ExtMockCompositor,
    xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1
);
#[cfg(feature = "toplevel-icon")]
impl Dispatch<xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
        req: xdg_toplevel_icon_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            xdg_toplevel_icon_manager_v1::Request::CreateIcon { id } => {
                let _ = di.init(id, ());
            }
            xdg_toplevel_icon_manager_v1::Request::SetIcon { .. } => {
                state.trace.lock().unwrap().toplevel_icon_set_calls += 1;
            }
            _ => {}
        }
    }
}
#[cfg(feature = "toplevel-icon")]
impl Dispatch<xdg_toplevel_icon_v1::XdgToplevelIconV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &xdg_toplevel_icon_v1::XdgToplevelIconV1,
        req: xdg_toplevel_icon_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let xdg_toplevel_icon_v1::Request::SetName { icon_name } = req {
            state
                .trace
                .lock()
                .unwrap()
                .toplevel_icon_names
                .push(icon_name);
        }
    }
}

#[cfg(feature = "gamma-control")]
impl_simple_global!(
    ExtMockCompositor,
    zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1
);
#[cfg(feature = "gamma-control")]
impl Dispatch<zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1,
        req: zwlr_gamma_control_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, .. } = req {
            let ctl = di.init(id, ());
            state.trace.lock().unwrap().gamma_controls_created += 1;
            ctl.gamma_size(256);
        }
    }
}
#[cfg(feature = "gamma-control")]
impl Dispatch<zwlr_gamma_control_v1::ZwlrGammaControlV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwlr_gamma_control_v1::ZwlrGammaControlV1,
        req: zwlr_gamma_control_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            zwlr_gamma_control_v1::Request::SetGamma { fd } => {
                let mut f = std::fs::File::from(fd);
                let mut bytes = Vec::new();
                let _ = f.read_to_end(&mut bytes);
                state
                    .trace
                    .lock()
                    .unwrap()
                    .gamma_table_bytes
                    .push(bytes.len());
            }
            zwlr_gamma_control_v1::Request::Destroy => {
                state.trace.lock().unwrap().gamma_controls_destroyed += 1;
            }
            _ => {}
        }
    }
}

#[cfg(feature = "output-power")]
impl_simple_global!(
    ExtMockCompositor,
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1
);
#[cfg(feature = "output-power")]
impl Dispatch<zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1,
        req: zwlr_output_power_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_power_manager_v1::Request::GetOutputPower { id, .. } = req {
            let pwr = di.init(id, ());
            state.trace.lock().unwrap().output_powers_created += 1;
            pwr.mode(zwlr_output_power_v1::Mode::On);
        }
    }
}
#[cfg(feature = "output-power")]
impl Dispatch<zwlr_output_power_v1::ZwlrOutputPowerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        res: &zwlr_output_power_v1::ZwlrOutputPowerV1,
        req: zwlr_output_power_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            zwlr_output_power_v1::Request::SetMode {
                mode: WEnum::Value(m),
            } => {
                state
                    .trace
                    .lock()
                    .unwrap()
                    .output_power_modes_set
                    .push(u32::from(m));
                res.mode(m);
            }
            zwlr_output_power_v1::Request::Destroy => {
                state.trace.lock().unwrap().output_powers_destroyed += 1;
            }
            _ => {}
        }
    }
}

#[cfg(feature = "color-management")]
impl GlobalDispatch<wp_color_manager_v1::WpColorManagerV1, ()> for ExtMockCompositor {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        res: New<wp_color_manager_v1::WpColorManagerV1>,
        _: &(),
        di: &mut DataInit<'_, Self>,
    ) {
        let mgr = di.init(res, ());
        mgr.supported_feature(wp_color_manager_v1::Feature::Parametric);
        mgr.supported_primaries_named(wp_color_manager_v1::Primaries::DisplayP3);
        mgr.supported_primaries_named(wp_color_manager_v1::Primaries::Srgb);
        mgr.supported_tf_named(wp_color_manager_v1::TransferFunction::Srgb);
        mgr.supported_intent(wp_color_manager_v1::RenderIntent::Perceptual);
        mgr.done();
    }
}
#[cfg(feature = "color-management")]
impl Dispatch<wp_color_manager_v1::WpColorManagerV1, ()> for ExtMockCompositor {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wp_color_manager_v1::WpColorManagerV1,
        req: wp_color_manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        match req {
            wp_color_manager_v1::Request::GetSurface { id, .. } => {
                let _ = di.init(id, ());
                state.trace.lock().unwrap().color_surfaces_created += 1;
            }
            wp_color_manager_v1::Request::CreateParametricCreator { obj } => {
                let _ = di.init(obj, ());
            }
            _ => {}
        }
    }
}
#[cfg(feature = "color-management")]
impl Dispatch<wp_color_management_surface_v1::WpColorManagementSurfaceV1, ()>
    for ExtMockCompositor
{
    fn request(
        state: &mut Self,
        _: &Client,
        _: &wp_color_management_surface_v1::WpColorManagementSurfaceV1,
        req: wp_color_management_surface_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            wp_color_management_surface_v1::Request::SetImageDescription { .. } => {
                state.trace.lock().unwrap().color_descs_applied += 1;
            }
            wp_color_management_surface_v1::Request::Destroy => {
                state.trace.lock().unwrap().color_surfaces_destroyed += 1;
            }
            _ => {}
        }
    }
}
#[cfg(feature = "color-management")]
impl Dispatch<wp_image_description_creator_params_v1::WpImageDescriptionCreatorParamsV1, ()>
    for ExtMockCompositor
{
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wp_image_description_creator_params_v1::WpImageDescriptionCreatorParamsV1,
        req: wp_image_description_creator_params_v1::Request,
        _: &(),
        _: &DisplayHandle,
        di: &mut DataInit<'_, Self>,
    ) {
        if let wp_image_description_creator_params_v1::Request::Create { image_description } = req {
            let desc = di.init(image_description, ());
            desc.ready(1);
        }
    }
}
#[cfg(feature = "color-management")]
impl_noop_dispatch!(
    ExtMockCompositor,
    wp_image_description_v1::WpImageDescriptionV1
);

fn spawn_ext_mock(
    cfg: ExtServerCfg,
) -> (
    Connection,
    Arc<Mutex<ExtTrace>>,
    Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    let (server_sock, client_sock) = UnixStream::pair().expect("socketpair");
    let trace = Arc::new(Mutex::new(ExtTrace::default()));
    let trace_srv = Arc::clone(&trace);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let handle = std::thread::spawn(move || {
        let mut display: Display<ExtMockCompositor> = Display::new().unwrap();
        let mut dh = display.handle();
        dh.create_global::<ExtMockCompositor, wl_compositor::WlCompositor, _>(5, ());
        dh.create_global::<ExtMockCompositor, wl_shm::WlShm, _>(1, ());
        dh.create_global::<ExtMockCompositor, wl_output::WlOutput, _>(4, ());
        dh.create_global::<ExtMockCompositor, wl_seat::WlSeat, _>(7, ());
        dh.create_global::<ExtMockCompositor, zwlr_layer_shell_v1::ZwlrLayerShellV1, _>(4, ());
        dh.create_global::<ExtMockCompositor, xdg_wm_base::XdgWmBase, _>(5, ());

        if cfg.enable_xdg_decoration {
            dh.create_global::<ExtMockCompositor, zxdg_decoration_manager_v1::ZxdgDecorationManagerV1, _>(1, ());
        }
        if cfg.enable_dnd {
            dh.create_global::<ExtMockCompositor, wl_data_device_manager::WlDataDeviceManager, _>(
                3,
                (),
            );
        }
        #[cfg(feature = "cursor-shape")]
        if cfg.enable_cursor_shape {
            dh.create_global::<ExtMockCompositor, wp_cursor_shape_manager_v1::WpCursorShapeManagerV1, _>(2, ());
        }
        #[cfg(feature = "session-lock")]
        if cfg.enable_session_lock {
            dh.create_global::<ExtMockCompositor, ext_session_lock_manager_v1::ExtSessionLockManagerV1, _>(1, ());
        }
        #[cfg(feature = "screencopy")]
        if cfg.enable_ext_screencopy {
            dh.create_global::<ExtMockCompositor, ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1, _>(1, ());
            dh.create_global::<ExtMockCompositor, ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1, _>(1, ());
        }
        #[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
        if cfg.enable_ext_toplevel_screencopy {
            dh.create_global::<ExtMockCompositor, ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1, _>(1, ());
        }
        #[cfg(feature = "screencopy")]
        if cfg.enable_wlr_screencopy {
            dh.create_global::<ExtMockCompositor, zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, _>(3, ());
        }
        #[cfg(feature = "foreign-toplevel")]
        if cfg.enable_wlr_foreign_toplevel {
            dh.create_global::<ExtMockCompositor, zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, _>(3, ());
        }
        #[cfg(feature = "foreign-toplevel")]
        if cfg.enable_ext_foreign_toplevel {
            dh.create_global::<ExtMockCompositor, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, _>(1, ());
        }
        #[cfg(feature = "ext-workspace")]
        if cfg.enable_ext_workspace {
            dh.create_global::<ExtMockCompositor, ext_workspace_manager_v1::ExtWorkspaceManagerV1, _>(1, ());
        }
        #[cfg(feature = "background-effect")]
        if cfg.enable_background_effect {
            dh.create_global::<ExtMockCompositor, ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, _>(1, ());
        }
        #[cfg(feature = "toplevel-icon")]
        if cfg.enable_toplevel_icon {
            dh.create_global::<ExtMockCompositor, xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, _>(1, ());
        }
        #[cfg(feature = "gamma-control")]
        if cfg.enable_gamma_control {
            dh.create_global::<ExtMockCompositor, zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, _>(1, ());
        }
        #[cfg(feature = "output-power")]
        if cfg.enable_output_power {
            dh.create_global::<ExtMockCompositor, zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1, _>(1, ());
        }
        #[cfg(feature = "color-management")]
        if cfg.enable_color_management {
            dh.create_global::<ExtMockCompositor, wp_color_manager_v1::WpColorManagerV1, _>(1, ());
        }
        #[cfg(feature = "idle-inhibit")]
        if cfg.enable_idle_inhibit {
            dh.create_global::<ExtMockCompositor, zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, _>(1, ());
        }
        #[cfg(feature = "virtual-keyboard")]
        if cfg.enable_virtual_keyboard {
            dh.create_global::<ExtMockCompositor, zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, _>(1, ());
        }
        #[cfg(feature = "input-method")]
        if cfg.enable_input_method {
            dh.create_global::<ExtMockCompositor, zwp_input_method_manager_v2::ZwpInputMethodManagerV2, _>(1, ());
        }
        #[cfg(feature = "pointer-constraints")]
        if cfg.enable_pointer_constraints {
            dh.create_global::<ExtMockCompositor, zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, _>(1, ());
            dh.create_global::<ExtMockCompositor, zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, _>(1, ());
        }

        let _ = dh.insert_client(server_sock, Arc::new(DummyClientData));
        let mut state = ExtMockCompositor {
            cfg,
            trace: trace_srv,
            last_wl_surface: None,
            wl_pointer: None,
            data_device: None,
            pending_frame_cbs: Vec::new(),
            pools: HashMap::new(),
            buffers: HashMap::new(),
            cursor_motion_sent: false,
            dnd_sent: false,
            dnd_pipe_closed: false,
            #[cfg(feature = "session-lock")]
            lock_wl_surface_id: None,
            #[cfg(feature = "session-lock")]
            lock_acked: false,
            #[cfg(feature = "pointer-constraints")]
            rel_pointer: None,
            #[cfg(feature = "pointer-constraints")]
            rel_motion_sent: false,
            #[cfg(feature = "screencopy")]
            ext_attached_buf: None,
            #[cfg(feature = "screencopy")]
            ext_last_session: None,
            #[cfg(feature = "screencopy")]
            ext_constraints_failed_once: false,
            #[cfg(feature = "screencopy")]
            ext_capture_count: 0,
        };

        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while !stop_srv.load(std::sync::atomic::Ordering::Relaxed)
            && std::time::Instant::now() < deadline
        {
            let _ = display.dispatch_clients(&mut state);
            for cb in state.pending_frame_cbs.drain(..) {
                cb.done(16);
            }
            let _ = display.flush_clients();
            let _ = rustix::event::poll(
                &mut [rustix::event::PollFd::new(
                    &display.backend().poll_fd(),
                    rustix::event::PollFlags::IN,
                )],
                Some(&rustix::event::Timespec {
                    tv_sec: 0,
                    tv_nsec: 2_000_000,
                }),
            );
        }
        let _ = display.dispatch_clients(&mut state);
        let _ = display.flush_clients();
    });

    let conn = Connection::from_socket(client_sock).expect("client connection");
    (conn, trace, stop, handle)
}

#[cfg(feature = "cursor-shape")]
#[test]
fn cursor_shape_and_hidden_cursor_wire_protocol() {
    struct State;
    #[derive(Clone)]
    enum Msg {
        Quit,
    }
    struct CursorApp;
    impl Application for CursorApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::CursorShape));
            ctx.after(Duration::from_millis(120), Msg::Quit);
            Ok(State)
        }
        fn update(
            _: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("cur", Output::Primary)
                    .size((300.logical_px(), 100.logical_px()))
                    .cursor(CursorShape::Crosshair)
                    .child(
                        Container::new()
                            .position(Position::Absolute {
                                x: 100.logical_px(),
                                y: 0.logical_px(),
                            })
                            .size((80.logical_px(), 100.logical_px()))
                            .cursor(CursorShape::Pointer),
                    )
                    .child(
                        Container::new()
                            .position(Position::Absolute {
                                x: 200.logical_px(),
                                y: 0.logical_px(),
                            })
                            .size((80.logical_px(), 100.logical_px()))
                            .cursor(CursorShape::Hidden),
                    ),
            );
            s
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_cursor_shape: true,
        send_cursor_motion: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<CursorApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();
    let tr = trace.lock().unwrap();
    assert!(
        tr.cursor_shapes
            .contains(&(wp_cursor_shape_device_v1::Shape::Crosshair as u32))
    );
    assert!(
        tr.cursor_shapes
            .contains(&(wp_cursor_shape_device_v1::Shape::Pointer as u32))
    );
    assert!(tr.cursor_hidden_count >= 1);
}

#[cfg(feature = "session-lock")]
#[test]
fn session_lock_locks_acks_on_commit_and_unlocks_cleanly() {
    static LOCKED_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    struct State {
        locked: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Lock(SessionLockEvent),
        Unlock,
        Quit,
    }
    struct LockApp;
    impl Application for LockApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::SessionLock));
            Ok(State { locked: true })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Lock(SessionLockEvent::Locked) => {
                    LOCKED_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
                    ctx.after(Duration::from_millis(60), Msg::Unlock);
                }
                Msg::Lock(SessionLockEvent::Finished) => ctx.quit(),
                Msg::Unlock => {
                    state.locked = false;
                    ctx.after(Duration::from_millis(40), Msg::Quit);
                }
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }
        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            if state.locked {
                s.push(Surface::session_lock("lock", Output::All).background(Color::BLACK));
            }
            s
        }
        fn subscriptions(_: &Self::State) -> Subscriptions<Self::Message> {
            let mut subs = Subscriptions::new();
            subs.push(SessionLock::subscribe(Msg::Lock));
            subs
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_session_lock: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<LockApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();
    assert!(LOCKED_SEEN.load(std::sync::atomic::Ordering::SeqCst));
    let tr = trace.lock().unwrap();
    assert_eq!(tr.session_locks_created, 1);
    assert_eq!(tr.session_lock_surfaces_acked, 1);
    assert_eq!(
        tr.session_lock_commit_before_ack, 0,
        "ext_session_lock_surface_v1 must never commit before ack_configure"
    );
    assert_eq!(tr.session_unlock_and_destroy, 1);
}

#[cfg(feature = "screencopy")]
#[test]
fn screencopy_ext_with_transform_and_wlr_y_invert() {
    static EXT_PIXEL: Mutex<Option<[u8; 4]>> = Mutex::new(None);
    static WLR_TOP_PIXEL: Mutex<Option<[u8; 4]>> = Mutex::new(None);

    struct State;
    #[derive(Clone)]
    enum Msg {
        Captured(std::result::Result<ScreencopyFrame, String>),
    }
    struct ExtCapApp;
    impl Application for ExtCapApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::Screencopy));
            ctx.capture_screen(
                ScreencopyTarget::Output(Output::Primary),
                ScreencopyOptions::new().overlay_cursor(true),
                |res| Msg::Captured(res.map_err(|e| e.to_string())),
            );
            Ok(State)
        }
        fn update(
            _: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            let Msg::Captured(res) = msg;
            let frame = res.expect("ext screencopy ok");
            // With Transform::_180 on 2x2 buffer where buffer(x,y) = [B=30+x, G=20+y, R=10, X=0]:
            // upright (0,0) reads buffer (1,1) = [B=31, G=21, R=10] -> RGBA [10, 21, 31, 255].
            *EXT_PIXEL.lock().unwrap() = frame.pixel_rgba(0, 0);
            ctx.quit();
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    let (conn, _trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_ext_screencopy: true,
        ext_screencopy_transform: Some(wl_output::Transform::_180),
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<ExtCapApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();
    assert_eq!(*EXT_PIXEL.lock().unwrap(), Some([10, 21, 31, 255]));

    struct WlrCapApp;
    impl Application for WlrCapApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::Screencopy));
            ctx.capture_screen(
                ScreencopyTarget::Output(Output::Primary),
                ScreencopyOptions::new(),
                |res| Msg::Captured(res.map_err(|e| e.to_string())),
            );
            Ok(State)
        }
        fn update(
            _: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            let Msg::Captured(res) = msg;
            let frame = res.expect("wlr screencopy ok");
            *WLR_TOP_PIXEL.lock().unwrap() = frame.pixel_rgba(0, 0);
            ctx.quit();
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    let (conn2, _trace2, stop2, srv2) = spawn_ext_mock(ExtServerCfg {
        enable_wlr_screencopy: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<WlrCapApp>(conn2)
        .unwrap();
    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv2.join();
    assert_eq!(*WLR_TOP_PIXEL.lock().unwrap(), Some([200, 0, 0, 255]));
}

#[cfg(feature = "foreign-toplevel")]
#[test]
fn foreign_toplevel_wlr_control_and_ext_list_fallback() {
    static WLR_SNAP: Mutex<Option<ForeignToplevelSnapshot>> = Mutex::new(None);
    static EXT_SNAP: Mutex<Option<ForeignToplevelSnapshot>> = Mutex::new(None);

    struct State {
        acted: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Snap(ForeignToplevelSnapshot),
        Quit,
    }
    struct WlrFtApp;
    impl Application for WlrFtApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::ForeignToplevel));
            assert!(ctx.capabilities().has(Capability::ForeignToplevelControl));
            Ok(State { acted: false })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Snap(snap) => {
                    if !state.acted
                        && let Some(tl) = snap.toplevels.first()
                    {
                        state.acted = true;
                        ctx.activate_toplevel(tl.id)?;
                        ctx.set_toplevel_maximized(tl.id, true)?;
                        ctx.close_toplevel(tl.id)?;
                        *WLR_SNAP.lock().unwrap() = Some(snap);
                        ctx.after(Duration::from_millis(40), Msg::Quit);
                    }
                }
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
        fn subscriptions(_: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            s.push(ForeignToplevel::subscribe(Msg::Snap));
            s
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_wlr_foreign_toplevel: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<WlrFtApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();
    let snap = WLR_SNAP.lock().unwrap().clone().expect("wlr snapshot");
    assert!(snap.can_control);
    assert_eq!(snap.toplevels[0].title, "Terminal");
    assert_eq!(snap.toplevels[0].app_id, "foot");
    assert!(
        snap.toplevels[0]
            .state
            .contains(ForeignToplevelState::ACTIVATED)
    );
    let tr = trace.lock().unwrap();
    assert_eq!(tr.ft_activated, 1);
    assert_eq!(tr.ft_maximized, 1);
    assert_eq!(tr.ft_closed, 1);

    struct ExtFtApp;
    impl Application for ExtFtApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::ForeignToplevel));
            assert!(!ctx.capabilities().has(Capability::ForeignToplevelControl));
            Ok(State { acted: false })
        }
        fn update(
            _: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            if let Msg::Snap(snap) = msg
                && !snap.toplevels.is_empty()
            {
                *EXT_SNAP.lock().unwrap() = Some(snap);
                ctx.quit();
            }
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
        fn subscriptions(_: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            s.push(ForeignToplevel::subscribe(Msg::Snap));
            s
        }
    }

    let (conn2, _tr2, stop2, srv2) = spawn_ext_mock(ExtServerCfg {
        enable_ext_foreign_toplevel: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<ExtFtApp>(conn2)
        .unwrap();
    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv2.join();
    let esnap = EXT_SNAP.lock().unwrap().clone().expect("ext snapshot");
    assert!(!esnap.can_control);
    assert_eq!(esnap.toplevels[0].identifier.as_deref(), Some("ext-win-42"));
    assert_eq!(esnap.toplevels[0].app_id, "firefox");
}

#[cfg(feature = "ext-workspace")]
#[test]
fn ext_workspace_atomic_snapshot_and_single_commit_batching() {
    static WS_SNAP: Mutex<Option<ExtWorkspaceSnapshot>> = Mutex::new(None);
    struct State {
        acted: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Snap(ExtWorkspaceSnapshot),
        Quit,
    }
    struct WsApp;
    impl Application for WsApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::ExtWorkspace));
            Ok(State { acted: false })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Snap(snap) => {
                    if !state.acted && !snap.workspaces.is_empty() && !snap.groups.is_empty() {
                        state.acted = true;
                        ctx.activate_ext_workspace(snap.workspaces[0].id)?;
                        ctx.create_ext_workspace(snap.groups[0].id, "dev")?;
                        *WS_SNAP.lock().unwrap() = Some(snap);
                        ctx.after(Duration::from_millis(40), Msg::Quit);
                    }
                }
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
        fn subscriptions(_: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            s.push(ExtWorkspace::subscribe(Msg::Snap));
            s
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_ext_workspace: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<WsApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();
    let snap = WS_SNAP.lock().unwrap().clone().expect("ws snap");
    assert_eq!(snap.workspaces[0].name, "1");
    assert!(snap.workspaces[0].state.contains(ExtWorkspaceState::ACTIVE));
    assert!(snap.groups[0].can_create_workspace);
    let tr = trace.lock().unwrap();
    assert_eq!(tr.ws_activated, 1);
    assert_eq!(tr.ws_created, vec!["dev".to_string()]);
    assert_eq!(
        tr.ws_commits, 1,
        "multiple ext_workspace mutations in one update must batch into 1 atomic commit()"
    );
}

#[test]
fn dnd_finish_after_eof_rejection_and_default_server_decoration() {
    static DROPPED: Mutex<Option<(String, String)>> = Mutex::new(None);
    struct State {
        use_client_deco: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Dnd(DndEvent),
        Quit,
    }
    struct DndDecoApp;
    impl Application for DndDecoApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::DragAndDrop));
            assert!(ctx.capabilities().has(Capability::XdgDecoration));
            ctx.after(Duration::from_millis(1500), Msg::Quit);
            Ok(State {
                use_client_deco: false,
            })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Dnd(DndEvent::Drop {
                    mime_type, data, ..
                }) => {
                    *DROPPED.lock().unwrap() =
                        Some((mime_type, String::from_utf8_lossy(&data).into_owned()));
                    state.use_client_deco = true;
                    ctx.after(Duration::from_millis(60), Msg::Quit);
                }
                Msg::Dnd(_) => {}
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }
        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            let mut win = Surface::window("drop-win")
                .size((200.logical_px(), 120.logical_px()))
                .dnd_mime_types(["text/uri-list"])
                .on_dnd(|ev| Some(Msg::Dnd(ev)));
            if state.use_client_deco {
                win = win.decoration(WindowDecoration::Client);
            }
            s.push(win);
            s
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_xdg_decoration: true,
        enable_dnd: true,
        send_dnd_drop: true,
        dnd_offer_mime: Some("text/uri-list"),
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<DndDecoApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();
    assert_eq!(
        *DROPPED.lock().unwrap(),
        Some((
            "text/uri-list".into(),
            "file:///tmp/waywi-dnd-ok.txt".into()
        ))
    );
    let tr = trace.lock().unwrap();
    // Default `Surface::window` MUST request ServerSide first, then switch to ClientSide!
    assert_eq!(
        tr.decoration_modes.first().copied(),
        Some(zxdg_toplevel_decoration_v1::Mode::ServerSide as u32),
        "default Surface::window decoration must request ServerSide (no regression)"
    );
    assert!(
        tr.decoration_modes
            .contains(&(zxdg_toplevel_decoration_v1::Mode::ClientSide as u32))
    );
    assert!(
        tr.dnd_accepted_mimes
            .contains(&Some("text/uri-list".into()))
    );
    assert_eq!(tr.dnd_receives, 1);
    assert_eq!(tr.dnd_finished, 1);
    assert!(
        tr.dnd_finished_after_pipe_closed,
        "wl_data_offer.finish() must be sent strictly AFTER pipe read EOF"
    );

    // Second check: surface WITHOUT `.on_dnd(...)` must reject offer (`accept(None)`), 0 receives, 0 finish!
    struct NoDndApp;
    impl Application for NoDndApp {
        type State = ();
        type Message = ();
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            ctx.after(Duration::from_millis(80), ());
            Ok(())
        }
        fn update(
            _: &mut Self::State,
            _: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            ctx.quit();
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(Surface::window("passive-win").size((200.logical_px(), 120.logical_px())));
            s
        }
    }

    let (conn2, trace2, stop2, srv2) = spawn_ext_mock(ExtServerCfg {
        enable_dnd: true,
        send_dnd_drop: true,
        dnd_offer_mime: Some("text/uri-list"),
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<NoDndApp>(conn2)
        .unwrap();
    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv2.join();
    let tr2 = trace2.lock().unwrap();
    assert_eq!(tr2.dnd_accepted_mimes, vec![None]);
    assert_eq!(tr2.dnd_receives, 0);
    assert_eq!(tr2.dnd_finished, 0);
}

#[cfg(all(
    feature = "idle-inhibit",
    feature = "virtual-keyboard",
    feature = "pointer-constraints"
))]
#[test]
fn idle_inhibit_virtual_keyboard_and_pointer_constraints_wire_protocols() {
    static REL_EVENT: Mutex<Option<RelativePointerEvent>> = Mutex::new(None);
    struct State {
        inhibit: bool,
        constraint: PointerConstraintMode,
        toggled: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Rel(RelativePointerEvent),
        Quit,
    }
    struct MediumProtoApp;
    impl Application for MediumProtoApp {
        type State = State;
        type Message = Msg;
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::IdleInhibit));
            assert!(ctx.capabilities().has(Capability::VirtualKeyboard));
            assert!(ctx.capabilities().has(Capability::PointerConstraints));
            assert!(ctx.capabilities().has(Capability::RelativePointer));
            ctx.virtual_key(30, VirtualKeyState::Pressed)?;
            ctx.virtual_key(30, VirtualKeyState::Released)?;
            ctx.virtual_modifiers(1, 0, 0, 0)?;
            ctx.after(Duration::from_millis(1500), Msg::Quit);
            Ok(State {
                inhibit: true,
                constraint: PointerConstraintMode::Locked,
                toggled: false,
            })
        }
        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Rel(ev) => {
                    *REL_EVENT.lock().unwrap() = Some(ev);
                    if !state.toggled {
                        state.toggled = true;
                        state.inhibit = false;
                        state.constraint = PointerConstraintMode::Confined;
                        ctx.after(Duration::from_millis(60), Msg::Quit);
                    }
                }
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }
        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::floating("ctrl", Output::Primary)
                    .size((200.logical_px(), 100.logical_px()))
                    .inhibit_idle(state.inhibit)
                    .pointer_constraint(state.constraint)
                    .on_relative_pointer(|ev| Some(Msg::Rel(ev))),
            );
            s
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_idle_inhibit: true,
        enable_virtual_keyboard: true,
        enable_pointer_constraints: true,
        send_relative_motion: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<MediumProtoApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    let rel = REL_EVENT.lock().unwrap().expect("relative motion received");
    assert_eq!(
        (rel.dx, rel.dy, rel.dx_unaccel, rel.dy_unaccel),
        (4.5, -2.5, 9.0, -5.0)
    );

    let tr = trace.lock().unwrap();
    assert_eq!(tr.idle_inhibitors_created, 1);
    assert_eq!(tr.idle_inhibitors_destroyed, 1);
    assert_eq!(tr.pointer_locks_created, 1);
    assert_eq!(tr.pointer_locks_destroyed, 1);
    assert_eq!(tr.pointer_confines_created, 1);
    assert_eq!(tr.vk_keymaps_received, 1);
    assert!(
        tr.vk_keymap_starts_with_xkb,
        "virtual keyboard keymap memfd must be rewound to offset 0 before vk.keymap()"
    );
    assert_eq!(tr.vk_keys_received, vec![(30, 1), (30, 0)]);
    assert_eq!(tr.vk_modifiers_received, vec![(1, 0, 0, 0)]);
}

#[cfg(all(
    feature = "background-effect",
    feature = "toplevel-icon",
    feature = "gamma-control",
    feature = "color-management"
))]
#[test]
fn background_effect_toplevel_icon_gamma_and_color_management_wire_protocols() {
    struct State {
        blur: bool,
    }
    #[derive(Clone)]
    enum Msg {
        ResetAndQuit,
        Quit,
    }
    struct ModernProtoApp;
    impl Application for ModernProtoApp {
        type State = State;
        type Message = Msg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::BackgroundEffect));
            assert!(ctx.capabilities().has(Capability::ToplevelIcon));
            assert!(ctx.capabilities().has(Capability::GammaControl));
            assert!(ctx.capabilities().has(Capability::ColorManagement));
            ctx.set_output_color_temperature(Output::Primary, 3400, 0.85)?;
            ctx.after(Duration::from_millis(80), Msg::ResetAndQuit);
            Ok(State { blur: true })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::ResetAndQuit => {
                    state.blur = false;
                    ctx.reset_output_gamma(Output::Primary)?;
                    ctx.after(Duration::from_millis(50), Msg::Quit);
                }
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(
                Surface::window("modern-win")
                    .size((200.logical_px(), 120.logical_px()))
                    .background_blur(state.blur)
                    .window_icon_name("org.waywi.test")
                    .color_space(ColorSpace::DisplayP3),
            );
            s
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_background_effect: true,
        enable_toplevel_icon: true,
        enable_gamma_control: true,
        enable_color_management: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<ModernProtoApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    let tr = trace.lock().unwrap();
    assert_eq!(tr.bg_blur_surfaces_created, 1);
    assert!(tr.bg_blur_regions_set >= 1);
    assert_eq!(tr.bg_blur_surfaces_destroyed, 1);
    assert_eq!(tr.toplevel_icon_names, vec!["org.waywi.test".to_owned()]);
    assert!(tr.toplevel_icon_set_calls >= 1);
    assert_eq!(tr.gamma_controls_created, 1);
    assert_eq!(tr.gamma_table_bytes, vec![256 * 3 * 2]);
    assert_eq!(tr.gamma_controls_destroyed, 1);
    assert_eq!(tr.color_surfaces_created, 1);
    assert_eq!(tr.color_descs_applied, 1);
    assert_eq!(tr.color_surfaces_destroyed, 1);
}

#[cfg(feature = "input-method")]
#[test]
fn input_method_v2_is_lazy_and_commits_with_exact_done_serial() {
    struct State {
        subscribed: bool,
        activated: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Im(InputMethodEvent),
        Unsubscribe,
        Quit,
    }
    struct OskApp;
    impl Application for OskApp {
        type State = State;
        type Message = Msg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::InputMethod));
            ctx.after(Duration::from_millis(200), Msg::Quit);
            Ok(State {
                subscribed: true,
                activated: false,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Im(InputMethodEvent::Activated(im_state)) => {
                    assert!(im_state.active);
                    assert_eq!(im_state.surrounding_text, "hello ");
                    assert_eq!(im_state.cursor_byte, 6);
                    assert_eq!(im_state.content_purpose, ImeContentPurpose::Email);
                    assert!(
                        im_state
                            .content_hint
                            .contains(ImeContentHint::SENSITIVE_DATA)
                    );
                    assert_eq!(im_state.serial, 1);
                    state.activated = true;
                    ctx.input_method_apply(
                        InputMethodUpdate::new()
                            .delete_surrounding(1, 0)
                            .commit_string("world")
                            .preedit("!", 0, 1),
                    )?;
                    ctx.after(Duration::from_millis(40), Msg::Unsubscribe);
                }
                Msg::Im(_) => {}
                Msg::Unsubscribe => {
                    assert!(state.activated);
                    state.subscribed = false;
                    ctx.after(Duration::from_millis(40), Msg::Quit);
                }
                Msg::Quit => ctx.quit(),
            }
            Ok(())
        }

        fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
            let mut subs = Subscriptions::new();
            if state.subscribed {
                subs.push(InputMethod::subscribe(Msg::Im));
            }
            subs
        }

        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(Surface::window("osk").size((320.logical_px(), 120.logical_px())));
            s
        }
    }

    // 1. Subscribed OSK acquires zwp_input_method_v2, receives done serial=1, commits, and
    //    destroys it immediately when unsubscribed.
    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_input_method: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<OskApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    let tr = trace.lock().unwrap();
    assert_eq!(tr.im_created, 1);
    assert_eq!(tr.im_destroyed, 1);
    assert_eq!(tr.im_deletes, vec![(1, 0)]);
    assert_eq!(tr.im_committed_strings, vec!["world".to_owned()]);
    assert_eq!(tr.im_preedits, vec![("!".to_owned(), 0, 1)]);
    assert_eq!(tr.im_commit_serials, vec![1]);

    // 2. Non-OSK app never calls get_input_method even when compositor advertises the global.
    struct PlainApp;
    impl Application for PlainApp {
        type State = ();
        type Message = ();
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::InputMethod));
            ctx.after(Duration::from_millis(40), ());
            Ok(())
        }
        fn update(
            _state: &mut Self::State,
            _msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            ctx.quit();
            Ok(())
        }
        fn view(_state: &Self::State) -> Surfaces<Self::Message> {
            let mut s = Surfaces::new();
            s.push(Surface::window("plain").size((100.logical_px(), 60.logical_px())));
            s
        }
    }
    let (conn2, trace2, stop2, srv2) = spawn_ext_mock(ExtServerCfg {
        enable_input_method: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<PlainApp>(conn2)
        .unwrap();
    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv2.join();
    assert_eq!(trace2.lock().unwrap().im_created, 0);
}

#[cfg(all(feature = "screencopy", feature = "foreign-toplevel"))]
#[test]
fn toplevel_screencopy_dual_wlr_ext_and_buffer_constraints_retry() {
    type CaptureSample = (u32, u32, Option<[u8; 4]>);
    static BY_ID_RESULT: Mutex<Option<CaptureSample>> = Mutex::new(None);
    static BY_IDENT_RESULT: Mutex<Option<CaptureSample>> = Mutex::new(None);
    static PAIRED_IDENT: Mutex<Option<String>> = Mutex::new(None);

    #[derive(Default)]
    struct State {
        requested_by_id: bool,
        got_by_id: bool,
        got_by_ident: bool,
    }

    #[derive(Clone)]
    enum Msg {
        Snap(ForeignToplevelSnapshot),
        CapturedById(std::result::Result<ScreencopyFrame, String>),
        CapturedByIdent(std::result::Result<ScreencopyFrame, String>),
    }

    struct ToplevelCapApp;
    impl Application for ToplevelCapApp {
        type State = State;
        type Message = Msg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::Screencopy));
            assert!(ctx.capabilities().has(Capability::ToplevelScreencopy));
            assert!(ctx.capabilities().has(Capability::ForeignToplevel));
            assert!(ctx.capabilities().has(Capability::ForeignToplevelControl));
            Ok(State::default())
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Snap(snap) => {
                    if !state.requested_by_id
                        && let Some(tl) = snap
                            .toplevels
                            .iter()
                            .find(|t| t.app_id == "foot" && t.identifier.is_some())
                    {
                        state.requested_by_id = true;
                        *PAIRED_IDENT.lock().unwrap() = tl.identifier.clone();
                        ctx.capture_screen(
                            ScreencopyTarget::Toplevel(tl.id),
                            ScreencopyOptions::new(),
                            |res| Msg::CapturedById(res.map_err(|e| e.to_string())),
                        );
                    }
                }
                Msg::CapturedById(res) => {
                    let frame = res.expect("toplevel screencopy by ForeignToplevelId ok");
                    *BY_ID_RESULT.lock().unwrap() =
                        Some((frame.width, frame.height, frame.pixel_rgba(2, 1)));
                    state.got_by_id = true;
                    // Now capture an ext-only identifier directly in O(1) without wlr pairing.
                    ctx.capture_screen(
                        ScreencopyTarget::ToplevelIdentifier("ext-win-42".into()),
                        ScreencopyOptions::new().overlay_cursor(true),
                        |res| Msg::CapturedByIdent(res.map_err(|e| e.to_string())),
                    );
                }
                Msg::CapturedByIdent(res) => {
                    let frame = res.expect("toplevel screencopy by ToplevelIdentifier ok");
                    *BY_IDENT_RESULT.lock().unwrap() =
                        Some((frame.width, frame.height, frame.pixel_rgba(0, 0)));
                    state.got_by_ident = true;
                    ctx.quit();
                }
            }
            Ok(())
        }

        fn subscriptions(_: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            s.push(ForeignToplevel::subscribe(Msg::Snap));
            s
        }

        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_ext_screencopy: true,
        enable_ext_toplevel_screencopy: true,
        ext_fail_first_buffer_constraints: true,
        enable_wlr_foreign_toplevel: true,
        enable_ext_foreign_toplevel: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<ToplevelCapApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    assert_eq!(PAIRED_IDENT.lock().unwrap().as_deref(), Some("ext-term-1"));
    // First capture retried once after BufferConstraints and succeeded at 3x2:
    // pixel (2, 1) -> buffer [B=32, G=21, R=10, X=0] -> RGBA [10, 21, 32, 255].
    assert_eq!(
        *BY_ID_RESULT.lock().unwrap(),
        Some((3, 2, Some([10, 21, 32, 255])))
    );
    // Second capture by exact identifier succeeded directly at 2x2:
    // pixel (0, 0) -> buffer [B=30, G=20, R=10, X=0] -> RGBA [10, 20, 30, 255].
    assert_eq!(
        *BY_IDENT_RESULT.lock().unwrap(),
        Some((2, 2, Some([10, 20, 30, 255])))
    );
    let tr = trace.lock().unwrap();
    assert_eq!(tr.ext_toplevel_sources_created, 2);
    assert_eq!(tr.ext_buffer_constraints_failures, 1);

    // Without ext_foreign_toplevel_image_capture_source_manager_v1, ToplevelScreencopy is false.
    struct NoToplevelCapApp;
    impl Application for NoToplevelCapApp {
        type State = ();
        type Message = ();
        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::Screencopy));
            assert!(!ctx.capabilities().has(Capability::ToplevelScreencopy));
            ctx.quit();
            Ok(())
        }
        fn update(
            _: &mut Self::State,
            _: Self::Message,
            _: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            Ok(())
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }
    let (conn2, _tr2, stop2, srv2) = spawn_ext_mock(ExtServerCfg {
        enable_ext_screencopy: true,
        enable_ext_toplevel_screencopy: false,
        enable_wlr_foreign_toplevel: true,
        enable_ext_foreign_toplevel: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<NoToplevelCapApp>(conn2)
        .unwrap();
    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv2.join();
}

#[cfg(feature = "output-power")]
#[test]
fn output_power_management_protocol_roundtrips_dpms_modes_and_cleans_up() {
    #[derive(Default)]
    struct State {
        subscribed: bool,
        seen: Vec<OutputPowerMode>,
    }

    #[derive(Clone)]
    enum Msg {
        Power(OutputPowerEvent),
        Done,
    }

    struct PowerApp;
    impl Application for PowerApp {
        type State = State;
        type Message = Msg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::OutputPower));
            Ok(State {
                subscribed: true,
                seen: Vec::new(),
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Power(OutputPowerEvent::ModeChanged { mode, .. }) => {
                    state.seen.push(mode);
                    match state.seen.len() {
                        1 => {
                            assert_eq!(mode, OutputPowerMode::On);
                            ctx.set_output_power(Output::All, OutputPowerMode::Off)?;
                        }
                        2 => {
                            assert_eq!(mode, OutputPowerMode::Off);
                            ctx.set_output_power(Output::All, OutputPowerMode::On)?;
                        }
                        3 => {
                            assert_eq!(mode, OutputPowerMode::On);
                            state.subscribed = false;
                            ctx.after(Duration::from_millis(20), Msg::Done);
                        }
                        _ => {}
                    }
                }
                Msg::Power(_) => {}
                Msg::Done => {
                    ctx.quit();
                }
            }
            Ok(())
        }

        fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            if state.subscribed {
                s.push(OutputPower::subscribe(Msg::Power));
            }
            s
        }

        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_output_power: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<PowerApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    let tr = trace.lock().unwrap();
    assert_eq!(tr.output_powers_created, 1);
    assert_eq!(tr.output_power_modes_set, vec![0, 1]);
    assert_eq!(tr.output_powers_destroyed, 1);
}

#[cfg(feature = "screencopy")]
#[test]
fn ext_capture_stream_reuses_shm_ring_tracks_damage_recovers_constraints_and_stops_cleanly() {
    #[derive(Default)]
    struct State {
        streaming: bool,
        frames: Vec<(ImageAsset, (u32, u32), Vec<BufferRect>)>,
        unsubscribed: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Stream(CaptureStreamEvent),
        Finish,
    }

    static CAPTURED_FRAMES: Mutex<Vec<(AssetId, u32, u32, usize)>> = Mutex::new(Vec::new());

    struct ExtStreamApp;
    impl Application for ExtStreamApp {
        type State = State;
        type Message = Msg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            assert!(ctx.capabilities().has(Capability::Screencopy));
            ctx.after(Duration::from_millis(2000), Msg::Finish);
            Ok(State {
                streaming: true,
                frames: Vec::new(),
                unsubscribed: false,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::Stream(CaptureStreamEvent::Frame(frame)) => {
                    let asset = frame.asset.expect("LiveImage mode provides ImageAsset");
                    assert_eq!(frame.meta.transport, CaptureTransport::Shm);
                    state.frames.push((
                        asset,
                        (frame.meta.width, frame.meta.height),
                        frame.meta.damage.clone(),
                    ));
                    CAPTURED_FRAMES.lock().unwrap().push((
                        asset.id,
                        frame.meta.width,
                        frame.meta.height,
                        frame.meta.damage.len(),
                    ));
                    if state.frames.len() >= 4 && !state.unsubscribed {
                        state.unsubscribed = true;
                        state.streaming = false;
                        ctx.after(Duration::from_millis(30), Msg::Finish);
                    }
                }
                Msg::Stream(_) => {}
                Msg::Finish => ctx.quit(),
            }
            Ok(())
        }

        fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            if state.streaming {
                s.push(Screencopy::stream(
                    "live-ext",
                    ScreencopyTarget::Output(Output::primary()),
                    CaptureStreamConfig::new().transport(CaptureTransportPreference::ShmOnly),
                    Msg::Stream,
                ));
            }
            s
        }

        fn view(state: &Self::State) -> Surfaces<Self::Message> {
            let mut out = Surfaces::new();
            if let Some((asset, _, _)) = state.frames.last() {
                out.push(
                    Surface::window("stream-preview")
                        .size((24.logical_px(), 24.logical_px()))
                        .child(Image::new(*asset).size(Size::fill())),
                );
            }
            out
        }
    }

    CAPTURED_FRAMES.lock().unwrap().clear();
    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_ext_screencopy: true,
        ext_fail_constraints_on_frame: Some(1),
        ext_stream_send_damage: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<ExtStreamApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    let frames = CAPTURED_FRAMES.lock().unwrap().clone();
    assert!(frames.len() >= 4, "expected >=4 frames, got {frames:?}");
    let first_id = frames[0].0;
    assert!(
        frames.iter().all(|(id, _, _, _)| *id == first_id),
        "live ImageAsset id must remain stable across frames and constraint resizes"
    );
    assert_eq!((frames[0].1, frames[0].2), (2, 2));
    assert_eq!(
        (frames[1].1, frames[1].2),
        (3, 2),
        "frame 2 must recover after BufferConstraints resize to 3x2"
    );
    assert!(frames.iter().all(|(_, _, _, dmg_len)| *dmg_len == 1));

    let tr = trace.lock().unwrap();
    assert_eq!(
        tr.ext_sessions_created, 1,
        "persistent session must be created once"
    );
    assert_eq!(
        tr.ext_sessions_destroyed, 1,
        "unsubscribe must destroy session"
    );
    assert_eq!(
        tr.ext_sources_destroyed, 1,
        "unsubscribe must destroy capture source"
    );
    assert_eq!(tr.ext_buffer_constraints_failures, 1);
    assert!(
        tr.ext_damage_buffer_requests >= 1,
        "reused SHM slots must report accumulated damage_buffer"
    );
    // 2 initial 2x2 ring slots + 2 resized 3x2 ring slots + up to 2 window surface SHM pools
    // (strictly bounded, NOT 1 pool per frame!).
    assert!(
        tr.shm_pools_created <= 6,
        "SHM ring must reuse pools across frames, created {} pools for {} frames",
        tr.shm_pools_created,
        tr.ext_frames_captured
    );

    // Sub-case: compositor sends `Session::Stopped` after frame 1.
    static SAW_STOPPED: Mutex<bool> = Mutex::new(false);
    #[derive(Clone)]
    enum StopMsg {
        Stream(CaptureStreamEvent),
        Timeout,
    }
    struct StopStreamApp;
    impl Application for StopStreamApp {
        type State = ();
        type Message = StopMsg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            ctx.after(Duration::from_millis(1500), StopMsg::Timeout);
            Ok(())
        }
        fn update(
            _: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                StopMsg::Stream(CaptureStreamEvent::Stopped) => {
                    *SAW_STOPPED.lock().unwrap() = true;
                    ctx.quit();
                }
                StopMsg::Stream(_) => {}
                StopMsg::Timeout => ctx.quit(),
            }
            Ok(())
        }
        fn subscriptions(_: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            s.push(Screencopy::stream(
                "stop-test",
                ScreencopyTarget::Output(Output::primary()),
                CaptureStreamConfig::new().transport(CaptureTransportPreference::ShmOnly),
                StopMsg::Stream,
            ));
            s
        }
        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    *SAW_STOPPED.lock().unwrap() = false;
    let (conn2, _tr2, stop2, srv2) = spawn_ext_mock(ExtServerCfg {
        enable_ext_screencopy: true,
        ext_stream_stop_after_frames: Some(1),
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<StopStreamApp>(conn2)
        .unwrap();
    stop2.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv2.join();
    assert!(
        *SAW_STOPPED.lock().unwrap(),
        "expected CaptureStreamEvent::Stopped"
    );
}

#[cfg(feature = "screencopy")]
#[test]
fn wlr_screencopy_stream_uses_copy_with_damage_and_oneshot_max_size_downscales() {
    #[derive(Default)]
    struct State {
        streaming: bool,
        frames_seen: usize,
        oneshot_dims: Option<(u32, u32)>,
        unsubscribed: bool,
    }
    #[derive(Clone)]
    enum Msg {
        Stream(CaptureStreamEvent),
        OneShot(std::result::Result<ScreencopyFrame, String>),
        Finish,
    }

    #[derive(Clone, Copy)]
    struct WlrOut {
        frames_seen: usize,
        oneshot_dims: Option<(u32, u32)>,
        saw_damage: bool,
    }

    static WLR_OUT: Mutex<WlrOut> = Mutex::new(WlrOut {
        frames_seen: 0,
        oneshot_dims: None,
        saw_damage: false,
    });

    struct WlrStreamApp;
    impl Application for WlrStreamApp {
        type State = State;
        type Message = Msg;

        fn init(ctx: &mut EffectCtx<'_, Self::Message>) -> Result<Self::State> {
            ctx.capture_screen(
                ScreencopyTarget::Output(Output::primary()),
                ScreencopyOptions::new().max_size(1, 1),
                |res| Msg::OneShot(res.map_err(|e| e.to_string())),
            );
            ctx.after(Duration::from_millis(2000), Msg::Finish);
            Ok(State {
                streaming: true,
                frames_seen: 0,
                oneshot_dims: None,
                unsubscribed: false,
            })
        }

        fn update(
            state: &mut Self::State,
            msg: Self::Message,
            ctx: &mut EffectCtx<'_, Self::Message>,
        ) -> Result<()> {
            match msg {
                Msg::OneShot(res) => {
                    let frame = res.expect("one-shot wlr capture with max_size(1,1) ok");
                    state.oneshot_dims = Some((frame.width, frame.height));
                    WLR_OUT.lock().unwrap().oneshot_dims = state.oneshot_dims;
                }
                Msg::Stream(CaptureStreamEvent::Frame(frame)) => {
                    state.frames_seen += 1;
                    let mut out = WLR_OUT.lock().unwrap();
                    out.frames_seen = state.frames_seen;
                    if !frame.meta.damage.is_empty() {
                        out.saw_damage = true;
                    }
                    drop(out);
                    if state.frames_seen >= 3 && state.oneshot_dims.is_some() && !state.unsubscribed
                    {
                        state.unsubscribed = true;
                        state.streaming = false;
                        ctx.after(Duration::from_millis(30), Msg::Finish);
                    }
                }
                Msg::Stream(_) => {}
                Msg::Finish => ctx.quit(),
            }
            Ok(())
        }

        fn subscriptions(state: &Self::State) -> Subscriptions<Self::Message> {
            let mut s = Subscriptions::new();
            if state.streaming {
                s.push(Screencopy::stream(
                    "wlr-live",
                    ScreencopyTarget::Output(Output::primary()),
                    CaptureStreamConfig::new(),
                    Msg::Stream,
                ));
            }
            s
        }

        fn view(_: &Self::State) -> Surfaces<Self::Message> {
            Surfaces::new()
        }
    }

    *WLR_OUT.lock().unwrap() = WlrOut {
        frames_seen: 0,
        oneshot_dims: None,
        saw_damage: false,
    };
    let (conn, trace, stop, srv) = spawn_ext_mock(ExtServerCfg {
        enable_wlr_screencopy: true,
        ..Default::default()
    });
    App::new()
        .renderer(RendererPreference::Software)
        .run_on_connection::<WlrStreamApp>(conn)
        .unwrap();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = srv.join();

    let WlrOut {
        frames_seen,
        oneshot_dims,
        saw_damage,
    } = *WLR_OUT.lock().unwrap();
    assert!(
        frames_seen >= 3,
        "expected >=3 wlr stream frames, got {frames_seen}"
    );
    assert_eq!(
        oneshot_dims,
        Some((1, 1)),
        "ScreencopyOptions::max_size(1, 1) must downscale 2x2 output to 1x1"
    );
    assert!(saw_damage, "expected wlr copy_with_damage event");
    let tr = trace.lock().unwrap();
    assert!(
        tr.wlr_copy_with_damage_requests >= 2,
        "wlr stream must use copy_with_damage on subsequent frames, got {}",
        tr.wlr_copy_with_damage_requests
    );
}
