//! Consolidated headless integration tests for `waywi-accessibility`.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use waywi_accessibility::{
    AccessibilityTreeState, AccessibleAction, AccessibleActionRequest, AccessibleRole,
    apply_accessibility_action, build_tree_snapshot,
};
use waywi_core::arena::FrameArenaPool;
use waywi_core::display::{Output, OutputId, OutputInfo};
use waywi_core::geometry::{LogicalSize, ScaleFactor, px};
use waywi_core::memory::BufferRetention;
use waywi_core::shared_str::SharedStr;
use waywi_ui::elements::{container, row, text};
use waywi_ui::input::ElementProps;
use waywi_ui::reconcile::{ReconcileTargets, Reconciler};
use waywi_ui::surface::{Surface, SurfaceProps, Surfaces};
use waywi_ui::traits::{NullAssetMetadata, NullTextMeasurer};

#[test]
fn neutral_accessibility_snapshot_and_action_dispatch_work_headlessly() {
    let mut pool = FrameArenaPool::new();
    let _guard = pool.enter_scope();
    let mut reconciler: Reconciler<&'static str> = Reconciler::new();
    let outputs = [OutputInfo {
        id: OutputId(1),
        logical_size: LogicalSize::new(px(1920.0), px(1080.0)),
        scale_factor: ScaleFactor::ONE,
        ..OutputInfo::default()
    }];
    let configured = HashMap::new();
    let scales = HashMap::new();
    let app_name = SharedStr::from_static("a11y-int");
    let targets = ReconcileTargets {
        outputs: &outputs,
        configured_sizes: &configured,
        surface_scales: &scales,
        default_buffer_retention: BufferRetention::Retain,
        app_name: &app_name,
    };

    let surfaces = Surfaces::one(
        Surface::panel("bar", Output::Primary)
            .size((px(400.0), px(40.0)))
            .accessible_label("Top Bar")
            .child(
                row()
                    .child(
                        container()
                            .size((px(100.0), px(32.0)))
                            .accessible_role(AccessibleRole::Button)
                            .accessible_label("Trigger")
                            .on_click("clicked"),
                    )
                    .child(text("Status")),
            ),
    );

    let mut measurer = NullTextMeasurer;
    let assets = NullAssetMetadata;
    let _report = reconciler.reconcile(surfaces, &targets, &mut measurer, &assets, Instant::now());

    let mut a11y_state = AccessibilityTreeState::default();
    let snap = build_tree_snapshot(
        &mut a11y_state,
        &reconciler.surfaces,
        &reconciler.arena,
        None,
        "a11y-int",
    );
    assert_eq!(snap.toolkit_name, "waywi");

    let btn = snap
        .nodes
        .iter()
        .find(|n| n.label() == Some("Trigger"))
        .expect("button node present");
    assert_eq!(btn.role(), AccessibleRole::Button);
    assert!(btn.supports_action(AccessibleAction::Click));
    assert!(btn.supports_action(AccessibleAction::Focus));

    let mut inbox = VecDeque::new();
    assert!(apply_accessibility_action(
        &mut a11y_state,
        &reconciler.surfaces,
        &reconciler.arena,
        AccessibleActionRequest::new(AccessibleAction::Focus, btn.id),
        &mut inbox,
    ));
    assert!(apply_accessibility_action(
        &mut a11y_state,
        &reconciler.surfaces,
        &reconciler.arena,
        AccessibleActionRequest::new(AccessibleAction::Click, btn.id),
        &mut inbox,
    ));
    assert_eq!(inbox.pop_front(), Some("clicked"));
}

#[cfg(feature = "accessibility-raw")]
#[test]
fn opt_in_raw_accesskit_interop_compiles_and_builds_tree_update() {
    let mut state = AccessibilityTreeState::default();
    let surfaces: HashMap<_, _> = HashMap::new();
    let arena: waywi_ui::reconcile::NodeArena<()> = waywi_ui::reconcile::NodeArena::new();
    let update = waywi_accessibility::raw::build_raw_tree_update(
        &mut state, &surfaces, &arena, None, "raw-test",
    );
    assert_eq!(update.tree_id, waywi_accessibility::raw::TreeId::ROOT);
    assert_eq!(update.nodes.len(), 1);
}
