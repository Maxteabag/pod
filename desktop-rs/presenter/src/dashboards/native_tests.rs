use super::*;
use clarp_core::{dashboards::native_artifact, update_feeds};
use serde_json::json;

#[test]
fn native_ui_saves_avoid_builtin_ids_and_invalid_title_characters() {
    assert_eq!(suggested_type_id("Pod Labs Command"), "pod-labs-command");
    assert_eq!(suggested_type_id("Report"), "view-report");
    assert_eq!(suggested_type_id("Data!"), "view-data");
    assert_eq!(suggested_type_id("3 jobs"), "view-3-jobs");
    assert_eq!(suggested_type_id("重要な結果"), "custom-view");
    let long = "a".repeat(63);
    assert_eq!(suggested_type_id(&format!("{long} b")), long);
    assert_eq!(suggested_type_id(&"a".repeat(90)).len(), 64);
}

#[test]
fn native_ui_tables_preserve_selection_on_value_changes_and_respect_opt_out() {
    let spec = dashboards::parse_native_spec(&json!({"blocks":[
        {"id":"status","type":"table","sortable":false,"filterable":false,
         "headers":["Zone","Load"],"rows":[["Beta",12],["Alpha",2]]}
    ]}))
    .unwrap();
    let key = project_native_blocks(&spec).0[0].key.clone();
    let mut state = NativeState::default();
    state.filters.insert(key.clone(), "missing".into());
    state.sort(key.clone(), 1);
    state
        .selections
        .insert(key, vec!["Alpha".into(), "4".into()]);
    let (blocks, _) = project_with_state(&spec, &state);
    let b = &blocks[0];
    assert_eq!(b.selected_row, Some(1));
    assert_eq!(b.table_rows.len(), 2);
    assert!(b.filter.is_empty() && b.sort_column.is_none());
}

#[test]
fn native_ui_numeric_order_survives_units_and_unicode_labels() {
    for (small, large) in [
        ("Worker 2", "worker 10"),
        ("Øst 7.9", "Øst 12.1"),
        ("12 ms", "101 ms"),
        ("-1.5", "-0.1"),
        ("Node 9007199254740992", "Node 9007199254740993"),
    ] {
        assert!(compare(small, large).is_lt());
        assert!(compare(large, small).is_gt());
    }
    assert!(compare("East 02", "east 2").is_eq());
}

#[test]
fn native_ui_bound_layout_and_stable_controls() {
    let mut row: serde_json::Value = serde_json::from_str(r#"{
        "type":"native_ui", "artifact_id":"a", "title":"Hosts",
        "payload":{"schema":"pod_ui_v1","revision":5,
            "definition":{"spec":{"blocks":[{"body":"{{secret}}"}]}},
            "spec":{"blocks":[{"body":"mobile"}]},
            "desktop_layout":{"blocks":[
                {"type":"filter_bar","id":"global"},
                {"type":"tabs","id":"pages","items":[
                    {"id":"first","title":"Start","blocks":[{"body":"Overview"}]},
                    {"id":"next","title":"Hosts","blocks":[
                        {"type":"collapsible","id":"details","blocks":[
                            {"type":"split","items":[
                                {"blocks":[{"type":"table","id":"hosts","headers":["Host","Load"],
                                    "rows":[["West","10"],["west","2"],["East","3"],["West","N/A"]]}]},
                                {"blocks":[{"type":"timeline","items":[
                                    {"title":"West","action":{"id":"probe","payload":{"index":1}}},
                                    {"title":"East","action":{"id":"unused"}}
                                ]}]}
                            ]}
                        ]}
                    ]}
                ]}
            ]}
        }
    }"#).unwrap();
    let full = native_artifact(&row).unwrap();
    update_feeds::flatten(&mut row);
    assert_eq!(native_artifact(&row).unwrap(), full);
    assert!(row.get("definition").is_none());
    let mut state = NativeState::default();
    let (initial, actions) = project_with_state(&full.spec, &state);
    assert_eq!(initial[2].body, "Overview");
    assert!(actions.is_empty());
    state
        .tabs
        .insert(initial[1].key.clone(), initial[1].choices[1].key.clone());
    state.filters.insert(initial[0].key.clone(), "WEST".into());
    let (closed, actions) = project_with_state(&full.spec, &state);
    assert!(actions.is_empty());
    state.expanded.insert(closed[2].key.clone(), true);
    let (open, actions) = project_with_state(&full.spec, &state);
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].action.payload, json!({"index":1}));
    let table = &open[3].lanes[0][0];
    assert_eq!(table.table_rows.len(), 3);
    state.sort(table.key.clone(), 1);
    state
        .selections
        .insert(table.key.clone(), table.table_rows[0].clone());
    row["desktop_layout"]["blocks"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"type":"divider"}));
    let (new, _) = project_with_state(&native_artifact(&row).unwrap().spec, &state);
    let sorted = &new[4].lanes[0][0];
    assert_eq!(sorted.table_rows[0][1], "2");
    assert_eq!(sorted.selected_row, Some(1));
    state.filters.insert(table.key.clone(), "10".into());
    let (filtered, _) = project_with_state(&full.spec, &state);
    assert_eq!(filtered[3].lanes[0][0].table_rows.len(), 1);
}

#[test]
fn pod_ui_v2_blocks_project_all_eight_types_and_chart_styles() {
    let spec = dashboards::parse_native_spec(&json!({
        "header": {
            "title": "Cluster v2",
            "subtitle": "Production",
            "badge": "Live",
            "badge_tone": "good",
            "badge_count": 7
        },
        "blocks": [
            {
                "type": "hero",
                "eyebrow": "DEPLOYMENT",
                "title": "All 12 nodes healthy",
                "subtitle": "Zero errors in the last hour",
                "badge": "v2.4",
                "tone": "good",
                "primary_action": {"type": "action", "id": "deploy", "label": "Deploy", "payload": {"env": "prod"}},
                "secondary_action": {"type": "refresh", "label": "Refresh"}
            },
            {
                "type": "grid",
                "columns": 2,
                "blocks": [
                    {"type": "kv", "title": "Runtime", "items": [
                        {"key": "Region", "value": "eu-north-1", "tone": "accent", "copyable": true}
                    ]},
                    {"type": "code", "title": "Last Log", "language": "rust", "code": "line1\nline2\nline3", "max_lines": 2, "copyable": true}
                ]
            },
            {
                "type": "disclosure",
                "id": "adv",
                "title": "Advanced",
                "subtitle": "Diagnostics",
                "badge": "2",
                "tone": "warn",
                "expanded": false,
                "blocks": [{"type": "card", "body": "Hidden details"}]
            },
            {
                "type": "tabs",
                "id": "views",
                "selected": "events",
                "tabs": [
                    {"id": "summary", "label": "Summary", "blocks": [{"type": "card", "body": "Overview"}]},
                    {"id": "events", "label": "Events", "badge": "3", "blocks": [
                        {"type": "timeline", "items": [
                            {"time": "10:42", "title": "Build green", "detail": "All suites passed", "badge": "OK", "tone": "good"}
                        ]}
                    ]}
                ]
            },
            {
                "type": "chart",
                "title": "Latency",
                "subtitle": "Last 5m",
                "style": "horizontal_bars",
                "unit": "ms",
                "items": [{"label": "p95", "value": 42, "tone": "good"}]
            },
            {
                "type": "input",
                "id": "cmd",
                "label": "Quick command",
                "placeholder": "Enter command...",
                "button_label": "Run",
                "action_id": "exec_cmd",
                "payload_key": "cmd"
            }
        ]
    }))
    .unwrap();

    assert_eq!(spec.header.as_ref().unwrap().badge_count, Some(7));
    let mut state = NativeState::default();
    let (blocks, actions) = project_with_state(&spec, &state);
    assert_eq!(blocks[0].kind, "hero");
    assert_eq!(blocks[0].eyebrow, "DEPLOYMENT");
    assert_eq!(blocks[0].actions.len(), 2);
    assert_eq!(actions.len(), 2);
    assert_eq!(actions[0].action.id, "deploy");
    assert_eq!(actions[0].label, blocks[0].actions[0].label);

    // Grid projects into a 2-lane band
    assert_eq!(blocks[1].kind, "columns");
    assert_eq!(blocks[1].lanes.len(), 2);
    assert_eq!(blocks[1].lanes[0][0].kind, "kv");
    assert!(blocks[1].lanes[0][0].rows[0].copyable);
    assert_eq!(blocks[1].lanes[1][0].kind, "code");
    assert_eq!(blocks[1].lanes[1][0].language, "rust");
    assert_eq!(blocks[1].lanes[1][0].max_lines, 2);

    // Disclosure starts collapsed
    assert_eq!(blocks[2].kind, "disclosure");
    assert_eq!(blocks[2].active, "false");
    assert_eq!(blocks[2].badge, "2");

    // Tabs respects `selected: "events"` and projects its timeline child
    assert_eq!(blocks[3].kind, "tabs");
    assert_eq!(blocks[3].choices[1].badge, "3");
    assert_eq!(blocks[4].kind, "timeline");
    assert_eq!(blocks[4].rows[0].time, "10:42");
    assert_eq!(blocks[4].rows[0].subtitle, "All suites passed");

    // Extended chart
    assert_eq!(blocks[5].kind, "chart");
    assert_eq!(blocks[5].style, "horizontal_bars");
    assert_eq!(blocks[5].subtitle, "Last 5m");
    assert_eq!(blocks[5].bars[0].value_label, "42 ms");

    // Input
    assert_eq!(blocks[6].kind, "input");
    assert_eq!(blocks[6].button_label, "Run");
    assert_eq!(blocks[6].action_id, "exec_cmd");
    assert_eq!(blocks[6].payload_key, "cmd");

    // Expanding disclosure reveals its inner card
    state.expanded.insert(blocks[2].key.clone(), true);
    let (expanded, _) = project_with_state(&spec, &state);
    assert_eq!(expanded[3].kind, "card");
    assert_eq!(expanded[3].body, "Hidden details");
}

#[test]
fn four_metrics_avoid_orphan_and_llm_aliases_parse_cleanly() {
    let spec = dashboards::parse_native_spec(&json!({
        "blocks": [
            {"type": "metrics", "items": [
                {"label": "A", "value": "1"}, {"label": "B", "value": "2"},
                {"label": "C", "value": "3"}, {"label": "D", "value": "4"}
            ]},
            {"type": "grid", "columns": 2, "items": [
                {"type": "kv", "items": [{"label": "Env", "value": "prod"}]},
                {"type": "input", "placeholder": "Ask...", "submit_label": "Go", "action_id": "ask"}
            ]},
            {"type": "tabs", "items": [
                {"id": "one", "title": "Tab One", "blocks": [{"type": "card", "body": "Hi"}]}
            ]}
        ]
    }))
    .unwrap();
    let (blocks, _) = project_native_blocks(&spec);
    // 4 metrics stay in a single 4-tile MetricGrid (4-up on wide, 2x2 on medium, never 3+1 orphan)
    assert_eq!(blocks[0].kind, "metrics");
    assert_eq!(blocks[0].metrics.len(), 4);
    assert_eq!(blocks[0].columns, 4);
    // grid.items flattened into 2 lanes, kv.label -> key, input.submit_label -> button_label
    assert_eq!(blocks[1].kind, "columns");
    assert_eq!(blocks[1].lanes[0][0].rows[0].title, "Env");
    assert_eq!(blocks[1].lanes[1][0].button_label, "Go");
    // tabs.items[].title -> label
    assert_eq!(blocks[2].choices[0].label, "Tab One");
}

#[test]
fn a_destructive_button_is_still_one_when_its_action_runs() {
    let spec: NativeDashboardSpec = clarp_core::dashboards::parse_native_spec(&json!({
        "blocks": [
            {"type": "actions", "items": [
                {"label": "Clear history", "style": "destructive", "action": {"type": "action", "id": "clear"}},
                {"label": "Reload", "action": {"type": "refresh"}},
            ]},
            {"type": "list", "items": [{"title": "Build", "action": {"type": "open_chat", "session": "rachel"}}]},
            {"type": "hero", "title": "Fleet", "primary_action": {
                "type": "action", "id": "stop", "label": "Stop all", "style": "destructive"}},
        ]
    }))
    .unwrap();
    let (blocks, actions) = project_with_state(&spec, &NativeState::default());
    let run: Vec<_> = actions
        .iter()
        .map(|item| (item.label.as_str(), item.is_destructive()))
        .collect();
    assert_eq!(run, [("Clear history", true), ("Reload", false), ("", false), ("Stop all", true)]);
    assert_eq!(blocks[1].rows[0].action_index, 2);
}
