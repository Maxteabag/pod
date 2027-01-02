use super::*;
use std::collections::BTreeSet;

const ACTIONS: &[&str] = &[
    "setting.set",
    "setting.patch",
    "host.add",
    "host.switch",
    "host.edit",
    "host.remove",
    "menubar.set",
    "menubar.add",
    "menubar.remove",
    "menubar.reorder",
    "menubar.pin_dashboard",
    "menubar.unpin_dashboard",
    "nav.open",
    "chat.open",
    "audio.mute",
    "audio.unmute",
    "oracle.start",
    "oracle.stop",
    "call.start",
    "call.end",
    "sheet.dismiss",
    "preset.apply",
    "state.refresh",
];

pub(super) const THEMES: &[&str] = &[
    "obsidian-aurora",
    "nordic-paper",
    "swiss-editorial",
    "teenage-tactile",
    "botanical-clay",
    "cyber-terminal",
    "midnight-jazz-noir",
    "liquid-prism",
    "aurora-prism",
    "solar-prism",
    "crimson-prism",
    "arctic-prism",
    "silk-aurora",
    "liquid-mesh",
    "orbital-rings",
    "starfield-horizon",
    "ember-halftone",
    "night-halftone",
    "riso-halftone",
    "compass-field",
    "cobalt-pool",
    "sunlit-muscat",
    "dune-grain",
    "dune-grain-light",
    "arctic-glass",
    "tokyo-neon",
    "monochrome-zen",
    "lemon-pop",
    "obsidian-frost-dark",
    "obsidian-frost-light",
    "zen-dark",
    "zen-light",
    "nocturne-studio",
];

fn canonical() -> Value {
    let string = json!({"type":"string"});
    let strings = json!({"type":"array","items":string});
    let flag = json!({"type":"boolean"});
    json!({
        "appearance.theme":{"type":"string","enum":THEMES},
        "appearance.font":string,"appearance.text_size":string,"appearance.wallpaper":string,
        "appearance.reduce_motion":flag,"language":string,
        "menubar.tabs":strings,"menubar.pinned_dashboards":strings,
        "voice.muted":flag,"voice.speed":{"type":"number"},"voice.hands_free":flag,"voice.auto_play":flag,
        "chats.view":string,"chats.tool_activity":flag,"chats.badges":flag,
        "notifications.enabled":flag,"lock_screen.live_activities":flag,
        "features.preset":string,"features.enabled":strings,"shortcuts":{"type":"object"},
        "desktop.sidebar_open":flag,"desktop.artifacts_panel_open":flag,"desktop.popups":string
    })
}

// Extensions are discoverable immediately, even before this Host knows their names.
fn extend(settings: &mut Value, prefix: &str, source: &Value) {
    if let Some(fields) = source.as_object() {
        for (key, value) in fields {
            let path = format!("{prefix}{key}");
            if value.is_object() {
                extend(settings, &format!("{path}."), value);
            }
            if settings.get(&path).is_some() {
                continue;
            }
            let kind = match value {
                Value::Object(_) => "object",
                Value::Array(_) => "array",
                Value::Bool(_) => "boolean",
                Value::String(_) => "string",
                Value::Number(_) => "number",
                Value::Null => continue,
            };
            settings[path] = json!({"type":kind});
        }
    }
}

pub(super) fn catalog(state: &Value) -> &[Value] {
    state["commands"].as_array().map_or(&[], Vec::as_slice)
}

pub(super) fn valid_extensions(state: &Value) -> bool {
    let ui = &state["ui"];
    (ui.is_null()
        || (ui["route"].is_string()
            && ui["visible_tabs"]
                .as_array()
                .is_some_and(|tabs| tabs.iter().all(Value::is_string))))
        && (state["commands"].is_null()
            || state["commands"].as_array().is_some_and(|commands| {
                commands.iter().all(|c| {
                    text(c, "id").is_ok()
                        && c["category"].is_string()
                        && c["description"].is_string()
                        && (c["params_schema"].is_object() || c["params_schema"].is_boolean())
                        && c["available"].is_boolean()
                        && (c["disabled_reason"].is_null() || c["disabled_reason"].is_string())
                })
            }))
}

fn contains(values: &Value, id: &str) -> bool {
    values
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == id))
}

// Availability describes the UI at publication time. Only the client knows
// whether the command can run when it consumes the queue.
pub(super) fn accepts(state: &Value, action: &str, force: bool) -> bool {
    ACTIONS.contains(&action)
        || contains(&state["supported_actions"], action)
        || catalog(state).iter().any(|c| c["id"] == action)
        || (force
            && (state["commands"].is_array()
                || state["client_control_v2"] == true
                || contains(&state["features"], "client_control_v2")
                || contains(&state["capabilities"]["features"], "client_control_v2")))
}

pub(super) async fn describe(app: &App, target: &str, readers: &LeftOut) -> Result<Value> {
    let mut settings = canonical();
    let mut supported = BTreeSet::new();
    let devices = devices(app, target).await?;
    for d in &devices {
        let s = &d["state"];
        extend(&mut settings, "", &s["settings"]);
        if d["online"] != true {
            continue;
        }
        supported.extend(
            catalog(s)
                .iter()
                .filter_map(|c| c["id"].as_str())
                .map(str::to_owned),
        );
        if let Some(actions) = s["supported_actions"].as_array() {
            supported.extend(actions.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    let mut actions = supported.clone();
    actions.extend(ACTIONS.iter().map(|a| a.to_string()));
    let mut result = json!({"settings":settings,"actions":actions,"supported_actions":supported});
    if let Some(d) = devices
        .iter()
        .filter(|d| d["online"] == true)
        .max_by_key(|d| d["last_seen_ms"].as_i64())
    {
        result["device_id"] = d["device_id"].clone();
        result["device_commands"] = json!(catalog(&d["state"]));
        // Whose chat is in front stands beside `ui` too.
        let mut state = d["state"].clone();
        screen::state_for(readers, &mut state);
        result["ui"] = state["ui"].take();
    }
    Ok(result)
}
