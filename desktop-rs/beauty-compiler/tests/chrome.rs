#![cfg(feature = "slint-audit")]
use beauty_compiler::{Object, purity, validate};
use std::path::Path;

#[test]
fn desktop_chrome_obeys_the_layout_contract() {
    purity::audit(Path::new("../slint-app/ui"));
    purity::audit(Path::new("../component-lab/ui"));
}

#[test]
fn placeholders_need_centered_text_and_room_inside_the_border() {
    for broken in [
        "component Field inherits Rectangle { border-width: Grid.pixel; Text { x: Space.medium; text: root.placeholder-text; vertical-alignment: center; } }",
        "component Field inherits Rectangle { border-width: Grid.pixel; Rectangle { x: root.search-icon ? Grid.u15 : Space.tight; Text { text: root.placeholder-text; vertical-alignment: center; } } }",
        "component PlainEditor inherits Rectangle { Text { text: root.placeholder-text; vertical-alignment: top; } }",
        "component Field inherits Rectangle { Text { y: Space.tight; text: root.placeholder-text; vertical-alignment: center; } }",
        "component Composer inherits Rectangle { VerticalLayout { padding-left: Design.frame-pad; PlainEditor { placeholder-text: root.hint; cross-axis-self-alignment: center; } } }",
        "global Design { out property <length> input-inset: Space.tight; }",
    ] {
        assert!(
            purity::inspect(broken).unwrap_err().contains("H:"),
            "{broken}"
        );
    }
    purity::inspect("component Field inherits Rectangle { border-width: Grid.pixel; Text { x: Space.gutter; text: root.placeholder-text; vertical-alignment: center; } }").unwrap();
}

#[test]
fn hover_layer_is_unique_and_last_in_each_window() {
    for body in [
        "MediaPlayer {}",
        "NavRail {} Rectangle { TooltipOverlay {} }",
        "TooltipOverlay {} Rectangle {}",
        "TooltipOverlay {} TooltipOverlay {}",
    ] {
        let source = format!("component Detached inherits Window {{ {body} }}");
        assert!(purity::inspect(&source).unwrap_err().contains("F:"));
    }
    purity::inspect(
        "component Detached inherits Window { MediaPlayer {} if TooltipState.visible: TooltipOverlay {} }",
    )
    .unwrap();
}

#[test]
fn amber_status_lights_survive_the_display_proofs() {
    let themes: Vec<Object> =
        serde_json::from_str(include_str!("../../core/src/personalities.json")).unwrap();
    let spec = themes
        .into_iter()
        .find(|t| t["id"] == "teenage-tactile")
        .unwrap();
    let checked = validate(spec).unwrap();
    for (role, color) in [("danger", "#e7a9fa"), ("success", "#96fff8")] {
        let mut broken = checked.spec.clone();
        broken.insert("id".into(), "imported".into());
        broken.insert(role.into(), color.into());
        assert!(validate(broken).unwrap_err().contains("amber accent"));
    }
}

#[test]
fn reject_regressions_even_when_all_dimensions_are_tokens() {
    for (rule, body) in [
        (
            "A",
            "Rectangle { border-width: Design.stroke; VerticalLayout { padding: Math.max(Design.stroke, Design.inset); Button {} } }",
        ),
        (
            "A",
            "Rectangle { border-width: Grid.u1; VerticalLayout { padding: Space.normal; padding-bottom: Space.pin; } }",
        ),
        (
            "B",
            "HorizontalLayout { height: Grid.u20; Rectangle { height: Grid.u16; } }",
        ),
        (
            "B",
            "HorizontalLayout { height: Design.target; if root.active: HorizontalLayout { Rectangle { height: Grid.u16; } } }",
        ),
        (
            "C",
            "Rectangle { clip: true; Image { x: -Grid.optical3; } }",
        ),
        (
            "C",
            "Rectangle { clip: true; Rectangle { y: Grid.u1; Badge { y: -Grid.u3; } } }",
        ),
        (
            "C",
            "Rectangle { clip: true; HorizontalLayout { AgentAvatar { ringed: true; } } }",
        ),
        (
            "F",
            "Rectangle { clip: true; if touch.has-hover: Rectangle { Text { text: root.tip; } } }",
        ),
        (
            "G",
            "popup := PopupWindow { VerticalLayout { for row in root.rows: Text { text: row; } } }",
        ),
        (
            "G",
            "popup := PopupWindow { ScrollView { for row in root.rows: Text { text: row; } } }",
        ),
        ("G", "popup := PopupWindow { ComposerModelMenuBody {} }"),
        ("F", "Rectangle { clip: true; TooltipOverlay {} }"),
        ("F", "ComposerSurface { TipButton {} }"),
    ] {
        let source = format!("component Sample inherits Rectangle {{ {body} }}");
        let message = purity::inspect(&source).unwrap_err();
        assert!(message.contains(&format!("{rule}:")), "{message}");
    }
    for good in [
        "Rectangle { border-width: Design.stroke; VerticalLayout { padding: Design.frame-pad; Button {} } }",
        "HorizontalLayout { height: Grid.u20; Rectangle { height: Grid.u16; y: (parent.height - self.height) / 2; } }",
        "HorizontalLayout { height: Grid.u20; cross-axis-alignment: center; Rectangle { height: Grid.u16; } }",
        "Rectangle { clip: true; Rectangle { y: Grid.u4; Badge { y: -Grid.u3; } } }",
        "popup := PopupWindow { height: Grid.u160; ScrollView { for row in root.rows: Text { text: row; } } }",
        "Text { text: \"if touch.has-hover: Rectangle { padding: 0px; }\"; }",
    ] {
        purity::inspect(&format!("component Sample inherits Rectangle {{ {good} }}")).unwrap();
    }
}

#[test]
fn design_contracts_cover_consumers_and_producers() {
    for (class, source) in [
        (
            "A:",
            "global Look { out property <length> header-height: self.header-target + Space.tight; }",
        ),
        (
            "A:",
            "global Design { out property <length> frame-pad: Math.max(self.stroke, self.inset); }",
        ),
        (
            "B:",
            "component Example inherits HorizontalLayout { height: Grid.u20; Text { height: Grid.u12; } }",
        ),
        (
            "C:",
            "component AgentAvatar inherits Rectangle { Image { y: -Grid.optical3; } }",
        ),
        (
            "C:",
            "component AgentAvatar inherits Rectangle { Image { width: root.size + 2 * AvatarArt.ring-outset; colorize: root.ring-color; } }",
        ),
        (
            "D:",
            "component Pane inherits Rectangle { Composer { width: Look.measure + Grid.u16; } }",
        ),
        (
            "D:",
            "component TranscriptRow inherits Rectangle { property <length> column-width: root.list-width; }",
        ),
        (
            "E:",
            "component Row inherits Rectangle { Text { color: root.chat.busy ? Palette.success : Palette.text; } }",
        ),
        (
            "E:",
            "component Row inherits Rectangle { AgentAvatar { ring-color: root.chat.story-unseen ? Palette.success : Palette.accent; } }",
        ),
        (
            "F:",
            "component Button inherits Rectangle { Rectangle { visible: area.has-hover; Text { text: @tr(\"Help\"); } } }",
        ),
        (
            "G:",
            "component PickerMenuBody inherits Rectangle { for item in options: Button {} }",
        ),
    ] {
        let error = purity::inspect(source).unwrap_err();
        assert!(error.contains(class), "{source}: {error}");
    }
}
