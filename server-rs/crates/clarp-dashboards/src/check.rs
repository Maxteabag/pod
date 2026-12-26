//! Whether the apps can draw a dashboard's `spec`.
//!
//! The blocks are held to the shared native UI rules. A dashboard's spec is drawn as it is:
//! nothing is bound into it, so `{{ ... }}` in a text is those characters and no template field,
//! and a field that takes a number takes no token in its place. Its size is what a dashboard's
//! `command` may print, and beside its blocks it has the entries of its page's own menu.

use pod_ui_v1::{Diagnostic, compile_check, validate_spec_diagnostics};
use serde_json::{Map, Value, json};

use crate::MAX_OUTPUT_BYTES;

/// The entries of a page's own menu: the field, and the name it is also read by.
const MENUS: [&str; 2] = ["menu", "menu_actions"];
/// The fields that hold what a control does.
const ACTIONS: [&str; 3] = ["action", "primary_action", "secondary_action"];

/// Every mistake in a dashboard's `spec`, each at its path from `$.spec`.
pub fn mistakes(spec: Option<&Value>) -> Vec<Diagnostic> {
    let Some(spec) = spec else {
        return compile_check(&json!({})).err().unwrap_or_default();
    };
    let mut found = Vec::new();
    if spec.to_string().len() > MAX_OUTPUT_BYTES {
        found.push(Diagnostic::new(
            "$.spec",
            "SPEC_TOO_LARGE",
            format!("`spec` exceeds the {} MiB limit", MAX_OUTPUT_BYTES >> 20),
            "Trim static content, or load detail when it is opened with a `drill_down` `action_id`.",
        ));
    }
    found.extend(layout(spec));
    if let Some(page) = spec.as_object() {
        menu(page, "$.spec", &mut found);
    }
    drilled(spec, "$.spec", &mut found);
    found
}

/// The mistakes in the header, blocks and sections of a spec that is drawn as it is.
pub fn layout(spec: &Value) -> Vec<Diagnostic> {
    let found = validate_spec_diagnostics(spec, false).into_iter();
    found.map(|said| moved(said, "$", "$.spec")).collect()
}

/// A mistake found at a path under `from`, told at the same place under `to`.
fn moved(mut said: Diagnostic, from: &str, to: &str) -> Diagnostic {
    if let Some(rest) = said.path.strip_prefix(from) {
        said.path = format!("{to}{rest}");
    }
    said
}

/// The menu of one page. An entry is an item of an `actions` block, and is held to its rules.
fn menu(page: &Map<String, Value>, base: &str, found: &mut Vec<Diagnostic>) {
    let given = MENUS.map(|key| (key, page.get(key).filter(|entries| !entries.is_null())));
    if given.iter().all(|(_, entries)| entries.is_some()) {
        found.push(Diagnostic::new(
            base,
            "CONFLICTING_FIELDS",
            "a page cannot define both `menu` and `menu_actions`",
            "Keep only `menu`.",
        ));
    }
    for (key, entries) in given {
        let Some(entries) = entries else { continue };
        let at = format!("{base}.{key}");
        let Some(entries) = entries.as_array() else {
            found.push(Diagnostic::new(
                at,
                "EXPECTED_ARRAY",
                format!("`{key}` must be an array"),
                "Provide a list of entries: `[{\"label\": \"History\", \"action\": {...}}]`.",
            ));
            continue;
        };
        for (number, entry) in entries.iter().enumerate() {
            let at = format!("{at}[{number}]");
            if !entry.is_object() {
                found.push(Diagnostic::new(
                    at,
                    "EXPECTED_OBJECT",
                    "menu entry must be an object",
                    "Use `{\"label\": \"...\", \"action\": {\"type\": \"refresh\"}}`.",
                ));
                continue;
            }
            let shown = json!({ "blocks": [{ "type": "actions", "items": [entry] }] });
            let wrong = validate_spec_diagnostics(&shown, false).into_iter();
            found.extend(wrong.map(|said| moved(said, "$.blocks[0].items[0]", &at)));
        }
    }
}

/// The menus of the pages that open within the dashboard: a `drill_down` with a `spec` of its
/// own, whose blocks were checked with the control it is on.
fn drilled(value: &Value, at: &str, found: &mut Vec<Diagnostic>) {
    match value {
        Value::Array(items) => {
            for (number, item) in items.iter().enumerate() {
                drilled(item, &format!("{at}[{number}]"), found);
            }
        }
        Value::Object(fields) => {
            for (key, inner) in fields {
                let at = format!("{at}.{key}");
                if ACTIONS.contains(&key.as_str())
                    && inner["type"] == "drill_down"
                    && let Some(page) = inner["spec"].as_object()
                {
                    menu(page, &format!("{at}.spec"), found);
                }
                drilled(inner, &at, found);
            }
        }
        _ => {}
    }
}
