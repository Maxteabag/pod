#![cfg(feature = "slint-audit")]
use beauty_compiler::purity::inspect;
use std::{fs, path::Path};

#[test]
fn all_dense_controls_follow_the_shared_layout_contract() {
    fn scan(dir: &Path, faults: &mut Vec<String>) {
        for file in fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            if path.is_dir() {
                scan(&path, faults);
            } else if path.extension().is_some_and(|ext| ext == "slint")
                && let Err(e) = inspect(&fs::read_to_string(&path).unwrap())
            {
                faults.push(format!("{} · {e}", path.display()));
            }
        }
    }
    let mut faults = vec![];
    scan(Path::new("../slint-app/ui"), &mut faults);
    scan(Path::new("../component-lab/ui"), &mut faults);
    faults.sort();
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

#[test]
fn defective_layouts_fail_even_if_documented_in_comments() {
    for (source, fault) in [
        (
            "TextButton { width: self.preferred-width; height: self.preferred-height; }",
            "button target",
        ),
        ("ErrorBanner { }", "error banner"),
        (
            "ErrorBanner { height: Grid.u18; /* workspace-view.banner-height */ }",
            "error banner",
        ),
        (
            "Image { source: PlaybackBridge.waveform; image-fit: fill; }",
            "waveform bounds",
        ),
        (
            "Image { source: PlaybackBridge.waveform; width: root.width; }",
            "waveform bounds",
        ),
        (
            "Rectangle { background: Defaults.media-base.with-alpha(0.91); Text { text: PlaybackBridge.clock(1); } }",
            "transport contrast",
        ),
        (
            "function reveal-picker-item() { if (root.picker-cursor >= root.picker-first-effort) { list.content-y = bottom; } }",
            "picker reveal",
        ),
        (
            r#"if Look.keyboard-focus: KeyTag { text: "ctrl+d"; }"#,
            "inline hints",
        ),
        (
            r#"Text { text: Look.keyboard-focus ? "Keep · Enter" : "Keep"; }"#,
            "inline hints",
        ),
        ("MediaPlayer { floating: true; }", "player opacity"),
        (
            "PreviewPanel { opacity: root.window-opacity; }",
            "preview opacity",
        ),
        (
            "Rectangle { height: Grid.pixel; background: Palette.chrome-text.with-alpha(0.16); }",
            "header rim",
        ),
        (
            "PopupWindow { height: Math.min(Design.viewport-height, picker.menu-height); }",
            "whole picker rows",
        ),
        (
            "SectionHeader { visible: parent.width >= self.x + self.preferred-width; }",
            "compact caption",
        ),
        (
            "Rectangle { x: root.spot ? Space.pin : 0px; opacity: root.active && !root.working ? 1 : 0; }",
            "selection dot",
        ),
        (
            "background: Palette.raised.with-alpha(Design.surface-opacity);",
            "surface alpha",
        ),
        (
            "background: Palette.window.with-alpha(root.dim-alpha);",
            "inactive pane",
        ),
        (
            "property <length> composer-inline-room: Math.max(0px, root.width - Design.gap);",
            "draft reachability",
        ),
        (
            "property <length> composer-span: root.width;",
            "narrow editor",
        ),
        (
            r#"ScopePill { accessible-id: "scope-needs-you"; }"#,
            "triage labels",
        ),
        (
            r#"ListSwitch { accessible-id: "list-rooms"; label: @tr("Agent conversations"); }"#,
            "compact rooms",
        ),
        (
            "HorizontalLayout { if root.unread > 0: Text { text: root.unread; } Text { text: root.count; } }",
            "duplicate counts",
        ),
        (
            "background: root.multi-pane ? Palette.window : transparent;",
            "split backdrop",
        ),
        (
            "border-width: root.multi-pane ? Grid.pixel : 0px;",
            "split chrome",
        ),
        (
            "Text { accessible-id: \"pane-subtitle:\" + root.id; height: Grid.u7; }",
            "header type",
        ),
        (
            "property <string> body-family: root.fixed-pitch ? Palette.code-family : Palette.body-family;",
            "reading type",
        ),
        (
            "if t.has-hover: Rectangle { width: tip.preferred-width; }",
            "tooltip layer",
        ),
        (
            "for m in MentionBridge.model-labels: Text { text: m; }",
            "model picker",
        ),
        (
            r#"if Look.keyboard-focus && !Look.keyboard-hints: Text {
                accessible-id: "composer-meter:" + root.id;
                y: 0px; height: header-name.height; vertical-alignment: center;
                x: header-name.x + header-name.width + Space.normal;
                width: Math.max(0px, header-artifacts.x - self.x - Space.normal);
            }"#,
            "meter baseline",
        ),
        (
            "Rectangle { Text { accessible-id: \"composer-meter:\" + root.id; } }",
            "meter baseline",
        ),
        (
            "Text { color: root.chat.busy ? Palette.success : Palette.text; }",
            "busy hue",
        ),
        (
            "ComposerSurface { VerticalLayout { padding: Math.max(Design.stroke, Design.inset); } }",
            "action clearance",
        ),
        (
            "AgentAvatar { accessible-id: \"sidebar-avatar:\" + root.id; y: 0px; }",
            "Story ring",
        ),
        (
            "HorizontalLayout { Rectangle { accessible-id: \"sidebar-search-box\"; } }",
            "search clearance",
        ),
        (
            "property <length> header-height: self.header-target + Space.tight;",
            "header clearance",
        ),
        (
            "property <length> card-width: Look.measure + Grid.u16;",
            "column alignment",
        ),
    ] {
        let fixture =
            format!("component Test inherits Rectangle {{ /* Design.clearance */ {source} }}");
        assert!(
            inspect(&fixture).is_err_and(|e| e.contains(fault)),
            "{source}"
        );
    }
}

#[test]
fn the_hidden_hints_meter_can_follow_the_header_title() {
    let ui = r#"component PaneHeader inherits Rectangle {
        if Look.keyboard-focus && !Look.keyboard-hints && root.pane.meter != "": Text {
            accessible-id: "composer-meter:" + root.pane.id;
            x: header-name.x + header-name.width + Space.normal;
            y: header-name.y;
            height: header-name.height;
            width: Math.max(0px, header-artifacts.x - self.x - Space.normal);
            vertical-alignment: center;
        }
    }"#;
    inspect(ui).unwrap();
    for wrong in [
        ui.replace("header-name.y", "0px"),
        ui.replace("header-name.height", "Grid.u8"),
        ui.replace("- Space.normal", "+ Space.normal"),
        ui.replace("!Look.keyboard-hints", "Look.keyboard-hints"),
    ] {
        assert!(inspect(&wrong).is_err_and(|e| e.contains("meter baseline")));
    }
}

#[test]
fn inline_header_checks_the_live_meter_and_its_visibility_guard() {
    let ui = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    inspect(ui).unwrap();
    // Mutate only the normal header warning. Its accessible id is a
    // conditional binding, while the compact warning has a literal id.
    let (prefix, meter) = ui.split_once("header-meter := Text {").unwrap();
    for (from, to) in [
        ("(parent.height - self.height) / 2", "0px"),
        ("height: header-name.height;", "height: Grid.u8;"),
        (
            "header-status.width + root.identity-gap",
            "header-status.width - root.identity-gap",
        ),
        ("root.text-room / 2", "0px"),
        ("vertical-alignment: center", "vertical-alignment: top"),
        ("root.pane.meter-warn", "!root.pane.meter-warn"),
        (r#"text: "!""#, "text: root.pane.meter"),
        ("self.visible ?", "!self.visible ?"),
        (
            "accessible-id: self.visible ?",
            "accessible-id: !self.visible ?",
        ),
    ] {
        let broken = [
            prefix,
            "header-meter := Text {",
            &meter.replacen(from, to, 1),
        ]
        .concat();
        assert!(meter.contains(from));
        assert!(
            inspect(&broken).is_err_and(|e| e.contains("meter baseline")),
            "accepted a misplaced meter: {from} → {to}"
        );
    }
}

#[test]
fn inline_header_does_not_exempt_the_compact_warning_or_composer() {
    let header = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    let readout = include_str!("../../slint-app/ui/composer/readout.slint");
    for (ui, anchor) in [
        (header, "if root.tiny && root.pane.meter"),
        (readout, "meter-box := Rectangle"),
    ] {
        inspect(ui).unwrap();
        let (prefix, section) = ui.split_once(anchor).unwrap();
        for (from, to) in [
            (
                "(parent.height - self.height) / 2",
                "0px /* (parent.height - self.height) / 2 */",
            ),
            ("vertical-alignment: center", "vertical-alignment: bottom"),
        ] {
            assert!(section.contains(from));
            let broken = [prefix, anchor, &section.replacen(from, to, 1)].concat();
            assert!(
                inspect(&broken).is_err_and(|e| e.contains("meter baseline")),
                "{anchor} accepted {to}"
            );
        }
    }
}

#[test]
fn inline_header_warning_is_independent_of_interaction_mode_and_hints() {
    let ui = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    let (before, meter) = ui.split_once("header-meter := Text {").unwrap();
    inspect(ui).unwrap();
    for gate in ["Look.keyboard-focus", "Look.keyboard-hints", "!Look.keyboard-hints"] {
        let changed = meter.replacen("visible: !root.tiny", &format!("visible: {gate} && !root.tiny"), 1);
        let sample = [before, "header-meter := Text {", &changed].concat();
        assert!(inspect(&sample).is_err_and(|e| e.contains("meter baseline")));
    }
}

#[test]
fn inline_header_allows_a_readout_id_only_while_the_meter_has_text() {
    let ui = include_str!("../../slint-app/ui/composer/readout.slint");
    let id = r#""composer-meter:" + root.pane-id"#;
    let conditional = format!(r#"root.meter != "" ? {id} : """#);
    let direct = ui.replacen(&conditional, id, 1);
    inspect(&direct).unwrap();
    let guarded = direct.replacen(id, &conditional, 1);
    assert_ne!(direct, guarded);
    inspect(&guarded).unwrap();
    let inverted = guarded.replace(&conditional, &conditional.replace("!=", "=="));
    assert!(inspect(&inverted).is_err_and(|e| e.contains("meter baseline")));
}

#[test]
fn inline_header_requires_elision_on_the_name_and_the_rendered_status() {
    let ui = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    inspect(ui).unwrap();
    for label in ["header-name := Text", "status-label := ControlLabel"] {
        let (prefix, node) = ui.split_once(label).unwrap();
        for change in [
            "",
            "overflow: clip; /* overflow: elide; */",
            "overflow: elide; wrap: word-wrap;",
        ] {
            let broken = [prefix, label, &node.replacen("overflow: elide;", change, 1)].concat();
            assert!(
                inspect(&broken).is_err_and(|e| e.contains("header elision")),
                "{label} accepted {change:?}"
            );
        }
    }
}

#[test]
fn activity_bar_must_budget_for_both_lists_and_wide_counts() {
    let good = r#"component Rail inherits Rectangle {
        Flickable {
            height: root.room;
            content-height: root.extent;
            for item in root.primary-items: RailButton { height: root.target; }
            for item in root.footer-items: RailButton { height: root.target; }
        }
    }"#;
    inspect(good).unwrap();
    for bad in [
        good.replace("height: root.target;", ""),
        good.replace("content-height: root.extent;", ""),
        good.replace("Flickable", "VerticalLayout"),
        good.replace("root.footer-items", "root.primary-items"),
        good.replace(
            "for item in root.footer-items:",
            "} Flickable { for item in root.footer-items:",
        ),
    ] {
        assert!(inspect(&bad).is_err_and(|e| e.contains("activity bar")));
    }
    let badge = "component Count inherits Rectangle {
        background: Palette.count-surface; Text { text: root.badge; }
    }";
    assert!(inspect(badge).is_err_and(|e| e.contains("activity count")));
}

#[test]
fn a_helper_toggle_must_clear_the_whole_story_ring() {
    use beauty_compiler::geometry::Box2;
    let row = Box2(4., 300., 147., 52.);
    let face = Box2(36., 310., 32., 32.);
    for dpi in [1., 1.25, 1.5, 2.] {
        let fits = |button| row.portrait_disclosure(face, button, 3., dpi);
        assert!(fits(Box2(11., 316., 20., 20.)));
        assert!(fits(Box2(73., 316., 20., 20.)));
        assert!(!fits(Box2(36., 324., 20., 20.))); // bottom corner overlay
        assert!(!fits(Box2(68., 316., 20., 20.))); // face clear, ring obscured
        assert!(!fits(Box2(12., 316., 20., 20.))); // only one pixel of air
        assert!(!fits(Box2(11., 316., 15., 20.)));
        assert!(!fits(Box2(2., 316., 20., 20.)));
    }
}

#[test]
fn a_disclosure_follows_the_portrait_in_the_title_column() {
    let valid = r#"
        component Row inherits Rectangle {
            property <length> column-gap: root.tight ? Space.small : Space.normal;
            HorizontalLayout {
                spacing: root.column-gap;
                avatar := AgentAvatar {}
                VerticalLayout {
                    HorizontalLayout {
                        if root.has-helpers: Button { accessible-id: "fold-helpers:" + root.session; }
                    }
                }
            }
        }"#;
    inspect(valid).unwrap();
    for source in [
        valid.replace("Space.small", "Space.pin"),
        valid.replace("VerticalLayout {", "VerticalLayout { x: -Space.room;"),
        r#"component Row inherits Rectangle {
            HorizontalLayout {
                spacing: Space.room;
                if root.has-helpers: Button { accessible-id: "fold-helpers:" + root.session; }
                avatar := AgentAvatar {}
            }
        }"#.to_owned(),
        valid.replace("Button {", "Button { x: avatar.x;"),
        valid.replace("AgentAvatar {", "AgentAvatar { x: -Space.room;"),
        valid.replace("HorizontalLayout", "Rectangle"),
        r#"component Row inherits Rectangle {
            HorizontalLayout { avatar := AgentAvatar {} }
            if root.tight: Button {
                accessible-id: "fold-helpers:" + root.session;
                x: layout.x + avatar.x;
                y: layout.y + avatar.y + avatar.height - self.height + Space.pin;
            }
        }"#.to_owned(),
    ] {
        let error = inspect(&source).unwrap_err();
        assert!(error.contains("separate helper toggle"), "{error}");
    }
}

#[test]
fn chat_rows_keep_work_and_unread_independent() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    inspect(row).unwrap();
    for bad in [
        row.replace("if root.chat.unread: status-slot", "if root.chat.unread && !root.chat.busy: status-slot"),
        row.replace("root.chat.unread-count == 0: UnreadDot", "root.chat.unread: UnreadDot"),
        row.replace("accessible-value: unread-number.text;", "accessible-value: \"1\";"),
    ] {
        assert!(inspect(&bad).unwrap_err().contains("keep unread status"));
    }
    assert!(inspect(&row.replace("title-line := HorizontalLayout {", "title-line := HorizontalLayout { ProcessSpinner {}"))
        .unwrap_err().contains("keep spinners out"));
    assert!(inspect(&row.replace("root.chat.running-helpers + root.chat.running-processes", "root.chat.running-helpers"))
        .unwrap_err().contains("combine the active work counts"));
    for bad in [
        row.replace("text: root.chat.preview;", "text: root.lineage;"),
        row.replace("title-line := HorizontalLayout", "if root.has-branches: Text { text: root.forks; } title-line := HorizontalLayout"),
    ] {
        assert!(inspect(&bad).unwrap_err().contains("fork lineage"));
    }
    assert!(inspect(&row.replace("ChatLook.window-shown && !root.quiet", "ChatLook.window-shown"))
        .unwrap_err().contains("reduced motion"));
    assert!(inspect(&row.replace("transparent : Palette.chrome-text", "transparent : Palette.accent"))
        .unwrap_err().contains("neutral ink"));
}

#[test]
fn a_scaled_switcher_bullet_cannot_clip_at_the_slot_edge() {
    use beauty_compiler::geometry::Box2;
    let font_mark = r#"component Switcher inherits Rectangle {
        Text { width: Grid.u6; text: row.group == "unread" ? "●" : ""; }
    }"#;
    assert!(inspect(font_mark).unwrap_err().contains("switcher status dot"));
    let slot = Box2(372., 168., 12., 46.);
    // Actual cropped agent indicator at 130% chrome.
    assert!(!slot.status_dot(Box2(373., 186., 11., 14.), 129, 1.));
    assert!(!slot.status_dot(Box2(376., 187., 8., 8.), 40, 1.));
    assert!(!slot.status_dot(Box2(374., 187., 8., 8.), 64, 1.));
    assert!(slot.status_dot(Box2(374., 187., 8., 8.), 40, 1.));
    assert!(slot.status_dot(Box2(374., 187., 8., 8.), 188, 2.));
}

#[test]
fn the_dot_contour_includes_blended_edges_and_excludes_other_ink() {
    use beauty_compiler::geometry::status_ink;
    // The software renderer's 130% control fill and switcher accent.
    let paper = [44, 55, 80];
    let ink = [119, 222, 239];
    assert!(status_ink(ink, paper, ink));
    assert!(status_ink([113, 210, 228], paper, ink));
    assert!(!status_ink([58, 89, 112], paper, ink));
    assert!(!status_ink([238, 247, 255], paper, ink));
    assert!(!status_ink(ink, ink, ink));
    for x in 0..=200u8 {
        assert_eq!(status_ink([x; 3], [0; 3], [200; 3]), x >= 100);
        assert_eq!(status_ink([x; 3], [200; 3], [0; 3]), x <= 100);
    }
}
