use std::time::Instant;

use waywi_core::geometry::Bounds;

use crate::input::NodeId;

/// Structured per-surface accumulator shared across Pass 1 (Diff), Pass 2 (Layout), and Pass 3
/// (Compose), as well as animation-tick re-compositions.
///
/// Pooled on [`Reconciler`](super::Reconciler) so steady-state frames allocate zero heap buffers.
pub(crate) struct PassOutput<M> {
    pub(crate) dirty_rects: Vec<Bounds>,
    pub(crate) retired_ids: Vec<NodeId>,
    pub(crate) skipped_memo: usize,
    pub(crate) ghost_count: usize,
    pub(crate) needs_layout: bool,
    pub(crate) layout_events: Vec<M>,
    pub(crate) next_deadline: Option<Instant>,
    pub(crate) has_active_transitions: bool,
}

impl<M> Default for PassOutput<M> {
    fn default() -> Self {
        Self {
            dirty_rects: Vec::new(),
            retired_ids: Vec::new(),
            skipped_memo: 0,
            ghost_count: 0,
            needs_layout: false,
            layout_events: Vec::new(),
            next_deadline: None,
            has_active_transitions: false,
        }
    }
}

impl<M> PassOutput<M> {
    /// Resets counters and clears vectors while retaining their heap capacities for reuse.
    pub(crate) fn clear(&mut self) {
        self.dirty_rects.clear();
        self.retired_ids.clear();
        self.skipped_memo = 0;
        self.ghost_count = 0;
        self.needs_layout = false;
        self.layout_events.clear();
        self.next_deadline = None;
        self.has_active_transitions = false;
    }

    /// Shrinks pooled vector capacities after transient spikes.
    pub(crate) fn trim(&mut self) {
        self.dirty_rects.clear();
        self.dirty_rects.shrink_to(64);
        self.retired_ids.clear();
        self.retired_ids.shrink_to(64);
        self.layout_events.clear();
        self.layout_events.shrink_to(32);
    }

    /// Appends `rect` to `dirty_rects`, skipping exact consecutive duplicates.
    #[inline]
    pub(crate) fn push_dirty(&mut self, rect: Bounds) {
        if self.dirty_rects.last().copied() != Some(rect) {
            self.dirty_rects.push(rect);
        }
    }
}
