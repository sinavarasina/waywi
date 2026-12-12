//! Wayland `zwp_input_method_v2` backend for on-screen keyboards (OSK) and IME providers.
//!
//! Safety invariant (Single-IME per seat): Wayland compositors allow only one active
//! `zwp_input_method_v2` object per `wl_seat`. This backend binds `zwp_input_method_manager_v2`
//! only to probe `Capability::InputMethod`, acquires `get_input_method(seat)` lazily while
//! [`crate::wayland_ext::InputMethod::subscribe`] is active, and destroys it immediately on
//! unsubscribe or seat removal.

use wayland_client::backend::ObjectId;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose,
};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::{self, ZwpInputMethodManagerV2},
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};

use crate::capabilities::Capability;
use crate::error::{Result, WaywiError};
use crate::input::{ImeContentHint, ImeContentPurpose};
use crate::wayland::connection::WaylandState;
use crate::wayland::surface_state::WaylandEvent;
use crate::wayland_ext::{
    InputMethodEvent, InputMethodState, InputMethodTextChangeCause, InputMethodUpdate,
};

#[derive(Debug, Clone, Default)]
struct PendingImState {
    active: bool,
    surrounding_text: String,
    cursor_byte: usize,
    anchor_byte: usize,
    text_change_cause: InputMethodTextChangeCause,
    content_hint: ImeContentHint,
    content_purpose: ImeContentPurpose,
}

/// Lazily acquires and manages a `zwp_input_method_v2` session for OSK / IME applications.
pub(crate) struct WaylandInputMethodState {
    manager: Option<ZwpInputMethodManagerV2>,
    input_method: Option<ZwpInputMethodV2>,
    seat_id: Option<ObjectId>,
    subscribed: bool,
    unavailable: bool,
    done_serial: u32,
    active: bool,
    pending: PendingImState,
}

impl Drop for WaylandInputMethodState {
    fn drop(&mut self) {
        if let Some(im) = self.input_method.take() {
            im.destroy();
        }
    }
}

impl WaylandInputMethodState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let manager = globals
            .bind::<ZwpInputMethodManagerV2, _, _>(qh, 1..=1, ())
            .ok();
        Self {
            manager,
            input_method: None,
            seat_id: None,
            subscribed: false,
            unavailable: false,
            done_serial: 0,
            active: false,
            pending: PendingImState::default(),
        }
    }

    #[must_use]
    pub(crate) fn is_supported(&self) -> bool {
        self.manager.is_some()
    }

    /// Synchronizes whether the application is currently subscribed to `InputMethod::subscribe`.
    ///
    /// Lazily calls `get_input_method(seat)` when subscribed and destroys the object immediately
    /// when unsubscribed so non-OSK apps never occupy the seat's single IME slot.
    pub(crate) fn sync_subscription(
        &mut self,
        subscribed: bool,
        seat: Option<&wl_seat::WlSeat>,
        qh: &QueueHandle<WaylandState>,
    ) {
        self.subscribed = subscribed;
        if !subscribed {
            self.release_object();
            self.unavailable = false;
            return;
        }
        if self.input_method.is_some() || self.unavailable {
            return;
        }
        let (Some(mgr), Some(seat)) = (&self.manager, seat) else {
            return;
        };
        let im = mgr.get_input_method(seat, qh, ());
        self.input_method = Some(im);
        self.seat_id = Some(seat.id());
        self.done_serial = 0;
        self.active = false;
        self.pending = PendingImState::default();
    }

    /// Releases the active `zwp_input_method_v2` if its parent `wl_seat` was removed.
    pub(crate) fn remove_seat(&mut self, seat: &wl_seat::WlSeat) {
        if self.seat_id.as_ref() == Some(&seat.id()) {
            self.release_object();
            self.unavailable = false;
        }
    }

    /// Re-attaches if subscribed and a new `wl_seat` arrives after startup.
    pub(crate) fn on_seat_added(&mut self, seat: &wl_seat::WlSeat, qh: &QueueHandle<WaylandState>) {
        if self.subscribed {
            self.sync_subscription(true, Some(seat), qh);
        }
    }

    /// Applies an atomic double-buffered [`InputMethodUpdate`] in protocol evaluation order and
    /// issues `zwp_input_method_v2.commit(done_serial)`.
    pub(crate) fn apply_update(&self, update: &InputMethodUpdate) -> Result<()> {
        if self.manager.is_none() {
            return Err(WaywiError::UnsupportedCapability(Capability::InputMethod));
        }
        let Some(im) = self.input_method.as_ref() else {
            return Err(WaywiError::InvalidState(
                "zwp_input_method_v2 is not bound; subscribe via InputMethod::subscribe first"
                    .to_owned(),
            ));
        };
        if self.unavailable {
            return Err(WaywiError::InvalidState(
                "zwp_input_method_v2 is unavailable on this seat".to_owned(),
            ));
        }
        if update.delete_before_bytes > 0 || update.delete_after_bytes > 0 {
            im.delete_surrounding_text(update.delete_before_bytes, update.delete_after_bytes);
        }
        if let Some(ref commit) = update.commit_string {
            im.commit_string(commit.clone());
        }
        if let Some(ref preedit) = update.preedit_text {
            im.set_preedit_string(
                preedit.clone(),
                update.preedit_cursor_begin,
                update.preedit_cursor_end,
            );
        }
        im.commit(self.done_serial);
        Ok(())
    }

    fn release_object(&mut self) {
        if let Some(im) = self.input_method.take() {
            im.destroy();
        }
        self.seat_id = None;
        self.done_serial = 0;
        self.active = false;
        self.pending = PendingImState::default();
    }
}

fn from_wire_hint(hint: WEnum<ContentHint>) -> ImeContentHint {
    match hint {
        WEnum::Value(h) => ImeContentHint::from_bits_truncate(h.bits()),
        WEnum::Unknown(raw) => ImeContentHint::from_bits_truncate(raw),
    }
}

fn from_wire_purpose(purpose: WEnum<ContentPurpose>) -> ImeContentPurpose {
    match purpose {
        WEnum::Value(ContentPurpose::Normal) => ImeContentPurpose::Normal,
        WEnum::Value(ContentPurpose::Alpha) => ImeContentPurpose::Alpha,
        WEnum::Value(ContentPurpose::Digits) => ImeContentPurpose::Digits,
        WEnum::Value(ContentPurpose::Number) => ImeContentPurpose::Number,
        WEnum::Value(ContentPurpose::Phone) => ImeContentPurpose::Phone,
        WEnum::Value(ContentPurpose::Url) => ImeContentPurpose::Url,
        WEnum::Value(ContentPurpose::Email) => ImeContentPurpose::Email,
        WEnum::Value(ContentPurpose::Name) => ImeContentPurpose::Name,
        WEnum::Value(ContentPurpose::Password) => ImeContentPurpose::Password,
        WEnum::Value(ContentPurpose::Pin) => ImeContentPurpose::Pin,
        WEnum::Value(ContentPurpose::Date) => ImeContentPurpose::Date,
        WEnum::Value(ContentPurpose::Time) => ImeContentPurpose::Time,
        WEnum::Value(ContentPurpose::Datetime) => ImeContentPurpose::Datetime,
        WEnum::Value(ContentPurpose::Terminal) => ImeContentPurpose::Terminal,
        _ => ImeContentPurpose::Normal,
    }
}

fn from_wire_cause(cause: WEnum<ChangeCause>) -> InputMethodTextChangeCause {
    match cause {
        WEnum::Value(ChangeCause::InputMethod) => InputMethodTextChangeCause::InputMethod,
        _ => InputMethodTextChangeCause::Other,
    }
}

impl Dispatch<ZwpInputMethodManagerV2, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpInputMethodManagerV2,
        _event: zwp_input_method_manager_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if state
            .input_method
            .input_method
            .as_ref()
            .is_none_or(|active| active.id() != proxy.id())
        {
            return;
        }
        match event {
            zwp_input_method_v2::Event::Activate => {
                state.input_method.pending.active = true;
            }
            zwp_input_method_v2::Event::Deactivate => {
                state.input_method.pending.active = false;
            }
            zwp_input_method_v2::Event::SurroundingText {
                text,
                cursor,
                anchor,
            } => {
                state.input_method.pending.surrounding_text = text;
                state.input_method.pending.cursor_byte = cursor as usize;
                state.input_method.pending.anchor_byte = anchor as usize;
            }
            zwp_input_method_v2::Event::TextChangeCause { cause } => {
                state.input_method.pending.text_change_cause = from_wire_cause(cause);
            }
            zwp_input_method_v2::Event::ContentType { hint, purpose } => {
                state.input_method.pending.content_hint = from_wire_hint(hint);
                state.input_method.pending.content_purpose = from_wire_purpose(purpose);
            }
            zwp_input_method_v2::Event::Done => {
                state.input_method.done_serial = state.input_method.done_serial.wrapping_add(1);
                let now_active = state.input_method.pending.active;
                state.input_method.active = now_active;
                if now_active {
                    let snapshot = InputMethodState {
                        active: true,
                        surrounding_text: state.input_method.pending.surrounding_text.clone(),
                        cursor_byte: state.input_method.pending.cursor_byte,
                        anchor_byte: state.input_method.pending.anchor_byte,
                        text_change_cause: state.input_method.pending.text_change_cause,
                        content_hint: state.input_method.pending.content_hint,
                        content_purpose: state.input_method.pending.content_purpose,
                        serial: state.input_method.done_serial,
                    };
                    state
                        .events
                        .push_back(WaylandEvent::InputMethod(InputMethodEvent::Activated(
                            snapshot,
                        )));
                } else {
                    state.input_method.pending = PendingImState::default();
                    state
                        .events
                        .push_back(WaylandEvent::InputMethod(InputMethodEvent::Deactivated));
                }
            }
            zwp_input_method_v2::Event::Unavailable => {
                state.input_method.release_object();
                state.input_method.unavailable = true;
                state
                    .events
                    .push_back(WaylandEvent::InputMethod(InputMethodEvent::Unavailable));
            }
            _ => {}
        }
    }
}
