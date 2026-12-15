//! Edit the real TextEdit while the fixture holds a PUT. A second edit
//! can equal the obsolete server value and must survive the first reply.
use super::{AgentDialogs, Stage, check, control, headless, json, report, requests, shot, waited};
use crate::{AppWindow, e2e::labelled};
use i_slint_backend_testing::ElementQuery;
use slint::{ComponentHandle, Model, platform::Key};

const EDIT: &str = "/turn-queue/q1";

fn contents(w: &AppWindow) -> Option<String> {
    ElementQuery::from_root(w)
        .match_predicate(|e| {
            e.accessible_label().as_deref() == Some("Queued message") && e.size().width > 0.
        })
        .find_first()
        .and_then(|e| e.accessible_value())
        .map(|s| s.to_string())
}

fn click(label: &str) -> bool {
    let Some((x, y, w, h)) = labelled(label) else {
        return false;
    };
    headless::click(x + w / 2., y + h / 2.);
    true
}

fn draft(text: &str) {
    check(click("Queued message"), "focus the first queued message");
    headless::press_with(&[Key::Control], "a");
    headless::type_text(text);
}

fn hold(on: bool) {
    check(
        control(
            "/__control/native-hold",
            &json!({"kind":"queue-save","hold": on}),
        )
        .is_ok(),
        &format!("hold queue save = {on}"),
    );
}

fn saved(w: &AppWindow, text: &str) -> bool {
    let q = w.global::<AgentDialogs>();
    !q.get_queue_loading()
        && q.get_queue_items()
            .row_data(0)
            .is_some_and(|i| i.text == text)
}

pub(super) fn stages(out: String) -> Vec<Stage> {
    vec![
        (
            "queue open",
            Box::new(move |_, w, elapsed| {
                let dialogs = w.global::<AgentDialogs>();
                if w.get_overlay() != "queue"
                    || dialogs.get_queue_items().row_count() != 2
                    || !waited(elapsed, 300)
                {
                    return false;
                }
                check(
                    dialogs.get_queue_title() == "Rachel",
                    "the queue dialog names Rachel",
                );
                check(!report().composer_focused, "the queue takes the keyboard");
                shot(&out, "agent-dialogs-04-queue");
                hold(true);
                draft("sooner");
                true
            }),
        ),
        (
            "save the first draft",
            Box::new(|_, w, _| contents(w).as_deref() == Some("sooner") && click("Save")),
        ),
        (
            "edit during the delayed save",
            Box::new(|_, _, _| {
                if requests("HELD", EDIT).is_empty() {
                    return false;
                }
                draft("later please");
                true
            }),
        ),
        (
            "reload with the first edit still pending",
            Box::new(|_, w, _| {
                if contents(w).as_deref() != Some("later please") {
                    return false;
                }
                w.global::<AgentDialogs>().invoke_queue_refresh();
                true
            }),
        ),
        (
            "the old snapshot arrives",
            Box::new(|_, w, elapsed| {
                if !saved(w, "later please") || !waited(elapsed, 400) {
                    return false;
                }
                check(
                    requests("GET", "/turn-queue").len() >= 2,
                    "received a second queue snapshot",
                );
                hold(false);
                true
            }),
        ),
        (
            "queue edited",
            Box::new(|_, w, elapsed| {
                if !saved(w, "sooner") || !waited(elapsed, 350) {
                    return false;
                }
                let puts = requests("PUT", EDIT);
                check(
                    puts.len() == 1 && puts[0]["body"] == json!({"text": "sooner"}),
                    "Save edits only q1",
                );
                let shown = contents(w);
                check(
                    shown.as_deref() == Some("later please"),
                    &format!("the later edit survives acknowledgement {shown:?}"),
                );
                draft("  earliest  ");
                true
            }),
        ),
        (
            "save with surrounding spaces",
            Box::new(|_, w, _| contents(w).as_deref() == Some("  earliest  ") && click("Save")),
        ),
        (
            "the Host has the normalized text",
            Box::new(|_, w, elapsed| {
                if !saved(w, "earliest") || !waited(elapsed, 350) {
                    return false;
                }
                let puts = requests("PUT", EDIT);
                check(
                    puts.len() == 2 && puts[1]["body"] == json!({"text": "earliest"}),
                    "the second edit is normalized",
                );
                check(
                    contents(w).as_deref() == Some("earliest"),
                    "the editor reflects the actual saved value",
                );
                draft("unsaved for q1");
                true
            }),
        ),
        (
            "queued unsaved draft",
            Box::new(|_, w, elapsed| {
                if !waited(elapsed, 300) {
                    return false;
                }
                check(
                    contents(w).as_deref() == Some("unsaved for q1"),
                    "the first editor has an unsaved change",
                );
                check(click("Send now"), "send the first saved item");
                true
            }),
        ),
        (
            "queue sent",
            Box::new(|_, w, elapsed| {
                let q = w.global::<AgentDialogs>();
                if !waited(elapsed, 300)
                    || q.get_queue_items().row_count() != 1
                    || q.get_queue_loading()
                {
                    return false;
                }
                check(
                    requests("POST", "/turn-queue/q1/send").len() == 1,
                    "Send now sends q1 ahead of the queue",
                );
                let shown = contents(w);
                check(
                    shown.as_deref() == Some("and this"),
                    &format!("the remaining draft belongs to q2: {shown:?}"),
                );
                headless::type_text("x");
                true
            }),
        ),
        (
            "the replacement does not inherit editor focus",
            Box::new(|_, w, elapsed| {
                if !waited(elapsed, 300) {
                    return false;
                }
                check(
                    contents(w).as_deref() == Some("and this") && !report().composer_focused,
                    "typing into the removed editor cannot change q2 or the composer",
                );
                check(click("Remove queued message"), "delete the last item");
                true
            }),
        ),
        (
            "queue deleted",
            Box::new(|_, w, elapsed| {
                if !waited(elapsed, 300)
                    || w.global::<AgentDialogs>().get_queue_items().row_count() != 0
                {
                    return false;
                }
                check(
                    requests("DELETE", "/turn-queue/q2").len() == 1,
                    "Delete removes q2",
                );
                headless::press(Key::Escape);
                true
            }),
        ),
    ]
}
