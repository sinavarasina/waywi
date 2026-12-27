//! `ext_image_copy_capture_v1` backend dispatch (one-shot captures and persistent streams).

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

use super::decode::{allocate_capture_shm, upright_dimensions};
use super::stream::{handle_ext_stream_frame_event, handle_ext_stream_session_event};
use super::{ExtFrameData, ExtSessionData};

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
    let (Some(fmt), w, h) = (
        entry.active_constraints.shm_format,
        entry.active_constraints.width,
        entry.active_constraints.height,
    ) else {
        state.screencopy.ext_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::surface(
                "ext_image_copy_capture_v1 offered no supported SHM format",
            )),
        });
        return;
    };
    if w == 0 || h == 0 {
        state.screencopy.ext_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::surface(
                "ext_image_copy_capture_v1 advertised zero buffer size",
            )),
        });
        return;
    }
    let Some(stride) = w.checked_mul(4) else {
        state.screencopy.ext_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::surface(
                "ext_image_copy_capture_v1 buffer width overflow",
            )),
        });
        return;
    };
    match allocate_capture_shm(&wl_shm, qh, fmt, w, h, stride) {
        Ok(shm_buf) => {
            let frame = session.create_frame(qh, ExtFrameData::OneShot(request_id));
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

impl Dispatch<ExtImageCopyCaptureSessionV1, ExtSessionData> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        data: &ExtSessionData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match *data {
            ExtSessionData::Stream(stream_id) => {
                handle_ext_stream_session_event(state, stream_id, event, qh);
            }
            ExtSessionData::OneShot(request_id) => match event {
                ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                    if let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id) {
                        if !entry.receiving_constraints {
                            entry.pending_batch.reset();
                            entry.receiving_constraints = true;
                        }
                        entry.pending_batch.width = width;
                        entry.pending_batch.height = height;
                    }
                }
                ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                    if let WEnum::Value(fmt) = format
                        && let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id)
                    {
                        if !entry.receiving_constraints {
                            entry.pending_batch.reset();
                            entry.receiving_constraints = true;
                        }
                        entry.pending_batch.offer_shm_format(fmt);
                    }
                }
                ext_image_copy_capture_session_v1::Event::Done => {
                    let has_frame =
                        state
                            .screencopy
                            .ext_pending
                            .get_mut(&request_id)
                            .map(|entry| {
                                entry.receiving_constraints = false;
                                entry.active_constraints = std::mem::take(&mut entry.pending_batch);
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
            },
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ExtFrameData> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        data: &ExtFrameData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match *data {
            ExtFrameData::Stream(stream_id) => {
                handle_ext_stream_frame_event(state, stream_id, event, qh);
            }
            ExtFrameData::OneShot(request_id) => match event {
                ext_image_copy_capture_frame_v1::Event::Transform { transform } => {
                    if let WEnum::Value(t) = transform
                        && let Some(entry) = state.screencopy.ext_pending.get_mut(&request_id)
                    {
                        entry.transform = t;
                    }
                }
                ext_image_copy_capture_frame_v1::Event::Ready => {
                    if let Some(mut entry) = state.screencopy.ext_pending.remove(&request_id) {
                        let bw = entry.active_constraints.width;
                        let bh = entry.active_constraints.height;
                        let (up_w, up_h) = upright_dimensions(bw, bh, entry.transform);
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
                        let max_size = entry.max_size;
                        match entry
                            .shm
                            .take()
                            .and_then(|shm| shm.into_raw(entry.transform, crop, max_size))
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
                        let retry_session = state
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
            },
        }
    }
}
