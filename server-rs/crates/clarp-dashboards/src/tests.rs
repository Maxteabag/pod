use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use crate::discover::{extract_html_title, parse_manifest_json, prettify_id};
use crate::payload::{self, Ran};
use crate::{ActionRequest, ErrorKind, discover_all, find_one, requested_id, store, valid_id};

fn scratch() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "clarp-dashboards-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn validates_ids_and_prettifies_names() {
    assert!(valid_id("homelab"));
    assert!(valid_id("my-dashboard_2"));
    assert!(!valid_id(""));
    assert!(!valid_id("../etc"));
    assert!(!valid_id("BadCase"));
    assert!(!valid_id("has/slash"));
    assert_eq!(prettify_id("homelab-gpu_stats"), "Homelab Gpu Stats");
    assert_eq!(requested_id(" Ops ", "bad").unwrap(), "ops");
    assert_eq!(
        requested_id("../x", "bad").unwrap_err().kind(),
        ErrorKind::BadRequest
    );
}

#[test]
fn extracts_html_title() {
    assert_eq!(
        extract_html_title("<html><head><TITLE>My Ops</TITLE></head></html>"),
        Some("My Ops".to_string())
    );
    assert_eq!(extract_html_title("<h1>No Title</h1>"), None);
}

#[test]
fn parses_shorthand_native_spec_json() {
    let raw = br#"{"title":"Ops","blocks":[{"type":"metrics","items":[]}]}"#;
    let manifest = parse_manifest_json(raw);
    assert_eq!(manifest.title.as_deref(), Some("Ops"));
    assert_eq!(manifest.kind.as_deref(), Some("native"));
    assert!(manifest.spec.is_some());
}

#[test]
fn the_three_forms_are_found_in_order_and_a_folder_wins() {
    let root = scratch();
    std::fs::write(root.join("b-page.html"), "<title>Bee</title>").unwrap();
    std::fs::write(root.join("a-spec.json"), r#"{"order": 5, "blocks": []}"#).unwrap();
    std::fs::create_dir_all(root.join("a-spec")).unwrap();
    std::fs::write(root.join("a-spec/index.html"), "<title>Folder</title>").unwrap();
    std::fs::write(root.join(".hidden.html"), "x").unwrap();
    std::fs::create_dir_all(root.join("empty")).unwrap();
    let found = discover_all(&root);
    let ids: Vec<&str> = found.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, ["a-spec", "b-page"]);
    let listed = payload::list(&root, &found, |_| true);
    assert_eq!(listed["dashboards"][0]["title"], "Folder");
    assert_eq!(listed["dashboards"][0]["kind"], "html");
    assert_eq!(listed["dashboards"][1]["title"], "Bee");
    assert_eq!(listed["dashboards"][1]["icon"], "globe");
    let listed = payload::list(&root, &found, |d| d.id == "b-page");
    let hidden = serde_json::json!({ "id": "a-spec", "words_withheld": true });
    assert_eq!(listed["dashboards"][0], hidden);
    assert_eq!(listed["dashboards"][1]["title"], "Bee");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_upsert_writes_a_folder_and_a_delete_removes_every_form() {
    let root = scratch();
    std::fs::write(root.join("ops.html"), "old").unwrap();
    let req = store::parse_upsert(br#"{"html": "<p>hi</p>", "command": "  "}"#).unwrap();
    store::upsert(&root, "ops", req, None).unwrap();
    assert!(!root.join("ops.html").exists());
    let found = find_one(&root, "ops").unwrap();
    assert_eq!(found.manifest.title.as_deref(), Some("Ops"));
    assert_eq!(found.manifest.command, None);
    let body = payload::dashboard(&root, found, None);
    assert_eq!(body["html"], "<p>hi</p>");
    assert_eq!(body["kind"], "html");
    assert_eq!(body["has_command"], false);

    assert_eq!(
        store::parse_upsert(b"nope").unwrap_err().kind(),
        ErrorKind::BadRequest
    );
    store::delete(&root, "ops").unwrap();
    assert_eq!(
        store::delete(&root, "ops").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_command_s_output_becomes_the_spec_or_the_error() {
    let root = scratch();
    let req = store::parse_upsert(br#"{"spec": {"blocks": []}, "command": "gen"}"#).unwrap();
    store::upsert(&root, "live", req, None).unwrap();
    let found = || find_one(&root, "live").unwrap();
    let ran = |stdout: &str, stderr: &str, ok| {
        Some(Ok(Ran {
            stdout: stdout.into(),
            stderr: stderr.into(),
            ok,
        }))
    };
    let body = payload::dashboard(&root, found(), ran(r#"{"x":1}"#, "", true));
    assert_eq!(body["spec"], json!({"x": 1}));
    assert_eq!(body["command"], "gen");
    let body = payload::dashboard(&root, found(), ran("nope", "warn", true));
    assert!(body["error"].as_str().unwrap().ends_with(" (warn)"));
    let body = payload::dashboard(&root, found(), ran("", "", false));
    assert_eq!(
        body["error"],
        "dashboard command exited with non-zero status"
    );
    let body = payload::dashboard(&root, found(), Some(Err("timed out".into())));
    assert_eq!(body["error"], "timed out");
    // A page its command draws, and no file: what went wrong is the command.
    let req = store::parse_upsert(br#"{"kind": "html", "command": "gen"}"#).unwrap();
    store::upsert(&root, "page", req, None).unwrap();
    let page = find_one(&root, "page").unwrap();
    let body = payload::dashboard(&root, page, Some(Err("timed out".into())));
    assert_eq!(body["error"], "timed out");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_action_says_what_its_command_said() {
    let req = ActionRequest {
        action: "go".into(),
        payload: json!({}),
    };
    assert_eq!(payload::acknowledged(&req)["ok"], true);
    let ok = payload::action(
        &req,
        Ran {
            stdout: " ".into(),
            stderr: String::new(),
            ok: true,
        },
    );
    assert_eq!(ok["message"], "Ran go");
    let failed = payload::action(
        &req,
        Ran {
            stdout: String::new(),
            stderr: String::new(),
            ok: false,
        },
    );
    assert_eq!(failed["message"], "Action go failed");

    // JSON stdout with valid native `spec` passes `spec` through for on-demand drill_down
    let drill = payload::action(
        &req,
        Ran {
            stdout: r#"{"spec":{"header":{"title":"S09"},"blocks":[{"type":"card","body":"Detail"}]},"message":"Loaded S09"}"#.into(),
            stderr: String::new(),
            ok: true,
        },
    );
    assert_eq!(drill["ok"], true);
    assert_eq!(drill["message"], "Loaded S09");
    assert_eq!(drill["refresh"], false);
    assert_eq!(drill["spec"]["header"]["title"], "S09");

    // Plain-text stdout remains 100% backward-compatible
    let plain = payload::action(
        &req,
        Ran {
            stdout: "Deployed ok".into(),
            stderr: String::new(),
            ok: true,
        },
    );
    assert_eq!(plain["message"], "Deployed ok");
    assert_eq!(plain["refresh"], true);
    assert!(plain.get("spec").is_none());
}

#[test]
fn an_asset_never_leaves_its_folder() {
    let root = scratch();
    std::fs::create_dir_all(root.join("d/img")).unwrap();
    std::fs::write(root.join("d/img/a.png"), b"png").unwrap();
    std::fs::write(root.join("secret"), b"s").unwrap();
    let file = store::asset(&root, "d", "/img/a.png").unwrap();
    assert_eq!(crate::discover::content_type_for(&file), "image/png");
    std::fs::create_dir_all(root.join("d/assets")).unwrap();
    std::fs::write(root.join("d/assets/clip.mp4"), b"mp4").unwrap();
    let nested = store::asset(&root, "d", "clip.mp4").unwrap();
    assert_eq!(crate::discover::content_type_for(&nested), "video/mp4");
    let direct = store::asset(&root, "d", "assets/clip.mp4").unwrap();
    assert_eq!(nested, direct);
    assert_eq!(
        store::asset(&root, "d", "../secret").unwrap_err().kind(),
        ErrorKind::BadRequest
    );
    assert_eq!(
        store::asset(&root, "d", "").unwrap_err().kind(),
        ErrorKind::BadRequest
    );
    assert_eq!(
        store::asset(&root, "d", "img").unwrap_err().kind(),
        ErrorKind::Forbidden
    );
    assert_eq!(
        store::asset(&root, "d", "no.png").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        store::asset(&root, "none", "a").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn multimodal_asset_content_types_are_mapped() {
    use std::path::Path;
    let cases = [
        ("a.png", "image/png"),
        ("a.jpg", "image/jpeg"),
        ("a.jpeg", "image/jpeg"),
        ("a.webp", "image/webp"),
        ("a.gif", "image/gif"),
        ("a.svg", "image/svg+xml"),
        ("a.mp3", "audio/mpeg"),
        ("a.m4a", "audio/mp4"),
        ("a.wav", "audio/wav"),
        ("a.ogg", "audio/ogg"),
        ("a.aac", "audio/aac"),
        ("a.opus", "audio/opus"),
        ("a.mp4", "video/mp4"),
        ("a.mov", "video/quicktime"),
        ("a.webm", "video/webm"),
    ];
    for (name, expected) in cases {
        assert_eq!(
            crate::discover::content_type_for(Path::new(name)),
            expected,
            "{name}"
        );
    }
    assert_eq!(crate::MAX_ASSET_BYTES, 50 * 1024 * 1024);
}

#[test]
fn a_native_dashboard_is_checked_whole_and_every_mistake_is_named_where_it_is() {
    let check = |body: serde_json::Value| {
        let req = store::parse_upsert(body.to_string().as_bytes()).unwrap();
        payload::validation(&req)
    };
    let picture = |ratio: serde_json::Value| json!({"type": "image", "src": "https://example.com/a.png", "aspect_ratio": ratio});
    let good = json!({"spec": {"sections": [{"title": "Today", "blocks": [picture(json!(1.5))]}]}});
    assert_eq!(check(good).unwrap(), json!({"valid": true, "errors": []}));

    let bad = check(json!({"spec": {"blocks": [
        picture(json!("16:9")),
        {"type": "card", "body": "Fine"},
        {"type": "no-such-block"},
    ]}}))
    .unwrap();
    assert_eq!(bad["valid"], false);
    let errors = bad["errors"].as_array().unwrap();
    for at in ["$.spec.blocks[0]", "$.spec.blocks[2]"] {
        assert!(
            errors
                .iter()
                .any(|error| error["path"].as_str().unwrap().starts_with(at)),
            "{at}: {bad}"
        );
    }
    for error in errors {
        for field in ["code", "message", "hint"] {
            assert!(!error[field].as_str().unwrap().is_empty(), "{error}");
        }
        assert!(
            !error["path"]
                .as_str()
                .unwrap()
                .starts_with("$.spec.blocks[1]"),
            "{error}"
        );
    }

    // A dashboard drawn by its command alone has no spec to check, and a page is no spec.
    let missing = check(json!({"command": "python3 ./generate.py"})).unwrap();
    assert_eq!(missing["valid"], false);
    assert_eq!(missing["errors"][0]["path"], "$.spec");
    assert_eq!(
        check(json!({"html": "<p>hi</p>"})).unwrap_err().kind(),
        ErrorKind::BadRequest
    );
}

/// The answer of `validate_only` for this `spec`, and its mistakes as (path, code).
fn checked(spec: &serde_json::Value) -> (serde_json::Value, Vec<(String, String)>) {
    let body = json!({"kind": "native", "spec": spec}).to_string();
    let answer = payload::validation(&store::parse_upsert(body.as_bytes()).unwrap()).unwrap();
    let mistakes = answer["errors"].as_array().unwrap().iter();
    let mistakes = mistakes.map(|error| {
        for field in ["message", "hint"] {
            assert!(!error[field].as_str().unwrap().is_empty(), "{error}");
        }
        let said = |field: &str| error[field].as_str().unwrap().to_owned();
        (said("path"), said("code"))
    });
    let mistakes: Vec<_> = mistakes.collect();
    assert_eq!(answer["valid"], mistakes.is_empty());
    (answer, mistakes)
}

fn at(path: &str, code: &str) -> (String, String) {
    (path.to_owned(), code.to_owned())
}

#[test]
fn the_entries_of_a_dashboards_menu_are_checked_where_they_stand() {
    let blocks = json!([{"type": "card", "body": "Hi"}]);
    let history = json!({"label": "History", "icon": "clock", "action":
        {"type": "drill_down", "title": "History", "action_id": "history"}});
    let clear = json!({"label": "Clear", "style": "destructive", "action":
        {"type": "action", "id": "clear"}});
    for good in [
        json!({"blocks": blocks, "menu": [history, clear]}),
        json!({"blocks": blocks, "menu_actions": [history]}),
        json!({"blocks": blocks, "menu": null, "menu_actions": [history]}),
        json!({"blocks": blocks, "menu": []}),
    ] {
        assert!(checked(&good).1.is_empty(), "{good}");
    }

    let (answer, mistakes) = checked(&json!({"blocks": blocks, "menu": [
        history,
        {"label": "Refresh"},
        {"action": {"type": "refresh"}},
        {"label": "Go", "action": {"type": "teleport"}},
        "History",
    ]}));
    assert_eq!(
        mistakes,
        [
            at("$.spec.menu[1].action", "MISSING_REQUIRED_FIELD"),
            at("$.spec.menu[2].label", "MISSING_REQUIRED_FIELD"),
            at("$.spec.menu[3].action.type", "UNKNOWN_ACTION_TYPE"),
            at("$.spec.menu[4]", "EXPECTED_OBJECT"),
        ],
        "{answer}"
    );
    let named = checked(&json!({"blocks": blocks, "menu": "History"})).1;
    assert_eq!(named, [at("$.spec.menu", "EXPECTED_ARRAY")]);
    let both = checked(&json!({"blocks": blocks, "menu": [history], "menu_actions": [clear]})).1;
    assert_eq!(both, [at("$.spec", "CONFLICTING_FIELDS")]);
}

#[test]
fn the_menu_of_a_page_that_opens_within_a_dashboard_is_checked_too() {
    let page = |inner: serde_json::Value| {
        json!({"type": "drill_down", "title": "More", "spec":
            {"blocks": [{"type": "card", "body": "Hi"}], "menu": [inner]}})
    };
    let wrong = json!({"label": "Clear"});
    let spec = json!({
        "sections": [{"title": "Today", "blocks": [
            {"type": "list", "items": [{"title": "Row", "action": page(wrong.clone())}]},
            {"type": "hero", "title": "Top", "primary_action": page(wrong.clone())},
        ]}],
        "menu": [{"label": "More", "action": page(wrong)}],
    });
    let mut mistakes = checked(&spec).1;
    mistakes.sort();
    assert_eq!(
        mistakes,
        [
            "$.spec.menu[0].action.spec.menu[0].action",
            "$.spec.sections[0].blocks[0].items[0].action.spec.menu[0].action",
            "$.spec.sections[0].blocks[1].primary_action.spec.menu[0].action",
        ]
        .map(|path| at(path, "MISSING_REQUIRED_FIELD"))
    );
}

#[test]
fn braces_in_a_dashboards_text_are_text_and_stand_for_no_value() {
    let spec = json!({
        "header": {"title": "{{ github.actor }}", "badge": "{{"},
        "blocks": [
            {"type": "card", "title": "Deploy", "body": "runs-on: {{ matrix.os }} and {{name}}"},
            {"type": "code", "code": "echo ${{ secrets.TOKEN }}"},
        ],
        "menu": [{"label": "{{ github.ref }}", "action": {"type": "refresh"}}],
    });
    assert!(checked(&spec).1.is_empty());

    // Nothing is bound into a dashboard, so a token where a number belongs is never drawn.
    let chart = json!({"blocks": [{"type": "chart", "items": [{"label": "A", "value": "{{n}}"}]}]});
    assert_eq!(
        checked(&chart).1,
        [at("$.spec.blocks[0].items[0].value", "EXPECTED_NUMBER")]
    );
}

#[test]
fn a_spec_may_be_as_large_as_what_a_dashboards_command_may_print() {
    let sized = |bytes: usize| {
        let spec = |body: String| json!({"blocks": [{"type": "card", "body": body}]});
        let around = spec(String::new()).to_string().len();
        let spec = spec("x".repeat(bytes - around));
        assert_eq!(spec.to_string().len(), bytes);
        spec
    };
    for bytes in [128 * 1024 + 1, crate::MAX_OUTPUT_BYTES] {
        assert!(checked(&sized(bytes)).1.is_empty(), "{bytes}");
    }
    let (answer, mistakes) = checked(&sized(crate::MAX_OUTPUT_BYTES + 1));
    assert_eq!(mistakes, [at("$.spec", "SPEC_TOO_LARGE")]);
    assert_eq!(
        answer["errors"][0]["message"],
        "`spec` exceeds the 2 MiB limit"
    );
}

#[test]
fn a_page_an_action_answers_with_is_opened_with_braces_in_its_text() {
    let answered = |spec: serde_json::Value| {
        let req: ActionRequest = serde_json::from_value(json!({"action": "open"})).unwrap();
        let ran = Ran {
            stdout: json!({"spec": spec, "message": "Opened"}).to_string(),
            stderr: String::new(),
            ok: true,
        };
        payload::action(&req, ran)
    };
    let page = json!({"blocks": [{"type": "code", "code": "${{ github.actor }}"}]});
    let opened = answered(page.clone());
    assert_eq!(opened["spec"], page);
    assert_eq!(opened["message"], "Opened");
    assert_eq!(opened["refresh"], false);
    let refused = answered(json!({"blocks": [{"type": "no-such-block"}]}));
    assert!(refused.get("spec").is_none());
}
