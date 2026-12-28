//! Wayland `ext-idle-notify-v1` multi-seat protocol integration and aggregation.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::Hash;
use std::time::Duration;

use wayland_client::backend::ObjectId;
use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_seat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::{self, ExtIdleNotifierV1},
};

use crate::connection::WaylandState;
use crate::surface_state::WaylandEvent;

/// Deduplicated watch key identifying a single `(timeout, input_only)` idle subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct IdleWatchKey {
    timeout: Duration,
    input_only: bool,
}

/// User data attached to each per-seat `ext_idle_notification_v1` proxy.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct IdleNotificationData {
    key: IdleWatchKey,
    seat_id: ObjectId,
}

/// Pure multi-seat `all_idle` state machine for a single idle watch.
///
/// Emits `Some(true)` (`Idled`) only when every tracked seat is idle and transitions from active
/// to idle; emits `Some(false)` (`Resumed`) immediately when any seat becomes active.
#[derive(Debug, Clone, Default)]
pub(crate) struct IdleWatchTracker<SeatKey> {
    seat_idle: HashMap<SeatKey, bool>,
    aggregated_idle: bool,
}

impl<SeatKey: Eq + Hash> IdleWatchTracker<SeatKey> {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            seat_idle: HashMap::new(),
            aggregated_idle: false,
        }
    }

    /// Registers a newly bound seat (initially active) and returns `Some(false)` if the aggregate
    /// state transitions from idle to active.
    pub(crate) fn add_seat(&mut self, seat: SeatKey) -> Option<bool> {
        if self.seat_idle.contains_key(&seat) {
            return None;
        }
        self.seat_idle.insert(seat, false);
        self.reconcile_non_empty()
    }

    /// Removes a seat and returns an aggregate transition if remaining seats are all idle while
    /// previously active. Removing the final seat preserves `aggregated_idle` without emitting a
    /// spurious wakeup until a new seat attaches.
    pub(crate) fn remove_seat(&mut self, seat: &SeatKey) -> Option<bool> {
        self.seat_idle.remove(seat)?;
        if self.seat_idle.is_empty() {
            return None;
        }
        self.reconcile_non_empty()
    }

    /// Updates a tracked seat's idle state and returns `Some(next_idle)` only on an aggregate
    /// transition.
    pub(crate) fn set_seat_idle(&mut self, seat: &SeatKey, idle: bool) -> Option<bool> {
        let slot = self.seat_idle.get_mut(seat)?;
        *slot = idle;
        self.reconcile_non_empty()
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_idle(&self) -> bool {
        self.aggregated_idle
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn seat_count(&self) -> usize {
        self.seat_idle.len()
    }

    fn reconcile_non_empty(&mut self) -> Option<bool> {
        let all_idle = !self.seat_idle.is_empty() && self.seat_idle.values().all(|&idle| idle);
        if all_idle != self.aggregated_idle {
            self.aggregated_idle = all_idle;
            Some(all_idle)
        } else {
            None
        }
    }
}

struct WatchEntry {
    tracker: IdleWatchTracker<ObjectId>,
    proxies: HashMap<ObjectId, ExtIdleNotificationV1>,
}

impl WatchEntry {
    fn new() -> Self {
        Self {
            tracker: IdleWatchTracker::new(),
            proxies: HashMap::new(),
        }
    }

    fn destroy_all(&mut self) {
        for (_, notif) in self.proxies.drain() {
            notif.destroy();
        }
    }
}

/// Manages the optional `ext_idle_notifier_v1` global and per-seat idle notification objects.
#[derive(Default)]
pub(crate) struct WaylandIdleState {
    // DROP ORDER MATTERS: `watches` (owning `ExtIdleNotificationV1` proxies) MUST drop before
    // `notifier` (`ExtIdleNotifierV1`).
    watches: BTreeMap<IdleWatchKey, WatchEntry>,
    desired: BTreeSet<IdleWatchKey>,
    notifier: Option<ExtIdleNotifierV1>,
}

impl Drop for WaylandIdleState {
    fn drop(&mut self) {
        for (_, mut entry) in std::mem::take(&mut self.watches) {
            entry.destroy_all();
        }
        if let Some(notifier) = self.notifier.take() {
            notifier.destroy();
        }
    }
}

impl WaylandIdleState {
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<WaylandState>) -> Self {
        let notifier = globals.bind::<ExtIdleNotifierV1, _, _>(qh, 1..=2, ()).ok();
        Self {
            watches: BTreeMap::new(),
            desired: BTreeSet::new(),
            notifier,
        }
    }

    pub(crate) fn is_supported(&self) -> bool {
        self.notifier.is_some()
    }

    /// Reconciles active per-seat `ext_idle_notification_v1` objects across all live `seats` with
    /// the desired `(timeout, input_only)` watch set.
    pub(crate) fn sync(
        &mut self,
        seats: &[wl_seat::WlSeat],
        desired: &[(Duration, bool)],
        qh: &QueueHandle<WaylandState>,
        events: &mut VecDeque<WaylandEvent>,
    ) {
        let next_desired: BTreeSet<IdleWatchKey> = desired
            .iter()
            .map(|&(timeout, input_only)| IdleWatchKey {
                timeout,
                input_only,
            })
            .collect();

        let removed_keys: Vec<IdleWatchKey> = self
            .watches
            .keys()
            .filter(|k| !next_desired.contains(k))
            .copied()
            .collect();
        for key in removed_keys {
            if let Some(mut entry) = self.watches.remove(&key) {
                entry.destroy_all();
            }
        }
        self.desired = next_desired;

        let Some(ref notifier) = self.notifier else {
            return;
        };

        for &key in &self.desired {
            let entry = self.watches.entry(key).or_insert_with(WatchEntry::new);

            let stale_seats: Vec<ObjectId> = entry
                .proxies
                .keys()
                .filter(|sid| !seats.iter().any(|seat| seat.id() == **sid))
                .cloned()
                .collect();
            for sid in stale_seats {
                if let Some(notif) = entry.proxies.remove(&sid) {
                    notif.destroy();
                }
                if let Some(idle) = entry.tracker.remove_seat(&sid) {
                    push_idle_event(events, key, idle);
                }
            }

            for seat in seats {
                let seat_id = seat.id();
                if entry.proxies.contains_key(&seat_id) {
                    continue;
                }
                let notif = create_notification(notifier, key, seat, seat_id.clone(), qh);
                entry.proxies.insert(seat_id.clone(), notif);
                if let Some(idle) = entry.tracker.add_seat(seat_id) {
                    push_idle_event(events, key, idle);
                }
            }
        }
    }

    /// Attaches all active idle watches to a newly hotplugged `wl_seat`.
    pub(crate) fn on_seat_added(
        &mut self,
        seat: &wl_seat::WlSeat,
        qh: &QueueHandle<WaylandState>,
        events: &mut VecDeque<WaylandEvent>,
    ) {
        let Some(ref notifier) = self.notifier else {
            return;
        };
        if self.desired.is_empty() {
            return;
        }
        let seat_id = seat.id();
        for &key in &self.desired {
            let entry = self.watches.entry(key).or_insert_with(WatchEntry::new);
            if entry.proxies.contains_key(&seat_id) {
                continue;
            }
            let notif = create_notification(notifier, key, seat, seat_id.clone(), qh);
            entry.proxies.insert(seat_id.clone(), notif);
            if let Some(idle) = entry.tracker.add_seat(seat_id.clone()) {
                push_idle_event(events, key, idle);
            }
        }
    }

    /// Destroys all idle notification proxies owned by a removed `wl_seat` and reconciles
    /// aggregate idle states for remaining seats.
    pub(crate) fn remove_seat(
        &mut self,
        seat: &wl_seat::WlSeat,
        events: &mut VecDeque<WaylandEvent>,
    ) {
        let seat_id = seat.id();
        for (&key, entry) in &mut self.watches {
            if let Some(notif) = entry.proxies.remove(&seat_id) {
                notif.destroy();
            }
            if let Some(idle) = entry.tracker.remove_seat(&seat_id) {
                push_idle_event(events, key, idle);
            }
        }
    }
}

fn create_notification(
    notifier: &ExtIdleNotifierV1,
    key: IdleWatchKey,
    seat: &wl_seat::WlSeat,
    seat_id: ObjectId,
    qh: &QueueHandle<WaylandState>,
) -> ExtIdleNotificationV1 {
    let timeout_ms = u32::try_from(key.timeout.as_millis()).unwrap_or(u32::MAX);
    let data = IdleNotificationData { key, seat_id };
    if key.input_only && notifier.version() >= 2 {
        notifier.get_input_idle_notification(timeout_ms, seat, qh, data)
    } else {
        notifier.get_idle_notification(timeout_ms, seat, qh, data)
    }
}

fn push_idle_event(events: &mut VecDeque<WaylandEvent>, key: IdleWatchKey, idle: bool) {
    events.push_back(WaylandEvent::Idle {
        timeout: key.timeout,
        input_only: key.input_only,
        idle,
    });
}

impl Dispatch<ExtIdleNotifierV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtIdleNotifierV1,
        _event: ext_idle_notifier_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, IdleNotificationData> for WaylandState {
    fn event(
        state: &mut Self,
        proxy: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        data: &IdleNotificationData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let is_idle = match event {
            ext_idle_notification_v1::Event::Idled => true,
            ext_idle_notification_v1::Event::Resumed => false,
            _ => return,
        };
        let Some(entry) = state.idle.watches.get_mut(&data.key) else {
            return;
        };
        // Ignore in-flight events belonging to proxies destroyed or replaced by hotplug/sync.
        if !entry
            .proxies
            .get(&data.seat_id)
            .is_some_and(|active| active.id() == proxy.id())
        {
            return;
        }
        if let Some(aggregated) = entry.tracker.set_seat_idle(&data.seat_id, is_idle) {
            push_idle_event(&mut state.events, data.key, aggregated);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_seat_idle_and_resume_transitions_are_deduplicated() {
        let mut tracker = IdleWatchTracker::<u32>::new();
        assert_eq!(tracker.add_seat(1), None);
        assert!(!tracker.is_idle());

        assert_eq!(tracker.set_seat_idle(&1, true), Some(true));
        assert!(tracker.is_idle());
        // Duplicate Idled from compositor produces no redundant transition.
        assert_eq!(tracker.set_seat_idle(&1, true), None);

        assert_eq!(tracker.set_seat_idle(&1, false), Some(false));
        assert!(!tracker.is_idle());
        assert_eq!(tracker.set_seat_idle(&1, false), None);
    }

    #[test]
    fn multi_seat_requires_all_seats_idle_and_resumes_on_first_active_seat() {
        let mut tracker = IdleWatchTracker::<u32>::new();
        assert_eq!(tracker.add_seat(1), None);
        assert_eq!(tracker.add_seat(2), None);
        assert_eq!(tracker.seat_count(), 2);

        // Seat 1 idles while seat 2 is still active -> no false idle.
        assert_eq!(tracker.set_seat_idle(&1, true), None);
        assert!(!tracker.is_idle());

        // Seat 2 also idles -> all seats idle -> Idled emitted once.
        assert_eq!(tracker.set_seat_idle(&2, true), Some(true));
        assert!(tracker.is_idle());

        // Seat 1 resumes -> Resumed emitted immediately.
        assert_eq!(tracker.set_seat_idle(&1, false), Some(false));
        assert!(!tracker.is_idle());

        // Seat 2 later resumes -> already active -> no duplicate Resumed.
        assert_eq!(tracker.set_seat_idle(&2, false), None);
    }

    #[test]
    fn seat_hotplug_and_unplug_reconcile_aggregate_state_cleanly() {
        let mut tracker = IdleWatchTracker::<u32>::new();
        assert_eq!(tracker.add_seat(1), None);
        assert_eq!(tracker.set_seat_idle(&1, true), Some(true));

        // Hotplugging a new active seat while system is idle immediately resumes.
        assert_eq!(tracker.add_seat(2), Some(false));
        assert!(!tracker.is_idle());
        // Re-adding the same seat is idempotent.
        assert_eq!(tracker.add_seat(2), None);

        // Removing the active seat while seat 1 is still idle immediately transitions back to Idled.
        assert_eq!(tracker.remove_seat(&2), Some(true));
        assert!(tracker.is_idle());

        // Removing the final seat does not trigger a spurious wakeup while 0 seats exist.
        assert_eq!(tracker.remove_seat(&1), None);
        assert!(tracker.is_idle());
        assert_eq!(tracker.seat_count(), 0);

        // Once a fresh seat attaches as active, aggregate transitions cleanly to Resumed.
        assert_eq!(tracker.add_seat(3), Some(false));
        assert!(!tracker.is_idle());
    }
}
