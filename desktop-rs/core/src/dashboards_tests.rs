use super::*;
use serde_json::json;

#[test]
fn parses_and_sorts_dashboard_list() {
    let raw = json!({
        "dir": "/var/lib/clarp/dashboards",
        "dashboards": [
            {"id": "z-board", "title": "Z Board", "kind": "html", "order": 20},
            {"id": "fleet-health", "title": "Fleet Health", "kind": "native", "order": 10, "refresh_interval_sec": 30, "has_command": true}
        ]
    });
    let list = parse_list(raw.as_object().unwrap());
    assert_eq!(list.dir, "/var/lib/clarp/dashboards");
    assert_eq!(list.dashboards.len(), 2);
    assert_eq!(list.dashboards[0].id, "fleet-health");
    assert_eq!(list.dashboards[0].kind, DashboardKind::Native);
    assert!(list.dashboards[0].has_command);
    assert_eq!(list.dashboards[1].id, "z-board");
    assert_eq!(list.dashboards[1].kind, DashboardKind::Html);
}

#[test]
fn native_ui_empty_reading_replaces_controls_without_losing_the_generator() {
    let mut row = json!({"artifact_id":"a","type":"native_ui","payload":{
        "schema":"pod_ui_v1","revision":1,"has_command":true,"refresh_interval_sec":5,
        "spec":{"blocks":[{"type":"list","items":[]}]}
    }});
    let first = native_artifact(&row).unwrap();
    assert!(first.spec.is_empty() && first.has_command);
    assert_eq!(first.refresh_interval_sec, 5);
    row["payload"]["spec"]["blocks"][0]["items"] = json!([
        {"title":"Details","action":{"type":"open_chat","session":"demo"}}
    ]);
    row["payload"]["revision"] = json!(2);
    assert!(!native_artifact(&row).unwrap().spec.is_empty());
    row["payload"]["desktop_layout"] = json!({"blocks":[{"type":"list","items":[]}]});
    row["payload"]["revision"] = json!(3);
    let empty = native_artifact(&row).unwrap();
    assert_eq!(empty.revision, 3);
    assert!(empty.spec.is_empty());
    row["payload"]["desktop_layout"] = json!({"sections":[]});
    assert!(native_artifact(&row).unwrap().spec.is_empty());
    row["payload"]["desktop_layout"] = json!({"unexpected":true});
    assert!(native_artifact(&row).is_none());
}

#[test]
fn native_ui_gallery_parses_on_both_dashboard_and_artifact_paths() {
    let raw: Value = serde_json::from_str(include_str!(
        "../../../contract/fixtures/pod-ui-gallery.json"
    ))
    .unwrap();
    let narrow = parse_native_spec(&raw["spec"]).unwrap();
    assert_eq!(narrow.sections.len(), 3);
    assert_eq!(
        narrow
            .sections
            .iter()
            .map(|s| s.blocks.len())
            .collect::<Vec<_>>(),
        [3, 4, 6]
    );
    let detail = json!({"id":"lab","kind":"native","spec":raw["spec"]});
    assert_eq!(
        parse_detail(detail.as_object().unwrap())
            .unwrap()
            .spec
            .unwrap(),
        narrow
    );
    let wide = parse_native_spec(&raw["desktop_layout"]).unwrap();
    let item = json!({"artifact_id":"item","type":"native_ui","payload":{
        "schema":"pod_ui_v1","revision":5,"spec":raw["spec"],"desktop_layout":raw["desktop_layout"]}});
    assert_eq!(native_artifact(&item).unwrap().spec, wide);
    assert_eq!(wide.sections[0].blocks.len(), 2);
}

#[test]
fn parses_full_native_dashboard_spec_all_blocks() {
    let raw = json!({
        "id": "fleet-health",
        "title": "Fleet Health",
        "subtitle": "Host vitals",
        "kind": "native",
        "has_command": true,
        "has_action_command": true,
        "spec": {
            "header": {"title": "Fleet Health", "subtitle": "Live", "badge": "Healthy", "badge_tone": "good"},
            "blocks": [
                {"type": "pills", "items": [{"label": "Host OK", "tone": "good"}, {"label": "2 active", "tone": "accent"}]}
            ],
            "sections": [
                {
                    "title": "Vitals",
                    "blocks": [
                        {"type": "metrics", "columns": 2, "items": [
                            {"label": "Load", "value": "0.42", "delta": "Normal", "tone": "good"},
                            {"label": "Memory", "value": "54%", "delta": "17/32 GB", "tone": "accent"}
                        ]},
                        {"type": "progress", "items": [
                            {"label": "Root Disk", "value": 61, "max": 100, "detail": "61% used", "tone": "warn"}
                        ]},
                        {"type": "chart", "title": "Requests", "items": [
                            {"label": "Mon", "value": 12, "tone": "accent"},
                            {"label": "Tue", "value": 24, "tone": "good"}
                        ]},
                        {"type": "list", "items": [
                            {"title": "Builder", "subtitle": "Working", "value": "12m", "badge": "Active", "tone": "good", "action": {"type": "open_chat", "session": "builder-agent"}}
                        ]},
                        {"type": "table", "headers": ["Host", "State"], "rows": [["workstation", "live"], ["studio", "live"]]},
                        {"type": "card", "title": "Notes", "body": "All checks nominal.", "tone": "info"},
                        {"type": "divider"},
                        {"type": "actions", "items": [
                            {"label": "Refresh", "style": "primary", "action": {"type": "refresh"}},
                            {"label": "Check", "style": "secondary", "action": {"type": "action", "id": "check", "payload": {"quick": "1"}}}
                        ]}
                    ]
                }
            ]
        }
    });
    let detail = parse_detail(raw.as_object().unwrap()).expect("parses detail");
    assert_eq!(detail.summary.id, "fleet-health");
    let spec = detail.spec.expect("has native spec");
    assert_eq!(spec.header.as_ref().unwrap().badge, "Healthy");
    assert_eq!(
        spec.header.as_ref().unwrap().badge_tone,
        DashboardTone::Good
    );
    assert_eq!(spec.sections.len(), 2);
    assert_eq!(spec.sections[0].blocks.len(), 1);
    assert_eq!(spec.sections[1].blocks.len(), 8);
    match &spec.sections[1].blocks[1] {
        NativeDashboardBlock::Progress { items } => {
            assert!((items[0].ratio() - 0.61).abs() < 1e-6);
        }
        other => panic!("expected progress block, got {other:?}"),
    }
}

#[test]
fn parses_html_dashboard_and_extracts_preview() {
    let raw = json!({
        "id": "focus-timer",
        "title": "Focus Timer",
        "kind": "html",
        "html": "<html><head><title>Focus</title><style>body{color:red}</style></head><body><h1>Deep Work</h1><p>25:00 ready</p><script>console.log('hi')</script></body></html>"
    });
    let detail = parse_detail(raw.as_object().unwrap()).expect("parses html detail");
    assert_eq!(detail.summary.kind, DashboardKind::Html);
    let preview = html_text_preview(detail.html.as_deref().unwrap(), 100);
    assert_eq!(preview, "Focus Deep Work 25:00 ready");
}

#[test]
fn parses_action_result_fallbacks() {
    let res = parse_action_result(
        json!({"ok": true, "action": "check", "stdout": "All green", "refresh": true})
            .as_object()
            .unwrap(),
    );
    assert!(res.ok);
    assert_eq!(res.message, "All green");
    assert!(res.refresh);
}

#[test]
fn parses_pod_ui_v2_blocks_and_envelope() {
    let row = json!({
        "artifact_id": "v2-demo",
        "type": "native_ui",
        "title": "Pod UI v2",
        "payload": {
            "schema": "pod_ui_v2",
            "revision": 3,
            "spec": {
                "header": {"title": "Ops", "badge": "Live", "badge_tone": "good", "badge_count": 5},
                "blocks": [
                    {"type": "hero", "eyebrow": "STATUS", "title": "Nominal", "primary_action": {"type": "refresh"}},
                    {"type": "grid", "columns": 3, "blocks": [
                        {"type": "card", "body": "A"},
                        {"type": "card", "body": "B"},
                        {"type": "card", "body": "C"}
                    ]},
                    {"type": "disclosure", "title": "More", "subtitle": "Details", "expanded": true, "blocks": [
                        {"type": "code", "title": "Snippet", "language": "bash", "code": "echo hi", "max_lines": 5, "copyable": true}
                    ]},
                    {"type": "tabs", "selected": "b", "tabs": [
                        {"id": "a", "label": "First", "blocks": [{"type": "divider"}]},
                        {"id": "b", "label": "Second", "badge": "2", "blocks": [
                            {"type": "kv", "title": "Meta", "items": [{"key": "Host", "value": "oslo-01", "copyable": true}]}
                        ]}
                    ]},
                    {"type": "timeline", "items": [{"time": "09:00", "title": "Started", "detail": "Boot ok"}]},
                    {"type": "chart", "title": "CPU", "subtitle": "1m avg", "style": "horizontal_bars", "unit": "%", "items": [{"label": "n1", "value": 42}]},
                    {"type": "input", "label": "Note", "placeholder": "Add note...", "action_id": "add_note"}
                ]
            }
        }
    });
    let art = native_artifact(&row).expect("parses pod_ui_v2 artifact");
    assert_eq!(art.revision, 3);
    assert_eq!(art.spec.header.as_ref().unwrap().badge_count, Some(5));
    assert_eq!(art.spec.sections[0].blocks.len(), 7);
}

#[test]
fn parses_optional_badge_count_on_summary_and_header() {
    let raw = json!({
        "id": "pulse-briefing",
        "title": "Pulse — Raw-Compute Briefing",
        "icon": "waveform.path.ecg",
        "kind": "native",
        "badge_count": 2,
        "spec": {
            "header": {"title": "Pulse", "badge": "Live", "badge_count": 7},
            "sections": []
        }
    });
    let detail = parse_detail(raw.as_object().unwrap()).expect("parses detail");
    assert_eq!(detail.summary.badge_count, Some(2));
    assert_eq!(detail.badge_count(), Some(7));

    let numeric_badge = json!({
        "id": "alerts",
        "kind": "native",
        "spec": {"header": {"title": "Alerts", "badge": "4"}, "sections": []}
    });
    let detail2 = parse_detail(numeric_badge.as_object().unwrap()).expect("parses numeric badge");
    assert_eq!(detail2.badge_count(), Some(4));

    let text_badge = json!({
        "id": "health",
        "kind": "native",
        "spec": {"header": {"title": "Health", "badge": "OK"}, "sections": []}
    });
    let detail3 = parse_detail(text_badge.as_object().unwrap()).expect("parses text badge");
    assert_eq!(detail3.badge_count(), None);
}

#[test]
fn parses_multimodal_blocks_and_resolves_dashboard_assets() {
    let raw = json!({
        "id": "fantasy-pulse",
        "title": "Fantasy Pulse",
        "kind": "native",
        "spec": {
            "blocks": [
                {
                    "type": "image",
                    "url": "assets/banner.png",
                    "alt": "Banner",
                    "caption": "Matchday 14",
                    "aspect_ratio": 1.777,
                    "height": 220,
                    "action": {"type": "refresh"}
                },
                {
                    "type": "audio",
                    "src": "assets/briefing.mp3",
                    "title": "Morning Pod",
                    "subtitle": "2 min",
                    "duration_sec": 125.0
                },
                {
                    "type": "video",
                    "src": "assets/highlights.mp4",
                    "poster": "assets/poster.jpg",
                    "title": "Highlights",
                    "caption": "Top plays",
                    "aspect_ratio": 1.777
                },
                {
                    "type": "image",
                    "src": "javascript:alert(1)"
                },
                {
                    "type": "video",
                    "src": "assets/../escape.mp4"
                }
            ]
        }
    });
    let detail = parse_detail(raw.as_object().unwrap()).expect("parses detail");
    let blocks = &detail.spec.as_ref().unwrap().sections[0].blocks;
    assert_eq!(blocks.len(), 3, "unsafe media blocks must be rejected");
    match &blocks[0] {
        NativeDashboardBlock::Image { src, alt, caption, action, .. } => {
            assert_eq!(src, "/dashboards/fantasy-pulse/assets/banner.png");
            assert_eq!(alt, "Banner");
            assert_eq!(caption, "Matchday 14");
            assert!(action.is_some());
        }
        other => panic!("expected Image, got {other:?}"),
    }
    match &blocks[1] {
        NativeDashboardBlock::Audio { src, title, duration_sec, .. } => {
            assert_eq!(src, "/dashboards/fantasy-pulse/assets/briefing.mp3");
            assert_eq!(title, "Morning Pod");
            assert_eq!(*duration_sec, Some(125.0));
        }
        other => panic!("expected Audio, got {other:?}"),
    }
    match &blocks[2] {
        NativeDashboardBlock::Video { src, poster, title, .. } => {
            assert_eq!(src, "/dashboards/fantasy-pulse/assets/highlights.mp4");
            assert_eq!(poster, "/dashboards/fantasy-pulse/assets/poster.jpg");
            assert_eq!(title, "Highlights");
        }
        other => panic!("expected Video, got {other:?}"),
    }
}

#[test]
fn a_spec_menu_keeps_complete_entries_in_order_and_never_blanks_the_page() {
    let labels = |spec: &NativeDashboardSpec| spec.menu.iter().map(|i| i.label.clone()).collect::<Vec<_>>();
    let spec = parse_native_spec(&json!({
        "header": {"title": "Pulse"},
        "menu": [
            {"label": "Wake author", "icon": "arrow.clockwise", "action": {"type": "action", "id": "wake", "payload": {"tier": "a"}}},
            {"label": "History", "action": {"type": "drill_down", "title": "History", "action_id": "history"}},
            {"label": "Clear history", "style": "Destructive", "action": {"id": "clear"}},
            {"label": "Ask", "action": {"type": "send_agent", "session": "lab", "text": "Wake"}},
            {"label": "Chat", "action": {"type": "open_chat", "session": "lab"}},
            {"label": "Site", "action": {"type": "open_url", "url": "https://example.com/a"}},
            {"label": "Refresh", "action": {"type": "refresh"}},
            {"icon": "star"}, 7, {"label": "Nothing"},
            {"label": "  ", "action": {"type": "refresh"}},
            {"label": "No session", "action": {"type": "open_chat"}},
            {"label": "No text", "action": {"type": "send_agent", "session": "lab"}},
            {"label": "File", "action": {"type": "open_url", "url": "file:///etc/hosts"}},
            {"label": "Nowhere", "action": {"type": "drill_down"}}
        ]
    }))
    .unwrap();
    assert_eq!(labels(&spec), ["Wake author", "History", "Clear history", "Ask", "Chat", "Site", "Refresh"]);
    assert_eq!(spec.menu.iter().filter(|i| i.is_destructive()).count(), 1);
    assert_eq!(spec.menu[0].action.payload, json!({"tier": "a"}));

    // `menu` wins over its alias, unless it is not a list.
    let refresh = |label: &str| json!([{"label": label, "action": {"type": "refresh"}}]);
    let both = json!({"menu": refresh("Menu"), "menu_actions": refresh("Alias")});
    assert_eq!(labels(&parse_native_spec(&both).unwrap()), ["Menu"]);
    let alias = json!({"menu": null, "menu_actions": refresh("Alias")});
    assert_eq!(labels(&parse_native_spec(&alias).unwrap()), ["Alias"]);
    let wrong = parse_native_spec(&json!({"blocks": [{"type": "card", "body": "Hi"}], "menu": "History"})).unwrap();
    assert!(wrong.menu.is_empty() && wrong.sections.len() == 1);

    // A desktop layout does not lose the menu declared beside it.
    let detail = parse_detail(json!({
        "id": "pulse",
        "spec": {"desktop_layout": {"blocks": [{"type": "card", "body": "Wide"}]}, "menu": refresh("Menu")}
    }).as_object().unwrap()).unwrap();
    assert_eq!(labels(&detail.spec.unwrap()), ["Menu"]);
}
