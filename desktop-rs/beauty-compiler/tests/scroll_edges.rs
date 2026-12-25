#![cfg(feature = "slint-audit")]
use beauty_compiler::purity::inspect;

// Mutate the same bindings that draw the desktop. A passing synthetic
// component would say nothing about detached click targets in the window.
fn rejects(source: &str, good: &str, bad: &str, reason: &str) {
    inspect(source).unwrap();
    let changed = source.replace(good, bad);
    assert_ne!(changed, source, "missing mutation site {good}");
    let errors = inspect(&changed).unwrap_err();
    assert!(errors.contains(reason), "{errors}");
}

#[test]
fn whole_menu_rows_leave_a_stationary_gutter() {
    let ui = include_str!("../../slint-app/ui/agent_controls.slint");
    rejects(
        ui,
        "Math.min(8, root.model.length) * Grid.u16 + Space.room",
        "Math.min(root.model.length * Grid.u16 + Grid.u5, Grid.u138)",
        "whole rows",
    );
    rejects(
        ui,
        " - (root.model.length > 8 ? Space.large : 0px)",
        "",
        "scrollbar gutter",
    );
    rejects(
        ui,
        "margin: Space.small;",
        "margin: Space.pin;",
        "scrollbar gutter",
    );
}

#[test]
fn controls_cannot_share_the_scrollbar_hit_target() {
    let keys = include_str!("../../slint-app/ui/dialogs.slint");
    rejects(
        keys,
        "root.rows.length * Grid.u18 > self.height ? Space.large",
        "root.rows.length * Grid.u18 > self.height ? Space.room",
        "scrollbar gutter",
    );
    let jobs = include_str!("../../slint-app/ui/processes.slint");
    rejects(
        jobs,
        "process-scroll.visible-width - Space.large",
        "process-scroll.visible-width",
        "stop actions",
    );
    rejects(
        jobs,
        "margin: Space.normal;",
        "margin: 0px;",
        "scrollbar gutter",
    );
    rejects(
        jobs,
        "vertical-scrollbar-policy: always-off",
        "vertical-scrollbar-policy: always-on",
        "scrollbar gutter",
    );
}

#[test]
fn chat_drag_and_paint_share_the_inset_travel() {
    let ui = include_str!("../../slint-app/ui/transcript/overlays.slint");
    rejects(
        ui,
        "root.end-inset + root.travel * root.scroll-place",
        "(parent.height - self.height) * root.scroll-place",
        "both ends",
    );
    rejects(
        ui,
        "self.height - 2 * self.end-inset",
        "self.height",
        "inset span",
    );
    rejects(
        ui,
        "Math.max(Grid.pixel, root.travel)",
        "Math.max(Grid.pixel, parent.height - parent.thumb-height)",
        "seek with",
    );
    rejects(
        ui,
        "Look.inner-radius(parent.border-radius, parent.width, root.end-inset)",
        "self.width / 2",
        "both ends",
    );
}

#[test]
fn inactive_native_ink_and_arrow_overlap_are_rejected() {
    let rail = include_str!("../../slint-app/ui/kit/list_scrollbar.slint");
    rejects(
        rail,
        "background: Palette.muted;",
        "background: Palette.control;",
        "verified thumb ink",
    );
    rejects(
        rail,
        "root.end-inset + root.travel * root.position",
        "root.travel * root.position",
        "arrow slots",
    );
}

#[test]
fn more_actions_must_wrap_to_the_available_width() {
    let header = include_str!("../../slint-app/ui/artifact_panel/header.slint");
    rejects(
        header,
        "PanelMenuRow {\n                    room: options.width;",
        "PanelMenuRow {\n                    room: Grid.unbounded;",
        "wrap the audio action",
    );
    let pills = include_str!("../../slint-app/ui/kit/flow_action.slint");
    rejects(
        pills,
        "height: Math.max(root.button-height, caption.preferred-height + 2 * Space.tight);",
        "height: Grid.u12;",
        "entire wrapped action",
    );
    rejects(
        pills,
        "wrap: word-wrap;",
        "wrap: no-wrap;",
        "entire wrapped action",
    );
}

#[test]
fn the_control_next_to_a_track_cannot_take_its_pointer_events() {
    let pane = include_str!("../../slint-app/ui/workspace/pane.slint");
    rejects(
        pane,
        "transcript.scrollbar-space + Space.small",
        "Grid.u7",
        "Jump to latest",
    );
    // The stop confirmation: its full-width line sits above Keep and Stop.
    // Found by structure, so re-indenting the popover cannot hide the guard.
    let prompt = include_str!("../../slint-app/ui/processes.slint");
    let text = prompt.find("text: root.confirm;").expect("confirmation text") + "text: root.confirm;".len();
    let column = prompt[..text].rfind("VerticalLayout {").expect("confirmation column");
    let site = &prompt[column..text];
    assert!(site.contains("padding: Space.medium;") && site.matches('{').count() == 2, "{site}");
    rejects(prompt, site, "HorizontalLayout { Text { text: root.confirm;", "full line above");
    let bar = include_str!("../../slint-app/ui/kit/list_scrollbar.slint");
    rejects(
        bar,
        "root.height >= Grid.u32",
        "root.height >= Grid.u24",
        "thumb travel",
    );
}

#[test]
fn virtual_and_popup_selections_stay_reachable() {
    let ui = include_str!("../../slint-app/ui/agent_controls.slint");
    rejects(ui, "Look.reveal(", "lost-reveal(", "selected choice");
    let keys = include_str!("../../slint-app/ui/dialogs.slint");
    rejects(
        keys,
        "changed visible-height => { root.reveal-current(); }",
        "",
        "current key binding",
    );
}

#[test]
fn short_launch_sheets_preserve_the_contact_and_both_actions() {
    let hub = include_str!("../../slint-app/ui/launch.slint");
    rejects(
        hub,
        "height: parent.height;",
        "height: Grid.u310;",
        "launch choices",
    );
    rejects(
        hub,
        "ScrollBehavior.instant",
        "ScrollBehavior.smooth",
        "pending focus motion",
    );
    rejects(
        hub,
        "changed navigation => { body.reveal(self.area); }",
        "",
        "reveal contact search",
    );
    rejects(
        hub,
        "changed visible-height => { self.reveal-contact(); }",
        "",
        "selected contact",
    );
    rejects(
        hub,
        "if LaunchHub.connected && !LaunchHub.choosing-directory: HorizontalLayout {",
        "if LaunchHub.connected && !LaunchHub.choosing-directory: ScrollView {",
        "outside the scrolling fields",
    );
}

#[test]
fn launch_status_leaves_the_scrollbar_clear() {
    let canvas = include_str!("../../slint-app/ui/workspace/instant_canvas.slint");
    rejects(
        canvas,
        "root.height - self.y - Space.normal",
        "root.height - self.y",
        "launch status and the composer",
    );
    rejects(
        canvas,
        "width: root.stage-w + Space.large;",
        "width: root.stage-w + Space.medium;",
        "beside the launch status",
    );
    rejects(
        canvas,
        "notice := VerticalLayout {\n            x: 0px;",
        "notice := VerticalLayout {",
        "beside the launch status",
    );
    rejects(
        canvas,
        "width: root.stage-w;",
        "width: stage.visible-width;",
        "beside the launch status",
    );
}

#[test]
fn selecting_a_start_folder_reveals_the_exact_workspace() {
    let start = include_str!("../../slint-app/ui/launch/start_dialog.slint");
    rejects(
        start,
        "form.reveal(workspace.y, workspace.height);",
        "form.reveal(0px, 0px);",
        "selected workspace",
    );
    rejects(start, "workspace.cursor-to-end();", "", "path ending");
    rejects(start, "workspace.focus();", "", "path ending");
    rejects(start, "follow-caret: true;", "", "path ending");
    rejects(
        start,
        "root.choose-folder(path);",
        "StartAgent.workspace-chosen(path);",
        "both folder lists",
    );
    rejects(
        start,
        "hint: folder.path;",
        "hint: folder.label;",
        "same folder",
    );
    rejects(
        start,
        "root.chosen(folder.path);",
        "root.chosen(folder.label);",
        "same folder",
    );
}

#[test]
fn the_selected_path_can_scroll_inside_the_field() {
    let fields = include_str!("../../slint-app/ui/fields.slint");
    rejects(fields, "Look.reveal(", "no-reveal(", "text viewport");
    rejects(
        fields,
        "self.preferred-width + self.caret-room",
        "parent.width",
        "text viewport",
    );
    rejects(fields, "self.caret-x = position.x;", "", "text viewport");
}

#[test]
fn the_field_outline_cannot_replace_the_inset_clip() {
    let fields = include_str!("../../slint-app/ui/fields.slint");
    // Leave the outer clip on in both mutations.
    let inner = "clip: true;\n        if root.text";
    for replacement in ["if root.text", "clip: false;\n        if root.text"] {
        rejects(fields, inner, replacement, "both field insets");
    }
    rejects(
        fields,
        "parent.width - self.x - Design.input-inset",
        "parent.width - self.x",
        "both field insets",
    );
}

#[test]
fn launch_mcp_choices_measure_names_and_wrapped_lines() {
    let start = include_str!("../../slint-app/ui/launch/start_dialog.slint");
    for measure in ["names.preferred-width", "lines.preferred-height"] {
        rejects(start, measure, "Grid.u15", "full MCP name");
    }
}

#[test]
fn open_selector_receives_navigation_before_the_hub_can_submit() {
    let controls = include_str!("../../slint-app/ui/agent_controls.slint");
    for key in ["Key.UpArrow", "Key.DownArrow", "Key.Return", "Key.Escape"] {
        rejects(controls, key, "Key.Delete", "keyboard navigation");
    }
}

#[test]
fn pointer_return_focus_is_specific_to_launch() {
    for ui in [
        include_str!("../../slint-app/ui/launch.slint"),
        include_str!("../../slint-app/ui/launch/start_dialog.slint"),
    ] {
        rejects(ui, "focus-on-open: true;", "", "restore launch keys");
    }
    let controls = include_str!("../../slint-app/ui/agent_controls.slint");
    rejects(
        controls,
        "if (root.focus-on-open) { focus-scope.focus(); }",
        "focus-scope.focus();",
        "keep pointer focus opt-in",
    );
}

#[test]
fn a_reused_label_cannot_replace_an_open_catalog_choice() {
    let controls = include_str!("../../slint-app/ui/agent_controls.slint");
    for guard in [
        "root.option-ids[choice.index] == choice.id",
        "root.source-id == choice.source-id",
        "root.parent-id == choice.parent-id",
        "root.model[choice.index] == choice.label",
    ] {
        rejects(controls, guard, "true", "verify preview identity");
    }
    rejects(
        controls,
        "PointerEventKind.down",
        "PointerEventKind.up",
        "verify preview identity",
    );
    for input in ["choices.preview", "self.pressed-choice"] {
        rejects(
            controls,
            &format!("choose({input})"),
            "choose(root.choice-at(idx))",
            "verify preview identity",
        );
    }
    for (source, bridge) in [
        (include_str!("../../slint-app/ui/launch.slint"), "LaunchHub"),
        (
            include_str!("../../slint-app/ui/launch/start_dialog.slint"),
            "StartAgent",
        ),
        (
            include_str!("../../slint-app/ui/profile.slint"),
            "ProfileBridge",
        ),
    ] {
        for kind in ["model", "effort"] {
            let ids = format!("option-ids: {bridge}.{kind}-ids;");
            rejects(source, &ids, "", "bind catalog choices");
        }
        let parent = format!("parent-id: {bridge}.choice-model;");
        let provider = format!("source-id: {bridge}.choice-provider;");
        rejects(source, &parent, r#"parent-id: "";"#, "bind catalog choices");
        rejects(
            source,
            &provider,
            r#"source-id: "";"#,
            "bind catalog choices",
        );
    }
    rejects(
        include_str!("../../slint-app/ui/launch/start_dialog.slint"),
        "option-ids: StartAgent.backend-ids;",
        "",
        "bind catalog choices",
    );
}
