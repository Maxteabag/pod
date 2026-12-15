use super::*;
use i_slint_backend_testing::ElementQuery;
use serde_json::json;

fn seed_queue() -> Result<(), String> {
    control("/__control/queue-steer", &json!({"on": true}))?;
    control("/__control/send-while-working", &json!({"on": true}))?;
    control(
        "/__control/turn-queue",
        &json!({"session": "rachel", "items": [
            {"queue_id": "q1", "text": "Check Sunday departures", "steerable": false},
            {"queue_id": "q2", "text": "Include the ferry", "steerable": false}
        ]}),
    )?;
    control(
        "/__control/agent",
        &json!({"session": "rachel", "set": {
            "latest_state": "thinking", "busy": true, "queued_turn_count": 2
        }}),
    )
}

fn check_strip(w: &crate::AppWindow) {
    let pane = app_now().active_id();
    let bounds = |prefix: &str| {
        let id = format!("{prefix}:{pane}");
        ElementQuery::from_root(w)
            .match_predicate(move |e| e.accessible_id().is_some_and(|a| a == id.as_str()))
            .find_first()
            .map(|e| rect(&e))
    };
    let (Some(chat), Some(strip), Some(action), Some(manage)) = (
        bounds("chat"),
        bounds("queue-strip"),
        bounds("steer-chip-action"),
        bounds("queue-manage"),
    ) else {
        return check(false, "Rachel's pane shows both queue actions");
    };
    let lane = (chat.0, strip.1, chat.2, strip.3);
    let chip = bounds("steer-chip");
    check(
        chip.is_some_and(|(x, y, w, h)| within(&action, &(x + 4., y + 4., w - 8., h - 8.))),
        &format!("action {action:?} has air on every side in {chip:?}"),
    );
    check(
        (view().width - 0.3).abs() < 0.01 && within(&strip, &lane),
        &format!("queue fits the 30% split: {strip:?} in {lane:?}"),
    );
    check(
        [action, manage]
            .iter()
            .all(|r| r.2 > 0.0 && r.3 > 0.0 && within(r, &strip))
            && (action.0 + action.2 <= manage.0 || action.1 + action.3 <= manage.1),
        &format!("Stop and send {action:?} and Manage {manage:?} fit separately in {strip:?}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "queue two messages",
        Box::new(|app, _, _| {
            let seeded = seed_queue();
            check(seeded.is_ok(), &format!("fake queue: {seeded:?}"));
            app.engine.borrow_mut().reconnect();
            true
        }),
    ));
    stages.push((
        "split Rachel's chat",
        Box::new(|app, w, elapsed| {
            let ready = view().chip_count == 2
                && view().chip_reason == clarp_core::send_while_working::CANT_STEER;
            if !ready && elapsed < Duration::from_secs(5) {
                return false;
            }
            check(ready, "two owner messages cannot steer this turn");
            crate::look::set_pref(&app_now(), w, "chromesize", "100");
            let pane = app.active_id();
            app.engine.borrow_mut().with_panes(|p| {
                p.split_active("vertical", "mike");
                p.focus_pane(pane.as_str());
                p.resize_active(-0.2);
            });
            crate::pump();
            true
        }),
    ));
    for name in ["queuebar-split", "queuebar-split-large"] {
        let out = out.to_owned();
        stages.push((
            name,
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    view().chip_label == "Stop and send"
                        && view().waiting.row_count() == 2
                        && view().chip_reason == clarp_core::send_while_working::CANT_STEER,
                    "the busy queue keeps its action and reason after layout",
                );
                check_strip(w);
                shot(&out, name);
                if name == "queuebar-split" {
                    crate::look::set_pref(&app_now(), w, "chromesize", "150");
                }
                true
            }),
        ));
    }
    stages.push((
        "focus the working pane",
        Box::new(|app, _, _| {
            app.focus_composer();
            true
        }),
    ));
    stages.push((
        "enter a follow-up",
        Box::new(|_, _, _| {
            if !report().composer_focused {
                return false;
            }
            headless::type_text("Also check Friday.");
            true
        }),
    ));
    stages.push((
        "open the delivery menu",
        Box::new(|_, _, elapsed| {
            if elapsed < Duration::from_millis(280)
                || app_now().active_draft() != "Also check Friday."
            {
                return false;
            }
            headless::press_with(&[slint::platform::Key::Shift], slint::platform::Key::F10);
            true
        }),
    ));
    let out = out.to_owned();
    stages.push((
        "inspect alternative sends",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) || !dropdown_open(w) {
                return false;
            }
            let options = w.global::<crate::SendChoice>().get_options();
            check(options.row_count() == 2, "two one-off delivery actions");
            for option in options.iter() {
                let id = format!("send-choice:{}", option.value);
                use i_slint_core::{item_tree::ItemRc, window::WindowInner};
                let target = native_ui_checks::element(&id).map(|e| rect(&e));
                let option_fits = WindowInner::from_pub(w.window())
                    .active_popups()
                    .iter()
                    .filter_map(|popup| {
                        chrome_layout_checks::descendant(
                            &ItemRc::new_root(popup.component.clone()),
                            &id,
                        )
                    })
                    .any(|button| {
                        [option.label.as_str(), option.about.as_str()]
                            .into_iter()
                            .all(|words| errorbar::label_fits(&button, words))
                    });
                check(
                    option_fits,
                    &format!("title and description fit inside {id} {target:?}"),
                );
                check(
                    target.is_some_and(|r| r.2 > 0. && r.3 >= 24.),
                    &format!("{id} {target:?}"),
                );
            }
            shot(&out, "queuebar-delivery");
            headless::press(slint::platform::Key::Escape);
            true
        }),
    ));
    stages.push((
        "dismiss delivery menu",
        Box::new(|_, w, _| {
            !dropdown_open(w)
                && report().composer_focused
                && app_now().active_draft() == "Also check Friday."
        }),
    ));
}
