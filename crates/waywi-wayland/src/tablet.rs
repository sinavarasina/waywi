//! Wayland `zwp_tablet_manager_v2` (`tablet-v2`) graphics tablet, stylus tool, and express-key
//! pad protocol integration.

mod pad;
mod tool;

use std::collections::HashMap;

use wayland_client::backend::ObjectId;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2::{self, ZwpTabletManagerV2},
    zwp_tablet_pad_dial_v2::ZwpTabletPadDialV2,
    zwp_tablet_pad_group_v2::ZwpTabletPadGroupV2,
    zwp_tablet_pad_ring_v2::ZwpTabletPadRingV2,
    zwp_tablet_pad_strip_v2::ZwpTabletPadStripV2,
    zwp_tablet_pad_v2::ZwpTabletPadV2,
    zwp_tablet_seat_v2::{self, ZwpTabletSeatV2},
    zwp_tablet_tool_v2::{self, ZwpTabletToolV2},
    zwp_tablet_v2::{self, ZwpTabletV2},
};

use crate::connection::WaylandState;
use crate::surface_state::WaylandEvent;
use waywi_core::geometry::Point;
use waywi_ui::input::{
    TabletEvent, TabletId, TabletPadAxisSource, TabletPadEvent, TabletPadEventKind, TabletPadId,
    TabletToolAxes, TabletToolId, TabletToolType,
};

pub(super) struct TabletRecord {
    pub(super) seat_obj: ObjectId,
    pub(super) id: TabletId,
    pub(super) proxy: ZwpTabletV2,
}

#[derive(Default)]
pub(super) struct PendingToolFrame {
    pub(super) proximity_in: bool,
    pub(super) proximity_out: bool,
    pub(super) down: bool,
    pub(super) up: bool,
    pub(super) motion: bool,
    pub(super) wheel_degrees: f32,
    pub(super) wheel_clicks: i32,
    pub(super) buttons: Vec<(u32, bool)>,
}

pub(super) struct ToolRecord {
    pub(super) seat_obj: ObjectId,
    pub(super) id: TabletToolId,
    pub(super) proxy: ZwpTabletToolV2,
    pub(super) tool_type: TabletToolType,
    pub(super) hardware_serial: u64,
    pub(super) hardware_id_wacom: u64,
    pub(super) focused_surface: Option<ObjectId>,
    pub(super) tablet_id: Option<TabletId>,
    pub(super) position: Point,
    pub(super) axes: TabletToolAxes,
    pub(super) tip_down: bool,
    pub(super) pending: PendingToolFrame,
}

pub(super) struct PadRecord {
    pub(super) seat_obj: ObjectId,
    pub(super) id: TabletPadId,
    pub(super) proxy: ZwpTabletPadV2,
    pub(super) focused_surface: Option<ObjectId>,
    pub(super) tablet_id: Option<TabletId>,
    pub(super) next_group_index: u32,
    pub(super) next_ring_index: u32,
    pub(super) next_strip_index: u32,
    pub(super) next_dial_index: u32,
}

pub(super) struct PadGroupRecord {
    pub(super) pad_obj: ObjectId,
    pub(super) group_index: u32,
    pub(super) proxy: ZwpTabletPadGroupV2,
}

pub(super) struct PadRingRecord {
    pub(super) pad_obj: ObjectId,
    pub(super) ring_index: u32,
    pub(super) proxy: ZwpTabletPadRingV2,
    pub(super) pending_angle: Option<f32>,
    pub(super) pending_source: TabletPadAxisSource,
    pub(super) pending_stop: bool,
    pub(super) dirty: bool,
}

pub(super) struct PadStripRecord {
    pub(super) pad_obj: ObjectId,
    pub(super) strip_index: u32,
    pub(super) proxy: ZwpTabletPadStripV2,
    pub(super) pending_pos: Option<f32>,
    pub(super) pending_source: TabletPadAxisSource,
    pub(super) pending_stop: bool,
    pub(super) dirty: bool,
}

pub(super) struct PadDialRecord {
    pub(super) pad_obj: ObjectId,
    pub(super) dial_index: u32,
    pub(super) proxy: ZwpTabletPadDialV2,
    pub(super) pending_value120: i32,
    pub(super) dirty: bool,
}

/// Manages optional `zwp_tablet_manager_v2` global, per-seat tablet seats, tools, and pads.
#[derive(Default)]
pub(crate) struct WaylandTabletState {
    pub(super) manager: Option<ZwpTabletManagerV2>,
    pub(super) seats: HashMap<ObjectId, ZwpTabletSeatV2>,
    pub(super) next_id: u64,
    pub(super) tablets: HashMap<ObjectId, TabletRecord>,
    pub(super) tools: HashMap<ObjectId, ToolRecord>,
    pub(super) pads: HashMap<ObjectId, PadRecord>,
    pub(super) groups: HashMap<ObjectId, PadGroupRecord>,
    pub(super) rings: HashMap<ObjectId, PadRingRecord>,
    pub(super) strips: HashMap<ObjectId, PadStripRecord>,
    pub(super) dials: HashMap<ObjectId, PadDialRecord>,
}

impl Drop for WaylandTabletState {
    fn drop(&mut self) {
        for (_, r) in self.rings.drain() {
            r.proxy.destroy();
        }
        for (_, s) in self.strips.drain() {
            s.proxy.destroy();
        }
        for (_, d) in self.dials.drain() {
            d.proxy.destroy();
        }
        for (_, g) in self.groups.drain() {
            g.proxy.destroy();
        }
        for (_, p) in self.pads.drain() {
            p.proxy.destroy();
        }
        for (_, t) in self.tools.drain() {
            t.proxy.destroy();
        }
        for (_, t) in self.tablets.drain() {
            t.proxy.destroy();
        }
        for (_, s) in self.seats.drain() {
            s.destroy();
        }
        if let Some(mgr) = self.manager.take() {
            mgr.destroy();
        }
    }
}

impl WaylandTabletState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let mut state = Self::default();
        state.manager = globals.bind::<ZwpTabletManagerV2, _, _>(qh, 1..=2, ()).ok();
        state
    }

    #[must_use]
    pub(crate) fn is_supported(&self) -> bool {
        self.manager.is_some()
    }

    pub(crate) fn add_seat(&mut self, seat: &wl_seat::WlSeat, qh: &QueueHandle<WaylandState>) {
        let Some(ref mgr) = self.manager else {
            return;
        };
        let sid = seat.id();
        if self.seats.contains_key(&sid) {
            return;
        }
        let tablet_seat = mgr.get_tablet_seat(seat, qh, sid.clone());
        self.seats.insert(sid, tablet_seat);
    }

    pub(crate) fn remove_seat(&mut self, seat: &wl_seat::WlSeat) {
        let sid = seat.id();
        let pad_ids: Vec<ObjectId> = self
            .pads
            .iter()
            .filter(|(_, p)| p.seat_obj == sid)
            .map(|(k, _)| k.clone())
            .collect();
        for id in pad_ids {
            self.destroy_pad_children(&id);
            if let Some(p) = self.pads.remove(&id) {
                p.proxy.destroy();
            }
        }
        let tool_ids: Vec<ObjectId> = self
            .tools
            .iter()
            .filter(|(_, t)| t.seat_obj == sid)
            .map(|(k, _)| k.clone())
            .collect();
        for id in tool_ids {
            if let Some(t) = self.tools.remove(&id) {
                t.proxy.destroy();
            }
        }
        let tablet_ids: Vec<ObjectId> = self
            .tablets
            .iter()
            .filter(|(_, t)| t.seat_obj == sid)
            .map(|(k, _)| k.clone())
            .collect();
        for id in tablet_ids {
            if let Some(t) = self.tablets.remove(&id) {
                t.proxy.destroy();
            }
        }
        if let Some(ts) = self.seats.remove(&sid) {
            ts.destroy();
        }
    }

    pub(crate) fn clear_surface(&mut self, wl_surface_id: &ObjectId) {
        for tool in self.tools.values_mut() {
            if tool.focused_surface.as_ref() == Some(wl_surface_id) {
                tool.focused_surface = None;
                tool.tip_down = false;
                tool.pending = PendingToolFrame::default();
            }
        }
        for pad in self.pads.values_mut() {
            if pad.focused_surface.as_ref() == Some(wl_surface_id) {
                pad.focused_surface = None;
            }
        }
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn destroy_pad_children(&mut self, pad_obj: &ObjectId) {
        let ring_ids: Vec<ObjectId> = self
            .rings
            .iter()
            .filter(|(_, r)| &r.pad_obj == pad_obj)
            .map(|(k, _)| k.clone())
            .collect();
        for id in ring_ids {
            if let Some(r) = self.rings.remove(&id) {
                r.proxy.destroy();
            }
        }
        let strip_ids: Vec<ObjectId> = self
            .strips
            .iter()
            .filter(|(_, s)| &s.pad_obj == pad_obj)
            .map(|(k, _)| k.clone())
            .collect();
        for id in strip_ids {
            if let Some(s) = self.strips.remove(&id) {
                s.proxy.destroy();
            }
        }
        let dial_ids: Vec<ObjectId> = self
            .dials
            .iter()
            .filter(|(_, d)| &d.pad_obj == pad_obj)
            .map(|(k, _)| k.clone())
            .collect();
        for id in dial_ids {
            if let Some(d) = self.dials.remove(&id) {
                d.proxy.destroy();
            }
        }
        let group_ids: Vec<ObjectId> = self
            .groups
            .iter()
            .filter(|(_, g)| &g.pad_obj == pad_obj)
            .map(|(k, _)| k.clone())
            .collect();
        for id in group_ids {
            if let Some(g) = self.groups.remove(&id) {
                g.proxy.destroy();
            }
        }
    }
}

pub(super) fn map_tool_type(raw: WEnum<zwp_tablet_tool_v2::Type>) -> TabletToolType {
    match raw {
        WEnum::Value(zwp_tablet_tool_v2::Type::Pen) => TabletToolType::Pen,
        WEnum::Value(zwp_tablet_tool_v2::Type::Eraser) => TabletToolType::Eraser,
        WEnum::Value(zwp_tablet_tool_v2::Type::Brush) => TabletToolType::Brush,
        WEnum::Value(zwp_tablet_tool_v2::Type::Pencil) => TabletToolType::Pencil,
        WEnum::Value(zwp_tablet_tool_v2::Type::Airbrush) => TabletToolType::Airbrush,
        WEnum::Value(zwp_tablet_tool_v2::Type::Finger) => TabletToolType::Finger,
        WEnum::Value(zwp_tablet_tool_v2::Type::Mouse) => TabletToolType::Mouse,
        WEnum::Value(zwp_tablet_tool_v2::Type::Lens) => TabletToolType::Lens,
        _ => TabletToolType::Pen,
    }
}

pub(super) fn emit_pad_event(
    state: &mut WaylandState,
    pad_obj: &ObjectId,
    kind: TabletPadEventKind,
) {
    let Some(pad) = state.tablet.pads.get(pad_obj) else {
        return;
    };
    let Some(surf_id) = pad.focused_surface.as_ref() else {
        return;
    };
    let Some(&key) = state.surface_by_obj.get(surf_id) else {
        return;
    };
    let pad_id = pad.id;
    let tablet_id = pad.tablet_id;
    state.events.push_back(WaylandEvent::Tablet {
        key,
        event: TabletEvent::Pad(TabletPadEvent {
            pad_id,
            tablet_id,
            kind,
            modifiers: state.modifiers,
        }),
    });
}

impl Dispatch<ZwpTabletManagerV2, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpTabletManagerV2,
        _event: zwp_tablet_manager_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpTabletSeatV2, ObjectId> for WaylandState {
    event_created_child!(WaylandState, ZwpTabletSeatV2, [
        zwp_tablet_seat_v2::EVT_TABLET_ADDED_OPCODE => (ZwpTabletV2, ()),
        zwp_tablet_seat_v2::EVT_TOOL_ADDED_OPCODE => (ZwpTabletToolV2, ()),
        zwp_tablet_seat_v2::EVT_PAD_ADDED_OPCODE => (ZwpTabletPadV2, ()),
    ]);

    fn event(
        state: &mut Self,
        _proxy: &ZwpTabletSeatV2,
        event: zwp_tablet_seat_v2::Event,
        seat_obj: &ObjectId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_tablet_seat_v2::Event::TabletAdded { id } => {
                let tid = TabletId(state.tablet.alloc_id());
                state.tablet.tablets.insert(
                    id.id(),
                    TabletRecord {
                        seat_obj: seat_obj.clone(),
                        id: tid,
                        proxy: id,
                    },
                );
            }
            zwp_tablet_seat_v2::Event::ToolAdded { id } => {
                let tid = TabletToolId(state.tablet.alloc_id());
                state.tablet.tools.insert(
                    id.id(),
                    ToolRecord {
                        seat_obj: seat_obj.clone(),
                        id: tid,
                        proxy: id,
                        tool_type: TabletToolType::Pen,
                        hardware_serial: 0,
                        hardware_id_wacom: 0,
                        focused_surface: None,
                        tablet_id: None,
                        position: Point::ZERO,
                        axes: TabletToolAxes::default(),
                        tip_down: false,
                        pending: PendingToolFrame::default(),
                    },
                );
            }
            zwp_tablet_seat_v2::Event::PadAdded { id } => {
                let pid = TabletPadId(state.tablet.alloc_id());
                state.tablet.pads.insert(
                    id.id(),
                    PadRecord {
                        seat_obj: seat_obj.clone(),
                        id: pid,
                        proxy: id,
                        focused_surface: None,
                        tablet_id: None,
                        next_group_index: 0,
                        next_ring_index: 0,
                        next_strip_index: 0,
                        next_dial_index: 0,
                    },
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletV2, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwpTabletV2,
        event: zwp_tablet_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zwp_tablet_v2::Event::Removed = event {
            let obj_id = proxy.id();
            if let Some(rec) = state.tablet.tablets.remove(&obj_id) {
                rec.proxy.destroy();
            } else {
                proxy.destroy();
            }
        }
    }
}
