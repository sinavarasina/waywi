use crate::geometry::{Bounds, LogicalPx};

/// RGBA color in sRGB 8-bit channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
    pub const BLACK: Self = Self::rgba(0, 0, 0, 255);
    pub const WHITE: Self = Self::rgba(255, 255, 255, 255);
    pub const GRAY: Self = Self::rgba(128, 128, 128, 255);
    pub const RED: Self = Self::rgba(255, 0, 0, 255);
    pub const GREEN: Self = Self::rgba(0, 255, 0, 255);
    pub const BLUE: Self = Self::rgba(0, 0, 255, 255);

    #[inline]
    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    #[inline]
    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[inline]
    #[must_use]
    pub fn rgba_f32(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self {
            r: (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            g: (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            b: (b.clamp(0.0, 1.0) * 255.0).round() as u8,
            a: (a.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }

    /// Parses a `0xRRGGBBAA` packed integer color.
    #[inline]
    #[must_use]
    pub const fn from_hex_rgba(hex: u32) -> Self {
        Self {
            r: ((hex >> 24) & 0xff) as u8,
            g: ((hex >> 16) & 0xff) as u8,
            b: ((hex >> 8) & 0xff) as u8,
            a: (hex & 0xff) as u8,
        }
    }

    /// Parses a `0xRRGGBB` packed integer color with full alpha.
    #[inline]
    #[must_use]
    pub const fn from_hex_rgb(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as u8,
            g: ((hex >> 8) & 0xff) as u8,
            b: (hex & 0xff) as u8,
            a: 255,
        }
    }

    #[inline]
    #[must_use]
    pub fn with_opacity(self, opacity: f32) -> Self {
        let a = (f32::from(self.a) * opacity.clamp(0.0, 1.0)).round() as u8;
        Self { a, ..self }
    }

    /// Returns premultiplied `[R, G, B, A]` bytes.
    #[inline]
    #[must_use]
    pub fn to_premultiplied_rgba(self) -> [u8; 4] {
        if self.a == 255 {
            [self.r, self.g, self.b, 255]
        } else if self.a == 0 {
            [0, 0, 0, 0]
        } else {
            let a = u16::from(self.a);
            [
                ((u16::from(self.r) * a + 127) / 255) as u8,
                ((u16::from(self.g) * a + 127) / 255) as u8,
                ((u16::from(self.b) * a + 127) / 255) as u8,
                self.a,
            ]
        }
    }

    /// Returns premultiplied little-endian `wl_shm::Format::Argb8888` (`[B, G, R, A]`) bytes.
    #[inline]
    #[must_use]
    pub fn to_premultiplied_bgra(self) -> [u8; 4] {
        let [r, g, b, a] = self.to_premultiplied_rgba();
        [b, g, r, a]
    }

    /// Converts this sRGB color into perceptually uniform [`Oklab`] coordinates using a 256-entry
    /// sRGB-to-linear lookup table.
    #[inline]
    #[must_use]
    #[allow(clippy::excessive_precision)]
    pub fn to_oklab(self) -> Oklab {
        let r = SRGB_TO_LINEAR[usize::from(self.r)];
        let g = SRGB_TO_LINEAR[usize::from(self.g)];
        let b = SRGB_TO_LINEAR[usize::from(self.b)];

        let l = (0.412_221_47 * r + 0.536_332_54 * g + 0.051_445_99 * b).cbrt();
        let m = (0.211_903_50 * r + 0.680_699_55 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_84 * g + 0.629_978_70 * b).cbrt();

        Oklab {
            l: 0.210_454_26 * l + 0.793_617_79 * m - 0.004_072_05 * s,
            a: 1.977_998_50 * l - 2.428_592_21 * m + 0.450_593_71 * s,
            b: 0.025_904_04 * l + 0.782_771_77 * m - 0.808_675_77 * s,
        }
    }

    /// Converts [`Oklab`] coordinates and an 8-bit `alpha` channel back into an sRGB [`Color`].
    #[inline]
    #[must_use]
    #[allow(clippy::excessive_precision)]
    pub fn from_oklab(lab: Oklab, alpha: u8) -> Self {
        let l_ = lab.l + 0.396_337_78 * lab.a + 0.215_803_76 * lab.b;
        let m_ = lab.l - 0.105_561_35 * lab.a - 0.063_854_17 * lab.b;
        let s_ = lab.l - 0.089_484_18 * lab.a - 1.291_485_55 * lab.b;

        let l = l_ * l_ * l_;
        let m = m_ * m_ * m_;
        let s = s_ * s_ * s_;

        let r = 4.076_741_66 * l - 3.307_711_59 * m + 0.230_969_93 * s;
        let g = -1.268_438_00 * l + 2.609_757_40 * m - 0.341_319_40 * s;
        let b = -0.004_196_09 * l - 0.703_418_61 * m + 1.707_614_70 * s;

        Self::rgba(
            linear_to_srgb_u8(r),
            linear_to_srgb_u8(g),
            linear_to_srgb_u8(b),
            alpha,
        )
    }

    /// Interpolates between `self` and `other` in perceptually uniform [`Oklab`] space with
    /// premultiplied-alpha weighting (avoiding dark fringes when fading to/from transparent).
    ///
    /// Note: GPU and software gradient shaders still interpolate gradient stops in sRGB; Oklab
    /// applies to [`Color`] transitions and `Lerp` interpolation.
    #[inline]
    #[must_use]
    pub fn lerp_oklab(self, other: Self, t: f32) -> Self {
        if self == other || t <= 0.0 || !t.is_finite() {
            return self;
        }
        if t >= 1.0 {
            return other;
        }
        let a0 = f32::from(self.a) / 255.0;
        let a1 = f32::from(other.a) / 255.0;
        let a_out = a0 + (a1 - a0) * t;
        if a_out <= 1e-6 {
            return Self::TRANSPARENT;
        }
        let alpha_u8 = (a_out * 255.0).round().clamp(0.0, 255.0) as u8;
        // Fast path when fading to/from fully transparent: keep chromaticity constant, avoid
        // Oklab math and prevent dark fringes.
        if self.a == 0 {
            return Self::rgba(other.r, other.g, other.b, alpha_u8);
        }
        if other.a == 0 {
            return Self::rgba(self.r, self.g, self.b, alpha_u8);
        }
        let lab0 = self.to_oklab();
        let lab1 = other.to_oklab();
        let inv_a = 1.0 / a_out;
        let w0 = a0 * (1.0 - t);
        let w1 = a1 * t;
        let mixed = Oklab {
            l: (lab0.l * w0 + lab1.l * w1) * inv_a,
            a: (lab0.a * w0 + lab1.a * w1) * inv_a,
            b: (lab0.b * w0 + lab1.b * w1) * inv_a,
        };
        Self::from_oklab(mixed, alpha_u8)
    }

    /// Linearly interpolates RGBA channels directly in sRGB 8-bit space (legacy escape hatch).
    #[inline]
    #[must_use]
    pub fn lerp_srgb(self, other: Self, t: f32) -> Self {
        if self == other || t <= 0.0 || !t.is_finite() {
            return self;
        }
        if t >= 1.0 {
            return other;
        }
        let ch = |a: u8, b: u8| {
            let af = f32::from(a);
            let bf = f32::from(b);
            (af + (bf - af) * t).round().clamp(0.0, 255.0) as u8
        };
        Self::rgba(
            ch(self.r, other.r),
            ch(self.g, other.g),
            ch(self.b, other.b),
            ch(self.a, other.a),
        )
    }
}

/// Perceptually uniform Oklab color coordinates (`l` lightness in `0.0..=1.0`, `a` green–red,
/// `b` blue–yellow).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Oklab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

#[inline]
fn linear_to_srgb_u8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

#[rustfmt::skip]
#[allow(clippy::excessive_precision)]
const SRGB_TO_LINEAR: [f32; 256] = [
    0.00000000, 0.00030353, 0.00060705, 0.00091058, 0.00121411, 0.00151763, 0.00182116, 0.00212469,
    0.00242822, 0.00273174, 0.00303527, 0.00334654, 0.00367651, 0.00402472, 0.00439144, 0.00477695,
    0.00518152, 0.00560539, 0.00604883, 0.00651209, 0.00699541, 0.00749903, 0.00802319, 0.00856813,
    0.00913406, 0.00972122, 0.01032982, 0.01096009, 0.01161225, 0.01228649, 0.01298303, 0.01370208,
    0.01444384, 0.01520851, 0.01599629, 0.01680738, 0.01764195, 0.01850022, 0.01938236, 0.02028856,
    0.02121901, 0.02217388, 0.02315337, 0.02415763, 0.02518686, 0.02624122, 0.02732089, 0.02842604,
    0.02955683, 0.03071344, 0.03189603, 0.03310477, 0.03433981, 0.03560131, 0.03688945, 0.03820437,
    0.03954624, 0.04091520, 0.04231141, 0.04373503, 0.04518620, 0.04666509, 0.04817182, 0.04970657,
    0.05126946, 0.05286065, 0.05448028, 0.05612849, 0.05780543, 0.05951124, 0.06124605, 0.06301002,
    0.06480327, 0.06662594, 0.06847817, 0.07036010, 0.07227185, 0.07421357, 0.07618538, 0.07818742,
    0.08021982, 0.08228271, 0.08437621, 0.08650046, 0.08865559, 0.09084171, 0.09305896, 0.09530747,
    0.09758735, 0.09989873, 0.10224173, 0.10461648, 0.10702310, 0.10946171, 0.11193243, 0.11443537,
    0.11697067, 0.11953843, 0.12213877, 0.12477182, 0.12743768, 0.13013648, 0.13286832, 0.13563333,
    0.13843162, 0.14126329, 0.14412847, 0.14702727, 0.14995979, 0.15292615, 0.15592646, 0.15896084,
    0.16202938, 0.16513219, 0.16826940, 0.17144110, 0.17464740, 0.17788842, 0.18116424, 0.18447499,
    0.18782077, 0.19120168, 0.19461783, 0.19806932, 0.20155625, 0.20507874, 0.20863687, 0.21223076,
    0.21586050, 0.21952620, 0.22322796, 0.22696587, 0.23074005, 0.23455058, 0.23839757, 0.24228112,
    0.24620133, 0.25015828, 0.25415209, 0.25818285, 0.26225066, 0.26635560, 0.27049779, 0.27467731,
    0.27889426, 0.28314874, 0.28744084, 0.29177065, 0.29613827, 0.30054379, 0.30498731, 0.30946892,
    0.31398871, 0.31854678, 0.32314321, 0.32777810, 0.33245154, 0.33716362, 0.34191442, 0.34670406,
    0.35153260, 0.35640014, 0.36130678, 0.36625260, 0.37123768, 0.37626212, 0.38132601, 0.38642943,
    0.39157248, 0.39675523, 0.40197778, 0.40724021, 0.41254261, 0.41788507, 0.42326767, 0.42869050,
    0.43415364, 0.43965717, 0.44520119, 0.45078578, 0.45641102, 0.46207700, 0.46778380, 0.47353150,
    0.47932018, 0.48514994, 0.49102085, 0.49693300, 0.50288646, 0.50888132, 0.51491767, 0.52099557,
    0.52711513, 0.53327640, 0.53947949, 0.54572446, 0.55201140, 0.55834039, 0.56471151, 0.57112483,
    0.57758044, 0.58407842, 0.59061884, 0.59720179, 0.60382734, 0.61049557, 0.61720656, 0.62396039,
    0.63075714, 0.63759687, 0.64447968, 0.65140564, 0.65837482, 0.66538730, 0.67244316, 0.67954247,
    0.68668531, 0.69387176, 0.70110189, 0.70837578, 0.71569350, 0.72305513, 0.73046074, 0.73791041,
    0.74540421, 0.75294222, 0.76052450, 0.76815115, 0.77582222, 0.78353779, 0.79129794, 0.79910274,
    0.80695226, 0.81484657, 0.82278575, 0.83076988, 0.83879901, 0.84687323, 0.85499261, 0.86315721,
    0.87136712, 0.87962240, 0.88792312, 0.89626935, 0.90466117, 0.91309865, 0.92158186, 0.93011086,
    0.93868573, 0.94730654, 0.95597335, 0.96468625, 0.97344529, 0.98225055, 0.99110210, 1.00000000,
];

/// Per-corner radii for rectangles and clip masks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadius {
    pub top_left: LogicalPx,
    pub top_right: LogicalPx,
    pub bottom_right: LogicalPx,
    pub bottom_left: LogicalPx,
}

impl CornerRadius {
    pub const ZERO: Self = Self::all(LogicalPx::ZERO);

    #[inline]
    #[must_use]
    pub const fn all(radius: LogicalPx) -> Self {
        Self {
            top_left: radius,
            top_right: radius,
            bottom_right: radius,
            bottom_left: radius,
        }
    }

    #[inline]
    #[must_use]
    pub const fn new(
        top_left: LogicalPx,
        top_right: LogicalPx,
        bottom_right: LogicalPx,
        bottom_left: LogicalPx,
    ) -> Self {
        Self {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        }
    }

    #[inline]
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.top_left.0 <= 0.0
            && self.top_right.0 <= 0.0
            && self.bottom_right.0 <= 0.0
            && self.bottom_left.0 <= 0.0
    }

    /// Returns `[top_left, top_right, bottom_right, bottom_left]` scaled by `scale` and clamped to
    /// half the minimum logical box dimension (in scaled units).
    #[cfg(any(feature = "renderer-software", feature = "renderer-gpu"))]
    #[inline]
    #[must_use]
    pub(crate) fn clamped(
        self,
        logical_size: crate::geometry::LogicalSize,
        scale: f32,
    ) -> [f32; 4] {
        let max_r = (logical_size.width.0.min(logical_size.height.0) * scale * 0.5).max(0.0);
        [
            (self.top_left.0 * scale).clamp(0.0, max_r),
            (self.top_right.0 * scale).clamp(0.0, max_r),
            (self.bottom_right.0 * scale).clamp(0.0, max_r),
            (self.bottom_left.0 * scale).clamp(0.0, max_r),
        ]
    }
}

impl From<LogicalPx> for CornerRadius {
    #[inline]
    fn from(value: LogicalPx) -> Self {
        Self::all(value)
    }
}

/// Border stroke style for [`Container`](super::Container) edges.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: LogicalPx,
    pub color: Color,
}

impl Border {
    pub const NONE: Self = Self {
        width: LogicalPx::ZERO,
        color: Color::TRANSPARENT,
    };

    #[inline]
    #[must_use]
    pub const fn new(width: LogicalPx, color: Color) -> Self {
        Self { width, color }
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.width.0 > 0.0 && self.color.a > 0
    }
}

impl Default for Border {
    fn default() -> Self {
        Self::NONE
    }
}

/// Per-side borders for a [`BoxStyle`] (zero heap allocations for none or uniform borders).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BorderSides {
    #[default]
    None,
    /// Identical border around all four sides (inline, zero heap allocation).
    Uniform(Border),
    /// Explicit `[top, right, bottom, left]` borders (boxed only when sides differ).
    PerSide(Box<[Border; 4]>),
}

impl BorderSides {
    pub const NONE: Self = Self::None;

    #[inline]
    #[must_use]
    pub fn all(border: Border) -> Self {
        if border.is_visible() {
            Self::Uniform(border)
        } else {
            Self::None
        }
    }

    #[must_use]
    pub fn per_side(top: Border, right: Border, bottom: Border, left: Border) -> Self {
        if top == right && top == bottom && top == left {
            return Self::all(top);
        }
        Self::PerSide(Box::new([top, right, bottom, left]))
    }

    #[inline]
    #[must_use]
    pub fn sides(&self) -> [Border; 4] {
        match self {
            Self::None => [Border::NONE; 4],
            Self::Uniform(b) => [*b; 4],
            Self::PerSide(s) => **s,
        }
    }

    #[inline]
    #[must_use]
    pub fn top(&self) -> Border {
        self.sides()[0]
    }

    #[inline]
    #[must_use]
    pub fn right(&self) -> Border {
        self.sides()[1]
    }

    #[inline]
    #[must_use]
    pub fn bottom(&self) -> Border {
        self.sides()[2]
    }

    #[inline]
    #[must_use]
    pub fn left(&self) -> Border {
        self.sides()[3]
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        match self {
            Self::None => false,
            Self::Uniform(b) => b.is_visible(),
            Self::PerSide(s) => s.iter().any(Border::is_visible),
        }
    }

    /// Returns `Some(border)` when all four sides share the same visible [`Border`].
    #[inline]
    #[must_use]
    pub fn uniform(&self) -> Option<Border> {
        match self {
            Self::Uniform(b) if b.is_visible() => Some(*b),
            Self::PerSide(s)
                if s[0] == s[1] && s[0] == s[2] && s[0] == s[3] && s[0].is_visible() =>
            {
                Some(s[0])
            }
            _ => None,
        }
    }
}

impl From<Border> for BorderSides {
    #[inline]
    fn from(border: Border) -> Self {
        Self::all(border)
    }
}

pub use crate::geometry::{Align, Justify};

/// Color stop along a [`LinearGradient`] or [`RadialGradient`] (`offset` in `0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    pub offset: f32,
    pub color: Color,
}

impl GradientStop {
    #[inline]
    #[must_use]
    pub fn new(offset: f32, color: Color) -> Self {
        Self {
            offset: offset.clamp(0.0, 1.0),
            color,
        }
    }
}

/// Normalized 2D coordinate in `[0.0, 1.0]` space relative to target element bounds
/// (`(0.0, 0.0)` = top-left, `(1.0, 1.0)` = bottom-right).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NormalizedPoint {
    pub x: f32,
    pub y: f32,
}

impl NormalizedPoint {
    pub const TOP_LEFT: Self = Self { x: 0.0, y: 0.0 };
    pub const CENTER: Self = Self { x: 0.5, y: 0.5 };
    pub const BOTTOM_RIGHT: Self = Self { x: 1.0, y: 1.0 };

    #[inline]
    #[must_use]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl From<(f32, f32)> for NormalizedPoint {
    #[inline]
    fn from((x, y): (f32, f32)) -> Self {
        Self { x, y }
    }
}

/// Linear color gradient using normalized `[0.0, 1.0]` coordinates relative to the target bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct LinearGradient {
    /// Start point in normalized `[0.0, 1.0]` box coordinates (`(0, 0)` = top-left).
    pub start: NormalizedPoint,
    /// End point in normalized `[0.0, 1.0]` box coordinates (`(1, 1)` = bottom-right).
    pub end: NormalizedPoint,
    /// Pre-sorted color stops (`offset` in `0.0..=1.0`).
    pub stops: Vec<GradientStop>,
}

impl LinearGradient {
    /// Creates a linear gradient between normalized `start` and `end` coordinates.
    #[must_use]
    pub fn new(
        start: impl Into<NormalizedPoint>,
        end: impl Into<NormalizedPoint>,
        stops: impl IntoIterator<Item = GradientStop>,
    ) -> Self {
        let mut stops: Vec<GradientStop> = stops.into_iter().collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Self {
            start: start.into(),
            end: end.into(),
            stops,
        }
    }

    /// Creates a left-to-right linear gradient from `from` to `to`.
    #[must_use]
    pub fn horizontal(from: Color, to: Color) -> Self {
        Self::new(
            NormalizedPoint::new(0.0, 0.5),
            NormalizedPoint::new(1.0, 0.5),
            [GradientStop::new(0.0, from), GradientStop::new(1.0, to)],
        )
    }

    /// Creates a top-to-bottom linear gradient from `from` to `to`.
    #[must_use]
    pub fn vertical(from: Color, to: Color) -> Self {
        Self::new(
            NormalizedPoint::new(0.5, 0.0),
            NormalizedPoint::new(0.5, 1.0),
            [GradientStop::new(0.0, from), GradientStop::new(1.0, to)],
        )
    }

    /// Creates a linear gradient at `angle_deg` degrees (`0°` = left-to-right, `90°` = top-to-bottom).
    #[must_use]
    pub fn angle_deg(angle_deg: f32, stops: impl IntoIterator<Item = GradientStop>) -> Self {
        let rad = angle_deg.to_radians();
        let dx = rad.cos() * 0.5;
        let dy = rad.sin() * 0.5;
        Self::new(
            NormalizedPoint::new(0.5 - dx, 0.5 - dy),
            NormalizedPoint::new(0.5 + dx, 0.5 + dy),
            stops,
        )
    }

    #[must_use]
    pub fn is_visible(&self) -> bool {
        !self.stops.is_empty() && self.stops.iter().any(|s| s.color.a > 0)
    }
}

/// Radial color gradient using normalized `[0.0, 1.0]` center coordinates and radius relative to
/// the target box's longest edge.
#[derive(Debug, Clone, PartialEq)]
pub struct RadialGradient {
    /// Center point in normalized `[0.0, 1.0]` box coordinates (`(0.5, 0.5)` = center).
    pub center: NormalizedPoint,
    /// Radius normalized to `max(width, height)` (`0.5` reaches the edge of a square box).
    pub radius: f32,
    /// Pre-sorted color stops (`offset` in `0.0..=1.0`).
    pub stops: Vec<GradientStop>,
}

impl RadialGradient {
    /// Creates a radial gradient centered at `center` with normalized `radius`.
    #[must_use]
    pub fn new(
        center: impl Into<NormalizedPoint>,
        radius: f32,
        stops: impl IntoIterator<Item = GradientStop>,
    ) -> Self {
        let mut stops: Vec<GradientStop> = stops.into_iter().collect();
        stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
        Self {
            center: center.into(),
            radius: radius.max(0.001),
            stops,
        }
    }

    /// Creates a centered radial gradient from `inner` (`offset 0.0`) to `outer` (`offset 1.0`).
    #[must_use]
    pub fn centered(inner: Color, outer: Color) -> Self {
        Self::new(
            NormalizedPoint::CENTER,
            0.5,
            [GradientStop::new(0.0, inner), GradientStop::new(1.0, outer)],
        )
    }

    #[must_use]
    pub fn is_visible(&self) -> bool {
        !self.stops.is_empty() && self.stops.iter().any(|s| s.color.a > 0)
    }
}

/// Fill brush for [`Container`](super::Container) and [`Painter`](super::Painter) primitives.
#[derive(Debug, Clone, PartialEq)]
pub enum Fill {
    Solid(Color),
    Linear(LinearGradient),
    Radial(RadialGradient),
}

impl Default for Fill {
    fn default() -> Self {
        Self::Solid(Color::TRANSPARENT)
    }
}

impl Fill {
    /// Returns `true` when the fill has at least one non-transparent color/stop.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        match self {
            Self::Solid(c) => c.a > 0,
            Self::Linear(g) => g.is_visible(),
            Self::Radial(g) => g.is_visible(),
        }
    }
}

impl From<Color> for Fill {
    #[inline]
    fn from(color: Color) -> Self {
        Self::Solid(color)
    }
}

impl From<LinearGradient> for Fill {
    #[inline]
    fn from(gradient: LinearGradient) -> Self {
        Self::Linear(gradient)
    }
}

impl From<RadialGradient> for Fill {
    #[inline]
    fn from(gradient: RadialGradient) -> Self {
        Self::Radial(gradient)
    }
}

/// Drop shadow attached to a [`Container`](super::Container).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    pub offset_x: LogicalPx,
    pub offset_y: LogicalPx,
    pub blur_radius: LogicalPx,
    pub spread: LogicalPx,
    pub color: Color,
}

impl BoxShadow {
    /// Creates a drop shadow with `(offset_x, offset_y)`, `blur_radius`, and `color` (zero spread).
    #[inline]
    #[must_use]
    pub const fn new(
        offset_x: LogicalPx,
        offset_y: LogicalPx,
        blur_radius: LogicalPx,
        color: Color,
    ) -> Self {
        Self {
            offset_x,
            offset_y,
            blur_radius,
            spread: LogicalPx::ZERO,
            color,
        }
    }

    /// Sets the shadow spread expansion in logical pixels.
    #[inline]
    #[must_use]
    pub const fn spread(mut self, spread: LogicalPx) -> Self {
        self.spread = spread;
        self
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.color.a > 0
            && (self.blur_radius.0 > 0.0
                || self.spread.0 != 0.0
                || self.offset_x.0 != 0.0
                || self.offset_y.0 != 0.0)
    }

    /// Expands `bounds` to conservatively enclose the rendered shadow region (for dirty rects).
    #[must_use]
    pub fn expand_bounds(&self, bounds: Bounds) -> Bounds {
        let pad = self.blur_radius.0.max(0.0) + self.spread.0.max(0.0) + 1.0;
        let sx = bounds.x.0 + self.offset_x.0 - pad;
        let sy = bounds.y.0 + self.offset_y.0 - pad;
        let sx2 = bounds.x.0 + bounds.width.0 + self.offset_x.0 + pad;
        let sy2 = bounds.y.0 + bounds.height.0 + self.offset_y.0 + pad;
        let min_x = bounds.x.0.min(sx);
        let min_y = bounds.y.0.min(sy);
        let max_x = (bounds.x.0 + bounds.width.0).max(sx2);
        let max_y = (bounds.y.0 + bounds.height.0).max(sy2);
        Bounds::new(
            LogicalPx(min_x),
            LogicalPx(min_y),
            LogicalPx((max_x - min_x).max(0.0)),
            LogicalPx((max_y - min_y).max(0.0)),
        )
    }
}

/// Stack-friendly shadow list for [`BoxStyle`] (zero heap allocation for 0 or 1 shadow).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum BoxShadows {
    #[default]
    None,
    One(BoxShadow),
    Many(Vec<BoxShadow>),
}

impl BoxShadows {
    pub fn push(&mut self, shadow: BoxShadow) {
        match self {
            Self::None => *self = Self::One(shadow),
            Self::One(existing) => {
                let first = *existing;
                *self = Self::Many(vec![first, shadow]);
            }
            Self::Many(list) => list.push(shadow),
        }
    }

    #[inline]
    #[must_use]
    pub fn as_slice(&self) -> &[BoxShadow] {
        match self {
            Self::None => &[],
            Self::One(s) => std::slice::from_ref(s),
            Self::Many(v) => v.as_slice(),
        }
    }

    #[inline]
    #[must_use]
    pub fn is_visible(&self) -> bool {
        self.as_slice().iter().any(BoxShadow::is_visible)
    }

    #[must_use]
    pub fn expand_bounds(&self, mut bounds: Bounds) -> Bounds {
        for s in self.as_slice() {
            if s.is_visible() {
                bounds = bounds.union(s.expand_bounds(bounds));
            }
        }
        bounds
    }
}

/// Unified box paint style owned by [`Container`](super::Container) (fill, corner radius,
/// per-side borders, drop shadows, and child clipping).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BoxStyle {
    pub fill: Fill,
    pub corner_radius: CornerRadius,
    pub border: BorderSides,
    pub shadows: BoxShadows,
    pub clip: bool,
}

impl BoxStyle {
    /// Returns `true` when this box has any visible fill, border, or shadow to draw.
    #[inline]
    #[must_use]
    pub fn has_paint(&self) -> bool {
        self.fill.is_visible() || self.border.is_visible() || self.shadows.is_visible()
    }

    /// Expands `world_bounds` to enclose all visible drop shadows attached to this box.
    #[inline]
    #[must_use]
    pub fn dirty_bounds(&self, world_bounds: Bounds) -> Bounds {
        self.shadows.expand_bounds(world_bounds)
    }
}

/// Stroke line-ending style for [`Painter`](super::Painter) vector strokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineCap {
    #[default]
    Butt,
    Round,
    Square,
}

/// Stroke corner-join style for [`Painter`](super::Painter) vector strokes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LineJoin {
    #[default]
    Miter,
    Round,
    Bevel,
}

/// Repeating dash pattern for [`StrokeStyle`].
#[derive(Debug, Clone, PartialEq)]
pub struct Dash {
    /// Alternating on/off dash lengths in logical pixels.
    pub intervals: Vec<LogicalPx>,
    /// Starting phase offset into `intervals` in logical pixels.
    pub offset: LogicalPx,
}

impl Dash {
    /// Creates a dash pattern from alternating on/off logical pixel intervals.
    #[must_use]
    pub fn new(intervals: impl IntoIterator<Item = LogicalPx>) -> Self {
        Self {
            intervals: intervals.into_iter().collect(),
            offset: LogicalPx::ZERO,
        }
    }

    /// Sets the dash phase offset in logical pixels.
    #[must_use]
    pub fn offset(mut self, offset: LogicalPx) -> Self {
        self.offset = offset;
        self
    }
}

/// Full vector stroke configuration for [`Painter`](super::Painter) (`width`, `cap`, `join`,
/// `miter_limit`, and optional `dash` pattern).
#[derive(Debug, Clone, PartialEq)]
pub struct StrokeStyle {
    pub width: LogicalPx,
    pub cap: LineCap,
    pub join: LineJoin,
    pub miter_limit: f32,
    pub dash: Option<Dash>,
}

impl Default for StrokeStyle {
    fn default() -> Self {
        Self {
            width: LogicalPx(1.0),
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter_limit: 4.0,
            dash: None,
        }
    }
}

impl StrokeStyle {
    /// Creates a solid stroke style with the given `width` in logical pixels.
    #[must_use]
    pub fn new(width: LogicalPx) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn cap(mut self, cap: LineCap) -> Self {
        self.cap = cap;
        self
    }

    #[must_use]
    pub fn join(mut self, join: LineJoin) -> Self {
        self.join = join;
        self
    }

    #[must_use]
    pub fn miter_limit(mut self, limit: f32) -> Self {
        self.miter_limit = limit.max(1.0);
        self
    }

    #[must_use]
    pub fn dash(mut self, dash: Dash) -> Self {
        self.dash = Some(dash);
        self
    }
}

impl From<LogicalPx> for StrokeStyle {
    #[inline]
    fn from(width: LogicalPx) -> Self {
        Self::new(width)
    }
}
