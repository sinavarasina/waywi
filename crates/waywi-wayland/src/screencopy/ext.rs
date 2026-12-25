//! `ext_image_copy_capture_v1` backend dispatch.

use wayland_client::protocol::wl_output;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
#[cfg(feature = "foreign-toplevel")]
use wayland_protocols::ext::image_capture_source::v1::client::ext_foreign_toplevel_image_capture_source_manager_v1::{
    self, ExtForeignToplevelImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::{self, ExtImageCaptureSourceV1},
    ext_output_image_capture_source_manager_v1::{self, ExtOutputImageCaptureSourceManagerV1},
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

use waywi_core::error::Error as WaywiError;

use crate::connection::WaylandState;
use crate::surface_state::WaylandEvent;

use super::decode::{allocate_capture_shm, format_priority, upright_dimensions};

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtImageCopyCaptureManagerV1,
        _event: ext_image_copy_capture_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtOutputImageCaptureSourceManagerV1,
        _event: ext_output_image_capture_source_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(feature = "foreign-toplevel")]
impl Dispatch<ExtForeignToplevelImageCaptureSourceManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtForeignToplevelImageCaptureSourceManagerV1,
        _event: ext_foreign_toplevel_image_capture_source_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

fn submit_ext_capture_frame(
    state: &mut WaylandState,
    session: &ExtImageCopyCaptureSessionV1,
    request_id: u64,
    qh: &QueueHandle<WaylandState>,
) {
    let Ok(wl_shm) = smithay_client_toolkit::globals::ProvidesBoundGlobal::bound_global(&state.shm)
    else {
        state.screencopy.ext_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::wayland_connection("wl_shm not bound")),
        });
        return;
    };
    let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id) else {
        return;
    };
    if entry.frame.is_some() {
        return;
    }
    let (Some(fmt), w, h) = (entry.chosen_format, entry.width, entry.height) else {
        state.screencopy.ext_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::surface(
                "ext_image_copy_capture_v1 offered no supported SHM format",
            )),
        });
        return;
    };
    let stride = w.saturating_mul(4);
    match allocate_capture_shm(&wl_shm, qh, fmt, w, h, stride) {
        Ok(shm_buf) => {
            let frame = session.create_frame(qh, request_id);
            frame.attach_buffer(&shm_buf.buffer);
            frame.damage_buffer(0, 0, w as i32, h as i32);
            frame.capture();
            entry.frame = Some(frame);
            entry.shm = Some(shm_buf);
            entry.constraints_dirty = false;
        }
        Err(err) => {
            state.screencopy.ext_pending.remove(&request_id);
            state.events.push_back(WaylandEvent::ScreencopyDone {
                request_id,
                result: Err(err),
            });
        }
    }
}

impl Dispatch<ExtImageCaptureSourceV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtImageCaptureSourceV1,
        _event: ext_image_capture_source_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        &request_id: &u64,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                if let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id) {
                    entry.width = width;
                    entry.height = height;
                }
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                if let WEnum::Value(fmt) = format
                    && let Some(prio) = format_priority(fmt)
                    && let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id)
                {
                    let better = entry
                        .chosen_format
                        .and_then(format_priority)
                        .is_none_or(|cur_p| prio > cur_p);
                    if better {
                        entry.chosen_format = Some(fmt);
                    }
                }
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                let has_frame = state
                    .screencopy
                    .ext_pending
                    .get_mut(&request_id)
                    .map(|entry| {
                        if entry.frame.is_some() {
                            entry.constraints_dirty = true;
                            true
                        } else {
                            false
                        }
                    });
                if has_frame == Some(false) {
                    submit_ext_capture_frame(state, proxy, request_id, qh);
                }
            }
            ext_image_copy_capture_session_v1::Event::Stopped
                if state.screencopy.ext_pending.remove(&request_id).is_some() =>
            {
                state.events.push_back(WaylandEvent::ScreencopyDone {
                    request_id,
                    result: Err(WaywiError::surface(
                        "ext_image_copy_capture_v1 session stopped by compositor",
                    )),
                });
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, u64> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        &request_id: &u64,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                if let WEnum::Value(t) = transform
                    && let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id)
                {
                    entry.transform = t;
                }
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                if let Some(mut entry) = state.screencopy.ext_pending.remove(&request_id) {
                    let (up_w, up_h) =
                        upright_dimensions(entry.width, entry.height, entry.transform);
                    let sx = if entry.output_logical_size.width.0 > 0.0 {
                        up_w as f32 / entry.output_logical_size.width.0
                    } else {
                        1.0
                    };
                    let sy = if entry.output_logical_size.height.0 > 0.0 {
                        up_h as f32 / entry.output_logical_size.height.0
                    } else {
                        1.0
                    };
                    let crop = entry.crop.map(|b| {
                        (
                            (b.x.0 * sx).floor().max(0.0) as u32,
                            (b.y.0 * sy).floor().max(0.0) as u32,
                            (b.width.0 * sx).ceil().max(1.0) as u32,
                            (b.height.0 * sy).ceil().max(1.0) as u32,
                        )
                    });
                    match entry
                        .shm
                        .take()
                        .and_then(|shm| shm.into_raw(entry.transform, crop))
                    {
                        Some(raw) => {
                            state
                                .events
                                .push_back(WaylandEvent::ScreencopyReady { request_id, raw });
                        }
                        None => {
                            state.events.push_back(WaylandEvent::ScreencopyDone {
                                request_id,
                                result: Err(WaywiError::surface(
                                    "ext_image_copy_capture_v1 ready without SHM buffer",
                                )),
                            });
                        }
                    }
                }
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                if matches!(reason, WEnum::Value(FailureReason::BufferConstraints)) {
                    let retry_session =
                        state
                            .screencopy
                            .ext_pending
                            .get_mut(&request_id)
                            .and_then(|entry| {
                                if entry.retried_constraints {
                                    return None;
                                }
                                entry.retried_constraints = true;
                                if let Some(old_frame) = entry.frame.take() {
                                    old_frame.destroy();
                                }
                                entry.shm = None;
                                entry.transform = wl_output::Transform::Normal;
                                if entry.constraints_dirty {
                                    Some(Some(entry.session.clone()))
                                } else {
                                    // Wait for the compositor's upcoming `session.done` batch.
                                    Some(None)
                                }
                            });
                    match retry_session {
                        Some(Some(session)) => {
                            submit_ext_capture_frame(state, &session, request_id, qh);
                            return;
                        }
                        Some(None) => return,
                        None => {}
                    }
                }
                state.screencopy.ext_pending.remove(&request_id);
                state.events.push_back(WaylandEvent::ScreencopyDone {
                    request_id,
                    result: Err(WaywiError::surface(format!(
                        "ext_image_copy_capture_v1 frame failed: {reason:?}"
                    ))),
                });
            }
            _ => {}
        }
    }
}
