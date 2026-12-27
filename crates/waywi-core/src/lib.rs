//! Core pure-Rust primitives for `waywi`.
//!
//! Contains geometry and unit types, structured errors, memory/retention policies, display and
//! subscription identifiers, double-buffered frame arenas, worker synchronization helpers, and
//! zeroized secret wrappers. Contains no C FFI or procedural macro dependencies.

pub mod arena;
pub mod asset;
pub mod capabilities;
pub mod capture;
pub mod color;
pub mod desktop_app;
pub mod display;
pub mod error;
pub mod geometry;
pub mod hash;
pub mod memory;
pub mod motion;
pub mod present;
pub mod raw_wayland;
pub mod secret;
pub mod shared_str;
pub mod sound;
pub mod subscription_key;
pub mod sync;
pub mod timer_math;
pub mod uri;

pub use asset::{AssetId, ImageAsset, ImageFilter, ImageFit, RawPixelFormat, SourceRect};
pub use capabilities::{Capabilities, Capability};
pub use capture::{
    CaptureAlpha, CaptureFrameMeta, CaptureOutputMode, CaptureTransport,
    CaptureTransportPreference, DmabufBufferSpec, DmabufPlane,
};
pub use color::{Color, NormalizedPoint, Oklab};
pub use desktop_app::DbusActivatableApp;
pub use display::{
    IntoSurfaceKey, Output, OutputId, OutputInfo, OutputTransform, RetainedSurfaceKey, SurfaceKey,
    resolve_outputs, select_primary_output,
};
pub use error::{Error, ErrorDomain, ErrorKind, Result, WaywiError};
pub use memory::{AssetRetention, BufferRetention, GpuMemoryPolicy, MemoryConfig};
pub use motion::MotionPreference;
pub use present::WaylandPresentOutcome;
pub use raw_wayland::{RawWaylandDisplayOwner, RawWaylandSurface};
pub use secret::{SecretBytes, SecretString};
pub use shared_str::SharedStr;
pub use sound::{SoundAsset, SoundId, SoundPlay, SoundPreset};
pub use subscription_key::{IntoSubscriptionKey, SubscriptionKey};

// Compile-time thread-safety assertions for public core value types.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Error>();
    assert_send_sync::<ErrorKind>();
    assert_send_sync::<ErrorDomain>();
    assert_send_sync::<Capabilities>();
    assert_send_sync::<Capability>();
    assert_send_sync::<Color>();
    assert_send_sync::<Oklab>();
    assert_send_sync::<NormalizedPoint>();
    assert_send_sync::<MotionPreference>();
    assert_send_sync::<MemoryConfig>();
    assert_send_sync::<Output>();
    assert_send_sync::<OutputInfo>();
    assert_send_sync::<SurfaceKey>();
    assert_send_sync::<SubscriptionKey>();
    assert_send_sync::<AssetId>();
    assert_send_sync::<ImageAsset>();
    assert_send_sync::<RawPixelFormat>();
    assert_send_sync::<SourceRect>();
    assert_send_sync::<CaptureTransport>();
    assert_send_sync::<CaptureTransportPreference>();
    assert_send_sync::<CaptureAlpha>();
    assert_send_sync::<CaptureOutputMode>();
    assert_send_sync::<CaptureFrameMeta>();
    assert_send_sync::<DmabufBufferSpec>();
    assert_send_sync::<SoundId>();
    assert_send_sync::<SoundAsset>();
    assert_send_sync::<SoundPlay>();
    assert_send_sync::<SharedStr>();
    assert_send_sync::<SecretString>();
    assert_send_sync::<SecretBytes>();
    assert_send_sync::<geometry::Bounds>();
    assert_send_sync::<geometry::BufferRect>();
    assert_send_sync::<geometry::Transform>();
    assert_send_sync::<geometry::Affine2D>();
    assert_send_sync::<geometry::Layout>();
};
