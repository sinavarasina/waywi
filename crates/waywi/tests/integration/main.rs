//! Consolidated integration test binary for the `waywi` public facade.

// Integration test harness helpers and feature-gated mock Application impls assert expectations
// directly; lint triggers vary across --no-default-features, default, and --all-features builds.
#![allow(clippy::unwrap_used, clippy::panic_in_result_fn)]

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
