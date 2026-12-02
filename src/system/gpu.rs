//! Linux GPU telemetry domain (`amdgpu`, `i915`/`xe`, `nvidia`/`nouveau`).

pub mod amd;
pub(crate) mod discovery;
pub mod intel;
pub mod nvidia;
pub mod types;

use std::path::Path;
use std::time::Instant;

use crate::error::Result;

use discovery::{DiscoveredDrmCard, base_snapshot, discover_drm_cards};
pub use types::{GpuDeviceSnapshot, GpuSnapshot, GpuVendor};

/// Stateful GPU sampler caching discovered DRM/PCI/hwmon card topology across periodic reads.
#[derive(Debug, Default)]
pub(crate) struct GpuSampler {
    cards: Option<Vec<DiscoveredDrmCard>>,
}

impl GpuSampler {
    pub(crate) const fn new() -> Self {
        Self { cards: None }
    }

    pub(crate) fn reset(&mut self) {
        self.cards = None;
    }

    pub(crate) fn sample(&mut self) -> Result<GpuSnapshot> {
        let drm_root = Path::new("/sys/class/drm");
        let nvidia_root = Path::new("/proc/driver/nvidia/gpus");
        let stale = self.cards.as_ref().is_none_or(|cards| {
            cards.iter().any(|c| {
                !c.device_dir.is_dir()
                    || c.hwmon_dir.as_ref().is_some_and(|h| !h.is_dir())
            })
        });
        if stale {
            self.cards = Some(discover_drm_cards(drm_root));
        }
        let cards = self.cards.as_deref().unwrap_or(&[]);
        Ok(read_gpus_for_cards(cards, nvidia_root, Instant::now()))
    }
}

/// Reads snapshots for all discovered Linux DRM GPUs under `/sys/class/drm`.
pub fn read_gpus() -> Result<GpuSnapshot> {
    Ok(read_gpus_from(
        Path::new("/sys/class/drm"),
        Path::new("/proc/driver/nvidia/gpus"),
        Instant::now(),
    ))
}

/// Reads GPU telemetry from custom sysfs/procfs roots (primarily for deterministic testing).
#[must_use]
pub fn read_gpus_from(drm_root: &Path, nvidia_proc_root: &Path, now: Instant) -> GpuSnapshot {
    let cards = discover_drm_cards(drm_root);
    read_gpus_for_cards(&cards, nvidia_proc_root, now)
}

fn read_gpus_for_cards(
    cards: &[DiscoveredDrmCard],
    nvidia_proc_root: &Path,
    now: Instant,
) -> GpuSnapshot {
    let gpus = cards
        .iter()
        .map(|card| match card.vendor {
            GpuVendor::Amd => amd::read_amd_gpu(card),
            GpuVendor::Intel => intel::read_intel_gpu(card),
            GpuVendor::Nvidia => nvidia::read_nvidia_gpu(card, nvidia_proc_root),
            GpuVendor::Other(_) => base_snapshot(card).0,
        })
        .collect();
    GpuSnapshot {
        gpus,
        timestamp: now,
    }
}
