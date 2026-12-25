//! Consolidated headless integration and property tests for `waywi-desktop`.

use std::path::Path;

use proptest::prelude::*;
use waywi_desktop::{DbusActivatableApp, MimeGlobs, parse_desktop_entry, parse_trashinfo};

#[test]
fn desktop_entry_implements_layer0_dbus_activatable_app_trait() {
    let contents = "\
[Desktop Entry]
Type=Application
Name=Text Editor
Exec=gnome-text-editor %U
DBusActivatable=true
";
    let entry = parse_desktop_entry(
        contents,
        "org.gnome.TextEditor.desktop",
        Path::new("/usr/share/applications/org.gnome.TextEditor.desktop"),
    )
    .expect("parse desktop entry");

    fn check_trait(app: &dyn DbusActivatableApp) {
        assert_eq!(app.dbus_service_name(), Some("org.gnome.TextEditor"));
        assert_eq!(
            app.dbus_object_path().as_deref(),
            Some("/org/gnome/TextEditor")
        );
    }
    check_trait(&entry);
}

proptest! {
    #[test]
    fn desktop_entry_parser_never_panics_on_arbitrary_input(
        contents in "\\PC{0,512}",
        id in "[a-zA-Z0-9._-]{1,32}",
    ) {
        let _entry = parse_desktop_entry(&contents, &id, Path::new("/tmp/test.desktop"));
    }

    #[test]
    fn trashinfo_parser_never_panics_on_arbitrary_input(contents in "\\PC{0,256}") {
        let _parsed = parse_trashinfo(&contents, Path::new("/tmp/trash"));
    }

    #[test]
    fn mime_globs_parser_never_panics_on_arbitrary_input(
        contents in "\\PC{0,256}",
        filename in "[a-zA-Z0-9._-]{0,32}",
    ) {
        let mut globs = MimeGlobs::default();
        globs.parse_layer(&contents);
        let _mime = globs.guess_from_filename(&filename);
    }
}
