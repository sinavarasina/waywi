//! Pure layout strategy and alignment descriptors (Layer 0 geometry data).

use super::units::{LogicalPx, Percent};

/// Primary axis for flex containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Axis {
    #[default]
    Horizontal,
    Vertical,
}

/// Cross-axis alignment inside flex and grid containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
}

/// Main-axis distribution inside flex and grid containers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Justify {
    /// Pack items at the start of the main axis (default).
    #[default]
    Start,
    /// Center items along the main axis.
    Center,
    /// Pack items at the end of the main axis.
    End,
    /// Distribute remaining space evenly between adjacent items.
    SpaceBetween,
    /// Distribute remaining space around each item (half-space on outer edges).
    SpaceAround,
    /// Distribute remaining space equally between all items and outer edges.
    SpaceEvenly,
}

/// Track sizing rule for [`GridLayout`] columns and rows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Track {
    /// Fixed extent in logical pixels.
    Px(LogicalPx),
    /// Percentage of the container's inner axis extent.
    Percent(Percent),
    /// Proportional share (`fr`) of remaining free space after fixed/auto tracks.
    Fraction(f32),
    /// Sized to the largest intrinsic child in the track.
    Auto,
}

/// Configuration for [`Layout::Grid`], boxed inside [`Layout`] so non-grid containers stay tiny.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GridLayout {
    pub columns: Vec<Track>,
    pub rows: Vec<Track>,
    pub column_gap: LogicalPx,
    pub row_gap: LogicalPx,
    pub align: Align,
    pub justify: Justify,
}

/// Child layout strategy owned by a container element.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Layout {
    /// Overlay/stack children at the container's inner origin (default).
    #[default]
    Stack,
    /// Single-line or wrapping horizontal/vertical flex flow.
    Flex {
        axis: Axis,
        gap: LogicalPx,
        run_gap: LogicalPx,
        align: Align,
        justify: Justify,
        align_content: Justify,
        wrap: bool,
    },
    /// Two-dimensional track-based grid layout.
    Grid(Box<GridLayout>),
}

impl Layout {
    #[inline]
    #[must_use]
    pub const fn row() -> Self {
        Self::Flex {
            axis: Axis::Horizontal,
            gap: LogicalPx::ZERO,
            run_gap: LogicalPx::ZERO,
            align: Align::Start,
            justify: Justify::Start,
            align_content: Justify::Start,
            wrap: false,
        }
    }

    #[inline]
    #[must_use]
    pub const fn column() -> Self {
        Self::Flex {
            axis: Axis::Vertical,
            gap: LogicalPx::ZERO,
            run_gap: LogicalPx::ZERO,
            align: Align::Start,
            justify: Justify::Start,
            align_content: Justify::Start,
            wrap: false,
        }
    }

    #[inline]
    #[must_use]
    pub const fn wrap(axis: Axis) -> Self {
        Self::Flex {
            axis,
            gap: LogicalPx::ZERO,
            run_gap: LogicalPx::ZERO,
            align: Align::Start,
            justify: Justify::Start,
            align_content: Justify::Start,
            wrap: true,
        }
    }

    #[inline]
    #[must_use]
    pub fn grid(columns: impl IntoIterator<Item = Track>) -> Self {
        Self::Grid(Box::new(GridLayout {
            columns: columns.into_iter().collect(),
            rows: Vec::new(),
            column_gap: LogicalPx::ZERO,
            row_gap: LogicalPx::ZERO,
            align: Align::Start,
            justify: Justify::Start,
        }))
    }
}
