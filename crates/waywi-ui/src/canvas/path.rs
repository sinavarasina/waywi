use waywi_core::geometry::LogicalPx;

/// Vector path command recorded by [`PathBuilder`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathOp {
    MoveTo(f32, f32),
    LineTo(f32, f32),
    QuadTo(f32, f32, f32, f32),
    CubicTo(f32, f32, f32, f32, f32, f32),
    Close,
}

/// Backend-agnostic 2D path builder for [`Painter`](super::Painter).
#[derive(Debug, Clone, Default)]
pub struct PathBuilder {
    ops: Vec<PathOp>,
}

impl PathBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the recorded vector path operations.
    #[inline]
    #[must_use]
    pub fn ops(&self) -> &[PathOp] {
        &self.ops
    }

    pub fn move_to(&mut self, x: LogicalPx, y: LogicalPx) -> &mut Self {
        self.ops.push(PathOp::MoveTo(x.0, y.0));
        self
    }

    pub fn line_to(&mut self, x: LogicalPx, y: LogicalPx) -> &mut Self {
        self.ops.push(PathOp::LineTo(x.0, y.0));
        self
    }

    pub fn quad_to(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        x: LogicalPx,
        y: LogicalPx,
    ) -> &mut Self {
        self.ops.push(PathOp::QuadTo(cx.0, cy.0, x.0, y.0));
        self
    }

    pub fn cubic_to(
        &mut self,
        cx1: LogicalPx,
        cy1: LogicalPx,
        cx2: LogicalPx,
        cy2: LogicalPx,
        x: LogicalPx,
        y: LogicalPx,
    ) -> &mut Self {
        self.ops
            .push(PathOp::CubicTo(cx1.0, cy1.0, cx2.0, cy2.0, x.0, y.0));
        self
    }

    /// Appends a circular arc centered at `(cx, cy)` with `radius`, starting at `start_rad` and
    /// sweeping `sweep_rad` radians (positive = clockwise in Y-down screen coordinates).
    ///
    /// Decomposed into exact cubic Bezier segments (`<= PI / 2` per segment) so both software and
    /// GPU backends render identical geometry.
    pub fn arc(
        &mut self,
        cx: LogicalPx,
        cy: LogicalPx,
        radius: LogicalPx,
        start_rad: f32,
        sweep_rad: f32,
    ) -> &mut Self {
        let r = radius.0;
        if r <= 0.0 || !r.is_finite() || !start_rad.is_finite() || !sweep_rad.is_finite() {
            return self;
        }
        let clamped_sweep = sweep_rad.clamp(-std::f32::consts::TAU, std::f32::consts::TAU);
        if clamped_sweep.abs() < 1e-6 {
            return self;
        }
        let segments = ((clamped_sweep.abs() / std::f32::consts::FRAC_PI_2).ceil() as usize).max(1);
        let seg_angle = clamped_sweep / segments as f32;
        let k = (4.0 / 3.0) * (seg_angle * 0.25).tan();

        let sx = cx.0 + r * start_rad.cos();
        let sy = cy.0 + r * start_rad.sin();
        if self.ops.is_empty() || matches!(self.ops.last(), Some(PathOp::Close)) {
            self.ops.push(PathOp::MoveTo(sx, sy));
        } else {
            self.ops.push(PathOp::LineTo(sx, sy));
        }

        let mut theta = start_rad;
        for _ in 0..segments {
            let next_theta = theta + seg_angle;
            let (sin0, cos0) = theta.sin_cos();
            let (sin1, cos1) = next_theta.sin_cos();

            let x0 = cx.0 + r * cos0;
            let y0 = cy.0 + r * sin0;
            let x1 = cx.0 + r * cos1;
            let y1 = cy.0 + r * sin1;

            let c1x = x0 - k * r * sin0;
            let c1y = y0 + k * r * cos0;
            let c2x = x1 + k * r * sin1;
            let c2y = y1 - k * r * cos1;

            self.ops.push(PathOp::CubicTo(c1x, c1y, c2x, c2y, x1, y1));
            theta = next_theta;
        }
        self
    }

    pub fn close(&mut self) -> &mut Self {
        self.ops.push(PathOp::Close);
        self
    }
}
