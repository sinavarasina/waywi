//! Scoped double-buffered bump arena for zero-allocation steady-state `view()` and
//! `subscriptions()` passes without exposing `'arena` lifetimes in user APIs.

pub mod pool;
pub mod shared_fn;
pub mod vec;

pub use pool::{FrameArenaPool, FrameArenaStats, FrameScopeGuard};
pub use shared_fn::FrameSharedFn;
pub use vec::{FrameVec, FrameVecIntoIter};
