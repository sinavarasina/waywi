//! Consolidated integration test binary for `waywi-core`.

use std::error::Error as StdError;
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use proptest::prelude::*;
use waywi_core::display::{Output, OutputId, OutputInfo, resolve_outputs};
use waywi_core::error::{Error, ErrorDomain, ErrorKind};
use waywi_core::geometry::{
    Bounds, BufferPx, BufferRect, Edges, ElementAnchor, Length, LogicalPx, LogicalPxExt,
    LogicalSize, PercentExt, Point, Position, ScaleFactor, Size, Transform, pct, px,
};
use waywi_core::secret::{SecretBytes, SecretString};
use waywi_core::timer_math::advance_repeating_deadline;
use waywi_core::uri::{file_uri_to_path, path_to_file_uri};
use waywi_core::{Capability, Color};

#[test]
fn logical_and_percent_ergonomics_work() {
    let x = 36.logical_px();
    let y = 12.5.px();
    let z = px(10.0);
    let p = 80.percent();
    let q = 25.pct();
    let r = pct(50.0);
    assert_eq!(x, LogicalPx(36.0));
    assert_eq!(y, LogicalPx(12.5));
    assert_eq!(z, LogicalPx(10.0));
    assert_eq!(p.get(), 80.0);
    assert_eq!(q.get(), 25.0);
    assert_eq!(r.of(200.px()), 100.px());
    assert_eq!(
        Edges::xy(px(12.0), px(8.0)),
        Edges::symmetric(px(8.0), px(12.0))
    );
}

#[test]
fn fractional_scale_buffer_rounding() {
    let logical = LogicalSize::new(px(360.0), px(65.0));
    for s120 in [120u32, 150, 180, 240] {
        let scale = ScaleFactor::from_120ths(s120);
        let (bw, bh) = logical.to_buffer_ceil(scale);
        let f = scale.as_f32();
        assert_eq!(bw, BufferPx((360.0 * f).ceil() as i32));
        assert_eq!(bh, BufferPx((65.0 * f).ceil() as i32));
    }
    assert_eq!(ScaleFactor::from_120ths(150).integer_ceil(), 2);
}

#[test]
fn anchor_positioning_and_transform_bounds() {
    let anchor_off = ElementAnchor::BottomRight.top_left_offset(40.px(), 20.px());
    assert_eq!(anchor_off, Point::new(40.px(), 20.px()));

    let pos = Position::relative_to_parent(50.pct(), 100.pct()).with_offset((-8).px(), (-6).px());
    assert!(matches!(
        pos,
        Position::RelativeToParent { offset_x, offset_y, .. }
            if offset_x == (-8).px() && offset_y == (-6).px()
    ));

    let affine = Transform::identity()
        .scale(2.0)
        .to_affine_around(Point::new(px(5.0), px(5.0)));
    let p = affine.transform_point(Point::new(px(10.0), px(15.0)));
    assert_eq!(p, Point::new(px(15.0), px(25.0)));
}

#[test]
fn buffer_rect_clamp_and_union() {
    let r = Bounds::new(px(10.2), px(20.4), px(30.0), px(40.0));
    let br = r.to_buffer_rect(ScaleFactor::from_120ths(150), BufferPx(100), BufferPx(100));
    assert!(br.x >= 12 && br.y >= 25);
    assert!(br.right() <= 100 && br.bottom() <= 100);

    let union = br.union(BufferRect {
        x: 0,
        y: 0,
        width: 10,
        height: 10,
    });
    assert_eq!(union.x, 0);
    assert_eq!(union.y, 0);
    assert_eq!(union.right(), br.right());
    assert_eq!(union.bottom(), br.bottom());
}

#[test]
fn output_selection_policies_are_deterministic() {
    let o1 = OutputInfo {
        id: OutputId(10),
        name: Some("DP-1".into()),
        logical_position: Point::new(px(1920.0), px(0.0)),
        ..OutputInfo::default()
    };
    let o2 = OutputInfo {
        id: OutputId(2),
        name: Some("eDP-1".into()),
        logical_position: Point::new(px(0.0), px(0.0)),
        ..OutputInfo::default()
    };
    let list = vec![o1, o2];

    let prim = resolve_outputs(&Output::Primary, &list);
    assert_eq!(prim.len(), 1);
    assert_eq!(prim[0].id, OutputId(2));
    assert_eq!(
        resolve_outputs(&Output::named("DP-1"), &list)[0].id,
        OutputId(10)
    );
    assert_eq!(
        resolve_outputs(&Output::id(OutputId(10)), &list)[0].id,
        OutputId(10)
    );
    assert_eq!(resolve_outputs(&Output::All, &list).len(), 2);
    assert!(resolve_outputs(&Output::named("HDMI-A-9"), &list).is_empty());

    let sz = Size::new(50.pct(), 40.px());
    assert!(matches!(sz.width, Length::Percent(_)));
}

#[test]
fn error_source_secrets_and_timer_math_contracts() {
    let io_err = io::Error::new(io::ErrorKind::TimedOut, "socket timed out");
    let err = Error::ipc_source("control reply", io_err);
    assert_eq!(err.kind(), ErrorKind::OperationFailed);
    assert_eq!(err.domain(), ErrorDomain::Ipc);
    assert!(err.source().is_some());

    let cap_err = Error::unsupported_capability(Capability::LayerShell);
    assert_eq!(cap_err.capability(), Some(Capability::LayerShell));

    let s = SecretString::new("top-secret");
    assert_eq!(format!("{s:?}"), "SecretString(<redacted>)");
    let b = SecretBytes::new([1u8, 2, 3].as_slice());
    assert_eq!(format!("{b:?}"), "SecretBytes(<redacted>)");

    let t0 = Instant::now();
    let jumped = advance_repeating_deadline(
        t0,
        Duration::from_millis(16),
        t0 + Duration::from_secs(7200),
    );
    assert!(jumped > t0 + Duration::from_secs(7200));
}

proptest! {
    #[test]
    fn buffer_rect_always_stays_clamped_within_target_bounds(
        x in -10_000.0f32..10_000.0f32,
        y in -10_000.0f32..10_000.0f32,
        w in -100.0f32..10_000.0f32,
        h in -100.0f32..10_000.0f32,
        scale_120 in 30u32..480u32,
        max_w in 0i32..8192i32,
        max_h in 0i32..8192i32,
    ) {
        let br = Bounds::from_xywh(x, y, w, h).to_buffer_rect(
            ScaleFactor::from_120ths(scale_120),
            BufferPx(max_w),
            BufferPx(max_h),
        );
        prop_assert!(br.x >= 0 && br.x <= max_w);
        prop_assert!(br.y >= 0 && br.y <= max_h);
        prop_assert!(br.width >= 0 && br.right() <= max_w);
        prop_assert!(br.height >= 0 && br.bottom() <= max_h);
    }

    #[test]
    fn oklab_roundtrip_stays_within_one_srgb_step(r in 0u8..=255, g in 0u8..=255, b in 0u8..=255, a in 0u8..=255) {
        let c = Color::rgba(r, g, b, a);
        let rt = Color::from_oklab(c.to_oklab(), c.a);
        prop_assert!(c.r.abs_diff(rt.r) <= 1);
        prop_assert!(c.g.abs_diff(rt.g) <= 1);
        prop_assert!(c.b.abs_diff(rt.b) <= 1);
        prop_assert_eq!(c.a, rt.a);
    }

    #[test]
    fn file_uri_roundtrip_preserves_valid_utf8_absolute_paths(seg in "[a-zA-Z0-9 _#%.~-]{1,32}") {
        let path_str = format!("/{seg}/file.txt");
        let path = Path::new(&path_str);
        let uri = path_to_file_uri(path).expect("valid absolute path");
        let decoded = file_uri_to_path(&uri);
        prop_assert_eq!(decoded.as_deref(), Some(path));
    }
}
