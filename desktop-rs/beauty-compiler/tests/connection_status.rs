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
fn a_dialog_cannot_show_the_raw_connection_code() {
    for source in [
        r#"component Dialog inherits Rectangle { Text { text: @tr("live"); } }"#,
        r#"component Card inherits Rectangle { Badge { label: "live"; } }"#,
    ] {
        assert!(
            inspect(source)
                .unwrap_err()
                .contains("localized connection label")
        );
    }
    inspect(r#"component Card inherits Rectangle { Text { text: "Live preview"; } }"#).unwrap();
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
