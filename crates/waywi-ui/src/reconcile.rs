//! Three-pass retained UI reconciler (Pass 1: Diff, Pass 2: Layout, Pass 3: Compose) backed by
//! a safe-Rust Struct-of-Arrays flat generational [`NodeArena`].

pub mod animation;
pub mod arena;
pub mod compose;
pub mod diff;
pub mod focus;
pub mod layout;
pub mod pass;
pub mod retained;
pub mod surface;
pub mod tree;

pub use self::arena::{
    ChildList, GeometrySlot, LayoutSlot, NodeArena, NodeCold, SlotLink, TREE_FLAG_ALIVE,
    TREE_FLAG_FOCUS_TRAP, TREE_FLAG_FOCUSABLE, TREE_FLAG_INPUT_ENABLED,
    TREE_FLAG_OUT_OF_FLOW_GHOST, TREE_FLAG_VISIBLE, TreeSlot,
};
pub use self::diff::{AnimationTickScope, ReconcileTargets, Reconciler, RemovedSurface};
pub use self::retained::{
    DrawCommand, MeasureKey, NODE_FLAG_GHOST, NODE_FLAG_IS_MEMO_HIT, NODE_FLAG_IS_NEW,
    NODE_FLAG_LAYOUT_DIRTY, NODE_FLAG_PREV_DIRTY_EMITTED, NODE_FLAG_VIS_OR_OPACITY_CHANGED,
    NODE_FLAG_VISUAL_CHANGED, NODE_FLAG_Z_CHANGED, NodeLayoutCache, PaintPayload,
    RetainedLayoutTransition, RetainedSizeTransition, RetainedTransformTransition,
    RetainedTransitions, RetainedVisual, collect_draw_and_hit,
};
pub use self::surface::{
    GestureDispatch, HoverTransition, PointerDispatch, PointerMoveDispatch, ReconcileReport,
    RetainedSurface, RetainedSurfaceKey, SurfaceSpec, TabletDispatch, TouchDispatch,
};
