use serde_json::{Number, Value, json};

use super::*;

fn spec(body: Value) -> Result<WidgetSpec, Error> {
    WidgetSpec::parse(json!({"version":1,"body":body}).to_string().as_bytes())
}

#[test]
fn ids_and_layout_bounds_are_exact() {
    for allowed in ["a", "0", "a-z_0", &"a".repeat(64)] {
        assert!(valid_id(allowed), "{allowed}");
    }
    for denied in ["", "-a", "_a", "A", "a/b", " a", "é", &"a".repeat(65)] {
        assert!(!valid_id(denied), "{denied}");
    }
    let tree = |depth| {
        (1..depth).fold(
            json!({"type":"spacer"}),
            |node, _| json!({"type":"vstack","children":[node]}),
        )
    };
    assert!(spec(tree(12)).is_ok());
    assert!(spec(tree(13)).is_err());
    let row = |size| json!({"type":"hstack","children":vec![json!({"type":"spacer"}); size]});
    assert!(spec(row(199)).is_ok());
    assert!(spec(row(200)).is_err());
    let text = |n| format!("{{\"version\":1{}}}", " ".repeat(n - 13));
    assert!(WidgetSpec::parse(text(MAX_SPEC_BYTES).as_bytes()).is_ok());
    assert!(matches!(
        WidgetSpec::parse(text(MAX_SPEC_BYTES + 1).as_bytes()),
        Err(Error::TooLarge)
    ));
}

#[test]
fn vocabulary_and_layout_resolution_round_trip() {
    let source = json!({
        "version":1,"theme":{"background":"#ffdd99","border_style":"retro","font":"mono"},
        "medium":{"type":"text","text":"medium"},
        "body":{"type":"vstack","padding":4,"max_width":"fill","max_height":"fill","children":[
            {"type":"hstack","align":"bottom","max_height":"fill","children":[]},
            {"type":"zstack","align":"topLeading","children":[]},
            {"type":"spacer","min_length":3},
            {"type":"divider","color":"#ffee33"},
            {"type":"text","text":"Hi","align":"leading"},
            {"type":"icon","name":"square.grid.2x2.fill","color":"accent"},
            {"type":"badge","text":"Live","background":"#333"},
            {"type":"countdown","target_epoch":1797360000,"style":"timer","color":"muted"},
            {"type":"metric","value":"101","delta":"+10","delta_tone":"positive"},
            {"type":"progress","value":0.72,"style":"ring","color":"accent"},
            {"type":"bars","values":[12,18],"labels":["M","T"]},
            {"type":"dot_grid","columns":7,"items":[{"state":"today","label":"14"}]},
            {"type":"button","label":"Open","size":16,"height":44,"max_width":"fill","max_height":"fill","action_kind":"open_url","url":"https://example.com"},
            {"type":"toggle","label":"Done","checked":false,"action":"state_toggle","payload":{"key":"done"}}
        ]}
    });
    let spec = WidgetSpec::parse(source.to_string().as_bytes()).unwrap();
    let encoded = serde_json::to_value(&spec).unwrap();
    assert_eq!(encoded["body"]["children"].as_array().unwrap().len(), 14);
    assert_eq!(
        serde_json::to_value(WidgetSpec::parse(encoded.to_string().as_bytes()).unwrap()).unwrap(),
        encoded
    );
    assert_eq!(
        serde_json::to_value(spec.layout(WidgetSize::Small)).unwrap(),
        encoded["body"]
    );
    assert_eq!(
        serde_json::to_value(spec.layout(WidgetSize::Medium)).unwrap(),
        source["medium"]
    );
    let mut spec = spec;
    spec.body = None;
    assert_eq!(
        serde_json::to_value(spec.layout(WidgetSize::Large)).unwrap(),
        source["medium"]
    );
}

#[test]
fn schemes_symbols_and_colors_are_validated() {
    for url in [
        "https://example.com/a",
        "http://example.com",
        "mailto:a@example.com",
        "tel:+123",
        "clarp://chat",
        "pod://chat",
        "zoommtg://zoom.us/join",
        "msteams://teams.microsoft.com/l",
    ] {
        assert!(
            spec(json!({"type":"button","label":"Open","action_kind":"open_url","url":url}))
                .is_ok(),
            "{url}"
        );
    }
    for url in [
        "javascript:alert(1)",
        "file:///tmp/private",
        "data:text/html,x",
        "https:example.com",
        " https://example.com",
        "https://ex\nample.com",
    ] {
        assert!(
            spec(json!({"type":"button","label":"Open","action_kind":"open_url","url":url}))
                .is_err(),
            "{url}"
        );
    }
    assert!(spec(json!({"type":"icon","name":"../private"})).is_err());
    assert!(spec(json!({"type":"badge","text":"Open","background":"red"})).is_err());
}

#[test]
fn mixed_state_substitutes_only_rendered_fields_and_never_recurses() {
    let template = spec(json!({"type":"vstack","children":[
        {"type":"text","text":"Wins {{state.wins}} {{state.raw}}"},
        {"type":"metric","value":"{{state.wins}}","label":"{{state.label}}"},
        {"type":"badge","text":"{{state.label}}"},
        {"type":"toggle","label":"Done","checked":"{{state.done}}","action":"state_toggle","payload":{"key":"done"}},
        {"type":"button","label":"{{state.label}}","action_kind":"open_url","url":"https://example.com/{{state.raw}}"}
    ]})).unwrap();
    let rendered = template
        .bind(&json!({"wins":42,"raw":"{{state.label}}","label":"Match","done":true}))
        .unwrap();
    let rendered = serde_json::to_value(rendered).unwrap();
    let children = &rendered["body"]["children"];
    assert_eq!(children[0]["text"], "Wins 42 {{state.label}}");
    assert_eq!(children[1]["value"], "42");
    assert_eq!(children[1]["label"], "Match");
    assert_eq!(children[2]["text"], "Match");
    assert_eq!(children[3]["checked"], true);
    assert_eq!(children[4]["url"], "https://example.com/{{state.raw}}");

    let oversized = spec(json!({"type":"text","text":"{{state.big}}{{state.big}}"}))
        .unwrap()
        .bind(&json!({"big":"x".repeat(MAX_SPEC_BYTES)}));
    assert!(matches!(oversized, Err(Error::TooLarge)));
}

#[test]
fn built_in_actions_preserve_types_and_check_overflow() {
    let delta = Number::from(1);
    let action = || StateAction::Increment {
        key: "score",
        delta: &delta,
    };
    let state = action()
        .apply(json!({"score": u64::MAX - 1, "done": false}))
        .unwrap();
    assert_eq!(state["score"], json!(u64::MAX));
    assert!(action().apply(state.clone()).is_err());
    let toggled = StateAction::Toggle { key: "done" }.apply(state).unwrap();
    assert_eq!(toggled["done"], true);
    let set = StateAction::Set {
        key: "score",
        value: &Value::Null,
    }
    .apply(toggled)
    .unwrap();
    assert_eq!(set["score"], Value::Null);
    assert!(action().apply(set).is_err());
}
