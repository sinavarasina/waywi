//! AT-SPI2 / `accesskit_unix` runtime bridge publishing retained accessibility trees and
//! draining screen-reader action requests.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use accesskit::{ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, TreeUpdate};
use accesskit_unix::Adapter;
use waywi_core::display::RetainedSurfaceKey;
use waywi_core::sync::lock_recover;
use waywi_ui::reconcile::{NodeArena, RetainedSurface};

use crate::tree::{
    AccessibilityTreeState, apply_accessibility_action, build_tree_snapshot, from_accesskit_action,
    snapshot_to_accesskit,
};
use crate::types::{AccessibleAction, AccessibleActionRequest, AccessibleNodeId};

/// Probes whether AT-SPI2 / session D-Bus accessibility transport appears available in this
/// environment.
#[must_use]
pub fn atspi_runtime_available() -> bool {
    if let Ok(addr) = std::env::var("AT_SPI_BUS_ADDRESS")
        && !addr.is_empty()
    {
        return true;
    }
    if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS")
        && !addr.is_empty()
    {
        return true;
    }
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        let rt_path = std::path::Path::new(&runtime_dir);
        if rt_path.join("at-spi").exists() || rt_path.join("bus").exists() {
            return true;
        }
    }
    false
}

struct WaywiActivation {
    is_active: Arc<AtomicBool>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl ActivationHandler for WaywiActivation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        self.is_active.store(true, Ordering::Relaxed);
        (self.wakeup)();
        None
    }
}

struct WaywiActionHandler {
    pending: Arc<Mutex<VecDeque<ActionRequest>>>,
    wakeup: Arc<dyn Fn() + Send + Sync>,
}

impl ActionHandler for WaywiActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        lock_recover(&self.pending).push_back(request);
        (self.wakeup)();
    }
}

struct WaywiDeactivation {
    is_active: Arc<AtomicBool>,
}

impl DeactivationHandler for WaywiDeactivation {
    fn deactivate_accessibility(&mut self) {
        self.is_active.store(false, Ordering::Relaxed);
    }
}

/// Runtime AT-SPI2 bridge publishing AccessKit trees and forwarding screen-reader actions.
pub struct AccessibilityBridge {
    adapter: Adapter,
    pub tree_state: AccessibilityTreeState,
    is_active: Arc<AtomicBool>,
    pending_actions: Arc<Mutex<VecDeque<ActionRequest>>>,
    last_focus_state: Option<bool>,
    app_name: String,
}

impl fmt::Debug for AccessibilityBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessibilityBridge")
            .field("app_name", &self.app_name)
            .field("is_active", &self.is_active.load(Ordering::Relaxed))
            .field("last_focus_state", &self.last_focus_state)
            .finish_non_exhaustive()
    }
}

impl AccessibilityBridge {
    /// Creates an AT-SPI2 bridge wired to wake the host event loop on activation or actions.
    pub fn new(app_name: String, wakeup: impl Fn() + Send + Sync + 'static) -> Self {
        let wakeup_arc: Arc<dyn Fn() + Send + Sync> = Arc::new(wakeup);
        let is_active = Arc::new(AtomicBool::new(false));
        let pending_actions = Arc::new(Mutex::new(VecDeque::new()));

        let activation = WaywiActivation {
            is_active: Arc::clone(&is_active),
            wakeup: Arc::clone(&wakeup_arc),
        };
        let actions = WaywiActionHandler {
            pending: Arc::clone(&pending_actions),
            wakeup: wakeup_arc,
        };
        let deactivation = WaywiDeactivation {
            is_active: Arc::clone(&is_active),
        };
        let adapter = Adapter::new(activation, actions, deactivation);

        Self {
            adapter,
            tree_state: AccessibilityTreeState::default(),
            is_active,
            pending_actions,
            last_focus_state: None,
            app_name,
        }
    }

    /// Synchronizes retained WayWi surfaces into AT-SPI2 / AccessKit and updates focus state.
    pub fn sync<M: Clone + 'static>(
        &mut self,
        surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
        arena: &NodeArena<M>,
        focused_surface: Option<RetainedSurfaceKey>,
    ) {
        if !self.is_active.load(Ordering::Relaxed) {
            return;
        }
        let snapshot = build_tree_snapshot(
            &mut self.tree_state,
            surfaces,
            arena,
            focused_surface,
            &self.app_name,
        );
        let update = snapshot_to_accesskit(&snapshot);
        self.adapter.update_if_active(|| update);
        let is_focused = focused_surface.is_some();
        if self.last_focus_state != Some(is_focused) {
            self.adapter.update_window_focus_state(is_focused);
            self.last_focus_state = Some(is_focused);
        }
    }

    /// Drains pending AT-SPI2 action requests and dispatches them into the application inbox.
    ///
    /// Returns `true` if accessible focus state changed and the tree should be re-synced.
    pub fn drain_and_dispatch<M: Clone + 'static>(
        &mut self,
        surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
        arena: &NodeArena<M>,
        inbox: &mut VecDeque<M>,
    ) -> bool {
        let drained: Vec<ActionRequest> = lock_recover(&self.pending_actions).drain(..).collect();
        let mut focus_changed = false;
        for req in drained {
            let Some(action) = from_accesskit_action(req.action) else {
                continue;
            };
            let is_focus = action == AccessibleAction::Focus;
            if apply_accessibility_action(
                &mut self.tree_state,
                surfaces,
                arena,
                AccessibleActionRequest::new(action, AccessibleNodeId(req.target_node.0)),
                inbox,
            ) && is_focus
            {
                focus_changed = true;
            }
        }
        focus_changed
    }
}
