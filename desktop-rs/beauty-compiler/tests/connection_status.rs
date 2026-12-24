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
                .contains("shared connection status words")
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
fn host_scope_announces_the_connection() {
    let source = include_str!("../../slint-app/ui/settings/scope.slint");
    inspect(source).unwrap();
    let missing = source.replace(
        "ConnectionLabels.describe(root.host-state)",
        "root.host-state",
    );
    assert!(
        inspect(&missing)
            .unwrap_err()
            .contains("describe the Host state")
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

#[test]
fn settings_signal_tracks_the_host_even_when_an_update_is_available() {
    let scope = include_str!("../../slint-app/ui/settings/scope.slint");
    for color in ["Palette.accent", "Palette.muted"] {
        let fixed = scope.replace(
            r#"root.host-state != "live" ? Palette.warning : Palette.accent"#,
            color,
        );
        assert_ne!(fixed, scope);
        assert!(
            inspect(&fixed)
                .unwrap_err()
                .contains("current connection color")
        );
    }
}

#[test]
fn narrow_connection_actions_wrap_individually_and_skip_hidden_keys() {
    let page = include_str!("../../slint-app/ui/dialogs.slint");
    inspect(page).unwrap();
    for id in [
        "connection-forget",
        "connection-submit",
        "connection-cancel",
    ] {
        let anchor = format!(r#"accessible-id: "{id}";"#);
        let (before, after) = page.split_once(&anchor).unwrap();
        let overflow = after.replacen("width-limit: parent.width;", "", 1);
        assert_ne!(overflow, after);
        let changed = format!(r#"{before}accessible-id: "{id}";{overflow}"#);
        assert!(
            inspect(&changed)
                .unwrap_err()
                .contains("each connection action")
        );
    }
    let empty_row = page.replace("forget-btn.visible && self.last-two", "self.last-two");
    assert_ne!(empty_row, page);
    assert!(
        inspect(&empty_row)
            .unwrap_err()
            .contains("when Forget is visible")
    );
}

#[test]
fn narrow_body_actions_and_the_shortcut_status_allow_full_translations() {
    let page = include_str!("../../slint-app/ui/dialogs.slint");
    let bar = include_str!("../../slint-app/ui/chrome_overlays.slint");
    let (row, _) = page.split_once("export component ConnectionPage").unwrap();
    for name in ["first", "last"] {
        let (start, button) = row.split_once(&format!("{name} := TextButton")).unwrap();
        let changed = button.replacen("width-limit: root.width;", "", 1);
        assert_ne!(button, changed);
        assert!(
            inspect(&format!("{start}{name} := TextButton{changed}"))
                .unwrap_err()
                .contains("each connection action")
        );
    }
    for (from, to, message) in [
        (
            "allow-wrap: true;",
            "allow-wrap: false;",
            "wrap the shortcut status",
        ),
        (
            "room: root.lane;",
            "room: Grid.unbounded;",
            "wrap the shortcut status",
        ),
        (
            "first-hint.preferred-width",
            "Grid.u60",
            "measure the first shortcut",
        ),
        (
            "Space.large + self.hint-room",
            "Space.large + Grid.u60",
            "measure the first shortcut",
        ),
    ] {
        let clipped = bar.replace(from, to);
        assert_ne!(clipped, bar, "missing mutation site {from}");
        assert!(inspect(&clipped).unwrap_err().contains(message));
    }
}
