//! Unified proxy wrappers abstracting `ext_data_control_v1` and `zwlr_data_control_v1`.

use std::collections::HashMap;
use std::sync::Arc;

use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
};

use crate::clipboard::{ClipboardPrivacyHint, ClipboardSelection};
use crate::pipe_io::sanitize_mime;

pub(super) enum ManagerProxy {
    Ext(ExtDataControlManagerV1),
    Wlr(ZwlrDataControlManagerV1),
}

pub(super) enum DeviceProxy {
    Ext(ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlDeviceV1),
}

impl DeviceProxy {
    pub(super) fn destroy(self) {
        match self {
            Self::Ext(d) => d.destroy(),
            Self::Wlr(d) => d.destroy(),
        }
    }
}

pub(super) enum OfferProxy {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl OfferProxy {
    pub(super) fn receive(&self, mime: &str, fd: std::os::fd::BorrowedFd<'_>) {
        let sanitized = sanitize_mime(mime);
        if sanitized.is_empty() {
            return;
        }
        match self {
            Self::Ext(o) => o.receive(sanitized, fd),
            Self::Wlr(o) => o.receive(sanitized, fd),
        }
    }

    pub(super) fn destroy(self) {
        match self {
            Self::Ext(o) => o.destroy(),
            Self::Wlr(o) => o.destroy(),
        }
    }
}

pub(super) enum SourceProxy {
    Ext(ExtDataControlSourceV1),
    Wlr(ZwlrDataControlSourceV1),
}

impl SourceProxy {
    pub(super) fn offer(&self, mime: &str) {
        let sanitized = sanitize_mime(mime);
        if sanitized.is_empty() {
            return;
        }
        match self {
            Self::Ext(s) => s.offer(sanitized),
            Self::Wlr(s) => s.offer(sanitized),
        }
    }

    pub(super) fn destroy(self) {
        match self {
            Self::Ext(s) => s.destroy(),
            Self::Wlr(s) => s.destroy(),
        }
    }
}

pub(super) struct ActiveSource {
    pub(super) proxy: SourceProxy,
    pub(super) payloads: HashMap<String, Arc<[u8]>>,
}

pub(super) struct ClipReadMeta {
    pub(super) selection: ClipboardSelection,
    pub(super) mime_types: Vec<String>,
    pub(super) primary_mime: String,
    pub(super) sensitive: bool,
    pub(super) privacy_hint: Option<ClipboardPrivacyHint>,
}
