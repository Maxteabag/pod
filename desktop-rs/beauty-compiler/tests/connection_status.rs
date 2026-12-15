#![cfg(feature = "slint-audit")]
use beauty_compiler::purity::inspect;

#[test]
fn desktop_uses_the_connection_indicator_for_both_hosts() {
    for (source, id) in [
        (
            include_str!("../../slint-app/ui/dialogs.slint"),
            "connection-status",
        ),
        (
            include_str!("../../slint-app/ui/chrome_overlays.slint"),
            "shortcut-status",
        ),
    ] {
        inspect(source).unwrap();
        let missing = source.replace(id, "old-state");
        assert!(
            inspect(&missing)
                .unwrap_err()
                .contains("shared connection status")
        );
    }
}

#[test]
fn connection_surfaces_cannot_show_the_raw_connection_code() {
    for source in [
        r#"component ConnectionPage inherits Rectangle { Text { text: @tr("live"); } }"#,
        r#"component ShortcutBar inherits Rectangle { Badge { label: "live"; } }"#,
    ] {
        assert!(
            inspect(source)
                .unwrap_err()
                .contains("localized connection label")
        );
    }
    inspect(r#"component SearchHelp inherits Rectangle { Text { text: "live"; } }"#).unwrap();
    let indicator = include_str!("../../slint-app/ui/kit/connection_status.slint");
    let raw = indicator.replace(r#"@tr("Connected")"#, r#"@tr("live")"#);
    assert!(
        inspect(&raw)
            .unwrap_err()
            .contains("localized connection label")
    );
}

#[test]
fn the_dot_is_the_only_status_surface_and_the_words_are_accessible() {
    let indicator = include_str!("../../slint-app/ui/kit/connection_status.slint");
    inspect(indicator).unwrap();
    for (source, replacement, why) in [
        (
            "inherits Rectangle {",
            "inherits Rectangle { background: Palette.success.with-alpha(0.2);",
            "tinted backgrounds",
        ),
        ("width: Grid.u3;", "width: Grid.u4;", "round 6px"),
        (
            "border-radius: self.width / 2;",
            "border-radius: 0px;",
            "round 6px",
        ),
        (
            "Palette.success : Palette.warning",
            "Palette.success : Palette.success",
            "success or warning",
        ),
        (
            "color: Palette.muted;",
            "color: Palette.success;",
            "muted connection label",
        ),
        (
            "accessible-label: caption.text;",
            "accessible-label: root.state;",
            "accessible name",
        ),
    ] {
        let changed = indicator.replace(source, replacement);
        assert_ne!(indicator, changed, "missing mutation site {source}");
        let errors = inspect(&changed).unwrap_err();
        assert!(errors.contains(why), "{errors}");
    }
}

#[test]
fn host_scope_announces_the_connection_independently_of_updates() {
    let source = include_str!("../../slint-app/ui/settings.slint");
    inspect(source).unwrap();
    let missing = source.replace(
        "ConnectionLabels.describe(root.host-state)",
        "root.host-state",
    );
    assert!(
        inspect(&missing)
            .unwrap_err()
            .contains("separately from update availability")
    );
}

#[test]
fn removing_the_live_translation_cannot_expose_an_engine_code() {
    let source = include_str!("../../slint-app/ui/kit/connection_status.slint");
    let removed = source.replace(r#"if (state == "live") { return @tr("Connected"); }"#, "");
    assert_ne!(source, removed);
    assert!(
        inspect(&removed)
            .unwrap_err()
            .contains("localized connection label")
    );
}

#[test]
fn modal_children_cannot_take_the_entire_windows_size() {
    let source = include_str!("../../slint-app/ui/dialogs.slint");
    inspect(source).unwrap();
    let fixed = source.replace("fields.preferred-height + root.footer-height", "Grid.u180");
    assert!(inspect(&fixed).unwrap_err().contains("visible fields"));
    for (from, to) in [
        ("root.visible-card-width", "parent.width"),
        ("root.visible-card-height", "parent.height"),
    ] {
        let changed = source.replace(from, to);
        assert_ne!(changed, source);
        assert!(inspect(&changed).unwrap_err().contains("clipped card"));
    }
}
