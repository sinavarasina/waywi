//! `zwlr_screencopy_manager_v1` backend dispatch (one-shot captures and persistent streams).

use wayland_client::protocol::{wl_buffer, wl_output};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, Flags as WlrFlags, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
};

use waywi_core::error::Error as WaywiError;

use crate::connection::WaylandState;
use crate::surface_state::WaylandEvent;

use super::decode::{allocate_capture_shm, format_priority};
use super::stream::handle_wlr_stream_frame_event;
use super::{ScreencopyBufferData, WlrFrameData};

fn trigger_wlr_copy(state: &mut WaylandState, request_id: u64, qh: &QueueHandle<WaylandState>) {
    let Ok(wl_shm) = smithay_client_toolkit::globals::ProvidesBoundGlobal::bound_global(&state.shm)
    else {
        state.screencopy.wlr_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::wayland_connection("wl_shm not bound")),
        });
        return;
    };

    let Some(entry) = state.screencopy.wlr_pending.get_mut(&request_id) else {
        return;
    };
    if entry.copied {
        return;
    }
    let Some((fmt, w, h, stride)) = entry.chosen_format else {
        state.screencopy.wlr_pending.remove(&request_id);
        state.events.push_back(WaylandEvent::ScreencopyDone {
            request_id,
            result: Err(WaywiError::surface(
                "screencopy compositor offered no supported SHM format",
            )),
        });
        return;
    };
    match allocate_capture_shm(&wl_shm, qh, fmt, w, h, stride) {
        Ok(shm_buf) => {
            entry.frame.copy(&shm_buf.buffer);
            entry.shm = Some(shm_buf);
            entry.copied = true;
        }
        Err(err) => {
            state.screencopy.wlr_pending.remove(&request_id);
            state.events.push_back(WaylandEvent::ScreencopyDone {
                request_id,
                result: Err(err),
            });
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ScreencopyBufferData> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_buffer::WlBuffer,
        _event: wl_buffer::Event,
        _data: &ScreencopyBufferData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrScreencopyManagerV1,
        _event: zwlr_screencopy_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, WlrFrameData> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        data: &WlrFrameData,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match *data {
            WlrFrameData::Stream(stream_id) => {
                handle_wlr_stream_frame_event(state, stream_id, proxy, event, qh);
            }
            WlrFrameData::OneShot(request_id) => match event {
                zwlr_screencopy_frame_v1::Event::Buffer {
                    format,
                    width,
                    height,
                    stride,
                } => {
                    if let WEnum::Value(fmt) = format
                        && let Some(prio) = format_priority(fmt)
                        && let Some(entry) = state.screencopy.wlr_pending.get_mut(&request_id)
                    {
                        let better = entry
                            .chosen_format
                            .and_then(|(cur, _, _, _)| format_priority(cur))
                            .is_none_or(|cur_p| prio > cur_p);
                        if better {
                            entry.chosen_format = Some((fmt, width, height, stride));
                        }
                    }
                    // Version < 3 sends a single `buffer` event without `buffer_done`; trigger
                    // immediately (emitting an honest error if the format was unsupported).
                    if proxy.version() < 3 {
                        trigger_wlr_copy(state, request_id, qh);
                    }
                }
                zwlr_screencopy_frame_v1::Event::BufferDone => {
                    trigger_wlr_copy(state, request_id, qh);
                }
                zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                    if let WEnum::Value(f) = flags
                        && let Some(entry) = state.screencopy.wlr_pending.get_mut(&request_id)
                    {
                        entry.y_invert = f.contains(WlrFlags::YInvert);
                    }
                }
                zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                    if let Some(mut entry) = state.screencopy.wlr_pending.remove(&request_id) {
                        let transform = if entry.y_invert {
                            wl_output::Transform::Flipped180
                        } else {
                            wl_output::Transform::Normal
                        };
                        let max_size = entry.max_size;
                        match entry
                            .shm
                            .take()
                            .and_then(|shm| shm.into_raw(transform, None, max_size))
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
                                        "screencopy ready without SHM buffer",
                                    )),
                                });
                            }
                        }
                    }
                }
                zwlr_screencopy_frame_v1::Event::Failed => {
                    state.screencopy.wlr_pending.remove(&request_id);
                    state.events.push_back(WaylandEvent::ScreencopyDone {
                        request_id,
                        result: Err(WaywiError::surface(
                            "zwlr_screencopy_frame_v1 capture failed",
                        )),
                    });
                }
                _ => {}
            },
        }
    }
}
