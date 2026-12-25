//! Consolidated integration test binary for the `waywi` public facade.

#![expect(
    clippy::unwrap_used,
    clippy::panic_in_result_fn,
    reason = "integration test harness helpers and mock Application impls assert expectations directly"
)]

#[cfg(feature = "wayland-interop")]
#[macro_use]
mod common;
mod support;

mod accessibility;
mod asset_decoding;
mod ipc_parsing;
mod provider_contracts;
mod reconciliation;
mod rendering;
#[cfg(feature = "wayland-interop")]
mod wayland_protocol;
#[cfg(feature = "wayland-interop")]
mod wayland_protocols_ext;
