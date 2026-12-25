//! Per-channel linear volume scaling, balance calculation, and channel-map helpers.

use super::AudioChannelPosition;

fn resolve_channel_position(
    channel_map: &[AudioChannelPosition],
    idx: usize,
    count: usize,
) -> AudioChannelPosition {
    match channel_map.get(idx).copied() {
        Some(pos) if pos != AudioChannelPosition::Unknown => pos,
        _ => AudioChannelPosition::default_for_index(idx, count),
    }
}

pub(super) fn compute_balance_opt(
    channels: &[f32],
    channel_map: &[AudioChannelPosition],
) -> Option<f32> {
    let count = channels.len();
    if count < 2 {
        return None;
    }
    let mut left_sum = 0.0_f32;
    let mut left_n = 0_u32;
    let mut right_sum = 0.0_f32;
    let mut right_n = 0_u32;

    for (idx, &raw) in channels.iter().enumerate() {
        let v = if raw.is_finite() { raw.max(0.0) } else { 0.0 };
        let pos = resolve_channel_position(channel_map, idx, count);
        if pos.is_left() {
            left_sum += v;
            left_n += 1;
        } else if pos.is_right() {
            right_sum += v;
            right_n += 1;
        }
    }

    if left_n == 0 || right_n == 0 {
        return None;
    }
    let l = left_sum / (left_n as f32);
    let r = right_sum / (right_n as f32);
    let max = l.max(r);
    if max <= 1e-6 {
        Some(0.0)
    } else {
        Some(((r - l) / max).clamp(-1.0, 1.0))
    }
}

/// Computes L/R balance in `-1.0..=1.0` from per-channel linear volumes using the standard ITU/ALSA
/// speaker map for `channels.len()` (`2` = Stereo, `4` = Quad, `6` = 5.1 Surround, `8` = 7.1 Surround).
///
/// Center and LFE channels are excluded from L/R balance calculation (`pa_cvolume_get_balance`
/// semantics). Returns `0.0` when fewer than 2 directional channels are present or silent.
#[must_use]
pub fn compute_stereo_balance(channels: &[f32]) -> f32 {
    compute_balance_with_map(channels, &[])
}

/// Computes L/R balance in `-1.0..=1.0` from per-channel linear volumes and an explicit
/// [`AudioChannelPosition`] map (falling back to the standard layout for `channels.len()` when
/// `channel_map` is empty or contains [`AudioChannelPosition::Unknown`]).
#[must_use]
pub fn compute_balance_with_map(channels: &[f32], channel_map: &[AudioChannelPosition]) -> f32 {
    compute_balance_opt(channels, channel_map).unwrap_or(0.0)
}

/// Scales `current` per-channel linear volumes so their peak equals `target_linear`, preserving
/// relative stereo/multi-channel balance ratios (`pa_cvolume_scale` semantics).
///
/// If `current` is empty or all-zero, falls back to `nonzero_template` when its length matches,
/// or a uniform vector of length `fallback_count.max(1)`.
#[must_use]
pub(crate) fn scale_linear_channels(
    current: &[f32],
    nonzero_template: &[f32],
    fallback_count: usize,
    target_linear: f32,
) -> Vec<f32> {
    let target = if target_linear.is_finite() {
        target_linear.clamp(0.0, 1.5)
    } else {
        0.0
    };
    let count = if !current.is_empty() {
        current.len()
    } else if !nonzero_template.is_empty() {
        nonzero_template.len()
    } else {
        fallback_count.max(1)
    };
    let cur_max = current
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max);
    if cur_max > 1e-6 {
        return current
            .iter()
            .map(|&v| {
                let clean = if v.is_finite() { v.max(0.0) } else { 0.0 };
                ((clean / cur_max) * target).clamp(0.0, 1.5)
            })
            .collect();
    }
    let tpl_max = nonzero_template
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max);
    if nonzero_template.len() == count && tpl_max > 1e-6 {
        return nonzero_template
            .iter()
            .map(|&v| {
                let clean = if v.is_finite() { v.max(0.0) } else { 0.0 };
                ((clean / tpl_max) * target).clamp(0.0, 1.5)
            })
            .collect();
    }
    vec![target; count]
}

/// Applies a stereo/surround L/R balance (`-1.0..=1.0`) to `current` per-channel linear volumes
/// using the standard channel layout for `current.len()` (or `fallback_count`).
#[must_use]
#[cfg(test)]
pub(crate) fn apply_linear_balance(
    current: &[f32],
    fallback_count: usize,
    fallback_linear: f32,
    balance: f32,
) -> Vec<f32> {
    apply_linear_balance_with_map(current, &[], fallback_count, fallback_linear, balance)
}

/// Applies a stereo/surround L/R balance (`-1.0..=1.0`) to `current` per-channel linear volumes
/// with [`AudioChannelPosition`] awareness (`pa_cvolume_set_balance` semantics):
///
/// - Left channels (`FL`, `RL`, `SL`, ...) and right channels (`FR`, `RR`, `SR`, ...) are scaled
///   proportionally to their hemisphere average so front-to-rear fade ratios are preserved.
/// - Center, LFE/subwoofer, and auxiliary channels (`FC`, `LFE`, `RC`, ...) remain untouched at
///   their existing levels instead of being treated as left/right channels.
#[must_use]
pub(crate) fn apply_linear_balance_with_map(
    current: &[f32],
    channel_map: &[AudioChannelPosition],
    fallback_count: usize,
    fallback_linear: f32,
    balance: f32,
) -> Vec<f32> {
    let b = if balance.is_finite() {
        balance.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let count = if current.is_empty() {
        fallback_count.max(1)
    } else {
        current.len()
    };
    let cur_max = current
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max);
    let master = if cur_max > 1e-6 {
        cur_max
    } else if fallback_linear.is_finite() {
        fallback_linear.clamp(0.0, 1.5)
    } else {
        0.0
    };
    if count == 1 {
        return vec![master];
    }

    let mut left_sum = 0.0_f32;
    let mut left_n = 0_u32;
    let mut right_sum = 0.0_f32;
    let mut right_n = 0_u32;
    for idx in 0..count {
        let v = current
            .get(idx)
            .copied()
            .filter(|v| v.is_finite())
            .map_or(master, |v| v.max(0.0));
        let pos = resolve_channel_position(channel_map, idx, count);
        if pos.is_left() {
            left_sum += v;
            left_n += 1;
        } else if pos.is_right() {
            right_sum += v;
            right_n += 1;
        }
    }

    if left_n == 0 || right_n == 0 {
        return if current.is_empty() {
            vec![master; count]
        } else {
            current
                .iter()
                .map(|&v| {
                    if v.is_finite() {
                        v.clamp(0.0, 1.5)
                    } else {
                        0.0
                    }
                })
                .collect()
        };
    }

    let left_avg = left_sum / (left_n as f32);
    let right_avg = right_sum / (right_n as f32);
    let lr_ref = {
        let m = left_avg.max(right_avg);
        if m > 1e-6 { m } else { master }
    };
    let target_left = if b > 0.0 { lr_ref * (1.0 - b) } else { lr_ref };
    let target_right = if b < 0.0 { lr_ref * (1.0 + b) } else { lr_ref };

    (0..count)
        .map(|idx| {
            let cur_v = current
                .get(idx)
                .copied()
                .filter(|v| v.is_finite())
                .map_or(master, |v| v.max(0.0));
            let pos = resolve_channel_position(channel_map, idx, count);
            if pos.is_left() {
                let next = if left_avg > 1e-6 {
                    cur_v * (target_left / left_avg)
                } else {
                    target_left
                };
                next.clamp(0.0, 1.5)
            } else if pos.is_right() {
                let next = if right_avg > 1e-6 {
                    cur_v * (target_right / right_avg)
                } else {
                    target_right
                };
                next.clamp(0.0, 1.5)
            } else {
                cur_v.clamp(0.0, 1.5)
            }
        })
        .collect()
}

/// Sanitizes an explicit per-channel linear volume slice, clamping each finite channel to
/// `[0.0, 1.5]`. Returns `None` if `volumes` is empty.
#[must_use]
pub(crate) fn sanitize_linear_channels(volumes: &[f32]) -> Option<Vec<f32>> {
    if volumes.is_empty() {
        return None;
    }
    Some(
        volumes
            .iter()
            .map(|&v| {
                if v.is_finite() {
                    v.clamp(0.0, 1.5)
                } else {
                    0.0
                }
            })
            .collect(),
    )
}
