#![cfg(feature = "slint-audit")]
use beauty_compiler::purity::inspect;

#[test]
fn a_variable_choice_list_must_not_shrink_to_a_single_row() {
    for source in [
        "component Menu { HorizontalLayout { for choice in labels: PickerOption { } } }",
        "component Controls { HorizontalLayout { for choice[i] in options: PickerOption { min-width: 0px; } } }",
    ] {
        assert!(
            inspect(source).unwrap_err().contains("dynamic choices"),
            "{source}"
        );
    }
}

#[test]
fn elision_does_not_create_a_text_inset() {
    let good = "component PickerOption inherits Rectangle {
        Text {
            x: Space.normal;
            width: Math.max(0px, parent.width - 2 * self.x);
            text: root.label; overflow: elide;
        }
    }";
    inspect(good).unwrap();
    for broken in [
        good.replace("Space.normal", "Space.tight"),
        good.replace(" - 2 * self.x", ""),
        good.replace("elide", "clip"),
    ] {
        assert!(
            inspect(&broken).unwrap_err().contains("picker labels"),
            "{broken}"
        );
    }
}

#[test]
fn outlines_and_selected_tab_edges_must_fit_their_parent() {
    let outline = "component Pane inherits Rectangle { border-radius: Look.r-card; FocusRing { border-radius: parent.border-radius; } }";
    inspect(outline).unwrap();
    assert!(
        inspect(&outline.replace("parent.border-radius", "Look.r-chip"))
            .unwrap_err()
            .contains("focus outline")
    );
    let tab = "component Tab inherits Rectangle { accessible-role: AccessibleRole.tab; border-radius: Look.r-card; clip: true; Rectangle { y: parent.height - Space.pin; height: Space.pin; } }";
    inspect(tab).unwrap();
    assert!(
        inspect(&tab.replace("clip: true;", ""))
            .unwrap_err()
            .contains("underline")
    );
}

#[test]
fn scroll_width_must_cover_the_real_strip() {
    let strip = "component Actions { ScrollView { content-width: row.preferred-width; row := HorizontalLayout { for a in actions: TextButton { text: a; } } } }";
    inspect(strip).unwrap();
    assert!(
        inspect(&strip.replace("row.preferred-width", "self.visible-width"))
            .unwrap_err()
            .contains("dynamic choices")
    );
}
