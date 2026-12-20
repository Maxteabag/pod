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

pub(super) async fn describe(app: &App, target: &str) -> Result<Value> {
    let mut settings = canonical();
    let mut supported = BTreeSet::new();
    for d in devices(app, target).await? {
        let s = &d["state"];
        extend(&mut settings, "", &s["settings"]);
        if d["online"] == true
            && let Some(actions) = s["supported_actions"].as_array()
        {
            supported.extend(actions.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    let mut actions = supported.clone();
    actions.extend(ACTIONS.iter().map(|a| a.to_string()));
    Ok(json!({"settings":settings,"actions":actions,"supported_actions":supported}))
}
