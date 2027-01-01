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
fn placeholder_clearance_includes_fixed_hairlines_and_recessed_inputs() {
    // An unpainted wrapper must not hide the outside stroke. A theme can
    // request zero panel stroke while fields still draw a one-pixel line.
    for broken in [
        "component Field inherits Rectangle { border-width: Grid.pixel; Rectangle { border-width: 0px; Text { x: Space.tight; text: root.placeholder-text; vertical-alignment: center; } } }",
        "global Design { out property <length> input-inset: self.stroke + Space.medium; }",
        "global Look { out property <length> editor-air: Design.tactile ? Space.room : 0px; }",
        "component Field inherits Rectangle { border-width: root.focused ? Grid.pixel : 0px; Text { x: Space.medium; text: root.placeholder-text; vertical-alignment: center; } }",
        "component Field inherits Rectangle { Text { text: root.placeholder-text; y: parent.height - self.height; vertical-alignment: center; } }",
        r#"component Field inherits Rectangle { Text { text: root.on ? root.placeholder-text : ""; height: Space.room; vertical-alignment: center; } }"#,
        "component Field inherits Rectangle { border-width: Design.stroke; Text { text: placeholder; x: Grid.optical11; vertical-alignment: center; } }",
    ] {
        assert!(
            purity::inspect(broken).is_err_and(|e| e.contains("H:")),
            "accepted {broken}"
        );
    }
}

#[test]
fn the_placeholder_guard_covers_the_actual_draft_and_all_its_layouts() {
    let composer = include_str!("../../slint-app/ui/composer.slint");
    for (from, to) in [
        ("!root.active || root.stack-actions", "!root.active"),
        ("x: editor-well.text-inset;", "x: 0px;"),
        (
            "Math.max(Look.editor-air, Design.input-inset",
            "Math.min(Look.editor-air, Design.input-inset",
        ),
        ("2 * editor-well.text-inset", "editor-well.text-inset"),
    ] {
        rejects_change("H:", composer, from, to);
    }
    let fields = include_str!("../../slint-app/ui/fields.slint");
    rejects_change(
        "H:",
        fields,
        "root.line-y(root.height, self.height)",
        "root.height - self.height",
    );
    rejects_change(
        "H:",
        fields,
        "Grid.u15 : Design.input-inset",
        "Grid.u15 : Space.medium",
    );
    rejects_change(
        "H:",
        fields,
        "root.center-single-line ? root.line-y(scroll.height, self.preferred-height) : 0px",
        "0px",
    );
    rejects_change(
        "H:",
        fields,
        "root.center-single-line ? root.line-y(scroll.height, self.preferred-height) : 0px",
        "root.line-y(scroll.height, self.preferred-height)",
    );
    rejects_change("H:", fields, "y: inner.y;", "y: 0px;");
    rejects_change(
        "H:",
        fields,
        "Look.field-shift(",
        "parent.height - Look.field-shift(",
    );
    let primitives = include_str!("../../slint-app/ui/primitives.slint");
    rejects_change(
        "H:",
        primitives,
        "Design.floating && !Design.borderless ? Design.stroke : 0px",
        "Design.floating && !Design.borderless ? Space.pin : 0px",
    );
    let forms = include_str!("../../slint-app/ui/artifacts/forms.slint");
    rejects_change("H:", forms, "x: Design.input-inset;", "x: Space.medium;");
    rejects_change(
        "H:",
        forms,
        "root.leaf.multiline ? Grid.optical5",
        "true ? Grid.optical5",
    );
}

#[test]
fn soft_breaks_preserve_the_placeholder_and_single_line_editing() {
    let fields = include_str!("../../slint-app/ui/fields.slint");
    for (before, after) in [
        ("self.preferred-width > self.width", "true"),
        (r#"root.text != "" && self.preferred-width"#, "self.preferred-width"),
        ("root.wrap-value ? word-wrap : no-wrap", "word-wrap"),
        ("single-line: true;", "single-line: false;"),
        ("self.wrapped ? top : center", "center"),
        ("self.wrapped ? parent.height - self.y", "self.wrapped ? parent.height"),
        ("parent.height - self.preferred-height", "parent.height - self.font-size"),
    ] {
        rejects_change("H:", fields, before, after);
    }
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
        "component Detached inherits Window { background: Palette.screen; MediaPlayer {} if TooltipState.visible: TooltipOverlay {} }",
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
            "busy hue",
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

fn rejects_change(class: &str, source: &str, before: &str, after: &str) {
    purity::inspect(source).unwrap();
    let broken = source.replacen(before, after, 1);
    assert_ne!(broken, source);
    let error = purity::inspect(&broken).unwrap_err();
    assert!(error.contains(class), "{broken}: {error}");
}

#[test]
fn window_opacity_keeps_the_last_overlay_outside_clips() {
    let window = r#"component AppWindow inherits Window {
        Rectangle {
            x: 0px; y: 0px; width: root.width; height: root.height;
            opacity: LiquidPrism.gpu ? 1 : root.window-opacity;
            FocusScope { NavRail {} }
            if TooltipState.text != "": TooltipOverlay {
                viewport-width: root.width; viewport-height: root.height;
            }
        }
    }"#;
    for (before, after) in [
        ("x: 0px;", "x: Space.tight;"),
        ("root.height", "root.height - Space.small"),
        ("opacity:", "clip: true; opacity:"),
        ("root.window-opacity", "1"),
        ("FocusScope", "TooltipOverlay {} FocusScope"),
    ] {
        rejects_change("F:", window, before, after);
    }
    let player = r#"component FloatingPlayer inherits Window {
        Rectangle {
            width: parent.width; height: parent.height;
            opacity: root.window-opacity;
            MediaPlayer {}
            if TooltipState.text != "": TooltipOverlay {}
        }
    }"#;
    rejects_change("F:", player, "parent.width", "parent.width - Space.normal");
    rejects_change(
        "F:",
        player,
        "TooltipOverlay {}",
        "TooltipOverlay {} Rectangle {}",
    );
    rejects_change("F:", player, "MediaPlayer {}", "clip: true; MediaPlayer {}");
}

#[test]
fn clearance_survives_sheet_padding_and_scaled_headers() {
    let composer = r#"component Composer inherits Rectangle {
        frame := ComposerSurface {
            VerticalLayout {
                padding: Design.clearance;
                padding-left: Design.clearance + root.composer-side-air;
                padding-bottom: Design.clearance + (Design.sheet ? Space.tight : 0px);
                ComposerReadout { anchor-top: frame.absolute-position.y; }
                ComposerTool { anchor-top: frame.absolute-position.y; }
                ComposerKey { TooltipArea { anchor-top: frame.absolute-position.y; } }
                TipButton { anchor-top: frame.absolute-position.y; }
            }
        }
    }"#;
    rejects_change(
        "A:",
        composer,
        "+ root.composer-side-air",
        "- root.composer-side-air",
    );
    rejects_change(
        "A:",
        composer,
        "padding: Design.clearance",
        "padding: Space.pin",
    );
    rejects_change("F:", composer, "anchor-top: frame.absolute-position.y;", "");
    for control in [
        "ComposerReadout",
        "ComposerTool",
        "TooltipArea",
        "TipButton",
    ] {
        rejects_change(
            "F:",
            composer,
            &format!("{control} {{ anchor-top: frame.absolute-position.y;"),
            &format!("{control} {{ anchor-top: self.absolute-position.y;"),
        );
    }
    rejects_change(
        "F:",
        composer,
        "ComposerTool { anchor-top: frame.absolute-position.y;",
        "ComposerTool {",
    );
    rejects_change(
        "A:",
        "global Design { out property <length> header-air: Space.tight; }",
        "Space.tight",
        "Space.pin",
    );
    rejects_change(
        "A:",
        "global Design { in property <length> clearance: Space.small; }",
        "Space.small",
        "Space.tight",
    );
    let look = "global Look {
        out property <length> header-target: Math.max(Grid.u16, Grid.u12);
        out property <length> header-height: Math.max(Grid.u21, self.header-target + 2 * Design.header-air, self.header-stack + 2 * Space.pin);
    }";
    rejects_change("A:", look, "2 * Design.header-air", "Design.header-air");
    rejects_change("A:", look, "Math.max(Grid.u21", "Math.min(Grid.u21");
    rejects_change("A:", look, "Math.max(Grid.u16, Grid.u12", "Math.max(Grid.u15, Grid.u12");
    let sidebar = r#"component Sidebar inherits Rectangle {
        property <length> action-inset: Space.normal;
        HorizontalLayout {
            padding-left: root.action-inset;
            padding-right: root.action-inset;
            Button { accessible-id: "sidebar-new-chat"; }
        }
    }"#;
    rejects_change("A:", sidebar, "Space.normal", "Space.pin");
}

#[test]
fn sidebar_actions_keep_their_surfaces_and_interface_type() {
    let actions = r#"component Sidebar inherits Rectangle {
        Button {
            accessible-id: "sidebar-new-chat";
            SectionHeader { font-family: Palette.chrome-family; }
        }
        if root.compact: Button { accessible-id: "sidebar-filter-toggle"; }
        Field { input-id: "sidebar-search"; background: Palette.control; }
    }"#;
    rejects_change("A:", actions, "Palette.control", "transparent");
    for id in ["sidebar-new-chat", "sidebar-filter-toggle"] {
        let binding = format!(r#"accessible-id: "{id}";"#);
        rejects_change(
            "A:",
            actions,
            &binding,
            &format!("{binding} subtle: Design.ruled || Design.borderless;"),
        );
    }
    rejects_change(
        "A:",
        actions,
        "Palette.chrome-family",
        "Palette.display-family",
    );
}

#[test]
fn density_cannot_consume_the_story_outset() {
    let row = "component Row inherits Rectangle {
        clip: true;
        property <length> ring-room: root.inset-y + AvatarArt.ring-clearance;
        property <length> row-pad: Math.max(root.ring-room, (root.compact ? Design.gap / 2 : Design.gap) + Look.density-pad);
        property <length> top-height: Math.max(root.avatar-size + 2 * root.row-pad,
            (root.compact ? Design.row-height : Grid.u21 + 2 * Design.gap) + 2 * Look.density-pad);
        height: Math.max(root.top-height, text-col.preferred-height);
        HorizontalLayout {
            AgentAvatar {
                size: root.avatar-size;
                y: Math.max(root.ring-room, ((root.compact ? root.height : root.top-height) - self.height) / 2);
                ringed: root.has-story || root.attention;
            }
        }
    }";
    for (before, after) in [
        (" || root.attention", ""),
        (
            "root.inset-y + AvatarArt.ring-clearance",
            "root.compact && !root.has-story && !root.attention ? Math.max(Space.tight, root.edge-room) : root.inset-y + AvatarArt.ring-clearance",
        ),
        ("AvatarArt.ring-clearance", "AvatarArt.ring-outset"),
        ("2 * root.row-pad", "root.row-pad"),
        ("root.ring-room,", "root.ring-room + Look.density-pad,"),
        (
            "text-col.preferred-height);",
            "text-col.preferred-height) + Look.density-pad;",
        ),
    ] {
        rejects_change("C:", row, before, after);
    }
}

#[test]
fn shared_lane_and_busy_indicator_keep_their_own_roles() {
    let name = "component Row inherits Rectangle {
        Text { text: root.chat.name; font-family: Palette.chrome-family; color: root.chat.busy && !root.cursor ? Palette.accent : Palette.chrome-text; }
    }";
    rejects_change("busy hue", name, "Palette.accent", "Palette.success");
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    for (from, to) in [
        (
            "transparent : Palette.chrome-text",
            "transparent : Palette.warning",
        ),
        (
            "transparent : Palette.chrome-text",
            "transparent : Palette.success",
        ),
        (
            "Palette.chrome-text.mix(shimmer.low",
            "Palette.warning.mix(shimmer.low",
        ),
        (
            "root.chat.busy ? Palette.muted",
            "root.chat.busy ? Palette.accent",
        ),
        (
            "Palette.muted : Palette.warning",
            "Palette.muted : Palette.success",
        ),
    ] {
        rejects_change("E:", row, from, to);
    }
    let story = "component Row inherits Rectangle {
        AgentAvatar { ring-color: root.chat.story-unseen || root.attention ? Palette.accent : Palette.border; }
    }";
    rejects_change("E:", story, "Palette.accent", "Palette.warning");
    rejects_change("E:", story, "Palette.border", "Palette.accent");
    rejects_change("E:", story, " || root.attention", " && root.attention");
    let pane = "component Pane inherits Rectangle {
        composer-box := Rectangle {
            property <length> card-width: Look.reading-lane(transcript.width);
            Composer { width: Math.max(0px, composer-box.card-width); }
        }
    }";
    rejects_change("D:", pane, "transcript.width", "root.width");
    rejects_change(
        "D:",
        pane,
        "composer-box.card-width",
        "composer-box.card-width + Space.normal",
    );
    rejects_change(
        "D:",
        "component TranscriptRow inherits Rectangle {
        property <length> lane: Look.reading-lane(root.list-width);
    }",
        "root.list-width",
        "root.width",
    );
    rejects_change(
        "busy hue",
        "component Row inherits Rectangle {
        Text { text: root.chat.activity; color: root.chat.busy ? Palette.muted : Palette.warning; }
    }",
        "Palette.muted",
        "Palette.success",
    );
    rejects_change(
        "busy hue",
        row,
        "root.chat.busy ? Palette.muted : Palette.warning",
        "root.chat.busy ? Palette.success : Palette.warning",
    );
    // Work shimmers in the name. The trailing solid badge is unread.
    let start = row.find("if root.chat.unread-count > 0: Badge").unwrap();
    let end = start + row[start..].find("accessible-role:").unwrap();
    let badge = &row[start..end];
    rejects_change(
        "keep unread status",
        row,
        badge,
        &badge.replace("tone: Palette.accent", "tone: Palette.success"),
    );
}

#[test]
fn whole_row_picker_is_bounded_through_its_public_height() {
    let picker = "component ComposerModelMenuBody inherits Rectangle {
        property <length> ceiling: Look.popup-limit;
        out property <length> menu-height: Math.min(root.ceiling, root.frame + Math.min(stack.preferred-height, root.whole-rows));
        FocusScope {
            ScrollView {
                height: Math.max(0px, root.height - 2 * Space.small);
                stack := VerticalLayout { for label in MentionBridge.model-labels: Text { text: label; } }
            }
        }
    }";
    rejects_change("G:", picker, "Look.popup-limit", "stack.preferred-height");
    rejects_change(
        "G:",
        picker,
        "Math.min(root.ceiling",
        "Math.max(root.ceiling",
    );
    rejects_change("G:", picker, "root.height", "stack.preferred-height");
    rejects_change("G:", "component Composer inherits Rectangle {
        menu := PopupWindow { height: picker.menu-height; picker := ComposerModelMenuBody { height: parent.height; } }
    }", "picker.menu-height", "Grid.u1");
}

#[test]
fn portrait_defaults_and_fractional_edges_follow_the_decoder() {
    let ui = include_str!("../../slint-app/ui/avatar.slint");
    rejects_change(
        "reserve a device pixel",
        ui,
        "Math.max(Grid.optical3, Grid.u1 + Grid.pixel / self.device-scale)",
        "Grid.optical3",
    );
    for (from, to) in [
        ("Defaults.portrait-row", "Grid.u22"),
        ("Defaults.portrait-compact", "Grid.u16"),
    ] {
        rejects_change("decoder's default sizes", ui, from, to);
    }
    for (from, to) in [
        (
            "Math.round(root.size / Grid.device) * Grid.device",
            "root.size",
        ),
        ("width: root.face-side;", "width: root.size;"),
        ("height: self.width;", "height: root.size;"),
        ("(root.size - self.width) / 2", "0px"),
        ("(root.size - self.height) / 2", "0px"),
    ] {
        let broken = ui.replace(from, to);
        assert!(
            purity::inspect(&broken).is_err_and(|e| e.contains("center the portrait")),
            "{from}"
        );
    }
}

#[test]
fn activity_fallback_appears_once_without_suppressing_idle_warnings() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    let start = row
        .find("if root.show-preview && root.captions-below: Text")
        .unwrap();
    let below = &row[start..=start + row[start..].find('}').unwrap()];
    for (from, to) in [
        (below, ""),
        ("if root.show-preview && !root.captions-below: Text", "Text"),
        ("if root.show-preview && root.captions-below: Text", "Text"),
        ("root.captions-below ? word-wrap : no-wrap", "no-wrap"),
        ("root.chat.activity == root.chat.preview", "true"),
        (
            "if root.show-preview || root.chat.muted || root.chat.queued > 0 || root.chat.team:",
            "if root.show-preview || root.chat.muted || root.chat.team:",
        ),
        (
            "if root.show-preview || root.chat.muted || root.chat.queued > 0 || root.chat.team:",
            "if root.show-preview || root.chat.muted || root.chat.queued > 0:",
        ),
        (
            r#"root.chat.preview != "" && !root.status-preview"#,
            "!root.status-preview",
        ),
        ("root.chat.busy && root.chat.activity", "root.chat.activity"),
    ] {
        rejects_change("show the busy status once at full width", row, from, to);
    }
}

#[test]
fn caption_space_requires_content_and_keeps_every_status_visible() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    let start = row.find("property <bool> has-captions:").unwrap();
    let declaration = row[start..].split_once(';').unwrap().0;
    for condition in [
        "root.show-preview",
        "root.chat.muted",
        "root.chat.queued > 0",
        r#"root.chat.moved != """#,
        r#"root.chat.activity != """#,
        "root.separate-stamp",
        "root.chat.team",
    ] {
        let broken = declaration.replace(condition, "false");
        rejects_change("center a lone name", row, declaration, &broken);
    }
    rejects_change(
        "give a crowded queue",
        row,
        "if !root.compact && root.has-captions: Rectangle",
        "if !root.compact: Rectangle",
    );
}

#[test]
fn a_muted_queue_can_use_both_columns_below_the_portrait() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    let start = row.find("if root.chat.queued > 0: RevealText").unwrap();
    let label = &row[start..=start + row[start..].find('}').unwrap()];
    for (from, to) in [
        (
            "root.column-room < root.queue-width",
            "root.width < root.queue-width",
        ),
        ("ChromeText.detail + Space.small : 0px", "0px : 0px"),
        ("self.portrait-column + root.indent", "self.portrait-column"),
        ("root.queue-width - root.column-room", "root.queue-width"),
        ("width: parent.width - self.x;", "width: parent.width;"),
        (
            "root.top-height - 2 * root.row-pad + AvatarArt.ring-outset",
            "0px",
        ),
        (
            "if root.chat.queued > 0: RevealText",
            "if root.chat.queued > 1: RevealText",
        ),
        (label, ""),
    ] {
        rejects_change("give a crowded queue", row, from, to);
    }
    for broken in [
        label.replace("word-wrap", "no-wrap"),
        label.replace("RevealText {", "RevealText { visible: false;"),
        // Move the otherwise intact queue to a hidden sibling of the preview row.
        format!("}} if false: HorizontalLayout {{ {label}"),
    ] {
        rejects_change("give a crowded queue", row, label, &broken);
    }
}

#[test]
fn selected_chat_uses_fill() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    for (from, to) in [
        ("root.chosen ? Palette.control", "root.chosen && !Design.borderless ? Palette.control"),
        ("root.chosen ? Palette.control", "root.current ? Focus.cursor : root.chosen ? Palette.control"),
    ] {
        rejects_change("selected chat's background", row, from, to);
    }
}

#[test]
fn the_keyboard_cursor_shows_on_the_open_chat_too() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    for (from, to) in [
        ("border-width: root.current ?", "border-width: root.current && !root.chosen ?"),
        ("border-width: root.current ?", "border-width: Design.borderless ? 0px : root.current ?"),
        ("border-color: root.current ? Palette.focus", "border-color: root.current ? Palette.border"),
    ] {
        rejects_change("keyboard cursor", row, from, to);
    }
}

#[test]
fn sidebar_reserves_the_full_story_outline() {
    let row = include_str!("../../slint-app/ui/sidebar/row.slint");
    for (from, to) in [
        (
            "root.portrait-inset + root.indent",
            "root.side-pad + root.indent",
        ),
        (
            "selection.x + AvatarArt.ring-outset",
            "selection.x",
        ),
        ("AvatarArt.ring-outset + Space.pin", "AvatarArt.ring-outset"),
    ] {
        rejects_change("beside the Story ring", row, from, to);
    }
}

#[test]
fn story_mask_stays_centered_at_device_resolution() {
    let avatar = "component AgentAvatar inherits Rectangle {
        if root.ringed: Image {
            source: AvatarArt.ring(root.size + 2 * AvatarArt.ring-outset, Grid.u1, AvatarArt.revision);
            width: self.source.width * Grid.device;
            height: self.width;
            x: (root.size - self.width) / 2;
            y: (root.size - self.height) / 2;
            colorize: root.ring-color.with-alpha(root.ring-opacity);
        }
    }";
    rejects_change("C:", avatar, "self.source.width * Grid.device", "root.size");
    rejects_change(
        "C:",
        avatar,
        "(root.size - self.height) / 2",
        "-AvatarArt.ring-outset",
    );
    rejects_change(
        "C:",
        avatar,
        "2 * AvatarArt.ring-outset",
        "AvatarArt.ring-outset",
    );
}

#[test]
fn composer_controls_forward_the_frame_anchor() {
    rejects_change(
        "F:",
        "component TooltipArea inherits TouchArea {
        in property <length> anchor-top: self.absolute-position.y;
    }",
        "self.absolute-position.y",
        "self.y",
    );
    for name in ["ComposerReadout", "ComposerTool", "TipButton"] {
        let control = format!(
            "component {name} inherits Rectangle {{
            in property <length> anchor-top: self.absolute-position.y;
            TooltipArea {{ anchor-top: root.anchor-top; }}
        }}"
        );
        rejects_change(
            "F:",
            &control,
            "root.anchor-top",
            "self.absolute-position.y",
        );
    }
}

#[test]
fn ordinary_turns_and_composer_stop_stay_quiet() {
    let row = "component TranscriptRow inherits Rectangle { property <length> lane: Look.reading-lane(root.list-width); property <bool> byline: root.multi-speaker && root.authored; }";
    rejects_change("I:", row, "root.multi-speaker && ", "");
    let file = row.replace("root.multi-speaker &&", "(root.multi-speaker || root.message.wordless) &&");
    assert_ne!(file, row);
    rejects_change("I:", &file, "root.message.wordless", "root.outgoing");
    rejects_change("I:", &file, "(root.multi-speaker || root.message.wordless) && ", "");
    let composer = r#"component Composer inherits Rectangle {
        property <length> action-size: Math.min(Grid.u18, Design.target,
            Math.max(Grid.u12, root.composer-span / 2 - Space.tight));
        ComposerKey { accessible-id: "composer-stop"; width: root.action-size; height: root.action-size; }
    }"#;
    rejects_change("J:", composer, "Grid.u18", "Grid.u32");
    rejects_change("J:", composer, "root.composer-span / 2", "root.width / 2");
    rejects_change("J:", composer, " - Space.tight", "");
    rejects_change("J:", composer, "width: root.action-size", "width: Design.target");
    rejects_change("J:", composer, "height:", "y: Grid.u1; height:");
}
