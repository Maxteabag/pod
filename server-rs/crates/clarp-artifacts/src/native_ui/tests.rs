use super::*;
use serde_json::json;

fn sample() -> Definition {
    Definition::parse(json!({
        "spec":{"header":{"title":"Ready {{ ready }} / {{capacity}}"},
            "blocks":[{"type":"progress","items":[{"label":"Nodes","value":"{{ready}}","max":100}]},
            {"type":"actions","items":[{"label":"Check","action":{"type":"action","id":"check","payload":{"team":"{{team}}"}}}]}]},
        "desktop_layout":{"blocks":[{"type":"split","items":[{"blocks":[{"type":"table","headers":["Node","Age"],"rows":"{{nodes}}"}]},
            {"blocks":[{"type":"tabs","items":[{"id":"more","title":"More","blocks":[]}]}]}]}]},
        "parameters":{"ready":"number","nodes":"array"},
        "command":"./read","action_command":"./check","refresh_interval_sec":15
    })).unwrap()
}
fn data() -> Fields {
    json!({"ready":4,"capacity":10,"nodes":[["Alfa",3]],"team":"{{ready}}"})
        .as_object()
        .unwrap()
        .clone()
}

#[test]
fn desktop_only_authorizes_just_its_effective_controls() {
    let layout = json!({"blocks":[{"type":"actions","items":[
        {"label":"Inspect","action":{"id":"inspect"}}
    ]}]});
    let overrides = json!({"blocks":[{"type":"card","body":"No action"}]});
    for (raw, allowed) in [
        (
            json!({"desktop_only":true,"spec":layout,"desktop_layout":overrides}),
            false,
        ),
        (json!({"desktop_only":true,"desktop":layout}), true),
        (
            json!({"desktop_only":true,"spec":overrides,"desktop":layout}),
            true,
        ),
        (json!({"spec":layout,"desktop_layout":overrides}), true),
    ] {
        let payload = Definition::parse(raw)
            .unwrap()
            .instance(Fields::new(), 1)
            .unwrap();
        assert_eq!(offers_action(&payload, "inspect", &json!({})), allowed);
    }
}

#[test]
fn key_value_aliases_have_one_inert_wire_format_after_binding() {
    let def = Definition::parse(json!({"spec":{"blocks":[
        {"type":"key_value","items":[{"title":"Workers","value":3}]},
        {"type":"kv","items":"{{rows}}"}
    ]}}))
    .unwrap();
    let rows = json!([{"title":"City","value":"Oslo"}]);
    let data = json!({"rows":rows}).as_object().unwrap().clone();
    let bound = def.instance(data, 1).unwrap();
    assert_eq!(
        bound["spec"]["blocks"],
        json!([
            {"type":"kv","items":[{"label":"Workers","value":3}]},
            {"type":"kv","items":[{"label":"City","value":"Oslo"}]}
        ])
    );
    let mut bad = rows;
    bad[0]["action"] = json!({"id":"inspect"});
    assert!(
        def.instance(json!({"rows":bad}).as_object().unwrap().clone(), 2)
            .is_err()
    );
}

#[test]
fn bind_panes_once_and_change_only_this_instance() {
    let def = sample();
    let first = def.instance(data(), 1).unwrap();
    let next = updated(
        &first,
        &json!({"expected_revision":1,"data_patch":{"ready":8}}),
    )
    .unwrap();
    assert_eq!(first["revision"], 1);
    assert_eq!(next["revision"], 2);
    assert_eq!(first["spec"]["header"]["title"], "Ready 4 / 10");
    assert_eq!(next["spec"]["blocks"][0]["items"][0]["value"], 8);
    assert_eq!(
        next["desktop_layout"]["blocks"][0]["items"][0]["blocks"][0]["rows"][0][1],
        3
    );
    assert!(offers_action(&next, "check", &json!({"team":"{{ready}}"})));
    assert!(!offers_action(&next, "check", &json!({"team":"8"})));
    assert!(!offers_action(&next, "other", &json!({})));
    assert!(
        updated(&next, &json!({"data":{},"expected_revision":1}))
            .unwrap_err()
            .contains("conflict")
    );
    assert!(updated(&next, &json!({"data_patch":{"ready":"9"}})).is_err());
    assert!(updated(&next, &json!({"payload_patch":{"revision":100}})).is_err());
    assert!(updated(&next, &json!({"data_patch":{"nodes":[[1]]}})).is_err());
    assert_eq!(definition(&next).unwrap(), def);
}

#[test]
fn hooks_never_travel_with_a_shared_definition_or_import() {
    let first = sample().instance(data(), 7).unwrap();
    let clean = imported(&first).unwrap();
    assert_eq!(clean["has_command"], false);
    assert_eq!(clean["has_action_command"], false);
    assert_eq!(clean["revision"], 7);
    let mut wire = Value::Object(first);
    redact(&mut wire);
    assert!(!wire.to_string().contains("./check"));
    assert_eq!(wire["definition"], json!(sample().portable()));
    assert!(wire["definition"].get("data").is_none());
    assert_eq!(wire["has_action_command"], true);
}

#[test]
fn reject_bad_templates_links_and_over_expansion() {
    for block in [
        json!({"type":"webview"}),
        json!({"type":"card","body":"{{missing"}),
        json!({"type":"actions","items":[{"label":"bad","action":{"type":"open_url","url":"javascript:void(0)"}}]}),
        json!({"type":"tabs","items":[{"id":"one","title":"A","blocks":[]},{"id":"one","title":"B","blocks":[]}]}),
    ] {
        assert!(Definition::parse(json!({"spec":{"blocks":[block]}})).is_err());
    }
    let def = Definition::parse(
        json!({"spec":{"blocks":[{"type":"card","body":"{{team}}".repeat(100)}]}}),
    )
    .unwrap();
    let mut d = data();
    d.insert("team".into(), json!("x".repeat(20_000)));
    assert!(def.instance(d, 1).is_err());
}

#[test]
fn native_ui_desktop_only_needs_just_one_layout_and_ignores_hidden_controls() {
    let def=Definition::parse(json!({"desktop_only":true,"desktop":{"blocks":[
        {"title":"Implicit dashboard card","body":"A note"},
        {"type":"card","body":"Another note","blocks":[{"type":"buttons","items":[{"label":"Hidden","action":{"id":"run"}}]}]}
    ]}})).unwrap();
    let payload = def.instance(Fields::new(), 1).unwrap();
    assert_eq!(payload["desktop_only"], true);
    assert_eq!(payload["spec"]["blocks"][0]["body"], "A note");
    assert!(!offers_action(&payload, "run", &json!({})));
}

#[test]
fn native_ui_bad_bound_header_does_not_poison_a_mobile_decoder() {
    let def = Definition::parse(json!({"spec":{"header":{"title":"{{caption}}"}}})).unwrap();
    let mut fields = Fields::new();
    fields.insert("caption".into(), json!(42));
    assert!(def.instance(fields, 1).is_err());
}

#[test]
fn native_ui_sharing_identifies_the_exact_local_snapshot_and_never_an_org_copy() {
    let mut def = sample();
    def.name = "Lab".into();
    def.type_id = "workers".into();
    let local = def.instance(data(), 1).unwrap();
    let remote = def.portable().instance_from(data(), 1, "org").unwrap();
    assert_eq!(local["portable_digest"], def.portable().portable_digest());
    assert_eq!(remote["source"], "org");
    for instance in [remote, imported(&local).unwrap()] {
        assert!(instance.get("portable_digest").is_none());
        let next = updated(&instance, &json!({"data_patch":{"ready":6}})).unwrap();
        assert_eq!(next["source"], instance["source"]);
        assert!(next.get("portable_digest").is_none());
    }
    def.spec["header"]["title"] = json!("Replacement");
    assert_ne!(local["portable_digest"], def.portable_digest());
}

#[test]
fn native_ui_digest_is_order_independent_and_code_samples_escape_tokens() {
    let first = Definition::parse(
        json!({"spec":{"blocks":[{"type":"code","body":r"\{{example}} {{caption}}"}]}}),
    )
    .unwrap();
    let second = Definition::parse(
        json!({"spec":{"blocks":[{"body":r"\{{example}} {{caption}}","type":"code"}]}}),
    )
    .unwrap();
    assert_eq!(first.portable_digest(), second.portable_digest());
    let fields = json!({"caption":"{{this_is_data}}"})
        .as_object()
        .unwrap()
        .clone();
    let result = first.instance(fields, 1).unwrap();
    assert_eq!(
        result["spec"]["blocks"][0]["body"],
        "{{example}} {{this_is_data}}"
    );
}

#[test]
fn native_ui_gallery_is_a_valid_portable_layout_for_both_widths() {
    let raw: Value = serde_json::from_str(include_str!(
        "../../../../../contract/fixtures/pod-ui-gallery.json"
    ))
    .unwrap();
    let def = Definition::parse(raw.clone()).unwrap();
    assert_eq!(def.portable(), def);
    let view = def.instance(Fields::new(), 1).unwrap();
    for key in ["spec", "desktop_layout"] {
        assert_eq!(view[key], raw[key]);
    }
    assert!(offers_action(&view, "check", &json!({"zone":2})));
    assert!(!offers_action(&view, "check", &json!({"zone":"2"})));
}

#[test]
fn native_ui_shared_parser_keeps_aliases_and_rejects_hidden_hooks_before_sending() {
    let mut raw = json!({"schema":"pod_ui_v1","type_id":"lab","name":"Lab","spec":{
        "header":"{{heading}}",
        "blocks":[
            {"type":"table","headers":["Worker"],"items":"{{nodes}}"},
            {"type":"list","rows":"{{work}}"}
        ]
    }});
    let def = Definition::from_catalog("lab", &raw).unwrap();
    let fields = json!({"heading":{"title":"Workers"},"nodes":[["Alfa"]],
        "work":[{"title":"Worker 1","action":{"id":"details"}}]})
    .as_object()
    .unwrap()
    .clone();
    let instance = def.instance_from(fields, 1, "org").unwrap();
    assert_eq!(instance["spec"]["header"]["title"], "Workers");
    assert_eq!(instance["spec"]["blocks"][0]["rows"][0][0], "Alfa");
    assert_eq!(
        instance["spec"]["blocks"][1]["items"][0]["action"]["type"],
        "action"
    );
    assert!(Definition::from_catalog("wrong", &raw).is_err());
    raw["spec"]["blocks"][1]["action_command"] = json!("not portable");
    assert!(Definition::from_catalog("lab", &raw).is_err());
}

#[test]
fn pod_ui_v2_blocks_validate_authorize_and_round_trip_portably() {
    let raw = json!({
        "schema": "pod_ui_v2",
        "type_id": "ops-v2",
        "name": "Ops v2",
        "spec": {
            "header": {
                "title": "Cluster",
                "subtitle": "Live",
                "badge": "OK",
                "badge_tone": "good",
                "badge_count": 3
            },
            "blocks": [
                {
                    "type": "hero",
                    "eyebrow": "FLEET",
                    "title": "All systems operational",
                    "subtitle": "12/12 workers online",
                    "badge": "Healthy",
                    "tone": "good",
                    "icon": "checkmark.seal",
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
                        {"type": "code", "title": "Build Log", "language": "bash", "code": "cargo test\nok", "max_lines": 10, "copyable": true}
                    ]
                },
                {
                    "type": "disclosure",
                    "id": "more",
                    "title": "Diagnostics",
                    "subtitle": "2 checks",
                    "badge": "Info",
                    "tone": "accent",
                    "expanded": false,
                    "blocks": [{"type": "card", "body": "All green"}]
                },
                {
                    "type": "tabs",
                    "id": "views",
                    "selected": "events",
                    "tabs": [
                        {"id": "summary", "label": "Summary", "blocks": [{"type": "divider"}]},
                        {"id": "events", "label": "Events", "badge": "2", "blocks": [
                            {"type": "timeline", "items": [
                                {"time": "10:42", "title": "Deployed", "detail": "v2.4 live", "badge": "OK", "tone": "good"}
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
                    "id": "quick-cmd",
                    "label": "Run command",
                    "placeholder": "Type a command...",
                    "button_label": "Run",
                    "action_id": "exec",
                    "payload_key": "cmd"
                }
            ]
        }
    });
    let def = Definition::from_catalog("ops-v2", &raw).unwrap();
    let compiled = compile_check(&raw).unwrap();
    assert_eq!(compiled, def);
    let view = def.instance(Fields::new(), 1).unwrap();
    assert_eq!(view["schema"], "pod_ui_v2");
    assert!(offers_action(&view, "deploy", &json!({"env": "prod"})));
    assert!(!offers_action(&view, "deploy", &json!({"env": "staging"})));
    assert!(offers_action(&view, "exec", &json!({"cmd": "status"})));
    assert!(!offers_action(&view, "exec", &json!({"text": "status"})));
    assert!(!offers_action(
        &view,
        "exec",
        &json!({"cmd": "status", "extra": 1})
    ));
}

#[test]
fn compile_check_reports_structured_diagnostics_with_hints() {
    let bad = json!({
        "spec": {
            "header": {"title": "Bad", "badge_count": -1},
            "blocks": [
                {"type": "grid", "columns": 4, "blocks": [
                    {"type": "grid", "columns": 2, "blocks": [
                        {"type": "grid", "columns": 2, "blocks": [{"type": "divider"}]}
                    ]}
                ]},
                {"type": "chart", "style": "pie", "items": [{"label": "A", "value": 1}]},
                {"type": "tabs", "selected": "missing", "tabs": [
                    {"id": "one", "label": "One", "blocks": []}
                ]},
                {"type": "kv", "items": [{"key": "Host", "value": "a", "action": {"type": "refresh"}}]},
                {"type": "input", "placeholder": "Ask"},
                {"type": "unknown_widget"}
            ]
        }
    });
    let diags = compile_check(&bad).unwrap_err();
    let codes: Vec<&str> = diags.iter().map(|d| d.code.as_str()).collect();
    for expected in [
        "INVALID_BADGE_COUNT",
        "INVALID_COLUMNS",
        "GRID_MAX_DEPTH",
        "UNSUPPORTED_CHART_STYLE",
        "UNKNOWN_TAB_ID",
        "DISALLOWED_FIELD",
        "MISSING_REQUIRED_FIELD",
        "UNKNOWN_BLOCK_TYPE",
    ] {
        assert!(codes.contains(&expected), "missing {expected} in {diags:?}");
    }
    assert!(
        diags
            .iter()
            .all(|d| !d.path.is_empty() && !d.hint.is_empty())
    );
}

#[test]
fn drill_down_validates_inline_depth_bound_and_on_demand_actions() {
    // 3 inline levels succeed; 4th level triggers DRILL_DOWN_MAX_DEPTH
    let lvl3 = json!({"blocks": [{"type": "card", "body": "Leaf"}]});
    let lvl2 = json!({"blocks": [{"type": "list", "items": [
        {"title": "S09", "action": {"type": "drill_down", "title": "S09", "spec": lvl3}}
    ]}]});
    let lvl1 = json!({"blocks": [{"type": "list", "items": [
        {"title": "Casual Lab", "action": {"type": "drill_down", "title": "Casual Lab", "spec": lvl2}}
    ]}]});
    let root_ok = json!({"schema": "pod_ui_v2", "spec": {"blocks": [
        {"type": "list", "items": [
            {"title": "Dynamic Pulse", "action": {"type": "drill_down", "title": "Dynamic Pulse", "spec": lvl1}},
            {"title": "Remote", "action": {"type": "drill_down", "title": "Remote Node", "action_id": "inspect_node", "payload": {"node": "oslo-01"}}}
        ]}
    ]}});
    let def = compile_check(&root_ok).unwrap();
    let bound = def.instance(Fields::new(), 1).unwrap();
    assert!(offers_action(
        &bound,
        "inspect_node",
        &json!({"node": "oslo-01"})
    ));

    // 4th nested inline level is rejected with DRILL_DOWN_MAX_DEPTH
    let too_deep = json!({"spec": {"blocks": [
        {"type": "list", "items": [
            {"title": "L0", "action": {"type": "drill_down", "title": "L0", "spec": root_ok["spec"]}}
        ]}
    ]}});
    let diags = compile_check(&too_deep).unwrap_err();
    assert!(diags.iter().any(|d| d.code == "DRILL_DOWN_MAX_DEPTH"));
}

#[test]
fn pod_ui_v2_accepts_llm_alias_variants() {
    let raw = json!({
        "schema": "pod_ui_v2",
        "spec": {
            "blocks": [
                {"type": "grid", "columns": 2, "items": [
                    {"type": "kv", "items": [{"label": "Host", "value": "oslo-01"}]},
                    {"type": "input", "placeholder": "Run...", "submit_label": "Execute", "action_id": "run"}
                ]},
                {"type": "tabs", "items": [
                    {"id": "t1", "title": "First Tab", "blocks": [{"type": "divider"}]}
                ]}
            ]
        }
    });
    let def = compile_check(&raw).unwrap();
    assert_eq!(
        def.spec["blocks"][0]["blocks"][1]["button_label"],
        "Execute"
    );
    assert_eq!(
        def.spec["blocks"][0]["blocks"][0]["items"][0]["label"],
        "Host"
    );
}

#[test]
fn pod_ui_multimodal_validates_and_rejects_unsafe_sources() {
    let valid = json!({
        "schema": "pod_ui_v2",
        "spec": {
            "blocks": [
                {
                    "type": "image",
                    "url": "assets/hero.png",
                    "alt": "Cover",
                    "caption": "Matchday banner",
                    "aspect_ratio": 1.777,
                    "height": 220,
                    "action": {"type": "action", "id": "open_hero"}
                },
                {
                    "type": "audio",
                    "src": "/dashboards/fantasy-pulse/assets/briefing.mp3",
                    "title": "Morning Briefing",
                    "subtitle": "Matchday 14",
                    "duration_sec": 125.5
                },
                {
                    "type": "video",
                    "src": "https://cdn.example.com/clip.mp4",
                    "poster": "assets/poster.jpg",
                    "title": "Highlights",
                    "caption": "Top 3 moments",
                    "aspect_ratio": 1.777
                }
            ]
        }
    });
    let def = compile_check(&valid).unwrap();
    // `url` alias normalized to `src`
    assert_eq!(def.spec["blocks"][0]["src"], "assets/hero.png");
    let inst = def.instance(serde_json::Map::new(), 1).unwrap();
    assert!(pod_ui_v1::offers_action(&inst, "open_hero", &json!({})));

    for bad_src in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "assets/../secret.png",
        "/dashboards/foo/assets/../../etc/passwd",
        "http://insecure.example.com/a.png",
    ] {
        let bad = json!({
            "schema": "pod_ui_v2",
            "spec": {"blocks": [{"type": "image", "src": bad_src}]}
        });
        let diags = compile_check(&bad).unwrap_err();
        assert!(
            diags.iter().any(|d| d.code == "INVALID_MEDIA_SRC"),
            "expected INVALID_MEDIA_SRC for {bad_src}, got {diags:?}"
        );
    }
}
