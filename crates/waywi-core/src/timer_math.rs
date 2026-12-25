//! Suspend-safe O(1) repeating timer arithmetic.

use std::time::{Duration, Instant};

/// Advances a repeating timer `deadline` strictly past `now` in O(1) time, preventing
/// missed-tick catch-up storms after system suspend/resume jumps.
#[inline]
#[must_use]
pub fn advance_repeating_deadline(deadline: Instant, interval: Duration, now: Instant) -> Instant {
    let iv = interval.max(Duration::from_nanos(1));
    if now < deadline {
        return deadline;
    }
    let elapsed = now.saturating_duration_since(deadline);
    let iv_ns = iv.as_nanos().max(1);
    let steps = (elapsed.as_nanos() / iv_ns).saturating_add(1);
    if let Ok(steps_u32) = u32::try_from(steps)
        && let Some(delta) = iv.checked_mul(steps_u32)
        && let Some(next) = deadline.checked_add(delta)
    {
        next
    } else {
        now + iv
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advances_across_multi_hour_suspend_jump_in_o1() {
        let t0 = Instant::now();
        let iv = Duration::from_millis(1);
        let after_suspend = t0 + Duration::from_secs(12 * 3600);
        let next = advance_repeating_deadline(t0, iv, after_suspend);
        assert!(next > after_suspend);
        assert!(next <= after_suspend + iv);
    }

    #[test]
    fn preserves_future_deadline_unchanged() {
        let t0 = Instant::now();
        let dl = t0 + Duration::from_millis(50);
        assert_eq!(
            advance_repeating_deadline(dl, Duration::from_millis(10), t0),
            dl
        );
    }
}
