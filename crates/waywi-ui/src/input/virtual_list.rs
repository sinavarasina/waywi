//! Headless variable-extent virtual list state backed by an `O(log N)` Fenwick tree.

use std::ops::Range;

use waywi_core::geometry::LogicalPx;

use super::scroll::ScrollState;

/// Headless variable-extent virtualization tracker for large scrollable lists.
///
/// Stores per-item extents along the scroll axis alongside a Fenwick tree (Binary Indexed Tree)
/// in `f64` precision, enabling `O(log N)` prefix-offset queries, `O(log N)` scroll-offset
/// lookups, and `O(log N)` per-item extent updates (`set_extent`) when dynamic items report
/// measured sizes via [`ElementProps::on_layout`](crate::input::ElementProps::on_layout).
///
/// All query methods take `&self`, so they can be called directly inside an immutable `view(&self)`
/// pass without interior mutability. Pairs cleanly with [`ScrollState`] (which already handles
/// uniform-extent lists via [`ScrollState::visible_range`]).
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualListState {
    default_extent: f32,
    extents: Vec<f32>,
    /// 1-indexed Fenwick tree (`bit.len() == extents.len() + 1`, `bit[0] == 0.0`).
    bit: Vec<f64>,
}

impl Default for VirtualListState {
    fn default() -> Self {
        Self::new(0, LogicalPx::ZERO)
    }
}

impl VirtualListState {
    /// Creates a virtual list with `count` items initialized to `default_extent`.
    #[must_use]
    pub fn new(count: usize, default_extent: LogicalPx) -> Self {
        let default = sanitize_extent(default_extent);
        let extents = vec![default; count];
        let bit = build_bit(&extents);
        Self {
            default_extent: default,
            extents,
            bit,
        }
    }

    /// Creates a virtual list from an explicit sequence of per-item extents.
    ///
    /// Non-finite or negative entries are sanitized to `0.0`. `default_extent` is used when the
    /// list is subsequently grown via [`Self::resize`].
    #[must_use]
    pub fn from_extents<I>(extents: I, default_extent: LogicalPx) -> Self
    where
        I: IntoIterator<Item = LogicalPx>,
    {
        let default = sanitize_extent(default_extent);
        let sanitized: Vec<f32> = extents.into_iter().map(sanitize_extent).collect();
        let bit = build_bit(&sanitized);
        Self {
            default_extent: default,
            extents: sanitized,
            bit,
        }
    }

    /// Number of items tracked in this list.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.extents.len()
    }

    /// Returns `true` if the list contains no items.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.extents.is_empty()
    }

    /// Default extent assigned to newly appended items.
    #[inline]
    #[must_use]
    pub const fn default_extent(&self) -> LogicalPx {
        LogicalPx(self.default_extent)
    }

    /// Returns the stored extent of `index`, or `None` when out of bounds.
    #[inline]
    #[must_use]
    pub fn extent(&self, index: usize) -> Option<LogicalPx> {
        self.extents.get(index).copied().map(LogicalPx)
    }

    /// Returns the total content extent across all items (`O(log N)`).
    #[must_use]
    pub fn total_extent(&self) -> LogicalPx {
        LogicalPx(self.prefix_sum(self.extents.len()) as f32)
    }

    /// Returns the starting offset of `index` from the beginning of the list (`O(log N)`),
    /// or `None` when `index > self.len()`.
    ///
    /// Passing `index == self.len()` returns [`Self::total_extent`].
    #[must_use]
    pub fn item_offset(&self, index: usize) -> Option<LogicalPx> {
        if index > self.extents.len() {
            return None;
        }
        Some(LogicalPx(self.prefix_sum(index) as f32))
    }

    /// Returns `(start, end)` bounds of `index` along the scroll axis (`O(log N)`), or `None`
    /// when `index >= self.len()`.
    #[must_use]
    pub fn item_bounds(&self, index: usize) -> Option<(LogicalPx, LogicalPx)> {
        let extent = *self.extents.get(index)?;
        let start = self.prefix_sum(index);
        let end = start + f64::from(extent);
        Some((LogicalPx(start as f32), LogicalPx(end as f32)))
    }

    /// Returns the item index covering `offset` (`O(log N)`), clamped to `0..self.len()`, or
    /// `None` if the list is empty or `offset` is non-finite.
    #[must_use]
    pub fn index_at_offset(&self, offset: LogicalPx) -> Option<usize> {
        if self.extents.is_empty() || !offset.0.is_finite() {
            return None;
        }
        if offset.0 <= 0.0 {
            return Some(0);
        }
        let idx = self.count_with_prefix_le(f64::from(offset.0));
        Some(idx.min(self.extents.len() - 1))
    }

    /// Computes the `start..end` slice of items overlapping `scroll`'s viewport plus `overscan`
    /// items on each side (`O(log N)`).
    #[must_use]
    pub fn visible_range(&self, scroll: &ScrollState, overscan: usize) -> Range<usize> {
        let n = self.extents.len();
        if n == 0 || scroll.viewport().0 <= 0.0 {
            return 0..0;
        }
        let vp_start = f64::from(scroll.offset().0.max(0.0));
        let vp_end = vp_start + f64::from(scroll.viewport().0);
        let first = self.count_with_prefix_le(vp_start);
        let last_pos = self.count_with_prefix_lt(vp_end);
        let last_excl = if last_pos < n { last_pos + 1 } else { n };
        let start = first.saturating_sub(overscan).min(n);
        let end = last_excl.saturating_add(overscan).min(n);
        start..end.max(start)
    }

    /// Updates `scroll`'s viewport and content bounds using [`Self::total_extent`].
    pub fn sync_scroll_bounds(&self, scroll: &mut ScrollState, viewport: LogicalPx) {
        scroll.set_bounds(viewport, self.total_extent());
    }

    /// Adjusts `scroll` by the minimal offset needed to bring `index` fully into view.
    ///
    /// Returns `true` if `scroll`'s offset changed.
    pub fn ensure_visible(&self, index: usize, scroll: &mut ScrollState) -> bool {
        let Some((start, end)) = self.item_bounds(index) else {
            return false;
        };
        scroll.ensure_visible(start, end)
    }

    /// Updates the measured extent of `index` (`O(log N)`).
    ///
    /// Returns `true` if `index` is in bounds and the extent changed meaningfully.
    pub fn set_extent(&mut self, index: usize, extent: LogicalPx) -> bool {
        if !extent.0.is_finite() {
            return false;
        }
        let Some(&old) = self.extents.get(index) else {
            return false;
        };
        let next = extent.0.max(0.0);
        if (next - old).abs() <= f32::EPSILON {
            return false;
        }
        self.extents[index] = next;
        let delta = f64::from(next) - f64::from(old);
        self.bit_add(index, delta);
        true
    }

    /// Resizes the list to `new_len`, preserving existing measured extents and filling any newly
    /// appended slots with [`Self::default_extent`].
    pub fn resize(&mut self, new_len: usize) {
        if new_len == self.extents.len() {
            return;
        }
        self.extents.resize(new_len, self.default_extent);
        self.bit = build_bit(&self.extents);
    }

    /// Resets all stored extents to `default_extent` while preserving the current item count.
    pub fn reset_extents(&mut self, default_extent: LogicalPx) {
        let default = sanitize_extent(default_extent);
        self.default_extent = default;
        self.extents.fill(default);
        self.bit = build_bit(&self.extents);
    }

    fn bit_add(&mut self, index: usize, delta: f64) {
        let mut i = index + 1;
        let n = self.extents.len();
        while i <= n {
            self.bit[i] += delta;
            i += i & i.wrapping_neg();
        }
    }

    fn prefix_sum(&self, count: usize) -> f64 {
        let mut i = count.min(self.extents.len());
        let mut sum = 0.0_f64;
        while i > 0 {
            sum += self.bit[i];
            i &= i - 1;
        }
        sum.max(0.0)
    }

    /// Largest `pos` in `0..=len` such that `prefix_sum(pos) <= target`.
    fn count_with_prefix_le(&self, target: f64) -> usize {
        let n = self.extents.len();
        if n == 0 || target < 0.0 {
            return 0;
        }
        let mut pos = 0usize;
        let mut acc = 0.0_f64;
        let mut step = 1usize << (usize::BITS - 1 - n.leading_zeros());
        while step > 0 {
            let next = pos + step;
            if next <= n && acc + self.bit[next] <= target {
                acc += self.bit[next];
                pos = next;
            }
            step >>= 1;
        }
        pos
    }

    /// Largest `pos` in `0..=len` such that `prefix_sum(pos) < target`.
    fn count_with_prefix_lt(&self, target: f64) -> usize {
        let n = self.extents.len();
        if n == 0 || target <= 0.0 {
            return 0;
        }
        let mut pos = 0usize;
        let mut acc = 0.0_f64;
        let mut step = 1usize << (usize::BITS - 1 - n.leading_zeros());
        while step > 0 {
            let next = pos + step;
            if next <= n && acc + self.bit[next] < target {
                acc += self.bit[next];
                pos = next;
            }
            step >>= 1;
        }
        pos
    }
}

fn sanitize_extent(val: LogicalPx) -> f32 {
    if val.0.is_finite() && val.0 > 0.0 {
        val.0
    } else {
        0.0
    }
}

fn build_bit(extents: &[f32]) -> Vec<f64> {
    let n = extents.len();
    let mut bit = vec![0.0_f64; n + 1];
    for i in 1..=n {
        bit[i] += f64::from(extents[i - 1]);
        let parent = i + (i & i.wrapping_neg());
        if parent <= n {
            bit[parent] += bit[i];
        }
    }
    bit
}

#[cfg(test)]
mod tests {
    use super::*;

    const _: fn() = || {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<VirtualListState>();
    };

    #[test]
    fn variable_extents_updates_visible_range_and_ensure_visible() {
        let mut list = VirtualListState::from_extents(
            [
                LogicalPx(20.0),
                LogicalPx(50.0),
                LogicalPx(30.0),
                LogicalPx(100.0),
                LogicalPx(25.0),
            ],
            LogicalPx(40.0),
        );
        assert_eq!(list.len(), 5);
        assert_eq!(list.total_extent(), LogicalPx(225.0));
        assert_eq!(list.item_offset(0), Some(LogicalPx(0.0)));
        assert_eq!(list.item_offset(2), Some(LogicalPx(70.0)));
        assert_eq!(list.item_offset(5), Some(LogicalPx(225.0)));
        assert_eq!(list.item_offset(6), None);
        assert_eq!(
            list.item_bounds(3),
            Some((LogicalPx(100.0), LogicalPx(200.0)))
        );

        assert_eq!(list.index_at_offset(LogicalPx(-5.0)), Some(0));
        assert_eq!(list.index_at_offset(LogicalPx(0.0)), Some(0));
        assert_eq!(list.index_at_offset(LogicalPx(19.9)), Some(0));
        assert_eq!(list.index_at_offset(LogicalPx(20.0)), Some(1));
        assert_eq!(list.index_at_offset(LogicalPx(100.0)), Some(3));
        assert_eq!(list.index_at_offset(LogicalPx(999.0)), Some(4));
        assert_eq!(list.index_at_offset(LogicalPx(f32::NAN)), None);

        let mut scroll = ScrollState::default();
        list.sync_scroll_bounds(&mut scroll, LogicalPx(60.0));
        assert_eq!(scroll.content(), LogicalPx(225.0));
        // Viewport [0, 60) overlaps items 0 ([0, 20)) and 1 ([20, 70)).
        assert_eq!(list.visible_range(&scroll, 0), 0..2);
        assert_eq!(list.visible_range(&scroll, 1), 0..3);

        // Scroll to [70, 130) -> overlaps items 2 ([70, 100)) and 3 ([100, 200)).
        assert!(scroll.set_offset(LogicalPx(70.0)));
        assert_eq!(list.visible_range(&scroll, 0), 2..4);

        // Update item 1 extent from 50 -> 10: item 2 now starts at 30, total drops by 40.
        assert!(list.set_extent(1, LogicalPx(10.0)));
        assert!(!list.set_extent(1, LogicalPx(10.0)));
        assert!(!list.set_extent(1, LogicalPx(f32::NAN)));
        assert_eq!(list.total_extent(), LogicalPx(185.0));
        assert_eq!(list.item_offset(2), Some(LogicalPx(30.0)));

        // ensure_visible brings item 4 ([160, 185)) into 60px viewport -> offset = 125.
        list.sync_scroll_bounds(&mut scroll, LogicalPx(60.0));
        assert!(list.ensure_visible(4, &mut scroll));
        assert_eq!(scroll.offset(), LogicalPx(125.0));

        // Resize preserves measured extents and appends default_extent.
        list.resize(7);
        assert_eq!(list.extent(1), Some(LogicalPx(10.0)));
        assert_eq!(list.extent(5), Some(LogicalPx(40.0)));
        assert_eq!(list.total_extent(), LogicalPx(265.0));

        list.resize(2);
        assert_eq!(list.total_extent(), LogicalPx(30.0));
    }

    #[test]
    fn handles_empty_and_zero_extent_items_without_panicking() {
        let empty = VirtualListState::default();
        let scroll = ScrollState::new(LogicalPx(100.0), LogicalPx(100.0));
        assert!(empty.is_empty());
        assert_eq!(empty.total_extent(), LogicalPx::ZERO);
        assert_eq!(empty.index_at_offset(LogicalPx(10.0)), None);
        assert_eq!(empty.visible_range(&scroll, 2), 0..0);

        let mixed = VirtualListState::from_extents(
            [
                LogicalPx(0.0),
                LogicalPx(0.0),
                LogicalPx(20.0),
                LogicalPx(0.0),
                LogicalPx(30.0),
            ],
            LogicalPx(10.0),
        );
        assert_eq!(mixed.total_extent(), LogicalPx(50.0));
        assert_eq!(mixed.index_at_offset(LogicalPx(0.0)), Some(0));
        assert_eq!(mixed.index_at_offset(LogicalPx(5.0)), Some(2));
        assert_eq!(mixed.index_at_offset(LogicalPx(20.0)), Some(4));
    }

    #[test]
    fn matches_brute_force_prefix_sums_across_random_updates() {
        // Deterministic LCG for reproducible stress testing without external RNG deps.
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u32 = || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 32) as u32
        };

        let n = 64usize;
        let mut truth: Vec<f32> = (0..n).map(|_| (next_u32() % 80) as f32 + 1.0).collect();
        let mut list =
            VirtualListState::from_extents(truth.iter().copied().map(LogicalPx), LogicalPx(24.0));

        for _ in 0..200 {
            let idx = (next_u32() as usize) % n;
            let new_h = (next_u32() % 120) as f32;
            truth[idx] = new_h;
            let _ = list.set_extent(idx, LogicalPx(new_h));

            // Verify every offset and bounds against O(N) ground truth.
            let mut running = 0.0_f64;
            for (i, &h) in truth.iter().enumerate() {
                let (s, e) = list.item_bounds(i).expect("in-bounds item");
                assert!((f64::from(s.0) - running).abs() < 1e-3);
                assert!((f64::from(e.0) - (running + f64::from(h))).abs() < 1e-3);
                running += f64::from(h);
            }
            assert!((f64::from(list.total_extent().0) - running).abs() < 1e-3);

            // Verify visible_range matches exact overlap predicate.
            let vp_h = 95.0_f32;
            let max_off = (running as f32 - vp_h).max(0.0);
            let off = if max_off > 0.0 {
                (next_u32() as f32 / u32::MAX as f32) * max_off
            } else {
                0.0
            };
            let mut scroll = ScrollState::new(LogicalPx(vp_h), LogicalPx(running as f32));
            scroll.set_offset(LogicalPx(off));
            let range = list.visible_range(&scroll, 0);

            let vp_start = f64::from(scroll.offset().0);
            let vp_end = vp_start + f64::from(vp_h);
            let mut cursor = 0.0_f64;
            let mut expected_first = n;
            let mut expected_last_excl = 0usize;
            for (i, &h) in truth.iter().enumerate() {
                let item_start = cursor;
                let item_end = cursor + f64::from(h);
                if item_end > vp_start && item_start < vp_end {
                    expected_first = expected_first.min(i);
                    expected_last_excl = i + 1;
                }
                cursor = item_end;
            }
            if expected_first < expected_last_excl {
                assert!(
                    range.start <= expected_first && range.end >= expected_last_excl,
                    "visible_range {range:?} missed expected {expected_first}..{expected_last_excl}"
                );
            }
        }
    }
}
