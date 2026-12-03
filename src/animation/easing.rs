//! Pure-mechanism easing curves mapping normalized progress `t in [0.0, 1.0]` to eased progress.

/// Pure-mechanism easing curves mapping normalized progress `t in [0.0, 1.0]` to eased progress.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Easing {
    #[default]
    Linear,
    QuadIn,
    QuadOut,
    QuadInOut,
    CubicIn,
    CubicOut,
    CubicInOut,
    QuartOut,
    ExpoOut,
    BackOut,
    /// CSS-compatible cubic Bézier curve `(x1, y1, x2, y2)` with `x1, x2 in [0.0, 1.0]`.
    CubicBezier(f32, f32, f32, f32),
}

impl Easing {
    /// Evaluates this easing curve at normalized time `t` (clamped to `0.0..=1.0`).
    #[must_use]
    pub fn sample(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        match self {
            Self::Linear => t,
            Self::QuadIn => t * t,
            Self::QuadOut => 1.0 - (1.0 - t) * (1.0 - t),
            Self::QuadInOut => {
                if t < 0.5 {
                    2.0 * t * t
                } else {
                    let u = -2.0 * t + 2.0;
                    1.0 - (u * u) * 0.5
                }
            }
            Self::CubicIn => t * t * t,
            Self::CubicOut => {
                let u = 1.0 - t;
                1.0 - u * u * u
            }
            Self::CubicInOut => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    let u = -2.0 * t + 2.0;
                    1.0 - (u * u * u) * 0.5
                }
            }
            Self::QuartOut => {
                let u = 1.0 - t;
                1.0 - u * u * u * u
            }
            Self::ExpoOut => 1.0 - 2.0f32.powf(-10.0 * t),
            Self::BackOut => {
                const C1: f32 = 1.701_58;
                const C3: f32 = C1 + 1.0;
                let u = t - 1.0;
                1.0 + C3 * u * u * u + C1 * u * u
            }
            Self::CubicBezier(x1, y1, x2, y2) => {
                sample_cubic_bezier(x1.clamp(0.0, 1.0), y1, x2.clamp(0.0, 1.0), y2, t)
            }
        }
    }
}

fn bezier_coord(p1: f32, p2: f32, u: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
}

fn bezier_deriv(p1: f32, p2: f32, u: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * p1 + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (1.0 - p2)
}

fn sample_cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, target_x: f32) -> f32 {
    // Solve B_x(u) = target_x via Newton-Raphson with safe bisection fallback.
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    let mut u = target_x;
    for _ in 0..8 {
        let x = bezier_coord(x1, x2, u);
        let err = x - target_x;
        if err.abs() < 1e-5 {
            break;
        }
        if err < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let d = bezier_deriv(x1, x2, u);
        if d.abs() > 1e-6 {
            let next = u - err / d;
            u = if next > lo && next < hi {
                next
            } else {
                0.5 * (lo + hi)
            };
        } else {
            u = 0.5 * (lo + hi);
        }
    }
    bezier_coord(y1, y2, u)
}
