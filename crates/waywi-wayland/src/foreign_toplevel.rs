//! Cross-compositor Wayland foreign toplevel backend supporting:
//! 1. `zwlr_foreign_toplevel_management_v1` (listing + state + control actions)
//! 2. `ext_foreign_toplevel_list_v1` (read-only listing, unique `identifier`, and
//!    `ext_foreign_toplevel_image_capture_source_manager_v1` per-window capture handles)
//!
//! When a compositor advertises both globals (e.g. Hyprland 0.52+, wlroots 0.19+/Sway, Niri,
//! Labwc), both are bound simultaneously so `ForeignToplevelSnapshot` retains full `wlr` state and
//! control actions while enriching entries with `ext` unique identifiers and providing exact
//! `ExtForeignToplevelHandleV1` handles for per-window screencopy.

use std::collections::{BTreeMap, HashMap};

use wayland_client::backend::ObjectId;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::{wl_output, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, State as WlrState, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use crate::actions::ForeignToplevelAction;
use crate::connection::WaylandState;
use crate::ext::{
    ForeignToplevelId, ForeignToplevelInfo, ForeignToplevelSnapshot, ForeignToplevelState,
};
use waywi_core::display::OutputId;

struct WlrToplevelRecord {
    proxy: ZwlrForeignToplevelHandleV1,
    title: String,
    app_id: String,
    state: ForeignToplevelState,
    outputs: Vec<ObjectId>,
    parent_obj: Option<ObjectId>,
    committed: bool,
    paired_ext_id: Option<u64>,
}

struct ExtToplevelRecord {
    proxy: ExtForeignToplevelHandleV1,
    identifier: Option<String>,
    title: String,
    app_id: String,
    committed: bool,
    paired_wlr_id: Option<u64>,
}

/// Manages active foreign toplevel handles across `wlr` and `ext` protocols and tracks dirty state
/// for coalesced [`ForeignToplevelSnapshot`] emission.
pub(crate) struct WaylandForeignToplevelState {
    wlr_manager: Option<ZwlrForeignToplevelManagerV1>,
    ext_list: Option<ExtForeignToplevelListV1>,
    next_id: u64,
    wlr_records: BTreeMap<u64, WlrToplevelRecord>,
    wlr_id_by_obj: HashMap<ObjectId, u64>,
    ext_records: BTreeMap<u64, ExtToplevelRecord>,
    ext_id_by_obj: HashMap<ObjectId, u64>,
    ext_id_by_identifier: HashMap<String, u64>,
    dirty: bool,
}

impl Drop for WaylandForeignToplevelState {
    fn drop(&mut self) {
        for (_, rec) in std::mem::take(&mut self.wlr_records) {
            rec.proxy.destroy();
        }
        for (_, rec) in std::mem::take(&mut self.ext_records) {
            rec.proxy.destroy();
        }
        if let Some(m) = self.wlr_manager.take() {
            m.stop();
        }
        if let Some(l) = self.ext_list.take() {
            l.destroy();
        }
    }
}

/// Pure two-pass deterministic matcher pairing unpaired committed `wlr` and `ext` toplevel
/// records by `(app_id, title)`:
/// - Pass 1 pairs unique 1-to-1 `(app_id, title)` buckets immediately.
/// - Pass 2 pairs remaining identical-title buckets in ascending creation-ID order (matching the
///   compositor's deterministic global enumeration order).
fn pair_unmatched_toplevels(
    wlr_items: &[(u64, &str, &str)],
    ext_items: &[(u64, &str, &str)],
) -> Vec<(u64, u64)> {
    if wlr_items.is_empty() || ext_items.is_empty() {
        return Vec::new();
    }
    let mut wlr_buckets: HashMap<(&str, &str), Vec<u64>> = HashMap::new();
    for &(id, app_id, title) in wlr_items {
        wlr_buckets.entry((app_id, title)).or_default().push(id);
    }
    let mut ext_buckets: HashMap<(&str, &str), Vec<u64>> = HashMap::new();
    for &(id, app_id, title) in ext_items {
        ext_buckets.entry((app_id, title)).or_default().push(id);
    }

    let mut pairs = Vec::new();
    let mut keys: Vec<(&str, &str)> = wlr_buckets.keys().copied().collect();
    keys.sort_unstable();

    // Pass 1: unambiguous 1-to-1 `(app_id, title)` matches.
    for &key in &keys {
        if let (Some(wb), Some(eb)) = (wlr_buckets.get(&key), ext_buckets.get(&key))
            && wb.len() == 1
            && eb.len() == 1
        {
            pairs.push((wb[0], eb[0]));
        }
    }
    // Pass 2: deterministic ascending-ID pairing for identical `(app_id, title)` buckets.
    for key in keys {
        if let (Some(wb), Some(eb)) = (wlr_buckets.get(&key), ext_buckets.get(&key))
            && (wb.len() > 1 || eb.len() > 1)
        {
            for (&wid, &eid) in wb.iter().zip(eb.iter()) {
                pairs.push((wid, eid));
            }
        }
    }
    pairs
}

impl WaylandForeignToplevelState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let wlr_manager = globals
            .bind::<ZwlrForeignToplevelManagerV1, _, _>(qh, 1..=3, ())
            .ok();
        // Always bind `ext_foreign_toplevel_list_v1` when advertised so unique `identifier`
        // strings and `ExtForeignToplevelHandleV1` capture sources remain available alongside
        // `zwlr_foreign_toplevel_management_v1` control actions.
        let ext_list = globals
            .bind::<ExtForeignToplevelListV1, _, _>(qh, 1..=1, ())
            .ok();
        Self {
            wlr_manager,
            ext_list,
            next_id: 1,
            wlr_records: BTreeMap::new(),
            wlr_id_by_obj: HashMap::new(),
            ext_records: BTreeMap::new(),
            ext_id_by_obj: HashMap::new(),
            ext_id_by_identifier: HashMap::new(),
            dirty: false,
        }
    }

    /// Consumes the dirty flag so burst updates coalesce into a single snapshot per loop wakeup
    /// and perform zero allocations when no app subscriber is active.
    pub(crate) fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    #[must_use]
    pub(crate) fn is_supported(&self) -> bool {
        self.wlr_manager.is_some() || self.ext_list.is_some()
    }

    #[must_use]
    pub(crate) fn can_control(&self) -> bool {
        self.wlr_manager.is_some()
    }

    #[cfg(feature = "screencopy")]
    #[must_use]
    pub(crate) fn has_ext_list(&self) -> bool {
        self.ext_list.is_some()
    }

    fn use_wlr_primary(&self) -> bool {
        self.wlr_manager.is_some() || !self.wlr_records.is_empty()
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    /// Stickily pairs any newly committed unpaired `wlr` and `ext` handles.
    fn reconcile_pairings(&mut self) -> bool {
        if !self.use_wlr_primary() || self.ext_records.is_empty() {
            return false;
        }
        let wlr_unpaired: Vec<(u64, &str, &str)> = self
            .wlr_records
            .iter()
            .filter(|(_, r)| r.committed && r.paired_ext_id.is_none())
            .map(|(&id, r)| (id, r.app_id.as_str(), r.title.as_str()))
            .collect();
        let ext_unpaired: Vec<(u64, &str, &str)> = self
            .ext_records
            .iter()
            .filter(|(_, r)| r.committed && r.paired_wlr_id.is_none())
            .map(|(&id, r)| (id, r.app_id.as_str(), r.title.as_str()))
            .collect();
        let pairs = pair_unmatched_toplevels(&wlr_unpaired, &ext_unpaired);
        let changed = !pairs.is_empty();
        for (wid, eid) in pairs {
            if let Some(w) = self.wlr_records.get_mut(&wid) {
                w.paired_ext_id = Some(eid);
            }
            if let Some(e) = self.ext_records.get_mut(&eid) {
                e.paired_wlr_id = Some(wid);
            }
        }
        changed
    }

    #[cfg(feature = "screencopy")]
    #[must_use]
    pub(crate) fn ext_handle_for_id(
        &self,
        id: ForeignToplevelId,
    ) -> Option<&ExtForeignToplevelHandleV1> {
        if self.use_wlr_primary() {
            let eid = self.wlr_records.get(&id.0)?.paired_ext_id?;
            self.ext_records.get(&eid).map(|e| &e.proxy)
        } else {
            self.ext_records.get(&id.0).map(|e| &e.proxy)
        }
    }

    #[cfg(feature = "screencopy")]
    #[must_use]
    pub(crate) fn ext_handle_for_identifier(
        &self,
        identifier: &str,
    ) -> Option<&ExtForeignToplevelHandleV1> {
        let &eid = self.ext_id_by_identifier.get(identifier)?;
        self.ext_records.get(&eid).map(|e| &e.proxy)
    }

    #[expect(
        clippy::mutable_key_type,
        reason = "Wayland proxy ObjectId equality and hashing are immutable"
    )]
    pub(crate) fn snapshot(
        &self,
        output_by_obj: &HashMap<ObjectId, OutputId>,
    ) -> ForeignToplevelSnapshot {
        if self.use_wlr_primary() {
            let can_control = self.can_control();
            let mut toplevels = Vec::with_capacity(self.wlr_records.len());
            for (&id, rec) in &self.wlr_records {
                if !rec.committed {
                    continue;
                }
                let outputs: Vec<OutputId> = rec
                    .outputs
                    .iter()
                    .filter_map(|oid| output_by_obj.get(oid).copied())
                    .collect();
                let parent = rec
                    .parent_obj
                    .as_ref()
                    .and_then(|oid| self.wlr_id_by_obj.get(oid).copied())
                    .map(ForeignToplevelId);
                let identifier = rec
                    .paired_ext_id
                    .and_then(|eid| self.ext_records.get(&eid))
                    .and_then(|e| e.identifier.clone());
                toplevels.push(ForeignToplevelInfo {
                    id: ForeignToplevelId(id),
                    identifier,
                    title: rec.title.clone(),
                    app_id: rec.app_id.clone(),
                    state: rec.state,
                    outputs,
                    parent,
                    can_control,
                });
            }
            ForeignToplevelSnapshot {
                toplevels,
                can_control,
            }
        } else {
            let mut toplevels = Vec::with_capacity(self.ext_records.len());
            for (&id, rec) in &self.ext_records {
                if !rec.committed {
                    continue;
                }
                toplevels.push(ForeignToplevelInfo {
                    id: ForeignToplevelId(id),
                    identifier: rec.identifier.clone(),
                    title: rec.title.clone(),
                    app_id: rec.app_id.clone(),
                    state: ForeignToplevelState::empty(),
                    outputs: Vec::new(),
                    parent: None,
                    can_control: false,
                });
            }
            ForeignToplevelSnapshot {
                toplevels,
                can_control: false,
            }
        }
    }

    pub(crate) fn apply_action(
        &self,
        action: &ForeignToplevelAction,
        seat: Option<&wl_seat::WlSeat>,
        output_handles: &HashMap<OutputId, wl_output::WlOutput>,
    ) -> bool {
        let id = match action {
            ForeignToplevelAction::Activate(id)
            | ForeignToplevelAction::Close(id)
            | ForeignToplevelAction::SetMinimized(id, _)
            | ForeignToplevelAction::SetMaximized(id, _)
            | ForeignToplevelAction::SetFullscreen(id, _, _) => id.0,
        };
        let Some(rec) = self.wlr_records.get(&id) else {
            return false;
        };
        let handle = &rec.proxy;
        match *action {
            ForeignToplevelAction::Activate(_) => {
                if let Some(s) = seat {
                    handle.activate(s);
                    true
                } else {
                    false
                }
            }
            ForeignToplevelAction::Close(_) => {
                handle.close();
                true
            }
            ForeignToplevelAction::SetMinimized(_, minimized) => {
                if minimized {
                    handle.set_minimized();
                } else {
                    handle.unset_minimized();
                }
                true
            }
            ForeignToplevelAction::SetMaximized(_, maximized) => {
                if maximized {
                    handle.set_maximized();
                } else {
                    handle.unset_maximized();
                }
                true
            }
            ForeignToplevelAction::SetFullscreen(_, fullscreen, out_id) => {
                if fullscreen {
                    let out = out_id.and_then(|oid| output_handles.get(&oid));
                    handle.set_fullscreen(out);
                } else {
                    handle.unset_fullscreen();
                }
                true
            }
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                let id = state.foreign_toplevel.alloc_id();
                let oid = toplevel.id();
                state.foreign_toplevel.wlr_id_by_obj.insert(oid, id);
                state.foreign_toplevel.wlr_records.insert(
                    id,
                    WlrToplevelRecord {
                        proxy: toplevel,
                        title: String::new(),
                        app_id: String::new(),
                        state: ForeignToplevelState::empty(),
                        outputs: Vec::new(),
                        parent_obj: None,
                        committed: false,
                        paired_ext_id: None,
                    },
                );
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state.foreign_toplevel.wlr_manager = None;
            }
            _ => {}
        }
    }

    event_created_child!(WaylandState, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let oid = proxy.id();
        let Some(&id) = state.foreign_toplevel.wlr_id_by_obj.get(&oid) else {
            return;
        };
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    rec.title = title;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    rec.app_id = app_id;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    let out_oid = output.id();
                    if !rec.outputs.contains(&out_oid) {
                        rec.outputs.push(out_oid);
                    }
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    let out_oid = output.id();
                    rec.outputs.retain(|o| *o != out_oid);
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw } => {
                let mut flags = ForeignToplevelState::empty();
                for chunk in raw.as_chunks::<4>().0 {
                    let v = u32::from_ne_bytes(*chunk);
                    if v == WlrState::Maximized as u32 {
                        flags |= ForeignToplevelState::MAXIMIZED;
                    } else if v == WlrState::Minimized as u32 {
                        flags |= ForeignToplevelState::MINIMIZED;
                    } else if v == WlrState::Activated as u32 {
                        flags |= ForeignToplevelState::ACTIVATED;
                    } else if v == WlrState::Fullscreen as u32 {
                        flags |= ForeignToplevelState::FULLSCREEN;
                    }
                }
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    rec.state = flags;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Parent { parent } => {
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    rec.parent_obj = parent.map(|p| p.id());
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(rec) = state.foreign_toplevel.wlr_records.get_mut(&id) {
                    rec.committed = true;
                }
                let _paired = state.foreign_toplevel.reconcile_pairings();
                state.foreign_toplevel.dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.foreign_toplevel.wlr_id_by_obj.remove(&oid);
                if let Some(rec) = state.foreign_toplevel.wlr_records.remove(&id) {
                    if let Some(eid) = rec.paired_ext_id
                        && let Some(ext) = state.foreign_toplevel.ext_records.get_mut(&eid)
                    {
                        ext.paired_wlr_id = None;
                    }
                    rec.proxy.destroy();
                }
                let _paired = state.foreign_toplevel.reconcile_pairings();
                state.foreign_toplevel.dirty = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } => {
                let id = state.foreign_toplevel.alloc_id();
                let oid = toplevel.id();
                state.foreign_toplevel.ext_id_by_obj.insert(oid, id);
                state.foreign_toplevel.ext_records.insert(
                    id,
                    ExtToplevelRecord {
                        proxy: toplevel,
                        identifier: None,
                        title: String::new(),
                        app_id: String::new(),
                        committed: false,
                        paired_wlr_id: None,
                    },
                );
            }
            ext_foreign_toplevel_list_v1::Event::Finished => {
                if let Some(l) = state.foreign_toplevel.ext_list.take() {
                    l.destroy();
                }
            }
            _ => {}
        }
    }

    event_created_child!(WaylandState, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let oid = proxy.id();
        let Some(&id) = state.foreign_toplevel.ext_id_by_obj.get(&oid) else {
            return;
        };
        match event {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(rec) = state.foreign_toplevel.ext_records.get_mut(&id) {
                    rec.title = title;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(rec) = state.foreign_toplevel.ext_records.get_mut(&id) {
                    rec.app_id = app_id;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                if let Some(rec) = state.foreign_toplevel.ext_records.get_mut(&id) {
                    if let Some(old) = rec.identifier.as_ref()
                        && old != &identifier
                        && state
                            .foreign_toplevel
                            .ext_id_by_identifier
                            .get(old)
                            .copied()
                            == Some(id)
                    {
                        state.foreign_toplevel.ext_id_by_identifier.remove(old);
                    }
                    rec.identifier = Some(identifier.clone());
                    state
                        .foreign_toplevel
                        .ext_id_by_identifier
                        .insert(identifier, id);
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(rec) = state.foreign_toplevel.ext_records.get_mut(&id) {
                    rec.committed = true;
                }
                let paired_now = state.foreign_toplevel.reconcile_pairings();
                if !state.foreign_toplevel.use_wlr_primary() || paired_now {
                    state.foreign_toplevel.dirty = true;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                state.foreign_toplevel.ext_id_by_obj.remove(&oid);
                let mut had_paired_wlr = false;
                if let Some(rec) = state.foreign_toplevel.ext_records.remove(&id) {
                    if let Some(ref ident) = rec.identifier
                        && state
                            .foreign_toplevel
                            .ext_id_by_identifier
                            .get(ident)
                            .copied()
                            == Some(id)
                    {
                        state.foreign_toplevel.ext_id_by_identifier.remove(ident);
                    }
                    if let Some(wid) = rec.paired_wlr_id
                        && let Some(wlr) = state.foreign_toplevel.wlr_records.get_mut(&wid)
                    {
                        wlr.paired_ext_id = None;
                        had_paired_wlr = true;
                    }
                    rec.proxy.destroy();
                }
                let repaired = state.foreign_toplevel.reconcile_pairings();
                if !state.foreign_toplevel.use_wlr_primary() || had_paired_wlr || repaired {
                    state.foreign_toplevel.dirty = true;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_unique_and_duplicate_toplevels_deterministically() {
        let wlr = [
            (1, "firefox", "Docs"),
            (2, "kitty", "~"),
            (3, "kitty", "~"),
            (4, "code", "waywi"),
        ];
        let ext = [
            (10, "kitty", "~"),
            (11, "firefox", "Docs"),
            (12, "kitty", "~"),
        ];
        let pairs = pair_unmatched_toplevels(&wlr, &ext);
        assert_eq!(pairs, vec![(1, 11), (2, 10), (3, 12)]);
    }
}
