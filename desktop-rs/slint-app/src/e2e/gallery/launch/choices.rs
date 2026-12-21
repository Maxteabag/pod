//! A provider may retire an ID but retain its display name. Let a new
//! catalog arrive while the user is previewing that slot on the same Host.
use super::*;
use native_ui_checks::click;

fn catalog(id: &str) {
    let data = json!({"providers":{"claude":{
        "label":"Claude", "available":true,
        "models":[{"id":"kept","label":"Standard"},{"id":id,"label":"Research"}]
    }}});
    check(
        control("/__control/catalog", &data).is_ok(),
        &format!("offer {id} as Research"),
    );
}

fn hold(pause: bool) {
    let data = json!({"route":"/agent-model-options","path":"","hold":pause});
    check(
        control("/__control/hold-launch", &data).is_ok(),
        &format!("hold catalog = {pause}"),
    );
}

fn offered(app: &crate::App, id: &str) -> bool {
    let engine = app.engine.borrow();
    engine
        .models_for_backend("claude")
        .get(2)
        .is_some_and(|model| model["id"] == id && model["label"] == "Research")
}

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "seed personal models",
        Box::new(|app, _, _| {
            catalog("research-old");
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    preview(stages, out, "research-old");
    stages.push(settled(
        "the same preview survives an unchanged catalog",
        |w| {
            let start = w.global::<StartAgent>();
            check(
                !dropdown_open(w)
                    && start.get_model_index() == 2
                    && start.get_model_ids().row_data(2).as_deref() == Some("research-old")
                    && posts("/agents").is_empty(),
                "End then Return selects the previewed model once the unchanged catalog arrives",
            );
            start.invoke_cancel();
        },
    ));
    preview(stages, out, "research-new");
    stages.push(settled("verify the original choice", |w| {
        let selected = w.global::<StartAgent>().get_model_index();
        check(
            selected == 0 && dropdown_open(w) && posts("/agents").is_empty(),
            &format!("Return cannot commit an unseen replacement ID, index {selected}"),
        );
        if dropdown_open(w) {
            headless::press(" ");
        }
    }));
    stages.push(settled("Space also rejects the replacement", |w| {
        check(
            dropdown_open(w)
                && w.global::<StartAgent>().get_model_index() == 0
                && posts("/agents").is_empty(),
            "Space requires a new preview too",
        );
        if dropdown_open(w) {
            headless::press(Key::Escape);
        }
    }));
    let verified = out.to_owned();
    stages.push((
        "confirm the original launch",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            check(
                !dropdown_open(w) && w.get_overlay() == launch_view::START,
                "Start remains open",
            );
            shot(&verified, "choices-confirm");
            w.global::<StartAgent>().invoke_start();
            true
        }),
    ));
    stages.push((
        "check the actual launch model",
        Box::new(|_, _, _| {
            let sent = posts("/agents");
            let Some(request) = sent.first() else {
                return false;
            };
            let body = &request["body"];
            let model = body["model"].as_str().unwrap_or_default();
            check(
                sent.len() == 1 && body["backend"] == "claude" && model.is_empty(),
                &format!("explicit Start retains the default model, sent {model:?}"),
            );
            true
        }),
    ));
}

// Use the same navigation for an unchanged reply and a renamed ID. A
// dead End key or a popup closed by every refresh must fail the control.
fn preview(stages: &mut Vec<Stage>, out: &str, next: &'static str) {
    stages.push((
        "refresh the same Host",
        Box::new(move |app, _, _| {
            if !app.engine.borrow().model_catalog_loaded() || !offered(app, "research-old") {
                return false;
            }
            catalog(next);
            hold(true);
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "start with cached models",
        Box::new(|app, w, _| {
            if !app.engine.borrow().fresh_catalog_available()
                || !app.engine.borrow().model_catalog_pending()
            {
                return false;
            }
            check(
                offered(app, "research-old"),
                "cached catalog still offers the original ID",
            );
            launch_view::open_start_agent(&app_now(), w, "", "Lin");
            true
        }),
    ));
    stages.push(settled("open cached model choices", |w| {
        let start = w.global::<StartAgent>();
        check(
            start.get_model_labels().row_data(2).as_deref() == Some("Research")
                && start.get_model_ids().row_data(2).as_deref() == Some("research-old")
                && start.get_model_index() == 0,
            "Research is last and Default is selected",
        );
        let labels = start.get_model_labels();
        check(
            labels.row_data(0) != labels.row_data(1)
                && labels.row_data(1).as_deref() == Some("Standard")
                && start.get_model_ids().row_data(0).as_deref() == Some("")
                && start.get_model_ids().row_data(1).as_deref() == Some("kept"),
            "the translated default remains distinct from the provider's Standard model",
        );
        check(click("start-model"), "click Model");
    }));
    stages.push(settled("preview the cached ID", |w| {
        check(dropdown_open(w), "cached models open");
        headless::press(Key::End);
    }));
    let before = out.to_owned();
    stages.push((
        "release the new catalog",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            if next == "research-new" {
                shot(&before, "choices-before");
            }
            check(
                dropdown_open(w) && w.global::<StartAgent>().get_model_index() == 0,
                "preview is uncommitted",
            );
            hold(false);
            true
        }),
    ));
    stages.push((
        "wait for a reused label",
        Box::new(move |app, _, _| app.engine.borrow().model_catalog_loaded() && offered(app, next)),
    ));
    let after = out.to_owned();
    stages.push((
        "confirm the preview after the catalog response",
        Box::new(move |_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            let start = w.global::<StartAgent>();
            if next == "research-new" {
                shot(&after, "choices-replaced");
            }
            check(
                dropdown_open(w)
                    && start.get_model_labels().row_data(2).as_deref() == Some("Research")
                    && start.get_model_ids().row_data(2).as_deref() == Some(next)
                    && start.get_model_index() == 0,
                &format!("the popup is open with {next} in the same slot and with the same label"),
            );
            if dropdown_open(w) {
                headless::press(Key::Return);
            }
            true
        }),
    ));
}
