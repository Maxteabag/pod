//! Edit the real TextEdit while the fixture holds a PUT. A second edit
//! can equal the obsolete server value and must survive the first reply.
use super::{AgentDialogs, Stage, check, control, headless, json, report, requests, shot, waited};
use crate::{
    AppWindow,
    e2e::native_ui_checks::{click as click_id, element},
};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::{ComponentHandle, Model, platform::Key};

const EDIT: &str = "/turn-queue/q1";

// The heading and editor can have identical translations. Match the
// editor by role as well as its localized label.
fn first_editor(w: &AppWindow) -> Option<ElementHandle> {
    // i18n: Queue editor, single message field label
    let label = clarp_core::tr!("Queued message");
    ElementQuery::from_root(w)
        .match_predicate(move |e| {
            e.accessible_role() == Some(AccessibleRole::TextInput)
                && e.accessible_label().as_deref() == Some(label.as_str())
                && e.size().width > 0. && e.size().height > 0.
        })
        .find_first()
}

fn contents(w: &AppWindow) -> Option<String> {
    first_editor(w)?.accessible_value().map(|s| s.to_string())
}

fn click_editor() -> bool {
    let Some(editor) = crate::window().and_then(|w| first_editor(&w)) else {
        return false;
    };
    let (x, y, w, h) = crate::e2e::rect(&editor);
    headless::click(x + w / 2., y + h / 2.);
    true
}

fn draft(text: &str) {
    check(click_editor(), "focus the first queued message");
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

fn long_queue(expanded: bool) {
    let mut items = vec![
        json!({"queue_id":"q1","text":"earliest"}),
        json!({"queue_id":"q2","text":"and this"}),
    ];
    if expanded {
        items.extend(
            (3..=22).map(
                |index| json!({"queue_id":format!("q{index}"),"text":format!("Draft {index}")}),
            ),
        );
    }
    check(
        control(
            "/__control/turn-queue",
            &json!({"session":"rachel","items":items}),
        )
        .is_ok(),
        "update the Host queue",
    );
}

fn check_counts(w: &AppWindow, expected: i32) {
    let sidebar = w
        .get_chats()
        .iter()
        .find(|c| c.session == "rachel")
        .map(|c| c.queued);
    let pane = crate::e2e::view();
    check(
        sidebar == Some(expected) && pane.session == "rachel" && pane.queued == expected,
        &format!(
            "Rachel queue expected {expected}, sidebar {sidebar:?}, pane {}",
            pane.queued
        ),
    );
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
                // i18n: Queue editor, title of the list of pending messages
                let title = clarp_core::tr!("Queued messages");
                let expected = title.clone();
                let heading = ElementQuery::from_root(w)
                    .match_predicate(move |e| {
                        e.accessible_role() == Some(AccessibleRole::Text)
                            && e.accessible_label().as_deref() == Some(expected.as_str())
                            && e.size().width > 0. && e.size().height > 0.
                    })
                    .find_first();
                check(heading.is_some(), &format!("queue heading {title:?}"));
                shot(&out, "agent-dialogs-04-queue");
                check_counts(w, 2);
                hold(true);
                draft("sooner");
                true
            }),
        ),
        (
            "save the first draft",
            Box::new(|_, w, _| {
                contents(w).as_deref() == Some("sooner") && click_id("queue-save:q1")
            }),
        ),
        (
            "edit during the delayed save",
            Box::new(|_, _, _| {
                if requests("HELD", EDIT).is_empty() {
                    return false;
                }
                for id in ["queue-save:q1", "queue-send:q1", "queue-delete:q1"] {
                    check(
                        element(id).is_some_and(|e| e.accessible_enabled() == Some(false)),
                        &format!("no conflicting action on {id} during save"),
                    );
                }
                check(
                    element("queue-send:q2").is_some_and(|e| e.accessible_enabled() == Some(true)),
                    "the other item is still available",
                );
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
            Box::new(|_, w, _| {
                contents(w).as_deref() == Some("  earliest  ") && click_id("queue-save:q1")
            }),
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
                check(
                    element("queue-save:q1").is_some_and(|e| e.accessible_enabled() == Some(false)),
                    "no extra save after whitespace normalization",
                );
                long_queue(true);
                true
            }),
        ),
        (
            "edit a long queue",
            Box::new(|_, w, elapsed| {
                if !waited(elapsed, 350)
                    || w.global::<AgentDialogs>().get_queue_items().row_count() != 22
                {
                    return false;
                }
                draft("unsaved for q1");
                true
            }),
        ),
        (
            "scroll the edited row out of the viewport",
            Box::new(|_, w, elapsed| {
                if !waited(elapsed, 300) || contents(w).as_deref() != Some("unsaved for q1") {
                    return false;
                }
                let first = w.global::<AgentDialogs>().get_queue_items().row_data(0);
                check(
                    first.is_some_and(|i| i.draft == "unsaved for q1"),
                    "the virtualized list has the draft before the next reload",
                );
                let Some((x, y, width, height)) = first_editor(w).map(|e| crate::e2e::rect(&e)) else {
                    return false;
                };
                headless::wheel(x + width / 2., y + height + 14., -3300.);
                true
            }),
        ),
        (
            "return to the edited row",
            Box::new(|_, _, elapsed| {
                if !waited(elapsed, 500) || element("queue-send:q22").is_none() {
                    return false;
                }
                check(element("queue-send:q1").is_none(), "q1 left the viewport");
                let Some(last) = element("queue-send:q22") else {
                    return false;
                };
                let r = crate::e2e::rect(&last);
                headless::wheel(r.0 - 160., r.1 + r.3 / 2., 3300.);
                true
            }),
        ),
        (
            "the offscreen draft returns",
            Box::new(|_, w, elapsed| {
                if !waited(elapsed, 500) || element("queue-send:q1").is_none() {
                    return false;
                }
                check(
                    contents(w).as_deref() == Some("unsaved for q1"),
                    "the visible editor regained its draft",
                );
                long_queue(false);
                true
            }),
        ),
        (
            "queued unsaved draft",
            Box::new(|_, w, elapsed| {
                if w.global::<AgentDialogs>().get_queue_items().row_count() != 2
                    || !waited(elapsed, 300)
                {
                    return false;
                }
                check(
                    contents(w).as_deref() == Some("unsaved for q1"),
                    "the first editor has an unsaved change",
                );
                check(click_editor(), "focus the row before removing it");
                check(click_id("queue-send:q1"), "send the first saved item");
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
                check_counts(w, 1);
                check(click_id("queue-delete:q2"), "delete the last item");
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
                // DELETE only reloads the queue. No roster event follows it.
                check_counts(w, 0);
                headless::press(Key::Escape);
                true
            }),
        ),
    ]
}
