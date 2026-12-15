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
