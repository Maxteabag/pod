use super::*;
use crate::{artifact_panel, commands, keymap, language};
use clarp_core::{i18n, modules, prefs, reading_theme};
use slint::ComponentHandle;

const SPEED: &str = "control/speed";
const AUTO: &str = "control/auto";
const POPUPS: &str = "control/popups";

fn speed(s: &clarp_core::settings::Settings) -> f64 {
    s.get(SPEED)
        .and_then(Value::as_f64)
        .unwrap_or(clarp_core::audio::PLAYBACK_RATE)
}

pub(super) fn audio(app: &App) {
    let (rate, auto) = {
        let e = app.engine.borrow();
        (speed(e.settings()), e.settings().boolean(AUTO, true))
    };
    crate::platform::audio::with(|a| a.speech_preferences(rate, auto));
}

pub(super) fn read(app: &App, w: &AppWindow) -> Value {
    let e = app.engine.borrow();
    let s = e.settings();
    let theme = e.reading_theme();
    let font = e
        .font_override(&theme)
        .map(|v| v.family)
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| "system".into());
    let layout = if w.window().is_fullscreen() {
        "fullscreen"
    } else if w.window().is_maximized() {
        "maximized"
    } else {
        "normal"
    };
    let session = e.selected_session();
    let view = if session.is_empty() {
        e.default_chat_view().as_str()
    } else {
        e.chat_view(session)
    };
    let mut enabled = modules::client_enabled_modules(s)
        .into_iter()
        .map(|m| m.as_str())
        .collect::<Vec<_>>();
    enabled.sort_unstable();
    let mut extra = serde_json::Map::new();
    for spec in prefs::specs() {
        if prefs::is_portable_key(spec.key)
            && prefs::stored(s, spec, &theme).is_some()
            && !matches!(
                spec.name,
                "readingtheme"
                    | "chatzoom"
                    | "reducedmotion"
                    | "notifyreplies"
                    | "spokenreplies"
                    | "navrail"
                    | "modulespreset"
            )
        {
            extra.insert(spec.name.into(), prefs::current(s, spec, &theme));
        }
    }
    json!({
        "appearance":{"theme":theme,"font":font,"text_size":prefs::number_of(s,"chatzoom"),"reduce_motion":prefs::flag(s,"reducedmotion")},
        "features":{"preset":modules::client_preset(s).as_str(),"enabled":enabled},
        "language":language::stored(s),"menubar":menu::read(app),
        "voice":{"muted":e.muted(),"speed":speed(s),"auto_play":s.boolean(AUTO,true)},
        "chats":{"view":view,"tool_activity":e.chat_activity_mode(session)==clarp_core::presentation::ALWAYS_VISIBLE,"badges":e.host_badges_setting()},
        "notifications":{"enabled":prefs::flag(s,"notifyreplies")},
        "desktop":{"nav_rail":prefs::nav_rail_visible(s),"sidebar_open":w.get_sidebar_visible(),"artifacts_panel_open":artifact_panel::is_open(w),
            "popups":s.string(POPUPS,"follow_settings"),"window_layout":layout,"preferences":extra},
        "shortcuts":keymap::to_settings(&commands::overrides_of(&e))
    })
}

pub(super) fn patch(app: &App, action: &str, p: &Value) -> Result<Value, String> {
    match action {
        "setting.set" => {
            let mut v = p.get("value").ok_or("missing value")?.clone();
            for key in field(p, "key")?.split('.').rev() {
                v = json!({(key):v})
            }
            Ok(v)
        }
        "setting.patch" => Ok(p["patch"].clone()),
        "audio.mute" | "audio.unmute" => Ok(json!({"voice":{"muted":action=="audio.mute"}})),
        a if a.starts_with("menubar.") => Ok(json!({"menubar":menu::change(menu::read(app),a,p)?})),
        _ => Err("unknown action".into()),
    }
}

fn shortcuts(app: &App, v: &Value) -> Result<keymap::Overrides, String> {
    let mut current = commands::overrides(app);
    let changes = v.as_object().ok_or("expected shortcuts object")?;
    if changes.is_empty() {
        return Ok(Default::default());
    }
    for (action, entry) in changes {
        if entry.is_null() {
            current.remove(action);
            continue;
        }
        let version = if entry.is_string() { 1 } else { 2 };
        let data = json!({"version":version,"bindings":{(action):entry}});
        current.extend(keymap::import(&data.to_string())?);
    }
    keymap::import(&keymap::export(&current))
}

fn zoom(v: &Value) -> Value {
    match v.as_str() {
        Some("small") => json!(85),
        Some("default" | "medium") => json!(100),
        Some("large") => json!(120),
        Some("extra_large") => json!(140),
        _ if v.as_f64().is_some_and(|n| n <= 2.5) => json!(v.as_f64().unwrap() * 100.0),
        _ => v.clone(),
    }
}

fn preference<'a>(key: &'a str, v: &Value) -> Option<(&'a str, Value)> {
    match key {
        "appearance.text_size" | "appearance.text_scale" => Some(("chatzoom", zoom(v))),
        "appearance.reduce_motion" => Some(("reducedmotion", v.clone())),
        "desktop.nav_rail" => Some(("navrail", v.clone())),
        "notifications.enabled" => Some(("notifyreplies", v.clone())),
        _ => key
            .strip_prefix("desktop.preferences.")
            .map(|name| (name, v.clone())),
    }
}

fn flatten<'a>(
    prefix: &str,
    v: &'a Value,
    out: &mut Vec<(String, &'a Value)>,
) -> Result<(), String> {
    for (k, value) in v.as_object().ok_or("expected settings object")? {
        let key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if matches!(
            key.as_str(),
            "desktop"
                | "appearance"
                | "voice"
                | "chats"
                | "notifications"
                | "features"
                | "desktop.preferences"
        ) {
            flatten(&key, value, out)?;
        } else {
            out.push((key, value))
        }
    }
    Ok(())
}

pub(super) fn validate(app: &App, patch: &Value) -> Result<(), String> {
    let mut fields = vec![];
    flatten("", patch, &mut fields)?;
    for (key, v) in fields {
        let text = v.as_str().unwrap_or_default();
        let valid = match key.as_str() {
            "appearance.theme" | "appearance.personality" => {
                reading_theme::normalized_theme_id(text) == text
            }
            "appearance.font" => !text.trim().is_empty(),
            "features.preset" => modules::ModulePreset::parse(text).is_some(),
            "features.enabled" => v.as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|x| x.as_str().and_then(modules::ClarpModule::parse).is_some())
            }),
            "language" => text == "system" || i18n::LANGUAGES.iter().any(|l| l.tag == text),
            "voice.speed" => v.as_f64().is_some_and(|n| n > 0. && n <= f32::MAX as f64),
            "voice.muted"
            | "voice.auto_play"
            | "chats.tool_activity"
            | "chats.badges"
            | "desktop.sidebar_open"
            | "desktop.artifacts_panel_open" => v.is_boolean(),
            "chats.view" => matches!(text, "conversation" | "casual" | "session"),
            "desktop.popups" => matches!(text, "never" | "always" | "follow_settings"),
            "desktop.window_layout" => matches!(text, "maximized" | "fullscreen" | "normal"),
            "shortcuts" => {
                shortcuts(app, v)?;
                true
            }
            "menubar" => {
                menu::validate(v)?;
                true
            }
            _ => {
                if let Some((name, value)) = preference(&key, v) {
                    let spec = prefs::find(name)
                        .filter(|spec| prefs::is_portable_key(spec.key))
                        .ok_or("unknown portable preference")?;
                    prefs::validate(spec, &value)?;
                    true
                } else {
                    false
                }
            }
        };
        if !valid {
            return Err(format!("invalid setting {key}"));
        }
    }
    Ok(())
}

pub(super) fn apply(app: &Rc<App>, w: &AppWindow, patch: &Value) -> Result<(), String> {
    let mut fields = vec![];
    flatten("", patch, &mut fields)?;
    if fields.is_empty() {
        return Ok(());
    }
    fields.sort_by_key(|(key, _)| {
        !matches!(key.as_str(), "appearance.theme" | "appearance.personality")
    });
    for (key, v) in fields {
        let text = v.as_str().unwrap_or_default();
        let on = v == true;
        match key.as_str() {
            "language" => language::choose(app, w, text),
            "shortcuts" => {
                commands::save_overrides(app, &shortcuts(app, v)?);
                commands::refresh_keys(app, w);
            }
            "menubar" => {
                let mut m = menu::read(app);
                for (k, val) in v.as_object().unwrap() {
                    m[k] = val.clone()
                }
                {
                    let mut e = app.engine.borrow_mut();
                    e.settings_mut().set(menu::KEY, m);
                    if patch["desktop"].get("nav_rail").is_none() {
                        e.settings_mut().set("appearance/navRail", true);
                    }
                }
                // A dashboard pinned here shows once this computer lists it.
                menu::prime(app, false);
            }
            "desktop.sidebar_open" => w.set_sidebar_visible(on),
            "desktop.artifacts_panel_open" => {
                if artifact_panel::is_open(w) != on {
                    artifact_panel::toggle(app, w)
                }
            }
            "desktop.window_layout" => {
                w.window().set_fullscreen(text == "fullscreen");
                w.window().set_maximized(text == "maximized");
            }
            _ => {
                let mut e = app.engine.borrow_mut();
                let theme = e.reading_theme();
                let session = e.selected_session().to_owned();
                match key.as_str() {
                    "appearance.theme" | "appearance.personality" => e.set_reading_theme(text),
                    "appearance.font" => {
                        let size = e.font_override(&theme).and_then(|f| f.size);
                        let family = if text == "system" {
                            String::new()
                        } else {
                            text.to_owned()
                        };
                        e.set_font_override(
                            &theme,
                            (!family.is_empty() || size.is_some())
                                .then_some(reading_theme::FontOverride { family, size }),
                        );
                    }
                    "features.preset" => {
                        e.settings_mut().set(modules::PRESET_KEY, text);
                        if patch["features"].get("enabled").is_none() {
                            e.settings_mut().remove(modules::ENABLED_KEY)
                        }
                    }
                    "features.enabled" => {
                        e.settings_mut().remove("modules/recordings");
                        e.settings_mut().set(modules::ENABLED_KEY, v.clone())
                    }
                    "voice.muted" => e.set_muted(on),
                    "voice.speed" => e.settings_mut().set(SPEED, v.clone()),
                    "voice.auto_play" => e.settings_mut().set(AUTO, on),
                    "desktop.popups" => e.settings_mut().set(POPUPS, text),
                    "chats.badges" => e.set_host_badges_setting(on),
                    "chats.view" => {
                        e.set_default_chat_view(text);
                        if e.chat_view(&session) != text {
                            e.set_chat_view(&session, text)
                        }
                    }
                    "chats.tool_activity" => {
                        e.set_activity_mode(if on {
                            clarp_core::presentation::ALWAYS_VISIBLE
                        } else {
                            clarp_core::presentation::GROUPED
                        });
                        e.set_chat_activity(&session, None);
                    }
                    _ => {
                        let (name, value) = preference(&key, v).ok_or("unknown setting")?;
                        prefs::set(
                            e.settings_mut(),
                            prefs::find(name).ok_or("unknown preference")?,
                            &theme,
                            value,
                        )?;
                    }
                }
            }
        }
    }
    app.engine.borrow_mut().reload_preferences();
    app.engine.borrow_mut().reconcile_features();
    audio(app);
    crate::look::apply(app, w);
    crate::pump_now(app);
    Ok(())
}
