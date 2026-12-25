//! Wayland data-control clipboard backend supporting `ext-data-control-v1` and `zwlr-data-control-v1`.
//!
//! All clipboard pipe reads and writes run directly on WayWi's single `calloop` event loop via
//! non-blocking [`calloop::generic::Generic`] FD sources paired with bounded
//! [`calloop::timer::Timer`] deadlines — zero auxiliary OS threads.

mod dispatch;
mod proxies;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use calloop::LoopHandle;
use wayland_client::backend::ObjectId;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat;
use wayland_client::{Proxy, QueueHandle};
use wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::ExtDataControlManagerV1;
use wayland_protocols_wlr::data_control::v1::client::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1;

use waywi_core::capabilities::Capability;
use waywi_core::error::{Error as WaywiError, Result};

use crate::clipboard::ClipboardSelection;
use crate::connection::WaylandState;
use crate::pipe_io::{PipeIoTracker, sanitize_mime};

use self::proxies::{
    ActiveSource, ClipReadMeta, DeviceProxy, ManagerProxy, OfferProxy, SourceProxy,
};

pub(super) const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;
pub(super) const PIPE_IO_TIMEOUT: Duration = Duration::from_secs(2);

/// Manages Wayland clipboard / primary-selection watches and outbound data sources on `calloop`.
#[derive(Default)]
pub(crate) struct WaylandClipboardState {
    manager: Option<ManagerProxy>,
    device: Option<DeviceProxy>,
    watching: bool,
    read_sensitive_payload: bool,
    pending_offers: HashMap<ObjectId, (OfferProxy, Vec<String>)>,
    active_clipboard_offer: Option<OfferProxy>,
    active_primary_offer: Option<OfferProxy>,
    active_sources: HashMap<ObjectId, ActiveSource>,
    pipe_io: PipeIoTracker<ClipReadMeta>,
    device_finished: bool,
}

impl Drop for WaylandClipboardState {
    fn drop(&mut self) {
        self.cleanup();
        for (_, (offer, _)) in self.pending_offers.drain() {
            offer.destroy();
        }
        if let Some(offer) = self.active_clipboard_offer.take() {
            offer.destroy();
        }
        if let Some(offer) = self.active_primary_offer.take() {
            offer.destroy();
        }
        for (_, src) in self.active_sources.drain() {
            src.proxy.destroy();
        }
        if let Some(dev) = self.device.take() {
            dev.destroy();
        }
    }
}

impl WaylandClipboardState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let manager = globals
            .bind::<ExtDataControlManagerV1, _, _>(qh, 1..=1, ())
            .ok()
            .map(ManagerProxy::Ext)
            .or_else(|| {
                globals
                    .bind::<ZwlrDataControlManagerV1, _, _>(qh, 1..=2, ())
                    .ok()
                    .map(ManagerProxy::Wlr)
            });

        let mut st = Self::default();
        st.manager = manager;
        st
    }

    pub(crate) fn is_supported(&self) -> bool {
        self.manager.is_some() && !self.device_finished
    }

    pub(crate) fn set_loop_handle(&mut self, handle: LoopHandle<'static, WaylandState>) {
        self.pipe_io.set_loop_handle(handle);
    }

    pub(super) fn cancel_all_pending_reads(&mut self) {
        let _cancelled = self.pipe_io.cancel_all_reads();
    }

    /// Unregisters all in-flight non-blocking clipboard pipe sources and timers cleanly.
    pub(crate) fn cleanup(&mut self) {
        let _cleaned = self.pipe_io.cleanup();
    }

    pub(crate) fn set_watching(
        &mut self,
        watching: bool,
        read_sensitive_payload: bool,
        seat: Option<&wl_seat::WlSeat>,
        qh: &QueueHandle<WaylandState>,
    ) {
        self.watching = watching;
        self.read_sensitive_payload = read_sensitive_payload;
        if watching {
            self.ensure_device(seat, qh);
        } else if self.active_sources.is_empty()
            && let Some(dev) = self.device.take()
        {
            dev.destroy();
            self.cancel_all_pending_reads();
            for (_, (offer, _)) in self.pending_offers.drain() {
                offer.destroy();
            }
            if let Some(offer) = self.active_clipboard_offer.take() {
                offer.destroy();
            }
            if let Some(offer) = self.active_primary_offer.take() {
                offer.destroy();
            }
        }
    }

    fn ensure_device(
        &mut self,
        seat: Option<&wl_seat::WlSeat>,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        if self.device.is_some() {
            return true;
        }
        let (Some(manager), Some(seat)) = (&self.manager, seat) else {
            return false;
        };
        let dev = match manager {
            ManagerProxy::Ext(mgr) => DeviceProxy::Ext(mgr.get_data_device(seat, qh, ())),
            ManagerProxy::Wlr(mgr) => DeviceProxy::Wlr(mgr.get_data_device(seat, qh, ())),
        };
        self.device = Some(dev);
        true
    }

    /// Sets or clears the Wayland selection (`ClipboardSelection::Clipboard` or `Primary`).
    pub(crate) fn set_selection(
        &mut self,
        seat: Option<&wl_seat::WlSeat>,
        selection: ClipboardSelection,
        entries: Vec<(String, Vec<u8>)>,
        qh: &QueueHandle<WaylandState>,
    ) -> Result<()> {
        if self.manager.is_none() {
            return Err(WaywiError::unsupported_capability(Capability::Clipboard));
        }
        if !self.ensure_device(seat, qh) {
            return Err(WaywiError::wayland_connection(
                "no active wl_seat available for clipboard selection".to_owned(),
            ));
        }

        if entries.is_empty() {
            let Some(device) = self.device.as_ref() else {
                return Err(WaywiError::wayland_connection(
                    "clipboard data device missing after ensure_device".to_owned(),
                ));
            };
            match device {
                DeviceProxy::Ext(dev) => match selection {
                    ClipboardSelection::Clipboard => dev.set_selection(None),
                    ClipboardSelection::Primary => dev.set_primary_selection(None),
                },
                DeviceProxy::Wlr(dev) => match selection {
                    ClipboardSelection::Clipboard => dev.set_selection(None),
                    ClipboardSelection::Primary => {
                        if dev.version() < 2 {
                            return Err(WaywiError::unsupported_capability(Capability::Clipboard));
                        }
                        dev.set_primary_selection(None);
                    }
                },
            }
            return Ok(());
        }

        let Some(manager) = self.manager.as_ref() else {
            return Err(WaywiError::unsupported_capability(Capability::Clipboard));
        };

        let mut payloads = HashMap::new();
        let mut offered_mimes = Vec::new();
        for (mime, bytes) in entries {
            let clean = sanitize_mime(&mime);
            if clean.is_empty() {
                continue;
            }
            if !payloads.contains_key(&clean) {
                offered_mimes.push(clean.clone());
            }
            payloads.insert(clean, Arc::from(bytes));
        }
        if offered_mimes.is_empty() {
            return Err(WaywiError::invalid_state(
                "clipboard selection requires at least one valid MIME type".to_owned(),
            ));
        }

        let (source_id, source_proxy) = match manager {
            ManagerProxy::Ext(mgr) => {
                let src = mgr.create_data_source(qh, ());
                let id = src.id();
                (id, SourceProxy::Ext(src))
            }
            ManagerProxy::Wlr(mgr) => {
                let src = mgr.create_data_source(qh, ());
                let id = src.id();
                (id, SourceProxy::Wlr(src))
            }
        };

        for mime in &offered_mimes {
            source_proxy.offer(mime);
        }

        match (
            self.device.as_ref().expect("device ensured"),
            &source_proxy,
            selection,
        ) {
            (DeviceProxy::Ext(dev), SourceProxy::Ext(src), ClipboardSelection::Clipboard) => {
                dev.set_selection(Some(src));
            }
            (DeviceProxy::Ext(dev), SourceProxy::Ext(src), ClipboardSelection::Primary) => {
                dev.set_primary_selection(Some(src));
            }
            (DeviceProxy::Wlr(dev), SourceProxy::Wlr(src), ClipboardSelection::Clipboard) => {
                dev.set_selection(Some(src));
            }
            (DeviceProxy::Wlr(dev), SourceProxy::Wlr(src), ClipboardSelection::Primary) => {
                if dev.version() < 2 {
                    source_proxy.destroy();
                    return Err(WaywiError::unsupported_capability(Capability::Clipboard));
                }
                dev.set_primary_selection(Some(src));
            }
            _ => unreachable!("manager and device backend always match"),
        }

        self.active_sources.insert(
            source_id,
            ActiveSource {
                proxy: source_proxy,
                payloads,
            },
        );
        Ok(())
    }

    fn on_data_offer(&mut self, offer_id: ObjectId, offer: OfferProxy) {
        self.pending_offers.insert(offer_id, (offer, Vec::new()));
    }

    pub(super) fn on_offer_mime(&mut self, offer_id: &ObjectId, mime: String) {
        if let Some((_, mimes)) = self.pending_offers.get_mut(offer_id)
            && !mime.is_empty()
            && !mimes.iter().any(|existing| existing == &mime)
        {
            mimes.push(mime);
        }
    }

    pub(super) fn on_device_finished(&mut self) {
        self.device_finished = true;
        if let Some(dev) = self.device.take() {
            dev.destroy();
        }
        if let Some(offer) = self.active_clipboard_offer.take() {
            offer.destroy();
        }
        if let Some(offer) = self.active_primary_offer.take() {
            offer.destroy();
        }
        self.cancel_all_pending_reads();
        for (_, (offer, _)) in self.pending_offers.drain() {
            offer.destroy();
        }
    }

    pub(super) fn on_source_cancelled(&mut self, source_id: &ObjectId) {
        if let Some(entry) = self.active_sources.remove(source_id) {
            entry.proxy.destroy();
        }
    }
}

pub(crate) fn decode_text_for_mime(mime: &str, bytes: &[u8]) -> Option<String> {
    let lower = mime.to_ascii_lowercase();
    let is_text = lower.starts_with("text/") || lower == "utf8_string" || lower == "text";
    if !is_text {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_decoding_respects_mime_types_and_utf8() {
        assert_eq!(
            decode_text_for_mime("text/plain;charset=utf-8", b"hello"),
            Some("hello".to_owned())
        );
        assert_eq!(
            decode_text_for_mime("UTF8_STRING", b"world"),
            Some("world".to_owned())
        );
        assert_eq!(decode_text_for_mime("image/png", b"\x89PNG"), None);
        assert_eq!(decode_text_for_mime("text/plain", &[0xff, 0xfe]), None);
    }

    #[test]
    fn mime_sanitization_strips_nul_and_newlines() {
        assert_eq!(sanitize_mime("text/plain\0\r\n"), "text/plain");
    }
}
