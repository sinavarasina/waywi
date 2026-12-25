//! Wayland `ext_data_control_v1` and `zwlr_data_control_v1` event dispatch and pipe transfers.

use std::os::fd::{AsFd, OwnedFd};

use wayland_client::backend::ObjectId;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::{self, ExtDataControlManagerV1},
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::{self, ZwlrDataControlManagerV1},
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

use crate::clipboard::{
    ClipboardEvent, ClipboardSelection, ClipboardSnapshot, classify_clipboard_privacy,
    select_preferred_mime,
};
use crate::connection::WaylandState;
use crate::pipe_io::{OverflowPolicy, PipeIoTracker, PipeReadOutcome, PipeReadSpec};
use crate::surface_state::WaylandEvent;

use super::proxies::{ClipReadMeta, OfferProxy};
use super::{MAX_CLIPBOARD_BYTES, PIPE_IO_TIMEOUT, decode_text_for_mime};

fn handle_selection(
    state: &mut WaylandState,
    conn: &Connection,
    selection: ClipboardSelection,
    offer_id: Option<ObjectId>,
) {
    let prev = match selection {
        ClipboardSelection::Clipboard => state.clipboard.active_clipboard_offer.take(),
        ClipboardSelection::Primary => state.clipboard.active_primary_offer.take(),
    };
    if let Some(p) = prev {
        p.destroy();
    }

    let Some(id) = offer_id else {
        state
            .events
            .push_back(WaylandEvent::Clipboard(ClipboardEvent::Changed(
                ClipboardSnapshot {
                    selection,
                    mime_types: Vec::new(),
                    text: None,
                    bytes: Vec::new(),
                    primary_mime: None,
                    cleared: true,
                    sensitive: false,
                    privacy_hint: None,
                },
            )));
        return;
    };

    let Some((offer, mime_types)) = state.clipboard.pending_offers.remove(&id) else {
        return;
    };
    let privacy_hint = classify_clipboard_privacy(&mime_types);
    let sensitive = privacy_hint.is_some();

    // Privacy fast path: never call `receive()` or pull secret bytes through a pipe unless a
    // subscriber explicitly opted into `ClipboardSensitivePolicy::ReadPayload`.
    if sensitive && !state.clipboard.read_sensitive_payload {
        match selection {
            ClipboardSelection::Clipboard => state.clipboard.active_clipboard_offer = Some(offer),
            ClipboardSelection::Primary => state.clipboard.active_primary_offer = Some(offer),
        }
        state
            .events
            .push_back(WaylandEvent::Clipboard(ClipboardEvent::Changed(
                ClipboardSnapshot {
                    selection,
                    mime_types,
                    text: None,
                    bytes: Vec::new(),
                    primary_mime: None,
                    cleared: false,
                    sensitive: true,
                    privacy_hint,
                },
            )));
        return;
    }

    let preferred = select_preferred_mime(&mime_types).map(str::to_owned);
    let Some(target_mime) = preferred else {
        match selection {
            ClipboardSelection::Clipboard => state.clipboard.active_clipboard_offer = Some(offer),
            ClipboardSelection::Primary => state.clipboard.active_primary_offer = Some(offer),
        }
        state
            .events
            .push_back(WaylandEvent::Clipboard(ClipboardEvent::Changed(
                ClipboardSnapshot {
                    selection,
                    mime_types,
                    text: None,
                    bytes: Vec::new(),
                    primary_mime: None,
                    cleared: false,
                    sensitive,
                    privacy_hint,
                },
            )));
        return;
    };

    let Ok((read_fd, write_fd)) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC) else {
        match selection {
            ClipboardSelection::Clipboard => state.clipboard.active_clipboard_offer = Some(offer),
            ClipboardSelection::Primary => state.clipboard.active_primary_offer = Some(offer),
        }
        state
            .events
            .push_back(WaylandEvent::Clipboard(ClipboardEvent::Error(
                "failed to create pipe for clipboard transfer".to_owned(),
            )));
        return;
    };

    offer.receive(&target_mime, write_fd.as_fd());
    if let Err(err) = conn.flush() {
        tracing::debug!(error = %err, "failed to flush Wayland connection after clipboard receive");
    }
    drop(write_fd);
    match selection {
        ClipboardSelection::Clipboard => state.clipboard.active_clipboard_offer = Some(offer),
        ClipboardSelection::Primary => state.clipboard.active_primary_offer = Some(offer),
    }

    register_clipboard_pipe_reader(
        state,
        read_fd,
        ClipReadMeta {
            selection,
            mime_types,
            primary_mime: target_mime,
            sensitive,
            privacy_hint,
        },
    );
}

fn on_clipboard_read_done(state: &mut WaylandState, meta: ClipReadMeta, outcome: PipeReadOutcome) {
    let event = match outcome {
        PipeReadOutcome::Complete(buf) => {
            let text = decode_text_for_mime(&meta.primary_mime, &buf);
            ClipboardEvent::Changed(ClipboardSnapshot {
                selection: meta.selection,
                mime_types: meta.mime_types,
                text,
                bytes: buf,
                primary_mime: Some(meta.primary_mime),
                cleared: false,
                sensitive: meta.sensitive,
                privacy_hint: meta.privacy_hint,
            })
        }
        PipeReadOutcome::Overflow => {
            ClipboardEvent::Error("clipboard payload exceeded limit".to_owned())
        }
        PipeReadOutcome::IoError(e) => ClipboardEvent::Error(format!("clipboard read failed: {e}")),
        PipeReadOutcome::TimedOut => ClipboardEvent::Error(
            "clipboard read timed out waiting for source application".to_owned(),
        ),
    };
    state.events.push_back(WaylandEvent::Clipboard(event));
}

fn register_clipboard_pipe_reader(state: &mut WaylandState, read_fd: OwnedFd, meta: ClipReadMeta) {
    if let Err((_, reason)) = PipeIoTracker::start_read(
        state,
        |wl| &mut wl.clipboard.pipe_io,
        PipeReadSpec {
            read_fd,
            meta,
            max_bytes: MAX_CLIPBOARD_BYTES,
            overflow: OverflowPolicy::Truncate,
            timeout: PIPE_IO_TIMEOUT,
        },
        on_clipboard_read_done,
    ) {
        state
            .events
            .push_back(WaylandEvent::Clipboard(ClipboardEvent::Error(format!(
                "clipboard {reason}"
            ))));
    }
}

fn handle_source_send(
    state: &mut WaylandState,
    source_id: &ObjectId,
    mime_type: &str,
    fd: OwnedFd,
) {
    let Some(payload) = state
        .clipboard
        .active_sources
        .get(source_id)
        .and_then(|entry| entry.payloads.get(mime_type))
        .cloned()
    else {
        return;
    };
    PipeIoTracker::start_write(
        state,
        |wl| &mut wl.clipboard.pipe_io,
        fd,
        payload,
        PIPE_IO_TIMEOUT,
    );
}

macro_rules! impl_data_control_dispatch {
    (
        $mgr:ty, $mgr_ev:ty,
        $dev:ty, $dev_mod:ident, $offer_variant:ident,
        $offer:ty, $offer_mod:ident,
        $src:ty, $src_mod:ident
    ) => {
        impl Dispatch<$mgr, ()> for WaylandState {
            fn event(
                _state: &mut Self,
                _proxy: &$mgr,
                _event: $mgr_ev,
                _data: &(),
                _conn: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<$dev, ()> for WaylandState {
            event_created_child!(WaylandState, $dev, [
                $dev_mod::EVT_DATA_OFFER_OPCODE => ($offer, ())
            ]);

            fn event(
                state: &mut Self,
                _proxy: &$dev,
                event: $dev_mod::Event,
                _data: &(),
                conn: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
                match event {
                    $dev_mod::Event::DataOffer { id } => {
                        let obj_id = id.id();
                        state
                            .clipboard
                            .on_data_offer(obj_id, OfferProxy::$offer_variant(id));
                    }
                    $dev_mod::Event::Selection { id } => {
                        handle_selection(
                            state,
                            conn,
                            ClipboardSelection::Clipboard,
                            id.map(|o| o.id()),
                        );
                    }
                    $dev_mod::Event::PrimarySelection { id } => {
                        handle_selection(
                            state,
                            conn,
                            ClipboardSelection::Primary,
                            id.map(|o| o.id()),
                        );
                    }
                    $dev_mod::Event::Finished => {
                        state.clipboard.on_device_finished();
                        state.events.push_back(WaylandEvent::CapabilitiesChanged);
                    }
                    _ => {}
                }
            }
        }

        impl Dispatch<$offer, ()> for WaylandState {
            fn event(
                state: &mut Self,
                proxy: &$offer,
                event: $offer_mod::Event,
                _data: &(),
                _conn: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
                if let $offer_mod::Event::Offer { mime_type } = event {
                    state.clipboard.on_offer_mime(&proxy.id(), mime_type);
                }
            }
        }

        impl Dispatch<$src, ()> for WaylandState {
            fn event(
                state: &mut Self,
                proxy: &$src,
                event: $src_mod::Event,
                _data: &(),
                _conn: &Connection,
                _qh: &QueueHandle<Self>,
            ) {
                match event {
                    $src_mod::Event::Send { mime_type, fd } => {
                        handle_source_send(state, &proxy.id(), &mime_type, fd);
                    }
                    $src_mod::Event::Cancelled => {
                        state.clipboard.on_source_cancelled(&proxy.id());
                    }
                    _ => {}
                }
            }
        }
    };
}

impl_data_control_dispatch!(
    ExtDataControlManagerV1,
    ext_data_control_manager_v1::Event,
    ExtDataControlDeviceV1,
    ext_data_control_device_v1,
    Ext,
    ExtDataControlOfferV1,
    ext_data_control_offer_v1,
    ExtDataControlSourceV1,
    ext_data_control_source_v1
);

impl_data_control_dispatch!(
    ZwlrDataControlManagerV1,
    zwlr_data_control_manager_v1::Event,
    ZwlrDataControlDeviceV1,
    zwlr_data_control_device_v1,
    Wlr,
    ZwlrDataControlOfferV1,
    zwlr_data_control_offer_v1,
    ZwlrDataControlSourceV1,
    zwlr_data_control_source_v1
);
