//! Struct-of-Arrays (SoA) flat generational [`NodeArena<M>`].
//!
//! Stores retained scene nodes across five parallel flat columns:
//! 1. `tree: Vec<TreeSlot>` (`<= 64B`, single cache line)
//! 2. `geometry: Vec<GeometrySlot>`
//! 3. `layout: Vec<LayoutSlot>`
//! 4. `visuals: Vec<Option<RetainedVisual>>`
//! 5. `cold: Vec<Option<Box<NodeCold<M>>>>`
//!
//! Provides O(1) [`NodeId`] lookup, O(depth) ancestor traversal, and avoids per-node child `Vec`
//! heap allocations.

use std::num::NonZeroU32;

use waywi_core::geometry::{Affine2D, Bounds, Edges, Layout, Transform};

use crate::input::{
    AccessibleProps, ColdProps, CursorShape, ElementKey, EventHandlers, LayoutProps, NodeId,
};
use crate::sprite::SpriteTimeline;

use super::retained::{NODE_FLAG_GHOST, NodeLayoutCache, RetainedTransitions, RetainedVisual};

/// Compact 4-byte non-zero slot link (`index + 1`), enabling 4-byte `Option<SlotLink>` via niche
/// optimization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct SlotLink(NonZeroU32);

impl SlotLink {
    /// Creates a [`SlotLink`] from a zero-based slot index.
    #[inline]
    #[must_use]
    pub fn from_index(index: u32) -> Option<Self> {
        index.checked_add(1).and_then(NonZeroU32::new).map(Self)
    }

    /// Returns the zero-based `u32` slot index.
    #[inline]
    #[must_use]
    pub const fn index_u32(self) -> u32 {
        self.0.get() - 1
    }

    /// Returns the zero-based `usize` slot index.
    #[inline]
    #[must_use]
    pub const fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }
}

/// Intrusive doubly-linked child list header (`12B`, `Copy`, zero heap allocation).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChildList {
    pub first: Option<SlotLink>,
    pub last: Option<SlotLink>,
    pub len: u32,
}

impl ChildList {
    pub const EMPTY: Self = Self {
        first: None,
        last: None,
        len: 0,
    };

    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    #[inline]
    #[must_use]
    pub const fn len(self) -> usize {
        self.len as usize
    }
}

/// Bitflag on [`TreeSlot::flags`]: slot is currently live (not in free list).
pub const TREE_FLAG_ALIVE: u16 = 1 << 0;
/// Bitflag on [`TreeSlot::flags`]: node is visible.
pub const TREE_FLAG_VISIBLE: u16 = 1 << 1;
/// Bitflag on [`TreeSlot::flags`]: node accepts pointer/touch/focus input.
pub const TREE_FLAG_INPUT_ENABLED: u16 = 1 << 2;
/// Bitflag on [`TreeSlot::flags`]: container traps `Tab` keyboard focus.
pub const TREE_FLAG_FOCUS_TRAP: u16 = 1 << 3;
/// Bitflag on [`TreeSlot::flags`]: node is focusable (`cold.props.focusable`).
pub const TREE_FLAG_FOCUSABLE: u16 = 1 << 4;
/// Bitflag on [`TreeSlot::flags`]: exiting ghost node detached out of sibling flow.
pub const TREE_FLAG_OUT_OF_FLOW_GHOST: u16 = 1 << 5;

/// Hot tree-topology and identity column (fits in a single 64-byte cache line).
#[derive(Debug, Clone, Copy)]
pub struct TreeSlot {
    pub key: Option<ElementKey>,
    pub generation: NonZeroU32,
    pub parent: Option<SlotLink>,
    pub first_child: Option<SlotLink>,
    pub last_child: Option<SlotLink>,
    pub next_sibling: Option<SlotLink>,
    pub prev_sibling: Option<SlotLink>,
    pub z_index: i32,
    pub child_count: u32,
    pub flags: u16,
    pub diff_flags: u8,
    pub kind_tag: u8,
}

const _: () = {
    assert!(std::mem::size_of::<SlotLink>() == 4);
    assert!(std::mem::size_of::<Option<SlotLink>>() == 4);
    assert!(std::mem::size_of::<TreeSlot>() <= 64);
};

impl TreeSlot {
    #[inline]
    #[must_use]
    pub const fn is_alive(self) -> bool {
        (self.flags & TREE_FLAG_ALIVE) != 0
    }

    #[inline]
    #[must_use]
    pub const fn visible(self) -> bool {
        (self.flags & TREE_FLAG_VISIBLE) != 0
    }

    #[inline]
    #[must_use]
    pub const fn input_enabled(self) -> bool {
        (self.flags & TREE_FLAG_INPUT_ENABLED) != 0
    }

    #[inline]
    #[must_use]
    pub const fn focus_trap(self) -> bool {
        (self.flags & TREE_FLAG_FOCUS_TRAP) != 0
    }

    #[inline]
    #[must_use]
    pub const fn focusable(self) -> bool {
        (self.flags & TREE_FLAG_FOCUSABLE) != 0
    }

    #[inline]
    #[must_use]
    pub const fn is_ghost(self) -> bool {
        (self.diff_flags & NODE_FLAG_GHOST) != 0
    }

    #[inline]
    #[must_use]
    pub const fn is_out_of_flow_ghost(self) -> bool {
        (self.flags & TREE_FLAG_OUT_OF_FLOW_GHOST) != 0
    }

    #[inline]
    #[must_use]
    pub const fn children(self) -> ChildList {
        ChildList {
            first: self.first_child,
            last: self.last_child,
            len: self.child_count,
        }
    }
}

/// Composed geometry, affine transforms, clip rect, opacity, and cursor column.
#[derive(Debug, Clone, Copy)]
pub struct GeometrySlot {
    pub bounds: Bounds,
    pub world_bounds: Bounds,
    pub local_affine: Affine2D,
    pub affine: Affine2D,
    pub clip_rect: Option<Bounds>,
    pub opacity: f32,
    pub cursor: Option<CursorShape>,
}

impl Default for GeometrySlot {
    fn default() -> Self {
        Self {
            bounds: Bounds::ZERO,
            world_bounds: Bounds::ZERO,
            local_affine: Affine2D::IDENTITY,
            affine: Affine2D::IDENTITY,
            clip_rect: None,
            opacity: 1.0,
            cursor: None,
        }
    }
}

/// Layout inputs, container configuration, local transform, and intrinsic measurement cache column.
#[derive(Debug, Clone)]
pub struct LayoutSlot {
    pub layout_props: LayoutProps,
    pub container_layout: Layout,
    pub container_padding: Edges,
    pub local_transform: Transform,
    pub layout_cache: NodeLayoutCache,
}

impl Default for LayoutSlot {
    fn default() -> Self {
        Self {
            layout_props: LayoutProps::default(),
            container_layout: Layout::Stack,
            container_padding: Edges::ZERO,
            local_transform: Transform::identity(),
            layout_cache: NodeLayoutCache::default(),
        }
    }
}

/// Lazily boxed cold node metadata (handlers, a11y, transitions, sprite timeline, completion msg).
pub struct NodeCold<M> {
    pub props: Option<Box<ColdProps<M>>>,
    pub transitions: Option<Box<RetainedTransitions>>,
    pub sprite_timeline: Option<SpriteTimeline>,
    pub on_animation_end: Option<M>,
}

impl<M> std::fmt::Debug for NodeCold<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeCold")
            .field("has_props", &self.props.is_some())
            .field("has_transitions", &self.transitions.is_some())
            .field("has_sprite_timeline", &self.sprite_timeline.is_some())
            .field("has_on_animation_end", &self.on_animation_end.is_some())
            .finish()
    }
}

impl<M> Default for NodeCold<M> {
    fn default() -> Self {
        Self {
            props: None,
            transitions: None,
            sprite_timeline: None,
            on_animation_end: None,
        }
    }
}

impl<M> NodeCold<M> {
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.props.is_none()
            && self.transitions.is_none()
            && self.sprite_timeline.is_none()
            && self.on_animation_end.is_none()
    }
}

/// Five-column Struct-of-Arrays flat generational node arena shared across all surfaces in a
/// [`Reconciler`](super::Reconciler) (globally unique [`NodeId`]s, zero `unsafe`).
pub struct NodeArena<M> {
    pub tree: Vec<TreeSlot>,
    pub geometry: Vec<GeometrySlot>,
    pub layout: Vec<LayoutSlot>,
    pub visuals: Vec<Option<RetainedVisual>>,
    pub cold: Vec<Option<Box<NodeCold<M>>>>,
    free_indices: Vec<u32>,
    live_count: usize,
}

impl<M> std::fmt::Debug for NodeArena<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NodeArena")
            .field("slots", &self.tree.len())
            .field("live_count", &self.live_count)
            .field("free_count", &self.free_indices.len())
            .finish()
    }
}

impl<M> Default for NodeArena<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> NodeArena<M> {
    /// Creates an empty [`NodeArena`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            tree: Vec::new(),
            geometry: Vec::new(),
            layout: Vec::new(),
            visuals: Vec::new(),
            cold: Vec::new(),
            free_indices: Vec::new(),
            live_count: 0,
        }
    }

    /// Number of currently live nodes across all surfaces.
    #[inline]
    #[must_use]
    pub const fn live_count(&self) -> usize {
        self.live_count
    }

    /// Allocates a new live node slot (reusing a freed index with bumped generation if available)
    /// and returns its [`SlotLink`].
    pub fn alloc(
        &mut self,
        mut slot: TreeSlot,
        geom: GeometrySlot,
        layout: LayoutSlot,
        visual: RetainedVisual,
        cold: Option<Box<NodeCold<M>>>,
    ) -> SlotLink {
        slot.flags |= TREE_FLAG_ALIVE;
        self.live_count += 1;
        if let Some(idx_u32) = self.free_indices.pop() {
            let idx = idx_u32 as usize;
            slot.generation = self.tree[idx].generation;
            self.tree[idx] = slot;
            self.geometry[idx] = geom;
            self.layout[idx] = layout;
            self.visuals[idx] = Some(visual);
            self.cold[idx] = cold;
            SlotLink::from_index(idx_u32).expect("reused slot index fits in NonZeroU32")
        } else {
            let idx_u32 = u32::try_from(self.tree.len()).expect("NodeArena capacity exceeded u32");
            slot.generation = NonZeroU32::MIN;
            self.tree.push(slot);
            self.geometry.push(geom);
            self.layout.push(layout);
            self.visuals.push(Some(visual));
            self.cold.push(cold);
            SlotLink::from_index(idx_u32).expect("NodeArena index fits in NonZeroU32")
        }
    }

    /// Returns the generational [`NodeId`] of a live [`SlotLink`].
    #[inline]
    #[must_use]
    pub fn node_id(&self, link: SlotLink) -> NodeId {
        let idx = link.index();
        NodeId::new(link.index_u32(), self.tree[idx].generation)
    }

    /// Resolves a [`NodeId`] to its live [`SlotLink`] in $O(1)$, returning `None` if freed or
    /// stale.
    #[inline]
    #[must_use]
    pub fn resolve(&self, id: NodeId) -> Option<SlotLink> {
        let slot = self.tree.get(id.index as usize)?;
        if slot.is_alive() && slot.generation == id.generation {
            SlotLink::from_index(id.index)
        } else {
            None
        }
    }

    #[inline]
    #[must_use]
    pub fn tree_slot(&self, link: SlotLink) -> TreeSlot {
        self.tree[link.index()]
    }

    #[inline]
    pub fn tree_slot_mut(&mut self, link: SlotLink) -> &mut TreeSlot {
        &mut self.tree[link.index()]
    }

    #[inline]
    #[must_use]
    pub fn geom(&self, link: SlotLink) -> &GeometrySlot {
        &self.geometry[link.index()]
    }

    #[inline]
    pub fn geom_mut(&mut self, link: SlotLink) -> &mut GeometrySlot {
        &mut self.geometry[link.index()]
    }

    #[inline]
    #[must_use]
    pub fn layout_slot(&self, link: SlotLink) -> &LayoutSlot {
        &self.layout[link.index()]
    }

    #[inline]
    pub fn layout_slot_mut(&mut self, link: SlotLink) -> &mut LayoutSlot {
        &mut self.layout[link.index()]
    }

    /// Returns the live [`RetainedVisual`] of `link`.
    #[inline]
    #[must_use]
    pub fn visual(&self, link: SlotLink) -> &RetainedVisual {
        self.visuals[link.index()]
            .as_ref()
            .expect("live node slot always has a visual")
    }

    /// Returns a mutable reference to the live [`RetainedVisual`] of `link`.
    #[inline]
    pub fn visual_mut(&mut self, link: SlotLink) -> &mut RetainedVisual {
        self.visuals[link.index()]
            .as_mut()
            .expect("live node slot always has a visual")
    }

    #[inline]
    #[must_use]
    pub fn cold(&self, link: SlotLink) -> Option<&NodeCold<M>> {
        self.cold[link.index()].as_deref()
    }

    #[inline]
    pub fn cold_mut(&mut self, link: SlotLink) -> Option<&mut NodeCold<M>> {
        self.cold[link.index()].as_deref_mut()
    }

    #[inline]
    pub fn cold_or_insert(&mut self, link: SlotLink) -> &mut NodeCold<M> {
        self.cold[link.index()].get_or_insert_with(|| Box::new(NodeCold::default()))
    }

    #[inline]
    #[must_use]
    pub fn cold_props(&self, link: SlotLink) -> Option<&ColdProps<M>> {
        self.cold(link).and_then(|c| c.props.as_deref())
    }

    #[inline]
    pub fn cold_props_mut(&mut self, link: SlotLink) -> Option<&mut ColdProps<M>> {
        self.cold_mut(link).and_then(|c| c.props.as_deref_mut())
    }

    #[inline]
    #[must_use]
    pub fn handlers(&self, link: SlotLink) -> Option<&EventHandlers<M>> {
        self.cold_props(link).map(|p| &p.handlers)
    }

    #[inline]
    #[must_use]
    pub fn a11y(&self, link: SlotLink) -> Option<&AccessibleProps> {
        self.cold_props(link).map(|p| &p.a11y)
    }

    #[inline]
    #[must_use]
    pub fn transitions(&self, link: SlotLink) -> Option<&RetainedTransitions> {
        self.cold(link).and_then(|c| c.transitions.as_deref())
    }

    #[inline]
    pub fn transitions_mut(&mut self, link: SlotLink) -> Option<&mut RetainedTransitions> {
        self.cold_mut(link)
            .and_then(|c| c.transitions.as_deref_mut())
    }

    #[inline]
    #[must_use]
    pub fn next_sibling(&self, link: SlotLink) -> Option<SlotLink> {
        self.tree[link.index()].next_sibling
    }

    #[inline]
    #[must_use]
    pub fn child_list(&self, link: SlotLink) -> ChildList {
        self.tree[link.index()].children()
    }

    /// Relinks `ordered_children` as a doubly-linked sibling chain under `parent`, returning the
    /// resulting [`ChildList`]. Updates `parent`'s `first_child`/`last_child`/`child_count` when
    /// `parent` is `Some`.
    pub fn relink_children(
        &mut self,
        parent: Option<SlotLink>,
        ordered_children: &[SlotLink],
    ) -> ChildList {
        let len = ordered_children.len();
        let list = if len == 0 {
            ChildList::EMPTY
        } else {
            for (i, &child) in ordered_children.iter().enumerate() {
                let prev = if i > 0 {
                    Some(ordered_children[i - 1])
                } else {
                    None
                };
                let next = ordered_children.get(i + 1).copied();
                let slot = &mut self.tree[child.index()];
                slot.parent = parent;
                slot.prev_sibling = prev;
                slot.next_sibling = next;
            }
            ChildList {
                first: Some(ordered_children[0]),
                last: Some(ordered_children[len - 1]),
                len: u32::try_from(len).expect("child list fits in u32"),
            }
        };
        if let Some(p) = parent {
            let ps = &mut self.tree[p.index()];
            ps.first_child = list.first;
            ps.last_child = list.last;
            ps.child_count = list.len;
        }
        list
    }

    /// Unlinks a single child `link` from its parent/sibling chain (or updates `roots` when
    /// `parent == None`).
    pub fn unlink_child(&mut self, link: SlotLink, roots: Option<&mut ChildList>) {
        let slot = self.tree[link.index()];
        let prev = slot.prev_sibling;
        let next = slot.next_sibling;
        let parent = slot.parent;

        if let Some(p) = prev {
            self.tree[p.index()].next_sibling = next;
        }
        if let Some(n) = next {
            self.tree[n.index()].prev_sibling = prev;
        }

        if let Some(par) = parent {
            let ps = &mut self.tree[par.index()];
            if ps.first_child == Some(link) {
                ps.first_child = next;
            }
            if ps.last_child == Some(link) {
                ps.last_child = prev;
            }
            ps.child_count = ps.child_count.saturating_sub(1);
        } else if let Some(r) = roots {
            if r.first == Some(link) {
                r.first = next;
            }
            if r.last == Some(link) {
                r.last = prev;
            }
            r.len = r.len.saturating_sub(1);
        }

        let s = &mut self.tree[link.index()];
        s.parent = None;
        s.prev_sibling = None;
        s.next_sibling = None;
    }

    /// Strips all cold handlers/callbacks and disables input recursively when converting a
    /// departing node into an exiting ghost so zero user closures can leak.
    pub fn strip_cold_for_ghost(&mut self, link: SlotLink) {
        let idx = link.index();
        self.tree[idx].flags &= !(TREE_FLAG_INPUT_ENABLED | TREE_FLAG_FOCUSABLE);
        if let Some(cold) = self.cold[idx].as_deref_mut() {
            cold.props = None;
            cold.on_animation_end = None;
        }
        let mut child = self.tree[idx].first_child;
        while let Some(ch) = child {
            let next = self.tree[ch.index()].next_sibling;
            self.strip_cold_for_ghost(ch);
            child = next;
        }
    }

    /// Retires `link` and all of its descendants, emitting their dirty paint bounds (if requested)
    /// and appending retired [`NodeId`]s to `out_retired`.
    pub fn retire_subtree(
        &mut self,
        link: SlotLink,
        out_retired: &mut Vec<NodeId>,
        out_dirty: Option<&mut Vec<Bounds>>,
    ) {
        self.retire_subtree_inner(link, out_retired, out_dirty);
    }

    fn retire_subtree_inner(
        &mut self,
        link: SlotLink,
        out_retired: &mut Vec<NodeId>,
        mut out_dirty: Option<&mut Vec<Bounds>>,
    ) {
        let idx = link.index();
        let slot = self.tree[idx];
        if !slot.is_alive() {
            return;
        }
        let nid = NodeId::new(link.index_u32(), slot.generation);
        if let Some(dirty) = out_dirty.as_deref_mut()
            && slot.visible()
            && let Some(vis) = self.visuals[idx].as_ref()
            && vis.has_paint()
        {
            let rect = vis.dirty_bounds(self.geometry[idx].world_bounds);
            if dirty.last().copied() != Some(rect) {
                dirty.push(rect);
            }
        }
        out_retired.push(nid);

        let mut child = slot.first_child;
        // Free this slot before descending (children already read via `child`).
        self.free_single_slot(link);

        while let Some(ch) = child {
            let next = self.tree[ch.index()].next_sibling;
            self.retire_subtree_inner(ch, out_retired, out_dirty.as_deref_mut());
            child = next;
        }
    }

    /// Retires every root subtree in `roots` without collecting dirty rects (used when destroying
    /// an entire surface).
    pub fn retire_child_list(&mut self, list: ChildList, out_retired: &mut Vec<NodeId>) {
        let mut cur = list.first;
        while let Some(ch) = cur {
            let next = self.tree[ch.index()].next_sibling;
            self.retire_subtree(ch, out_retired, None);
            cur = next;
        }
    }

    fn free_single_slot(&mut self, link: SlotLink) {
        let idx = link.index();
        let slot = &mut self.tree[idx];
        if !slot.is_alive() {
            return;
        }
        let next_gen =
            NonZeroU32::new(slot.generation.get().wrapping_add(1)).unwrap_or(NonZeroU32::MIN);
        slot.generation = next_gen;
        slot.flags = 0;
        slot.diff_flags = 0;
        slot.key = None;
        slot.parent = None;
        slot.first_child = None;
        slot.last_child = None;
        slot.next_sibling = None;
        slot.prev_sibling = None;
        slot.child_count = 0;

        self.visuals[idx] = None;
        self.cold[idx] = None;
        self.free_indices.push(link.index_u32());
        self.live_count = self.live_count.saturating_sub(1);
    }

    /// Returns `true` if `candidate` is equal to or a descendant of `ancestor` in $O(\text{depth})$.
    #[must_use]
    pub fn is_in_subtree(&self, ancestor: SlotLink, candidate: SlotLink) -> bool {
        let mut cur = Some(candidate);
        while let Some(node) = cur {
            if node == ancestor {
                return true;
            }
            cur = self.tree[node.index()].parent;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::BoxStyle;

    fn dummy_slot(key: Option<ElementKey>) -> TreeSlot {
        TreeSlot {
            key,
            generation: NonZeroU32::MIN,
            parent: None,
            first_child: None,
            last_child: None,
            next_sibling: None,
            prev_sibling: None,
            z_index: 0,
            child_count: 0,
            flags: TREE_FLAG_VISIBLE | TREE_FLAG_INPUT_ENABLED,
            diff_flags: 0,
            kind_tag: 5,
        }
    }

    #[test]
    fn generational_alloc_free_and_stale_id_rejection() {
        let mut arena = NodeArena::<()>::new();
        let a = arena.alloc(
            dummy_slot(Some(ElementKey(1))),
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::from_box_style(BoxStyle::default()),
            None,
        );
        let id_a = arena.node_id(a);
        assert_eq!(arena.resolve(id_a), Some(a));
        assert_eq!(arena.live_count(), 1);

        let mut retired = Vec::new();
        arena.retire_subtree(a, &mut retired, None);
        assert_eq!(retired, vec![id_a]);
        assert_eq!(arena.live_count(), 0);
        assert_eq!(arena.resolve(id_a), None);

        // Next alloc reuses index 0 with incremented generation.
        let b = arena.alloc(
            dummy_slot(Some(ElementKey(2))),
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::from_box_style(BoxStyle::default()),
            None,
        );
        let id_b = arena.node_id(b);
        assert_eq!(id_b.index, id_a.index);
        assert_ne!(id_b.generation, id_a.generation);
        assert_eq!(arena.resolve(id_a), None);
        assert_eq!(arena.resolve(id_b), Some(b));
    }

    #[test]
    fn intrusive_children_relink_and_ancestor_check() {
        let mut arena = NodeArena::<()>::new();
        let parent = arena.alloc(
            dummy_slot(None),
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::from_box_style(BoxStyle::default()),
            None,
        );
        let c1 = arena.alloc(
            dummy_slot(None),
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::from_box_style(BoxStyle::default()),
            None,
        );
        let c2 = arena.alloc(
            dummy_slot(None),
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::from_box_style(BoxStyle::default()),
            None,
        );
        let gc = arena.alloc(
            dummy_slot(None),
            GeometrySlot::default(),
            LayoutSlot::default(),
            RetainedVisual::from_box_style(BoxStyle::default()),
            None,
        );

        let _ = arena.relink_children(Some(parent), &[c1, c2]);
        let _ = arena.relink_children(Some(c2), &[gc]);

        assert_eq!(arena.child_list(parent).len(), 2);
        assert!(arena.is_in_subtree(parent, gc));
        assert!(arena.is_in_subtree(c2, gc));
        assert!(!arena.is_in_subtree(c1, gc));

        let mut retired = Vec::new();
        arena.retire_subtree(parent, &mut retired, None);
        assert_eq!(retired.len(), 4);
        assert_eq!(arena.live_count(), 0);
    }
}
