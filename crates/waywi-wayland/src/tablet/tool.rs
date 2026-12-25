//! `zwp_tablet_tool_v2` stylus tool event dispatch.

use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::tablet::zv2::client::zwp_tablet_tool_v2::{self, ZwpTabletToolV2};

use waywi_core::geometry::{LogicalPx, Point};
use waywi_ui::input::{TabletEvent, TabletToolAxes, TabletToolEvent, TabletToolEventKind};

use crate::connection::WaylandState;
use crate::surface_state::WaylandEvent;

use super::map_tool_type;

impl Dispatch<ZwpTabletToolV2, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwpTabletToolV2,
        event: zwp_tablet_tool_v2::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let obj_id = proxy.id();
        match event {
            zwp_tablet_tool_v2::Event::Type { tool_type } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.tool_type = map_tool_type(tool_type);
                }
            }
            zwp_tablet_tool_v2::Event::HardwareSerial {
                hardware_serial_hi,
                hardware_serial_lo,
            } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.hardware_serial =
                        (u64::from(hardware_serial_hi) << 32) | u64::from(hardware_serial_lo);
                }
            }
            zwp_tablet_tool_v2::Event::HardwareIdWacom {
                hardware_id_hi,
                hardware_id_lo,
            } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.hardware_id_wacom =
                        (u64::from(hardware_id_hi) << 32) | u64::from(hardware_id_lo);
                }
            }
            zwp_tablet_tool_v2::Event::ProximityIn {
                serial,
                tablet,
                surface,
            } => {
                if let Some(seat) = state.seat_state.seats().next() {
                    state.last_input_serial = Some((seat, serial, surface.clone()));
                }
                let tablet_id = state.tablet.tablets.get(&tablet.id()).map(|t| t.id);
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.focused_surface = Some(surface.id());
                    tool.tablet_id = tablet_id;
                    tool.pending.proximity_in = true;
                }
            }
            zwp_tablet_tool_v2::Event::ProximityOut => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.pending.proximity_out = true;
                }
            }
            zwp_tablet_tool_v2::Event::Down { serial } => {
                let focused_wl = state
                    .tablet
                    .tools
                    .get(&obj_id)
                    .and_then(|t| t.focused_surface.as_ref())
                    .and_then(|sid| state.surface_by_obj.get(sid))
                    .and_then(|rk| state.surfaces.get(rk))
                    .map(|s| s.role.wl_surface().clone());
                if let (Some(seat), Some(wl_surf)) = (state.seat_state.seats().next(), focused_wl) {
                    state.last_input_serial = Some((seat, serial, wl_surf));
                }
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.tip_down = true;
                    tool.pending.down = true;
                }
            }
            zwp_tablet_tool_v2::Event::Up => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.tip_down = false;
                    tool.pending.up = true;
                }
            }
            zwp_tablet_tool_v2::Event::Motion { x, y } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.position = Point::new(LogicalPx(x as f32), LogicalPx(y as f32));
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Pressure { pressure } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.axes.pressure = (pressure as f32 / 65535.0).clamp(0.0, 1.0);
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Distance { distance } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.axes.distance = (distance as f32 / 65535.0).clamp(0.0, 1.0);
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Tilt { tilt_x, tilt_y } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.axes.tilt = (tilt_x as f32, tilt_y as f32);
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Rotation { degrees } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.axes.rotation = degrees as f32;
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Slider { position } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.axes.slider = (position as f32 / 65535.0).clamp(-1.0, 1.0);
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Wheel { degrees, clicks } => {
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.pending.wheel_degrees += degrees as f32;
                    tool.pending.wheel_clicks = tool.pending.wheel_clicks.saturating_add(clicks);
                    tool.pending.motion = true;
                }
            }
            zwp_tablet_tool_v2::Event::Button {
                serial,
                button,
                state: btn_state,
            } => {
                let pressed = matches!(
                    btn_state,
                    WEnum::Value(zwp_tablet_tool_v2::ButtonState::Pressed)
                );
                if pressed {
                    let focused_wl = state
                        .tablet
                        .tools
                        .get(&obj_id)
                        .and_then(|t| t.focused_surface.as_ref())
                        .and_then(|sid| state.surface_by_obj.get(sid))
                        .and_then(|rk| state.surfaces.get(rk))
                        .map(|s| s.role.wl_surface().clone());
                    if let (Some(seat), Some(wl_surf)) =
                        (state.seat_state.seats().next(), focused_wl)
                    {
                        state.last_input_serial = Some((seat, serial, wl_surf));
                    }
                }
                if let Some(tool) = state.tablet.tools.get_mut(&obj_id) {
                    tool.pending.buttons.push((button, pressed));
                }
            }
            zwp_tablet_tool_v2::Event::Frame { .. } => {
                let modifiers = state.modifiers;
                let Some(tool) = state.tablet.tools.get_mut(&obj_id) else {
                    return;
                };
                let proximity_in = std::mem::replace(&mut tool.pending.proximity_in, false);
                let proximity_out = std::mem::replace(&mut tool.pending.proximity_out, false);
                let down = std::mem::replace(&mut tool.pending.down, false);
                let up = std::mem::replace(&mut tool.pending.up, false);
                let motion = std::mem::replace(&mut tool.pending.motion, false);
                let wheel_degrees = std::mem::replace(&mut tool.pending.wheel_degrees, 0.0);
                let wheel_clicks = std::mem::replace(&mut tool.pending.wheel_clicks, 0);

                let mut axes = tool.axes;
                axes.wheel_degrees = wheel_degrees;
                axes.wheel_clicks = wheel_clicks;

                let target_key = tool
                    .focused_surface
                    .as_ref()
                    .and_then(|sid| state.surface_by_obj.get(sid))
                    .copied();

                if let Some(key) = target_key {
                    let tool_id = tool.id;
                    let tablet_id = tool.tablet_id;
                    let tool_type = tool.tool_type;
                    let hardware_serial = tool.hardware_serial;
                    let hardware_id_wacom = tool.hardware_id_wacom;
                    let position = tool.position;
                    let tip_down = tool.tip_down;

                    let push_ev = |events: &mut std::collections::VecDeque<WaylandEvent>,
                                   kind: TabletToolEventKind| {
                        events.push_back(WaylandEvent::Tablet {
                            key,
                            event: TabletEvent::Tool(TabletToolEvent {
                                tool_id,
                                tablet_id,
                                tool_type,
                                hardware_serial,
                                hardware_id_wacom,
                                kind,
                                position,
                                local_position: position,
                                axes,
                                tip_down,
                                modifiers,
                            }),
                        });
                    };

                    if proximity_in {
                        push_ev(&mut state.events, TabletToolEventKind::ProximityIn);
                    }
                    if down {
                        push_ev(&mut state.events, TabletToolEventKind::Down);
                    }
                    if motion
                        && (!proximity_in && !down && !up
                            || wheel_clicks != 0
                            || wheel_degrees != 0.0)
                    {
                        push_ev(&mut state.events, TabletToolEventKind::Motion);
                    }
                    for &(button, pressed) in &tool.pending.buttons {
                        push_ev(
                            &mut state.events,
                            TabletToolEventKind::Button { button, pressed },
                        );
                    }
                    if up {
                        push_ev(&mut state.events, TabletToolEventKind::Up);
                    }
                    if proximity_out {
                        push_ev(&mut state.events, TabletToolEventKind::ProximityOut);
                    }
                }
                tool.pending.buttons.clear();
                if proximity_out {
                    tool.focused_surface = None;
                    tool.tip_down = false;
                    tool.axes = TabletToolAxes::default();
                }
            }
            zwp_tablet_tool_v2::Event::Removed => {
                if let Some(rec) = state.tablet.tools.remove(&obj_id) {
                    rec.proxy.destroy();
                } else {
                    proxy.destroy();
                }
            }
            _ => {}
        }
    }
}
