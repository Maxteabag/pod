//! Exercise real out-of-order requests while both generations use "one"
//! and "two". The full path, not the short label, determines the result.
use super::*;

pub(super) fn hold(route: &str, path: &str, paused: bool) {
    let body = json!({"route": route, "path": path, "hold": paused});
    check(
        control("/__control/hold-launch", &body).is_ok(),
        &format!("hold {route} {path} = {paused}"),
    );
}

fn edit(x: f32, y: f32, text: &str) {
    headless::click(x, y);
    headless::press_with(&[Key::Control], "a");
    headless::type_text(text);
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let out = out.to_owned();
    let mut before = None;
    stages.push(("type over a pending folder lookup", Box::new(move |_, w, t| {
        let Some((item, _)) = target(w, "start-workspace") else { return false };
        let Some((favorite, _)) = target(w, "start-favorite:0") else { return false };
        let current = (bounds(&item), bounds(&favorite));
        let first = before.is_none();
        let (field, saved) = *before.get_or_insert(current);
        let (x, y) = (field.0 + field.2 / 2., field.1 + field.3 / 2.);
        let start = w.global::<StartAgent>();
        if first {
            hold("/dirs", "/old", true);
            edit(x, y, "/old");
            return false;
        }
        if t < Duration::from_millis(450)
            || !requests("GET", "/dirs").iter().any(|r| r["query"]["path"] == "/old") {
            return false;
        }
        check(start.get_suggestions_loading() && start.get_suggestions().row_count() == 0
            && target(w, "start-suggestion:1").is_none(),
            "a pending lookup has no stale action");
        check((field.1 - current.0.1).abs() <= 0.51 && (saved.1 - current.1.1).abs() <= 0.51,
            &format!("Workspace and favorites stay at their original positions {field:?} {saved:?} -> {current:?}"));
        shot(&out, "folder-loading");
        edit(x, y, "/current");
        true
    })));
    let mut down = None;
    stages.push((
        "older folder response during a click",
        Box::new(move |_, w, t| {
            let start = w.global::<StartAgent>();
            if let Some((x, y, when)) = down {
                if t - when < Duration::from_millis(350) || requests("RELEASED", "/dirs").is_empty()
                {
                    return false;
                }
                check(
                    start
                        .get_suggestions()
                        .row_data(1)
                        .is_some_and(|c| c.path == "/current/two"),
                    "the older reply cannot replace the pressed path",
                );
                scrollbar_checks::pointer("release", x, y);
                return true;
            }
            let Some((button, clip)) = target(w, "start-suggestion:1") else {
                return false;
            };
            let rect = bounds(&button);
            if start.get_workspace() != "/current"
                || !within(&rect, &clip)
                || start
                    .get_suggestions()
                    .row_data(1)
                    .is_none_or(|c| c.path != "/current/two")
            {
                return false;
            }
            let (x, y) = (rect.0 + rect.2 / 2., rect.1 + rect.3 / 2.);
            crate::platform::desktop::pane_press(slint::LogicalPosition::new(x, y), true);
            scrollbar_checks::pointer("press", x, y);
            hold("/dirs", "/old", false);
            down = Some((x, y, t));
            false
        }),
    ));
    stages.push((
        "the click selects only the current child",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let start = w.global::<StartAgent>();
            let reads = requests("GET", "/dirs");
            let prefixes: Vec<_> = reads
                .iter()
                .filter_map(|r| r["query"]["path"].as_str())
                .collect();
            check(
                start.get_workspace() == "/current/two"
                    && prefixes == ["~", "/old", "/current", "/current/two"]
                    && posts("/agents").is_empty(),
                &format!("exact child lookup after delayed response {prefixes:?}"),
            );
            w.window().set_size(slint::LogicalSize::new(720., 260.));
            true
        }),
    ));
}

// An existing Codex agent can outlive a Claude-only catalog. A later
// catalog offering both must preserve the original model and effort.
pub(super) fn relaunch(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "restore an existing provider during Relaunch",
        Box::new(|app, w, _| {
            w.window().set_size(slint::LogicalSize::new(1280., 800.));
            let agent =
                json!({"session":"mike","set":{"model":"gpt-5","effort":"high"},"announce":false});
            let catalog = json!({"providers":{
                "claude":{"label":"Claude","sort_index":1},
                "codex":{"label":"Codex","sort_index":2,"models":[
                    {"id":"gpt-5","label":"GPT-5","supported_efforts":["low","high"]}
                ]}
            }});
            check(
                control("/__control/agent", &agent).is_ok(),
                "seed Mike's model and effort",
            );
            check(
                control("/__control/catalog", &catalog).is_ok(),
                "offer both providers",
            );
            hold("/agent-model-options", "", true);
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "preserve a provider absent from the cached list",
        Box::new(|app, w, _| {
            if !app
                .engine
                .borrow()
                .roster()
                .find("mike")
                .is_some_and(|a| a.backend == "codex" && a.model == "gpt-5" && a.effort == "high")
                || app.engine.borrow().confirmed_server_id() != Some("third")
            {
                return false;
            }
            launch_view::open_start_agent(&app_now(), w, "mike", "Mike");
            let start = w.global::<StartAgent>();
            let pending = app.engine.borrow().model_catalog_pending();
            let active = start.get_backend_index();
            let ready = start.get_can_start();
            check(
                pending && !ready && active == -1
                    && start.get_model_labels().row_count() == 0
                    && start.get_effort_labels().row_count() == 0
                    && start.get_mcp_servers().row_count() == 0,
                &format!("the provisional provider cannot replace Codex, pending {pending}, ready {ready}, index {active}"),
            );
            true
        }),
    ));
    let out = out.to_owned();
    stages.push((
        "the pending provider and model remain readable",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let start = w.global::<StartAgent>();
            let backend = format!("Codex · {}", clarp_core::tr!("Loading…"));
            for (id, expected) in [
                ("start-backend", backend.as_str()),
                ("start-model", "gpt-5"),
            ] {
                let value = element(id).and_then(|e| e.accessible_value());
                check(
                    value.as_deref() == Some(expected),
                    &format!("{id} preserves the unselected draft {value:?}"),
                );
            }
            check(
                !start.get_can_start()
                    && start.get_backend_index() == -1
                    && start.get_model_index() == -1
                    && start.get_model_labels().row_count() == 0,
                "draft previews never become choices",
            );
            shot(&out, "folder-provider-pending");
            hold("/agent-model-options", "", false);
            true
        }),
    ));
    stages.push((
        "confirm Relaunch with the restored provider",
        Box::new(|app, w, t| {
            if !app.engine.borrow().model_catalog_loaded() || t < Duration::from_millis(350) {
                return false;
            }
            let start = w.global::<StartAgent>();
            check(
                start.get_can_start()
                    && start.get_backend_index() == 1
                    && start.get_backend_preview().is_empty()
                    && start.get_model_preview().is_empty()
                    && posts("/agents").len() == 1,
                "Relaunch restored Codex without a submission",
            );
            start.invoke_start();
            true
        }),
    ));
    stages.push((
        "inspect restored Relaunch payload",
        Box::new(|_, w, _| {
            let sent = posts("/agents");
            if sent.len() < 2 || !w.get_overlay().is_empty() {
                return false;
            }
            let body = &sent[1]["body"];
            check(
                sent.len() == 2
                    && body["replace_sid"] == "mike"
                    && body["backend"] == "codex"
                    && body["model"] == "gpt-5"
                    && body["effort"] == "high",
                &format!(
                    "one confirmed Relaunch retains the original provider, model and effort {body}"
                ),
            );
            true
        }),
    ));
}
