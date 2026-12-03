//! Unified [`Container<M>`] element combining box styling (`fill`, `border`, `corner_radius`,
//! `shadow`, `clip`) and layout strategies (`Stack`, `Flex`/`Wrap`, `Grid`) in a single node.

use crate::animation::TransitionSpec;
use crate::arena::{FrameSharedFn, FrameVec};
use crate::geometry::{Align, Axis, Edges, Justify, Layout, LogicalPx, Track};
use crate::input::{CommonProps, ElementProps, SealedElement};
use crate::render::elements::Element;
use crate::render::style::{Border, BorderSides, BoxShadow, BoxStyle, Color, CornerRadius, Fill};

/// Unified box and layout container element (`Stack`, `Row`/`Column`/`Wrap` flex, and `Grid`)
/// with optional background fill, per-side borders, corner radius, drop shadows, and child
/// clipping in a single retained node.
#[must_use]
#[derive(Clone)]
pub struct Container<M = ()> {
    pub(crate) common: CommonProps<M>,
    pub(crate) layout: Layout,
    pub(crate) padding: Edges,
    pub(crate) style: BoxStyle,
    pub(crate) focus_trap: bool,
    pub(crate) children: FrameVec<Element<M>>,
}

impl<M: 'static> Default for Container<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: 'static> Container<M> {
    /// Creates an empty box container with [`Layout::Stack`].
    pub fn new() -> Self {
        Self {
            common: CommonProps::default(),
            layout: Layout::Stack,
            padding: Edges::ZERO,
            style: BoxStyle::default(),
            focus_trap: false,
            children: FrameVec::new(),
        }
    }

    /// Creates a stack/overlay container ([`Layout::Stack`]).
    pub fn stack() -> Self {
        Self::new()
    }

    /// Creates a horizontal flex row container.
    pub fn row() -> Self {
        Self {
            layout: Layout::row(),
            ..Self::new()
        }
    }

    /// Creates a vertical flex column container.
    pub fn column() -> Self {
        Self {
            layout: Layout::column(),
            ..Self::new()
        }
    }

    /// Creates a wrapping flex container along `axis`.
    pub fn wrap(axis: Axis) -> Self {
        Self {
            layout: Layout::wrap(axis),
            ..Self::new()
        }
    }

    /// Creates a track-based grid container with explicit `columns`.
    pub fn grid(columns: impl IntoIterator<Item = Track>) -> Self {
        Self {
            layout: Layout::grid(columns),
            ..Self::new()
        }
    }

    /// Replaces the container's [`Layout`] strategy.
    pub fn layout(mut self, layout: Layout) -> Self {
        self.layout = layout;
        self
    }

    /// Replaces the container's [`BoxStyle`].
    pub fn style(mut self, style: BoxStyle) -> Self {
        self.style = style;
        self
    }

    /// Sets inner padding between this container's border box and its children.
    pub fn padding(mut self, padding: impl Into<Edges>) -> Self {
        self.padding = padding.into();
        self
    }

    /// Sets spacing between adjacent children (main-axis gap for flex, both column & row gap for grid).
    pub fn gap(mut self, gap: LogicalPx) -> Self {
        match &mut self.layout {
            Layout::Flex { gap: g, .. } => *g = gap,
            Layout::Grid(grid) => {
                grid.column_gap = gap;
                grid.row_gap = gap;
            }
            Layout::Stack => {}
        }
        self
    }

    /// Sets cross-axis gap between wrapped lines (flex wrap) or grid rows.
    pub fn run_gap(mut self, gap: LogicalPx) -> Self {
        match &mut self.layout {
            Layout::Flex { run_gap, .. } => *run_gap = gap,
            Layout::Grid(grid) => grid.row_gap = gap,
            Layout::Stack => {}
        }
        self
    }

    /// Sets horizontal column gap on a grid container.
    pub fn column_gap(mut self, gap: LogicalPx) -> Self {
        if let Layout::Grid(grid) = &mut self.layout {
            grid.column_gap = gap;
        }
        self
    }

    /// Sets vertical row gap on a grid container.
    pub fn row_gap(mut self, gap: LogicalPx) -> Self {
        if let Layout::Grid(grid) = &mut self.layout {
            grid.row_gap = gap;
        }
        self
    }

    /// Sets explicit row tracks on a grid container (additional rows auto-size implicitly).
    pub fn rows(mut self, rows: impl IntoIterator<Item = Track>) -> Self {
        if let Layout::Grid(grid) = &mut self.layout {
            grid.rows = rows.into_iter().collect();
        }
        self
    }

    /// Sets cross-axis alignment inside flex or grid containers.
    pub fn align(mut self, align: Align) -> Self {
        match &mut self.layout {
            Layout::Flex { align: a, .. } => *a = align,
            Layout::Grid(grid) => grid.align = align,
            Layout::Stack => {}
        }
        self
    }

    /// Sets main-axis distribution inside flex or grid containers.
    pub fn justify(mut self, justify: Justify) -> Self {
        match &mut self.layout {
            Layout::Flex { justify: j, .. } => *j = justify,
            Layout::Grid(grid) => grid.justify = justify,
            Layout::Stack => {}
        }
        self
    }

    /// Sets cross-axis distribution of wrapped lines inside a wrapping flex container.
    ///
    /// Defaults to [`Justify::Start`]. Has no effect on non-wrapping flex, stack, or grid layouts.
    pub fn align_content(mut self, align_content: Justify) -> Self {
        if let Layout::Flex {
            align_content: ac, ..
        } = &mut self.layout
        {
            *ac = align_content;
        }
        self
    }

    /// Sets the fill brush (`Color`, `LinearGradient`, `RadialGradient`, or `Fill`).
    pub fn fill(mut self, fill: impl Into<Fill>) -> Self {
        self.style.fill = fill.into();
        self
    }

    /// Sets per-corner border radii (used for both painted box corners and `.clip(true)` masks).
    pub fn corner_radius(mut self, radius: impl Into<CornerRadius>) -> Self {
        self.style.corner_radius = radius.into();
        self
    }

    /// Sets a uniform border around all four sides.
    pub fn border(mut self, width: LogicalPx, color: Color) -> Self {
        self.style.border = BorderSides::all(Border::new(width, color));
        self
    }

    /// Sets explicit per-side borders.
    pub fn border_sides(mut self, sides: BorderSides) -> Self {
        self.style.border = sides;
        self
    }

    /// Appends a drop shadow beneath this container (supports multiple layered shadows).
    pub fn shadow(mut self, shadow: BoxShadow) -> Self {
        self.style.shadows.push(shadow);
        self
    }

    /// Clips descendants to this container's bounds (respecting `.corner_radius(...)`) and
    /// establishes a clipping stacking context.
    pub fn clip(mut self, clip: bool) -> Self {
        self.style.clip = clip;
        self
    }

    /// Marks this container as a keyboard focus scope (trapping `Tab` navigation when `trap == true`).
    pub fn focus_scope(mut self, trap: bool) -> Self {
        self.focus_trap = trap;
        self
    }

    /// Opt-in retained fill transition (Oklab color interpolation; matching-stop gradients).
    pub fn transition_fill(mut self, spec: TransitionSpec) -> Self {
        self.common.cold_mut().transitions.fill = Some(spec);
        self
    }

    /// Opt-in retained corner-radius transition.
    pub fn transition_corner_radius(mut self, spec: TransitionSpec) -> Self {
        self.common.cold_mut().transitions.corner_radius = Some(spec);
        self
    }

    /// Opt-in retained border color/width transition.
    pub fn transition_border(mut self, spec: TransitionSpec) -> Self {
        self.common.cold_mut().transitions.border = Some(spec);
        self
    }

    /// Opt-in retained drop-shadow transition.
    pub fn transition_shadow(mut self, spec: TransitionSpec) -> Self {
        self.common.cold_mut().transitions.shadow = Some(spec);
        self
    }

    /// Appends a single child element.
    pub fn child(mut self, child: impl Into<Element<M>>) -> Self {
        self.children.push(child.into());
        self
    }

    /// Appends an iterator of child elements.
    pub fn children<I, E>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = E>,
        E: Into<Element<M>>,
    {
        for child in children {
            self.children.push(child.into());
        }
        self
    }

    pub fn map<N: 'static, F>(self, f: F) -> Container<N>
    where
        F: Fn(M) -> N + 'static,
    {
        let mapper = FrameSharedFn::new(f);
        self.map_with(&mapper)
    }

    pub(crate) fn map_with<N: 'static>(self, mapper: &FrameSharedFn<M, N>) -> Container<N> {
        let mut mapped_children = FrameVec::with_capacity(self.children.len());
        for child in self.children {
            mapped_children.push(child.map_with(mapper));
        }
        Container {
            common: self.common.map_with(mapper),
            layout: self.layout,
            padding: self.padding,
            style: self.style,
            focus_trap: self.focus_trap,
            children: mapped_children,
        }
    }
}

impl<M> SealedElement<M> for Container<M> {
    #[inline]
    fn common_props_mut(&mut self) -> &mut CommonProps<M> {
        &mut self.common
    }
}

impl<M: 'static> ElementProps<M> for Container<M> {}

/// Convenience shorthand for [`Container::row()`].
#[inline]
pub fn row<M: 'static>() -> Container<M> {
    Container::row()
}

/// Convenience shorthand for [`Container::column()`].
#[inline]
pub fn column<M: 'static>() -> Container<M> {
    Container::column()
}

/// Convenience shorthand for [`Container::stack()`].
#[inline]
pub fn stack<M: 'static>() -> Container<M> {
    Container::stack()
}
