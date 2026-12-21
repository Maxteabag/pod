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

#[test]
fn menu_highlights_and_waiting_actions_follow_inset_corners() {
    let menu = "component WorkspacePopover inherits Rectangle {
        Rectangle { accessible-id: \"workspace-popover\"; border-radius: Look.r-menu;
            VerticalLayout { padding: Space.small;
                Rectangle { accessible-role: button; border-radius: Look.r-option; }
            }
        }
    }";
    let queue = "component QueueStrip inherits Rectangle {
        Rectangle { accessible-id: \"steer-chip:\" + root.pane-id; border-radius: Design.card;
            ChipAction { border-radius: Look.inner-radius(parent.border-radius, parent.height, Space.tight); }
        }
    }";
    for good in [menu, queue] {
        inspect(good).unwrap();
    }
    for bad in [
        menu.replace("Look.r-option", "Look.r-card"),
        menu.replace("Look.r-menu", "Look.r-control"),
        menu.replace("Space.small", "Space.tight"),
        queue.replace(
            "Look.inner-radius(parent.border-radius, parent.height, Space.tight)",
            "Design.card",
        ),
    ] {
        assert!(
            inspect(&bad).unwrap_err().contains("inset corners"),
            "{bad}"
        );
    }
}

#[test]
fn a_division_or_a_fixed_list_cannot_replace_the_picker_measurement() {
    for items in ["root.labels", "[1,2,3,4,5,6,7,8]"] {
        let src = format!(
            "component Menu {{ HorizontalLayout {{ for item in {items}: PickerOption {{ width: parent.width / root.labels.length; }} }} }}"
        );
        assert!(inspect(&src).unwrap_err().contains("dynamic choices"));
    }
    let real = include_str!("../../slint-app/ui/composer/picker_grid.slint");
    inspect(real).unwrap();
    for mutation in [
        real.replace("measure.preferred-width", "Grid.u16"),
        real.replace("2 * Space.room", "2 * Space.pin"),
        real.replace("root.minimum + root.gap", "Grid.u11 + root.gap"),
        real.replace(
            "width: root.cell;",
            "width: root.width / root.labels.length;",
        ),
        real.replace("y: root.offset(i);", "y: 0px;"),
    ] {
        assert!(inspect(&mutation).unwrap_err().contains("measured grid"));
    }
}

#[test]
fn menu_descriptions_need_height_and_wrapping() {
    let good = "component Composer inherits Rectangle {
        for option in choices: Row {
            accessible-id: \"send-choice:\" + option.value;
            height: Math.max(Design.row-height, words.preferred-height);
            words := VerticalLayout {
                ChromeLabel { text: option.about; wrap: word-wrap; }
            }
        }
    }";
    inspect(good).unwrap();
    for mutation in [
        good.replace("words.preferred-height", "Grid.u20"),
        good.replace("word-wrap", "no-wrap"),
    ] {
        assert!(inspect(&mutation).unwrap_err().contains("description"));
    }
}

#[test]
fn job_glyphs_share_a_center_line_with_their_stop_actions() {
    let row = "component ProcessPopover inherits Rectangle {
        HorizontalLayout { cross-axis-alignment: center; ProcessGlyph { glyph-size: Grid.optical13; } }
    }";
    inspect(row).unwrap();
    for mutation in [
        row.replace("center", "start"),
        row.replace("glyph-size:", "y: Grid.pixel; glyph-size:"),
    ] {
        assert!(inspect(&mutation).unwrap_err().contains("process icons"));
    }
}

#[test]
fn scrolling_code_cannot_paint_over_the_frame_or_its_gutters() {
    let good = r#"component Block inherits VerticalLayout {
        Rectangle { x: Grid.u6; width: Math.max(0px, parent.width - 2 * self.x); clip: true;
            TextInput { accessible-id: "code-input"; }
        }
    }"#;
    inspect(good).unwrap();
    for mutation in [
        good.replace("Grid.u6", "Grid.pixel"),
        good.replace("clip: true;", ""),
        good.replace(" - 2 * self.x", ""),
    ] {
        assert!(inspect(&mutation).unwrap_err().contains("code inside"));
    }
}

#[test]
fn static_category_lists_can_also_lose_their_last_control() {
    let row = "component Settings { HorizontalLayout {
        for name in [\"All\",\"Keyboard\",\"Client & File\"]: CategoryPill { }
    } }";
    assert!(inspect(row).unwrap_err().contains("dynamic choices"));
}

#[test]
fn heading_markers_and_settings_arrows_belong_on_the_row_axis() {
    for component in ["Settings", "ArtifactPanelCanvasHeader", "ArtifactCard"] {
        let row = format!(
            "component {component} {{ background: Palette.screen; HorizontalLayout {{ Image {{ height: ChromeText.note; }} }} }}"
        );
        assert!(inspect(&row).unwrap_err().contains("vertical center"));
        inspect(&row.replace("Image {", "cross-axis-alignment: center; Image {")).unwrap();
    }
}

#[test]
fn release_artwork_cannot_share_the_remove_agent_bin() {
    let roles = include_str!("../../slint-app/ui/artifacts/models.slint");
    assert!(!roles.contains("../icons/release.svg"));
    assert!(!roles.contains("../icons/trash.svg"));
    assert!(roles.contains("../icons/release-tag.svg"));
}

#[test]
fn unpadded_replies_need_a_search_mark_outside_the_ink() {
    let old = "component MessageBubble inherits Rectangle {
        border-width: root.highlighted ? Space.pin : 0px;
    }";
    assert!(inspect(old).unwrap_err().contains("clear flush"));
}

#[test]
fn search_tint_and_accent_rail_both_leave_room_for_letters() {
    let src = include_str!("../../slint-app/ui/primitives.slint");
    inspect(src).unwrap();
    for (at, bad) in [
        ("!root.card || Design.borderless", "!root.card"),
        ("Space.tight : Space.room", "Space.tight : Space.tight"),
        ("x: -self.lead", "x: 0px"),
        (
            "parent.width + self.lead + root.mark-outset",
            "parent.width",
        ),
        (
            "parent.width - self.width : 0px",
            "parent.width - self.width - Space.normal : Space.normal",
        ),
        ("Grid.pixel : Space.pin", "Grid.pixel : Space.medium"),
    ] {
        let changed = src.replace(at, bad);
        assert_ne!(src, changed);
        let message = inspect(&changed).unwrap_err();
        assert!(message.contains("search"), "{at}: {message}");
    }
}

#[test]
fn a_warning_cannot_crowd_out_the_chat_name() {
    let source = "component Row {
        VerticalLayout {
            HorizontalLayout { ChromeLabel { text: root.chat.name; } }
            if root.chat.watch != \"\": ChromeLabel { text: root.chat.watch; wrap: word-wrap; }
        }
    }";
    inspect(source).unwrap();
    for broken in [
        source.replace("VerticalLayout", "HorizontalLayout"),
        source.replace("wrap: word-wrap;", "overflow: elide;"),
        source.replace("wrap: word-wrap;", "wrap: word-wrap; height: Grid.u10;"),
    ] {
        assert!(
            inspect(&broken).unwrap_err().contains("chat warning"),
            "{broken}"
        );
    }
}

#[test]
fn a_shortcut_must_still_fit_at_larger_type() {
    for label in ["key-cap", "value-text"] {
        let row = format!(
            "component Switcher {{
            Rectangle {{ width: {label}.preferred-width + Grid.u6; height: Grid.u11; }}
        }}"
        );
        let enough = format!("{label}.preferred-height + Space.small");
        for broken in [
            row.clone(),
            row.replace("Grid.u11", &format!("Math.min(Grid.u11, {enough})")),
            row.replace(
                "Grid.u11",
                &format!("Math.max(Grid.u11, {enough}) - Space.pin"),
            ),
            row.replace(
                "Grid.u11",
                &format!("{label}.preferred-height + Space.tight"),
            ),
        ] {
            assert!(
                inspect(&broken)
                    .unwrap_err()
                    .contains("grow with their text")
            );
        }
        inspect(&row.replace("Grid.u11", &format!("Math.max(Grid.u11, {enough})"))).unwrap();
        inspect(&row.replace(
            "Grid.u11",
            &format!("{label}.preferred-height + Space.normal"),
        ))
        .unwrap();
    }
}

#[test]
fn the_switcher_query_must_follow_the_caret() {
    let source = include_str!("../../slint-app/ui/switcher.slint");
    inspect(source).unwrap();
    for substitute in ["", "follow-caret: false;"] {
        let broken = source.replacen("follow-caret: true;", substitute, 1);
        assert_ne!(broken, source);
        assert!(
            inspect(&broken)
                .unwrap_err()
                .contains("switcher query caret")
        );
    }
}

#[test]
fn a_stacked_setting_keeps_the_distinguishing_end_of_its_value() {
    let source = include_str!("../../slint-app/ui/switcher.slint");
    inspect(source).unwrap();
    for (good, bad) in [
        (
            "limit: parent.width",
            "limit: panel.width - Grid.u40 - 4 * ChromeText.body",
        ),
        ("two-lines: root.wrap-settings", "two-lines: false"),
        (
            "13 * ChromeText.body + Grid.u40",
            "0 * ChromeText.body + Grid.u40",
        ),
        (
            "13 * ChromeText.body + Grid.u40",
            "10 * ChromeText.body + Grid.u40",
        ),
        (
            "root.compact && panel.width < 13 * ChromeText.body + Grid.u40",
            "false",
        ),
        ("root.two-lines ? word-wrap : no-wrap", "no-wrap"),
        (
            "width: Math.max(0px, parent.width - 2 * self.x)",
            "width: parent.width",
        ),
        (
            "3 * ChromeText.note) + Space.small",
            "ChromeText.note) + Space.small",
        ),
    ] {
        let broken = source.replacen(good, bad, 1);
        assert_ne!(broken, source, "{good}");
        let issues = inspect(&broken).unwrap_err();
        assert!(
            issues.contains("setting value") || issues.contains("grow with their text"),
            "{issues}"
        );
    }
}

#[test]
fn forms_and_keyboard_help_must_adapt_to_their_content() {
    for name in ["RenameAgentDialog", "AssignAgentDialog", "SkillsInspector"] {
        let form = format!("component {name} inherits Modal {{ card-height: Grid.u125; }}");
        assert!(inspect(&form).unwrap_err().contains("visible form"));
        inspect(&form.replace("Grid.u125", "form.preferred-height")).unwrap();
    }
    let filters = "component SkillsInspector inherits Modal {
        card-height: body.preferred-height;
        HorizontalLayout { Chip { } }
    }";
    assert!(inspect(filters).unwrap_err().contains("category grid"));
    let old = r#"component HelpOverlay {
        Rectangle {
            accessible-id: "help";
            height: content.preferred-height;
            HorizontalLayout { Text { text: item.keys; min-width: Grid.u36; } }
        }
    }"#;
    let issues = inspect(old).unwrap_err();
    assert!(
        issues.contains("bound keyboard help") && issues.contains("shared key-width"),
        "{issues}"
    );
}

#[test]
fn terminal_insets_do_not_leak_into_narrow_bubbles() {
    let source = "component TranscriptRow inherits Rectangle {
        property <length> lane: Look.reading-lane(root.list-width);
        property <length> side-pad: !root.padded ? 0px : Math.min(root.envelope / 8,
            root.list-width < Grid.u75 ? Space.tight : root.envelope);
    }";
    for cap in ["Space.tight", "Space.small", "Grid.u3"] {
        let cramped = source.replace("Space.tight", cap);
        assert!(inspect(&cramped).unwrap_err().contains("bubble inset"));
    }
    inspect(&source.replace("Space.tight", "Space.normal")).unwrap();
    inspect(&source.replace("Grid.u75 ?", "Grid.u75 && !Design.bubbles ?")).unwrap();
}

#[test]
fn keyboard_help_requires_a_keyboard_path_to_the_last_shortcut() {
    let source = include_str!("../../slint-app/ui/chrome_overlays.slint");
    inspect(source).unwrap();
    for mutation in [
        "Key.PageDown",
        "Key.PageUp",
        "Key.End",
        "Key.Home",
        "self.focus()",
    ] {
        let broken = source.replace(mutation, "unbound");
        assert!(
            inspect(&broken)
                .unwrap_err()
                .contains("reachable from the keyboard"),
            "{mutation}"
        );
    }
}

#[test]
fn names_in_a_skill_list_can_use_another_line() {
    let list = "component SkillsInspector inherits Modal {
        card-height: body.preferred-height;
        Text { text: item.name; wrap: word-wrap; }
    }";
    inspect(list).unwrap();
    for broken in ["overflow: elide;", "wrap: no-wrap;", ""] {
        assert!(
            inspect(&list.replace("wrap: word-wrap;", broken))
                .unwrap_err()
                .contains("wrap the skill name")
        );
    }
}

#[test]
fn the_header_spans_the_column_with_one_bottom_divider() {
    let pane = include_str!("../../slint-app/ui/workspace/pane.slint");
    inspect(pane).unwrap();
    let (_, header) = pane.split_once("PaneHeader {").unwrap();
    for (original, wrong) in [
        ("border-radius: 0px;", "border-radius: Grid.u6;"),
        ("width: parent.width;", "width: transcript.width;"),
        ("x: 0px;", "x: Space.normal;"),
    ] {
        let broken = pane.replace(header, &header.replacen(original, wrong, 1));
        assert!(
            inspect(&broken).unwrap_err().contains("square header"),
            "{original}"
        );
    }

    let header = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    inspect(header).unwrap();
    for (original, wrong, reason) in [
        (
            "header-divider :=",
            "if Design.glass: Rectangle { border-width: Design.stroke; } header-divider :=",
            "nested frames",
        ),
        (
            "y: parent.height - Grid.pixel;",
            "y: Space.pin;",
            "pin the header divider",
        ),
        (
            "width: parent.width;",
            "width: parent.width - Space.normal;",
            "one full-width header divider",
        ),
        (
            "header-divider :=",
            "Rectangle { x: 0px; y: parent.height - Grid.pixel; width: parent.width; height: Grid.pixel; } header-divider :=",
            "one full-width header divider",
        ),
    ] {
        let broken = header.replace(original, wrong);
        assert!(
            inspect(&broken).is_err_and(|error| error.contains(reason)),
            "{wrong}: {reason}"
        );
    }
}

#[test]
fn painted_edges_are_separate_from_the_outer_container() {
    let sidebar = include_str!("../../slint-app/ui/sidebar.slint");
    let list = include_str!("../../slint-app/ui/skills_inspector.slint");
    for (source, start, old, reason) in [
        (
            sidebar,
            "primary: false;",
            "primary: true;",
            "notification preference",
        ),
        (
            list,
            "padding-right: Space.large;",
            "padding-right: Space.room;",
            "scrollbar gutter",
        ),
    ] {
        inspect(source).unwrap();
        let broken = source.replace(start, old);
        assert!(inspect(&broken).unwrap_err().contains(reason), "{reason}");
    }
}

#[test]
fn a_minimum_split_cannot_pay_for_gutters_with_action_width() {
    let header = include_str!("../../slint-app/ui/workspace/pane_header.slint");
    inspect(header).unwrap();
    for (binding, wrong) in [
        ("self.tight ? Space.pin", "self.tight ? Space.tight"),
        ("self.narrow ? Space.tight", "self.narrow ? Space.small"),
        ("self.narrow ? Space.normal", "self.narrow ? Space.room"),
        ("self.width < Grid.u48", "self.width < Grid.u44"),
    ] {
        let broken = header.replace(binding, wrong);
        assert!(
            inspect(&broken)
                .unwrap_err()
                .contains("three header targets"),
            "{binding}"
        );
    }
}

#[test]
fn cost_badges_and_modules_have_room_inside_the_scroll_view() {
    let panel = include_str!("../../slint-app/ui/modules_panel.slint");
    inspect(panel).unwrap();
    for (from, to, rule) in [
        (
            "padding-right: Space.large;",
            "padding-right: Space.tight;",
            "scrollbar gutter",
        ),
        (
            "padding-right: Space.medium;",
            "padding-right: Space.pin;",
            "module badge corner",
        ),
        (
            "Look.inner-radius(root.border-radius, root.height, Space.medium)",
            "Look.r-chip",
            "module badge corner",
        ),
    ] {
        assert!(
            inspect(&panel.replace(from, to))
                .unwrap_err()
                .contains(rule),
            "{from}"
        );
    }
}

#[test]
fn accessory_gutters_leave_text_room_in_tiny_panes() {
    let row = include_str!("../../slint-app/ui/transcript/row.slint");
    inspect(row).unwrap();
    for (from, to) in [
        ("3 * ChatText.body", "ChatText.body"),
        ("root.action-size + Space.pin", "Grid.u14"),
        (
            "/ (Grid.u16 * ChatText.scale)",
            "/ (Grid.u4 * ChatText.scale)",
        ),
        (") * root.prompt-fit;", ");"),
        ("ChatText.scale * root.prompt-fit,", "ChatText.scale,"),
        (") * root.prompt-fit : 0px", ") : 0px"),
    ] {
        assert!(row.contains(from), "missing fixture: {from}");
        assert!(
            inspect(&row.replace(from, to))
                .unwrap_err()
                .contains("short words"),
            "{from}"
        );
    }
}

#[test]
fn a_small_bubble_percentage_cannot_consume_the_message_column() {
    let row = include_str!("../../slint-app/ui/transcript/row.slint");
    inspect(row).unwrap();
    for denied in [
        "root.lane * Look.bubble-share",
        "Math.max(root.lane * Look.bubble-share, 3 * ChatText.body)",
    ] {
        let bad = row.replace(
            "Math.max(root.lane * Look.bubble-share, 3 * ChatText.body + 2 * Space.normal)",
            denied,
        );
        assert!(inspect(&bad).unwrap_err().contains("reserve a short word"));
    }
}

#[test]
fn outgoing_copy_cannot_share_the_scrollbar_hit_target() {
    let row = include_str!("../../slint-app/ui/transcript/row.slint");
    inspect(row).unwrap();
    for (from, to) in [
        (
            "Math.max(root.gutter, root.track-space + root.band-edge)",
            "root.guard-track || root.tight-track ? Math.max(root.gutter, root.track-space + root.band-edge) : root.gutter",
        ),
        (": root.mark-room;", ": Space.tight;"),
        (
            "mark-room: root.track-space > 0px",
            "mark-room: root.track-space > root.gutter",
        ),
        ("(Grid.u75 - Space.room)", "Grid.u75"),
        (
            "Space.tight, Space.room) : 0px",
            "Space.tight, Space.tight) : 0px",
        ),
        (
            "root.list-width - root.left-edge - root.right-edge",
            "root.lane",
        ),
        (
            "root.track-space > root.gutter",
            "root.track-space > root.lane",
        ),
        ("root.track-space + root.band-edge", "root.band-edge"),
        ("root.gutter < root.track-space + Space.tight", "false"),
    ] {
        assert!(row.contains(from), "missing fixture: {from}");
        assert!(
            inspect(&row.replace(from, to))
                .unwrap_err()
                .contains("Copy target clear"),
            "{from}"
        );
    }
}

#[test]
fn a_narrow_pair_reserves_the_copy_slot_beside_the_sender() {
    let row = include_str!("../../slint-app/ui/transcript/row.slint");
    inspect(row).unwrap();
    for (from, to) in [
        ("root.tight-copy && root.byline", "false"),
        (
            "root.byline-copy ? root.action-size",
            "false ? root.action-size",
        ),
        ("!root.align-end || root.byline-copy", "!root.align-end"),
    ] {
        assert!(row.contains(from), "missing fixture: {from}");
        assert!(
            inspect(&row.replace(from, to))
                .unwrap_err()
                .contains("narrow Pair bubble"),
            "{from}"
        );
    }
}

#[test]
fn a_compact_clock_needs_room_below_the_actual_copy_target() {
    let row = include_str!("../../slint-app/ui/transcript/row.slint");
    inspect(row).unwrap();
    // Keep the normal parent width and delete the entire extension.
    let start = row
        .find("width: parent.width + (parent.y + self.y")
        .unwrap();
    let end = start + row[start..].find(';').unwrap();
    let mut truncated = row.to_owned();
    truncated.replace_range(start..end, "width: parent.width");
    assert!(inspect(&truncated).unwrap_err().contains("entire button"));
    for (from, to, rule) in [
        (
            "root.outgoing && root.lane < Grid.u48",
            "root.align-end && root.lane < Grid.u48",
            "in every compact stream",
        ),
        (
            "root.tight-track && root.reply-body && root.content-width < root.clock-width",
            "root.tight-track && root.reply-body && root.content-width < ChatText.note",
            "in every compact stream",
        ),
        (
            "root.align-end && root.content-width < root.clock-width",
            "root.align-end && root.content-width < ChatText.note",
            "in every compact stream",
        ),
        (
            "root.narrow-prompt || root.content-width < root.clock-width",
            "root.narrow-prompt",
            "in every compact stream",
        ),
        (
            "root.outgoing && root.lane < Grid.u48",
            "root.outgoing && root.lane < Grid.u48 && root.align-end",
            "in every compact stream",
        ),
        (
            "parent.y + self.y >= root.copy-top + root.action-size",
            "parent.y >= root.action-size",
            "entire button",
        ),
        ("y: parent.clearance;", "y: 0px;", "entire button"),
        (
            "root.icon-room - (root.narrow-prompt",
            "0px - (root.narrow-prompt",
            "entire button",
        ),
        (
            "Math.min(root.available, root.clock-width)",
            "root.content-width",
            "full lane",
        ),
    ] {
        assert!(row.contains(from), "missing fixture: {from}");
        assert!(
            inspect(&row.replace(from, to)).unwrap_err().contains(rule),
            "{from}"
        );
    }
}

#[test]
fn inactive_janitor_fields_must_leave_the_layout() {
    let panel = include_str!("../../slint-app/ui/modules_panel.slint");
    inspect(panel).unwrap();
    for (branch, hidden) in [
        (
            "if !root.editor.uses-model: HorizontalLayout {",
            "HorizontalLayout { visible: !root.editor.uses-model;",
        ),
        (
            "if root.editor.uses-model: VerticalLayout {",
            "VerticalLayout { visible: root.editor.uses-model;",
        ),
        (
            "if root.editor.managed: VerticalLayout {",
            "VerticalLayout { visible: root.editor.managed;",
        ),
        (
            "if root.editor.show-model-interval: VerticalLayout {",
            "VerticalLayout { visible: root.editor.show-model-interval;",
        ),
    ] {
        let broken = panel.replacen(branch, hidden, 1);
        assert_ne!(broken, panel, "{branch}");
        assert!(
            inspect(&broken)
                .unwrap_err()
                .contains("inactive janitor fields"),
            "{branch}"
        );
    }
}

#[test]
fn policy_and_cost_yield_before_module_names_break() {
    let panel = include_str!("../../slint-app/ui/modules_panel.slint");
    inspect(panel).unwrap();
    for from in ["title", "status", "policy-size", "cost-size"] {
        let bad = panel.replace(&format!("{from}.preferred-width"), "Grid.pixel");
        assert!(
            inspect(&bad)
                .unwrap_err()
                .contains("measure the module title"),
            "{from}"
        );
    }
    for (from, to, rule) in [
        (
            "root.inline-width > root.width",
            "false",
            "measure the module title",
        ),
        (
            "if !root.stacked: Badge",
            "if true: Badge",
            "move the module badges",
        ),
        ("spacing: Space.tight;", "spacing: 0px;", "field label"),
    ] {
        assert!(panel.contains(from), "missing fixture: {from}");
        assert!(
            inspect(&panel.replace(from, to))
                .unwrap_err()
                .contains(rule),
            "{from}"
        );
    }
}

#[test]
fn canvas_tools_allow_for_the_full_type_height_even_without_a_width_limit() {
    let source = include_str!("../../slint-app/ui/artifact_panel/pills.slint");
    inspect(source).unwrap();
    for measure in [
        "content.preferred-height + Space.small",
        "pill-text.preferred-height + Space.small",
        "inner.preferred-height + Space.small",
        "strip.natural-height",
    ] {
        let fixed = source.replace(measure, "Grid.u11");
        assert_ne!(fixed, source);
        assert!(inspect(&fixed).unwrap_err().contains("canvas tools"));
    }
    let conditional = source.replace(
        "Math.max(Grid.u12, content.preferred-height + Space.small)",
        "root.label-limit < Grid.unbounded ? Math.max(Grid.u12, content.preferred-height + Space.small) : Grid.u12",
    );
    assert!(inspect(&conditional).unwrap_err().contains("canvas tools"));
}
