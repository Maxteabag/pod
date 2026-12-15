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
