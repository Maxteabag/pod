//! The orchestrator dialog (OrchestratorDialog.qml): its fields take the
//! Host's settings each time they finish loading; Save sends them back.

use crate::control::bindings::*;
use std::rc::Rc;

use clarp_engine::Change;
use serde_json::Value;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::{App, AppWindow, OrchestratorBridge, pump_now};

/// Opens the dialog (the `orchestrator` action, the settings row, the
/// overview) and loads the Host's settings into it.
pub fn open(app: &Rc<App>, window: &AppWindow) {
    let bridge = window.global::<OrchestratorBridge>();
    bridge.set_loaded(false);
    bridge.set_show_advanced(false);
    app.engine.borrow_mut().load_orchestrator();
    crate::profile_view::show(app, window, "orchestrator");
    pump_now(app);
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change], reduced: bool) {
    let bridge = window.global::<OrchestratorBridge>();
    bridge.set_reduced_motion(reduced);
    if !changes.contains(&Change::Orchestrator) {
        return;
    }
    let engine = app.engine.borrow();
    bridge.set_loading(engine.orchestrator_loading());
    if engine.orchestrator_loading() {
        return;
    }
    let settings = engine.orchestrator_settings();
    if settings.is_empty() {
        // The load failed: nothing here to edit, or to save over what the Host has.
        bridge.set_loaded(false);
        return;
    }
    let text = |key: &str| settings.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    bridge.set_enabled(settings.get("enabled").and_then(Value::as_bool).unwrap_or(false));
    bridge.set_fallback_only(settings.get("fallback_only").and_then(Value::as_bool) != Some(false));
    bridge.set_confidence(settings.get("confidence_threshold").and_then(Value::as_f64).filter(|c| *c != 0.0).unwrap_or(0.78) as f32);
    let (providers, chosen) = provider_choices(engine.orchestrator_providers(), &text("provider"));
    let (ids, labels): (Vec<SharedString>, Vec<SharedString>) = providers.into_iter().map(|(id, label)| (id.into(), label.into())).unzip();
    bridge.set_providers(ModelRc::new(VecModel::from(ids)));
    bridge.set_provider_labels(ModelRc::new(VecModel::from(labels)));
    bridge.set_provider_index(chosen as i32);
    let effort = text("effort");
    let efforts: Vec<SharedString> = bridge.get_efforts().iter().collect();
    let known = efforts.iter().position(|e| *e == effort);
    if known.is_none() && !effort.is_empty() {
        // One this app has no word for is shown as the Host calls it.
        let with = |mut list: Vec<SharedString>| {
            list.push(effort.as_str().into());
            ModelRc::new(VecModel::from(list))
        };
        bridge.set_effort_labels(with(bridge.get_effort_labels().iter().collect()));
        bridge.set_efforts(with(efforts.clone()));
    }
    bridge.set_effort_index(if effort.is_empty() { 0 } else { known.unwrap_or(efforts.len()) as i32 });
    bridge.set_model(text("model").into());
    bridge.set_timeout_seconds(seconds(timeout_ms(settings)));
    bridge.set_loaded(true);
}

/// The providers to choose from, `(id, label)`, and which one is set. The Host
/// says what it can use; one set there that it does not list keeps its place,
/// so that saving another field does not replace it.
fn provider_choices(offered: &[Value], set: &str) -> (Vec<(String, String)>, usize) {
    let field = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let mut choices: Vec<(String, String)> =
        offered.iter().map(|row| (field(row, "id"), field(row, "label"))).filter(|(id, _)| !id.is_empty()).collect();
    if choices.is_empty() {
        choices = [("claude", "Claude"), ("codex", "Codex"), ("agy", "Antigravity"), ("opencode", "OpenCode")]
            .map(|(id, label)| (id.to_owned(), label.to_owned()))
            .into();
    }
    for (id, label) in &mut choices {
        if label.is_empty() {
            label.clone_from(id);
        }
    }
    // Hosts wrote the first provider under its older name, or not at all.
    let set = if set.is_empty() || set == "openai" { "claude" } else { set };
    let at = choices.iter().position(|(id, _)| id == set).unwrap_or_else(|| {
        choices.push((set.to_owned(), set.to_owned()));
        choices.len() - 1
    });
    (choices, at)
}

/// The longest time routing may take, as the server keeps it.
fn timeout_ms(settings: &clarp_core::json::Object) -> i32 {
    let kept = settings.get("timeout_ms").and_then(Value::as_i64).filter(|t| *t != 0);
    kept.unwrap_or(30_000).clamp(250, 60_000) as i32
}

/// The same in whole seconds, as the dialog shows it.
fn seconds(ms: i32) -> i32 {
    (ms + 999) / 1000
}

pub fn wire(window: &AppWindow) {
    let bridge = window.global::<OrchestratorBridge>();
    bridge.bind_close(|| {
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            crate::profile_view::close(&app, &window);
        }
    });
    bridge.bind_save(|| {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
        let bridge = window.global::<OrchestratorBridge>();
        let pick = |list: slint::ModelRc<slint::SharedString>, index: i32| list.row_data(index.max(0) as usize).map(|s| s.to_string()).unwrap_or_default();
        let provider = pick(bridge.get_providers(), bridge.get_provider_index());
        // The first effort is the provider's own: sent as none.
        let effort = if bridge.get_effort_index() <= 0 { String::new() } else { pick(bridge.get_efforts(), bridge.get_effort_index()) };
        // Keep the exact time when the seconds shown were not changed.
        let kept = timeout_ms(app.engine.borrow().orchestrator_settings());
        let chosen = bridge.get_timeout_seconds();
        let timeout = if chosen == seconds(kept) { kept } else { chosen * 1000 };
        app.engine.borrow_mut().save_orchestrator(
            bridge.get_enabled(),
            bridge.get_fallback_only(),
            (f64::from(bridge.get_confidence()) * 100.0).round() / 100.0,
            &provider,
            &bridge.get_model(),
            &effort,
            timeout,
        );
        crate::profile_view::close(&app, &window);
        pump_now(&app);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_provider_this_app_does_not_know_is_kept() {
        let offered = [json!({"id": "claude", "label": "Claude"}), json!({"id": "grok", "label": "Grok"}), json!({"id": "new"})];
        let chosen = |offered: &[Value], set: &str| {
            let (choices, at) = provider_choices(offered, set);
            choices[at].clone()
        };
        assert_eq!(chosen(&offered, "grok"), ("grok".into(), "Grok".into()));
        assert_eq!(chosen(&offered, "new"), ("new".into(), "new".into()));
        assert_eq!(chosen(&offered, "gone"), ("gone".into(), "gone".into()));
        assert_eq!(chosen(&[], "muse"), ("muse".into(), "muse".into()));
        for set in ["", "openai"] {
            assert_eq!(chosen(&offered, set).0, "claude");
        }
    }
}
