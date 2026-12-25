//! Consolidated headless integration and property tests for `waywi-compositor`.

#[cfg(any(feature = "hyprland-ipc", feature = "sway-ipc"))]
use proptest::prelude::*;

#[test]
fn workspace_target_conversions_work_without_backend_features() {
    use waywi_compositor::WorkspaceTarget;

    assert_eq!(WorkspaceTarget::from(3), WorkspaceTarget::Id(3));
    assert_eq!(WorkspaceTarget::from("dev"), WorkspaceTarget::Name("dev"));
}

#[cfg(feature = "hyprland-ipc")]
proptest! {
    #[test]
    fn hyprland_event_line_parser_never_panics_on_arbitrary_input(line in "\\PC{0,512}") {
        let _ev = waywi_compositor::hyprland::stream::parse_event_line(&line);
    }
}

#[cfg(feature = "sway-ipc")]
proptest! {
    #[test]
    fn sway_event_frame_parser_never_panics_on_arbitrary_payload(
        msg_type in any::<u32>(),
        payload in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let _ev = waywi_compositor::sway::SwayEvent::parse_frame(msg_type, &payload);
    }
}
