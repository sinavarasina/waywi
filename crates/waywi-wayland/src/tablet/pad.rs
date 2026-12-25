//! `zwp_tablet_pad_v2` pad, group, ring, strip, and dial event dispatch.

use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_pad_dial_v2::{self, ZwpTabletPadDialV2},
    zwp_tablet_pad_group_v2::{self, ZwpTabletPadGroupV2},
    zwp_tablet_pad_ring_v2::{self, ZwpTabletPadRingV2},
    zwp_tablet_pad_strip_v2::{self, ZwpTabletPadStripV2},
    zwp_tablet_pad_v2::{self, ZwpTabletPadV2},
};

use waywi_ui::input::{TabletPadAxisSource, TabletPadEventKind};

use crate::connection::WaylandState;

use super::{PadDialRecord, PadGroupRecord, PadRingRecord, PadStripRecord, emit_pad_event};

impl Dispatch<ZwpTabletPadV2, ()> for WaylandState {
    event_created_child!(WaylandState, ZwpTabletPadV2, [
        zwp_tablet_pad_v2::EVT_GROUP_OPCODE => (ZwpTabletPadGroupV2, ()),
    ]);

    fn event(
        state: &mut Self,
        proxy: &ZwpTabletPadV2,
        event: zwp_tablet_pad_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let pad_obj = proxy.id();
        match event {
            zwp_tablet_pad_v2::Event::Group { pad_group } => {
                let group_index = state
                    .tablet
                    .pads
                    .get_mut(&pad_obj)
                    .map(|p| {
                        let idx = p.next_group_index;
                        p.next_group_index += 1;
                        idx
                    })
                    .unwrap_or(0);
                state.tablet.groups.insert(
                    pad_group.id(),
                    PadGroupRecord {
                        pad_obj,
                        group_index,
                        proxy: pad_group,
                    },
                );
            }
            zwp_tablet_pad_v2::Event::Enter {
                tablet, surface, ..
            } => {
                let tablet_id = state.tablet.tablets.get(&tablet.id()).map(|t| t.id);
                if let Some(pad) = state.tablet.pads.get_mut(&pad_obj) {
                    pad.focused_surface = Some(surface.id());
                    pad.tablet_id = tablet_id;
                }
                emit_pad_event(state, &pad_obj, TabletPadEventKind::Enter);
            }
            zwp_tablet_pad_v2::Event::Leave { .. } => {
                emit_pad_event(state, &pad_obj, TabletPadEventKind::Leave);
                if let Some(pad) = state.tablet.pads.get_mut(&pad_obj) {
                    pad.focused_surface = None;
                }
            }
            zwp_tablet_pad_v2::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                let pressed = matches!(
                    btn_state,
                    WEnum::Value(zwp_tablet_pad_v2::ButtonState::Pressed)
                );
                emit_pad_event(
                    state,
                    &pad_obj,
                    TabletPadEventKind::Button { button, pressed },
                );
            }
            zwp_tablet_pad_v2::Event::Removed => {
                state.tablet.destroy_pad_children(&pad_obj);
                if let Some(rec) = state.tablet.pads.remove(&pad_obj) {
                    rec.proxy.destroy();
                } else {
                    proxy.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletPadGroupV2, ()> for WaylandState {
    event_created_child!(WaylandState, ZwpTabletPadGroupV2, [
        zwp_tablet_pad_group_v2::EVT_RING_OPCODE => (ZwpTabletPadRingV2, ()),
        zwp_tablet_pad_group_v2::EVT_STRIP_OPCODE => (ZwpTabletPadStripV2, ()),
        zwp_tablet_pad_group_v2::EVT_DIAL_OPCODE => (ZwpTabletPadDialV2, ()),
    ]);

    fn event(
        state: &mut Self,
        proxy: &ZwpTabletPadGroupV2,
        event: zwp_tablet_pad_group_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let group_obj = proxy.id();
        let Some((pad_obj, group_index)) = state
            .tablet
            .groups
            .get(&group_obj)
            .map(|g| (g.pad_obj.clone(), g.group_index))
        else {
            return;
        };
        match event {
            zwp_tablet_pad_group_v2::Event::Ring { ring } => {
                let ring_index = state
                    .tablet
                    .pads
                    .get_mut(&pad_obj)
                    .map(|p| {
                        let idx = p.next_ring_index;
                        p.next_ring_index += 1;
                        idx
                    })
                    .unwrap_or(0);
                state.tablet.rings.insert(
                    ring.id(),
                    PadRingRecord {
                        pad_obj,
                        ring_index,
                        proxy: ring,
                        pending_angle: None,
                        pending_source: TabletPadAxisSource::Unknown,
                        pending_stop: false,
                        dirty: false,
                    },
                );
            }
            zwp_tablet_pad_group_v2::Event::Strip { strip } => {
                let strip_index = state
                    .tablet
                    .pads
                    .get_mut(&pad_obj)
                    .map(|p| {
                        let idx = p.next_strip_index;
                        p.next_strip_index += 1;
                        idx
                    })
                    .unwrap_or(0);
                state.tablet.strips.insert(
                    strip.id(),
                    PadStripRecord {
                        pad_obj,
                        strip_index,
                        proxy: strip,
                        pending_pos: None,
                        pending_source: TabletPadAxisSource::Unknown,
                        pending_stop: false,
                        dirty: false,
                    },
                );
            }
            zwp_tablet_pad_group_v2::Event::Dial { dial } => {
                let dial_index = state
                    .tablet
                    .pads
                    .get_mut(&pad_obj)
                    .map(|p| {
                        let idx = p.next_dial_index;
                        p.next_dial_index += 1;
                        idx
                    })
                    .unwrap_or(0);
                state.tablet.dials.insert(
                    dial.id(),
                    PadDialRecord {
                        pad_obj,
                        dial_index,
                        proxy: dial,
                        pending_value120: 0,
                        dirty: false,
                    },
                );
            }
            zwp_tablet_pad_group_v2::Event::ModeSwitch { mode, .. } => {
                emit_pad_event(
                    state,
                    &pad_obj,
                    TabletPadEventKind::ModeSwitch {
                        group: group_index,
                        mode,
                    },
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletPadRingV2, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwpTabletPadRingV2,
        event: zwp_tablet_pad_ring_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let obj_id = proxy.id();
        match event {
            zwp_tablet_pad_ring_v2::Event::Source { source } => {
                if let Some(ring) = state.tablet.rings.get_mut(&obj_id) {
                    ring.pending_source = match source {
                        WEnum::Value(zwp_tablet_pad_ring_v2::Source::Finger) => {
                            TabletPadAxisSource::Finger
                        }
                        _ => TabletPadAxisSource::Unknown,
                    };
                    ring.dirty = true;
                }
            }
            zwp_tablet_pad_ring_v2::Event::Angle { degrees } => {
                if let Some(ring) = state.tablet.rings.get_mut(&obj_id) {
                    ring.pending_angle = Some(degrees as f32);
                    ring.dirty = true;
                }
            }
            zwp_tablet_pad_ring_v2::Event::Stop => {
                if let Some(ring) = state.tablet.rings.get_mut(&obj_id) {
                    ring.pending_stop = true;
                    ring.dirty = true;
                }
            }
            zwp_tablet_pad_ring_v2::Event::Frame { .. } => {
                let emit = state.tablet.rings.get_mut(&obj_id).and_then(|ring| {
                    if !ring.dirty {
                        return None;
                    }
                    let res = (
                        ring.pad_obj.clone(),
                        TabletPadEventKind::Ring {
                            ring: ring.ring_index,
                            angle: ring.pending_angle.take(),
                            source: ring.pending_source,
                            stopped: ring.pending_stop,
                        },
                    );
                    ring.pending_source = TabletPadAxisSource::Unknown;
                    ring.pending_stop = false;
                    ring.dirty = false;
                    Some(res)
                });
                if let Some((pad_obj, kind)) = emit {
                    emit_pad_event(state, &pad_obj, kind);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletPadStripV2, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwpTabletPadStripV2,
        event: zwp_tablet_pad_strip_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let obj_id = proxy.id();
        match event {
            zwp_tablet_pad_strip_v2::Event::Source { source } => {
                if let Some(strip) = state.tablet.strips.get_mut(&obj_id) {
                    strip.pending_source = match source {
                        WEnum::Value(zwp_tablet_pad_strip_v2::Source::Finger) => {
                            TabletPadAxisSource::Finger
                        }
                        _ => TabletPadAxisSource::Unknown,
                    };
                    strip.dirty = true;
                }
            }
            zwp_tablet_pad_strip_v2::Event::Position { position } => {
                if let Some(strip) = state.tablet.strips.get_mut(&obj_id) {
                    strip.pending_pos = Some((position as f32 / 65535.0).clamp(0.0, 1.0));
                    strip.dirty = true;
                }
            }
            zwp_tablet_pad_strip_v2::Event::Stop => {
                if let Some(strip) = state.tablet.strips.get_mut(&obj_id) {
                    strip.pending_stop = true;
                    strip.dirty = true;
                }
            }
            zwp_tablet_pad_strip_v2::Event::Frame { .. } => {
                let emit = state.tablet.strips.get_mut(&obj_id).and_then(|strip| {
                    if !strip.dirty {
                        return None;
                    }
                    let res = (
                        strip.pad_obj.clone(),
                        TabletPadEventKind::Strip {
                            strip: strip.strip_index,
                            position: strip.pending_pos.take(),
                            source: strip.pending_source,
                            stopped: strip.pending_stop,
                        },
                    );
                    strip.pending_source = TabletPadAxisSource::Unknown;
                    strip.pending_stop = false;
                    strip.dirty = false;
                    Some(res)
                });
                if let Some((pad_obj, kind)) = emit {
                    emit_pad_event(state, &pad_obj, kind);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTabletPadDialV2, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwpTabletPadDialV2,
        event: zwp_tablet_pad_dial_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let obj_id = proxy.id();
        match event {
            zwp_tablet_pad_dial_v2::Event::Delta { value120 } => {
                if let Some(dial) = state.tablet.dials.get_mut(&obj_id) {
                    dial.pending_value120 = dial.pending_value120.saturating_add(value120);
                    dial.dirty = true;
                }
            }
            zwp_tablet_pad_dial_v2::Event::Frame { .. } => {
                let emit = state.tablet.dials.get_mut(&obj_id).and_then(|dial| {
                    if !dial.dirty {
                        return None;
                    }
                    let v120 = dial.pending_value120;
                    dial.pending_value120 = 0;
                    dial.dirty = false;
                    Some((
                        dial.pad_obj.clone(),
                        TabletPadEventKind::Dial {
                            dial: dial.dial_index,
                            delta: v120 as f32 / 120.0,
                            value120: v120,
                        },
                    ))
                });
                if let Some((pad_obj, kind)) = emit {
                    emit_pad_event(state, &pad_obj, kind);
                }
            }
            _ => {}
        }
    }
}
