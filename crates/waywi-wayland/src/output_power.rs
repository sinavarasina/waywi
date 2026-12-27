//! Wayland `zwlr_output_power_management_v1` per-output DPMS observation and control backend.

use std::collections::{BTreeMap, HashMap};

use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_output;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols_wlr::output_power_management::v1::client::{
    zwlr_output_power_manager_v1::{self, ZwlrOutputPowerManagerV1},
    zwlr_output_power_v1::{self, Mode, ZwlrOutputPowerV1},
};

use crate::actions::OutputPowerAction;
use crate::connection::WaylandState;
use crate::ext::{OutputPowerEvent, OutputPowerMode};
use crate::surface_state::WaylandEvent;
use waywi_core::display::{OutputId, OutputInfo, resolve_outputs};

struct OutputPowerEntry {
    power: ZwlrOutputPowerV1,
    last_mode: Option<OutputPowerMode>,
}

/// Manages per-output `zwlr_output_power_v1` handles for DPMS observation and control.
///
/// Destroying `zwlr_output_power_v1` releases the client proxy without altering hardware power
/// states.
pub(crate) struct WaylandOutputPowerState {
    // DROP ORDER MATTERS: per-output power handles must be destroyed before the manager global.
    controls: BTreeMap<OutputId, OutputPowerEntry>,
    manager: Option<ZwlrOutputPowerManagerV1>,
    subscribed: bool,
}

impl Drop for WaylandOutputPowerState {
    fn drop(&mut self) {
        self.clear_all();
        if let Some(mgr) = self.manager.take() {
            mgr.destroy();
        }
    }
}

impl WaylandOutputPowerState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let manager = globals
            .bind::<ZwlrOutputPowerManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        Self {
            controls: BTreeMap::new(),
            manager,
            subscribed: false,
        }
    }

    #[must_use]
    pub(crate) fn is_supported(&self) -> bool {
        self.manager.is_some()
    }

    /// Synchronizes lazy per-output `zwlr_output_power_v1` bindings with subscription state.
    ///
    /// Returns `true` if any Wayland requests were queued and need a connection flush.
    pub(crate) fn sync_subscription(
        &mut self,
        subscribed: bool,
        output_handles: &HashMap<OutputId, wl_output::WlOutput>,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        self.subscribed = subscribed;
        let Some(mgr) = self.manager.clone() else {
            return false;
        };
        if !subscribed {
            let had_any = !self.controls.is_empty();
            self.clear_all();
            return had_any;
        }
        let mut changed = false;
        let mut sorted_ids: Vec<OutputId> = output_handles.keys().copied().collect();
        sorted_ids.sort_unstable();
        for out_id in sorted_ids {
            if self.controls.contains_key(&out_id) {
                continue;
            }
            if let Some(wl_out) = output_handles.get(&out_id) {
                let power = mgr.get_output_power(wl_out, qh, out_id);
                self.controls.insert(
                    out_id,
                    OutputPowerEntry {
                        power,
                        last_mode: None,
                    },
                );
                changed = true;
            }
        }
        changed
    }

    pub(crate) fn apply_action(
        &mut self,
        action: &OutputPowerAction,
        outputs: &[OutputInfo],
        output_handles: &HashMap<OutputId, wl_output::WlOutput>,
        qh: &QueueHandle<WaylandState>,
    ) -> bool {
        let Some(mgr) = self.manager.clone() else {
            return false;
        };
        let matched = resolve_outputs(&action.output, outputs);
        if matched.is_empty() {
            return false;
        }
        let wire_mode = match action.mode {
            OutputPowerMode::Off => Mode::Off,
            OutputPowerMode::On => Mode::On,
        };
        let mut acted = false;
        for out_info in matched {
            let out_id = out_info.id;
            if let Some(entry) = self.controls.get(&out_id) {
                entry.power.set_mode(wire_mode);
                acted = true;
                continue;
            }
            let Some(wl_out) = output_handles.get(&out_id) else {
                continue;
            };
            let power = mgr.get_output_power(wl_out, qh, out_id);
            power.set_mode(wire_mode);
            self.controls.insert(
                out_id,
                OutputPowerEntry {
                    power,
                    last_mode: None,
                },
            );
            acted = true;
        }
        acted
    }

    pub(crate) fn prune_outputs(&mut self, live: &HashMap<OutputId, wl_output::WlOutput>) {
        let stale: Vec<OutputId> = self
            .controls
            .keys()
            .filter(|id| !live.contains_key(id))
            .copied()
            .collect();
        for id in stale {
            if let Some(entry) = self.controls.remove(&id) {
                entry.power.destroy();
            }
        }
    }

    pub(crate) fn clear_all(&mut self) {
        for (_, entry) in std::mem::take(&mut self.controls) {
            entry.power.destroy();
        }
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrOutputPowerManagerV1,
        _event: zwlr_output_power_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputPowerV1, OutputId> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        output_id: &OutputId,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_output_power_v1::Event::Mode { mode } => {
                let mapped = match mode {
                    WEnum::Value(Mode::Off) => OutputPowerMode::Off,
                    WEnum::Value(Mode::On) => OutputPowerMode::On,
                    _ => return,
                };
                if let Some(entry) = state.output_power.controls.get_mut(output_id) {
                    entry.last_mode = Some(mapped);
                }
                if mapped == OutputPowerMode::On {
                    // Clear any stalled frame callback pending states when an output wakes from DPMS.
                    state.clear_frame_pending_all();
                }
                state
                    .events
                    .push_back(WaylandEvent::OutputPower(OutputPowerEvent::ModeChanged {
                        output: *output_id,
                        mode: mapped,
                    }));
            }
            zwlr_output_power_v1::Event::Failed => {
                if let Some(entry) = state.output_power.controls.remove(output_id) {
                    entry.power.destroy();
                }
                state
                    .events
                    .push_back(WaylandEvent::OutputPower(OutputPowerEvent::Failed {
                        output: *output_id,
                    }));
            }
            _ => {}
        }
    }
}
