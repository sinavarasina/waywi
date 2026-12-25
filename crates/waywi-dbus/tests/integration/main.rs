//! Consolidated headless integration and property tests for `waywi-dbus`.

use proptest::prelude::*;
use waywi_dbus::{
    DbusBus, DbusClient, DbusSignalFilter, GeoCluePrivacyMonitor, PortalRestoreToken,
};

#[test]
fn portal_restore_token_is_redacted_and_geoclue_monitor_starts_idle() {
    let tok = PortalRestoreToken::new("super-secret-token");
    assert_eq!(format!("{tok:?}"), "PortalRestoreToken(<redacted>)");
    assert_eq!(tok.as_str(), "super-secret-token");
    assert!(!tok.is_empty());

    let mut geo = GeoCluePrivacyMonitor::new();
    assert!(!geo.is_in_use());
    geo.stop();
    assert!(!geo.is_in_use());

    let client = DbusClient::new();
    let _dbg = format!("{client:?}");
}

proptest! {
    #[test]
    fn signal_filter_builder_accepts_arbitrary_strings_without_panicking(
        iface in "\\PC{0,64}",
        member in "\\PC{0,64}",
        path in "\\PC{0,64}",
        sender in "\\PC{0,64}",
    ) {
        let mut f = DbusSignalFilter::new(DbusBus::Session);
        if !iface.is_empty() {
            f = f.interface(iface);
        }
        if !member.is_empty() {
            f = f.member(member);
        }
        if !path.is_empty() {
            f = f.path(path);
        }
        if !sender.is_empty() {
            f = f.sender(sender);
        }
        let _dbg = format!("{f:?}");
    }
}
