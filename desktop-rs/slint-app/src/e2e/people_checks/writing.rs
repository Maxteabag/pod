//! Somebody writes in a text beside the chat. What they save is a version of
//! it. What they have not saved waits on this computer, also over the next
//! start, and where somebody else wrote the same lines at the same time they
//! choose which of the two stays.

use slint::ComponentHandle;

use super::history::{line, makers, publish, versions};
use super::sharing::shift_u;
use super::things::{card, is_beside, is_open, made, reach};
use super::versions::{id_of, kept, text};
use super::*;
use crate::{ArtifactPanelBridge, people_view};

const PLAN: &str = "Count plan";
const FIRST: &str = "Start at the north shore.\n\nCount twice.\n\nEnd at the jetty.\n";
/// Another word in every line.
const THEIRS: &str = "Start at dawn.\n\nCount three times.\n\nEnd at the pier.\n";
const AT_NIGHT: &str = "Start at night.\n\nCount once.\n\nEnd at the pier.\n";
const AT_THE_MILL: &str = "Start at night.\n\nCount once.\n\nEnd at the mill.\n";
/// A text that is too long for a message to the organization lies in a file.
const LONG: &str = "Long notes";
/// A text that is the person's to read and not to change.
const RULES: &str = "House rules";

fn plan() -> Vec<Value> {
    vec![saying_now(FIRST)]
}

fn saying_now(words: &str) -> Value {
    json!({"type": "document", "title": PLAN, "summary": "Where to count.", "content": words})
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {
        check(control("/__control/artifact-history", &json!({"on": true})).is_ok(), "the computer keeps what artifacts were");
    })];
    for side in Side::BOTH {
        steps.extend(made(side, plan));
        for part in [opened(side), saved(side), waits(side, out), clashes(side, out)] {
            steps.extend(part);
        }
    }
    steps
}

/// The app has started once more.
pub(super) fn again(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {})];
    for side in Side::BOTH {
        steps.extend(go(side.name(), if side == Side::Person { "org-alpha" } else { "" }, move || side.chat()));
        for part in [opened(side), chosen(side), both_write(side)] {
            steps.extend(part);
        }
        if side == Side::Person {
            steps.extend(merged(out));
            steps.extend(goes_on());
            steps.extend(kept_back(out));
        }
        steps.push(when(format!("{side:?}: Escape closes the panel"), |_, window| {
            if is_open(window) {
                press(Key::Escape);
            }
            !is_open(window)
        }, |app, _| app.focus_composer()));
    }
    steps
}

// ---- what is looked at

fn bridge(window: &AppWindow) -> ArtifactPanelBridge<'_> {
    window.global::<ArtifactPanelBridge>()
}

/// What stands in the text field.
fn written(window: &AppWindow) -> String {
    bridge(window).get_edit_text().into()
}

/// The number of the newest version that this computer knows of.
fn newest(app: &App, window: &AppWindow) -> u64 {
    let card = card(window, PLAN).unwrap_or_default();
    match people_view::names::named(&card.id) {
        Some((org, id)) => app.people.borrow().known_artifact(&org, &id).map_or(0, |artifact| artifact.revision),
        None => app.engine.borrow().artifact_row(&card.id).and_then(|row| row["history_revision"].as_u64()).unwrap_or_default(),
    }
}

/// What the other end was asked to save last.
fn asked_to_save(side: Side) -> Value {
    match side {
        Side::Agent => requests_to("PATCH", "/artifacts/thing-0").pop().unwrap_or_default(),
        Side::Person => asked("alpha").into_iter().rfind(|entry| entry["method"] == "PUT").unwrap_or_default()["body"].clone(),
    }
}

fn requests_to(method: &str, path: &str) -> Vec<Value> {
    super::super::requests(method, path).into_iter().map(|entry| entry["body"].clone()).collect()
}

fn opened(side: Side) -> Vec<Stage> {
    vec![
        when(format!("{side:?}: the plan has a card"), |_, window| report().composer_focused && card(window, PLAN).is_some(), |_, _| ctrl("h")),
        when(format!("{side:?}: K reaches the plan"), reach(PLAN), |_, _| type_text("o")),
    ]
}

// ---- before the app is closed

fn saved(side: Side) -> Vec<Stage> {
    vec![
        when(format!("{side:?}: the plan is beside the chat"), |_, window| is_beside(window) && text(window).contains("north shore"), |_, window| {
            check(bridge(window).get_can_save_edit(), "a version of it can be saved");
            type_text("e");
        }),
        when(format!("{side:?}: E writes in it"), |_, window| bridge(window).get_editing() && bridge(window).get_tab() == "source", |_, _| type_text("Bring a lamp. ")),
        when(format!("{side:?}: what is typed is there"), |_, window| bridge(window).get_dirty(), |_, window| {
            check(written(window) == format!("Bring a lamp. {FIRST}"), &format!("as it was typed: {:?}", written(window)));
            ctrl("s");
        }),
        when(format!("{side:?}: Ctrl+S saves it"), |_, window| line(window)[0] == "Saved as version 2", move |_, window| {
            check(!bridge(window).get_dirty() && !bridge(window).get_editing(), "nothing is left to be saved");
            check(text(window).contains("Bring a lamp. Start at the north shore."), &format!("the panel shows it: {:?}", text(window)));
            let asked = asked_to_save(side);
            let words = if side == Side::Agent { &asked["payload"]["content"] } else { &asked["content"] };
            check(*words == format!("Bring a lamp. {FIRST}") && asked["expected_revision"] == 1, &format!("it was made from version 1: {asked}"));
            type_text("e");
        }),
    ]
}

fn waits(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when(format!("{side:?}: E writes on"), |_, window| bridge(window).get_editing() && bridge(window).get_tab() == "source", |_, window| {
            check(line(window)[0].is_empty(), "what was said before is gone");
            // The cursor is where the person was, unless the text was away in between.
            ctrl(Key::Home);
            type_text("Two boats. ");
            press(Key::Escape);
        }),
        when(format!("{side:?}: Escape ends the writing"), |_, window| !bridge(window).get_editing(), |_, window| {
            check(bridge(window).get_dirty() && written(window).starts_with("Two boats. Bring a lamp."), &format!("and what was written is there: {:?}", written(window)));
            type_text("d");
        }),
        when(format!("{side:?}: D shows what was written"), |_, window| {
            bridge(window).get_tab() == "diff" && bridge(window).get_version_diff_about() == "Not saved, compared with version 2"
        }, move |_, window| {
            same("what was written", json!(bridge(window).get_version_diff_lines().iter().map(|line| format!("{} {}", line.kind, line.text)).collect::<Vec<_>>()));
            shot(&out, &format!("writing-{side:?}-draft").to_lowercase());
            press(Key::Escape);
        }),
        when(format!("{side:?}: Escape closes the panel"), |_, window| !is_open(window) && report().transcript_focused, |_, _| type_text("o")),
        when(format!("{side:?}: it is there when the plan is opened again"), |_, window| is_beside(window) && bridge(window).get_dirty(), |_, window| {
            check(written(window).starts_with("Two boats. Bring a lamp."), &format!("every word of it: {:?}", written(window)));
            check(bridge(window).get_tab() == "source" && !bridge(window).get_editing(), "it is read, and not written in yet");
            check(click("artifact-panel-revert-edit"), "Revert takes the click");
        }),
        when(format!("{side:?}: Revert drops it"), |_, window| line(window)[0] == "Your changes are dropped", |_, window| {
            check(!bridge(window).get_dirty() && !written(window).contains("Two boats"), &format!("the text is what was saved: {:?}", written(window)));
            check(line(window)[1] == "Undo", &format!("and it can be undone: {:?}", line(window)));
            type_text("r");
        }),
        when(format!("{side:?}: R has it back"), |_, window| bridge(window).get_dirty(), move |_, window| {
            check(written(window).starts_with("Two boats. Bring a lamp."), &format!("every word of it: {:?}", written(window)));
            check(line(window)[0].is_empty(), "and nothing more is said of it");
            publish(side, 0, &saying_now(THEIRS), false);
        }),
    ]
}

/// Who made the version that came in between.
fn other(side: Side) -> &'static str {
    if side == Side::Agent { "Rachel (your agent)" } else { "bob" }
}

/// Both texts stand there, and the line over them asks. Who made the other
/// one is read with the list of versions, which can come later.
fn asks(side: Side, window: &AppWindow) -> bool {
    bridge(window).get_version_clash() && line(window)[0].starts_with(other(side)) && bridge(window).get_version_sides().row_count() > 0
}

/// The person is asked which of the two texts stays.
fn is_asked(side: Side, window: &AppWindow) {
    let who = other(side);
    let asks = [format!("{who} saved version 3 while you were writing."), "Keep mine".to_owned(), "Take theirs".to_owned()];
    check(line(window) == asks, &format!("the line over the text asks: {:?}", line(window)));
    check(bridge(window).get_tab() == "diff", "both texts are there to be compared");
    let heads = [bridge(window).get_version_mine(), bridge(window).get_version_theirs()];
    let theirs = if side == Side::Agent { who.to_owned() } else { format!("{who}’s") };
    check(heads[0] == "Yours" && heads[1] == theirs, &format!("it says whose they are: {heads:?}"));
    let sides: Vec<_> = bridge(window).get_version_sides().iter().map(|side| json!([side.gap, side.apart, side.mine.as_str(), side.theirs.as_str()])).collect();
    check(sides.iter().any(|side| side[2].as_str().is_some_and(|mine| mine.starts_with("Two boats."))), &format!("what the person wrote is on the left: {sides:?}"));
    check(sides.iter().any(|side| side[3] == "Start at dawn."), "and what was written in between on the right");
    same("a clash", sides);
}

fn clashes(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when(format!("{side:?}: {} writes the same lines anew", other(side)), |app, window| newest(app, window) == 3, |_, window| {
            check(written(window).starts_with("Two boats. Bring a lamp."), "nothing changes under the person’s hands");
            check(!bridge(window).get_newer(), "and the newer one is not offered over it");
            ctrl("s");
        }),
        when(format!("{side:?}: the person is asked which one stays"), move |_, window| asks(side, window) && drawn("reader-clash-theirs").is_some(), move |_, window| {
            is_asked(side, window);
            check(drawn("reader-clash-yours").is_some() && drawn("reader-clash-theirs").is_some(), "they stand beside each other");
            check(drawn("artifact-panel-save-edit").is_none() && drawn("artifact-panel-revert-edit").is_none(), "there is one place to answer");
            check(bridge(window).get_dirty(), "and nothing is saved yet");
            shot(&out, &format!("writing-{side:?}-clash").to_lowercase());
            press(Key::Escape);
        }),
        when(format!("{side:?}: Escape leaves it open"), |_, window| !is_open(window), |app, _| app.focus_composer()),
    ]
}

// ---- after the next start

fn chosen(side: Side) -> Vec<Stage> {
    vec![
        when(format!("{side:?}: the question is there after the next start"), move |_, window| asks(side, window), move |_, window| {
            is_asked(side, window);
            shift_u();
        }),
        when(format!("{side:?}: Shift+U takes theirs"), |_, window| line(window)[0] == "Your changes are dropped", |_, window| {
            check(!bridge(window).get_version_clash() && !bridge(window).get_dirty(), "there is one text again");
            check(text(window).contains("Start at dawn.") && !text(window).contains("Two boats."), &format!("it is theirs: {:?}", text(window)));
            type_text("r");
        }),
        when(format!("{side:?}: R asks once more"), move |_, window| asks(side, window), move |_, window| {
            is_asked(side, window);
            ctrl("s");
        }),
        when(format!("{side:?}: Ctrl+S keeps what the person wrote"), |_, window| line(window)[0] == "Saved as version 4", move |_, window| {
            check(!bridge(window).get_dirty() && text(window).contains("Two boats. Bring a lamp."), &format!("the panel shows it: {:?}", text(window)));
            check(asked_to_save(side)["expected_revision"] == 3, "it was saved over version 3, knowingly");
            type_text("h");
        }),
        when(format!("{side:?}: both are in the list of versions"), |_, window| bridge(window).get_history_open() && versions(window).len() == 4, move |_, window| {
            let them = if side == Side::Agent { "agent Rachel Your agent" } else { "person bob" };
            check(makers(window) == ["person You", them, "person You", them], &format!("each with who made it: {:?}", makers(window)));
            press(Key::Escape);
            press(Key::Escape);
        }),
    ]
}

/// The person writes in the chat while the text beside it gets a newer
/// version.
fn both_write(side: Side) -> Vec<Stage> {
    vec![
        when(format!("{side:?}: the list of versions is closed"), |_, window| !bridge(window).get_history_open() && is_open(window), |app, window| {
            // From the panel, as its own pane, to the chat beside it.
            crate::commands::run(app, window, "focus-composer");
        }),
        when(format!("{side:?}: the person writes in the chat"), |_, _| report().composer_focused, move |_, _| {
            type_text("half");
            publish(side, 0, &saying_now(AT_NIGHT), false);
        }),
        when(format!("{side:?}: the plan beside it changes"), move |_, window| match side {
            // One's own follows its changes.
            Side::Agent => text(window).contains("Start at night."),
            Side::Person => bridge(window).get_newer(),
        }, |_, _| {
            check(report().composer_focused, "the keyboard stays where the person writes");
            type_text(" a thought");
        }),
        when(format!("{side:?}: every word is in the message"), |app, _| app.active_draft() == "half a thought", |app, window| {
            let chat = crate::control::composer_chat(app).expect("there is a chat beside the panel");
            app.engine.borrow_mut().set_draft(&chat, "");
            app.replace_draft(&chat, "", None);
            window.invoke_focus_artifact_panel();
        }),
    ]
}

/// Somebody else wrote other lines at the same time.
fn merged(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the keyboard is on the panel", |_, window| window.get_artifact_panel_focused(), |_, _| type_text("u")),
        when("U shows the newest plan", |_, window| text(window).contains("Start at night.") && !bridge(window).get_newer(), |_, _| type_text("e")),
        when("E writes in the newest", |_, window| bridge(window).get_editing() && bridge(window).get_tab() == "source", |_, _| {
            type_text("Bring tea. ");
            publish(Side::Person, 0, &saying_now(AT_THE_MILL), true);
        }),
        when("agent-bob changes another line", |app, window| newest(app, window) == 6, |_, _| ctrl("s")),
        when("both changes are in it", |_, window| line(window)[0] == "Merged with changes by agent-bob (bob’s agent)", move |_, window| {
            check(text(window).contains("Bring tea. Start at night.") && text(window).contains("End at the mill."), &format!("the panel shows both: {:?}", text(window)));
            check(!bridge(window).get_dirty() && !bridge(window).get_version_clash(), "nobody is asked");
            check(asked_to_save(Side::Person)["on_conflict"] == "merge", "the organization put them together");
            shot(&out, "writing-merged");
            press(Key::Escape);
        }),
    ]
}

/// The panel is closed while something is on its way to be saved.
fn goes_on() -> Vec<Stage> {
    let held = Rc::new(RefCell::new(String::new()));
    let (hold, wait) = (held.clone(), held);
    vec![
        when("what was said is put away", |_, window| line(window)[0].is_empty() && is_open(window), |_, _| type_text("e")),
        when("E writes once more", |_, window| bridge(window).get_editing() && bridge(window).get_tab() == "source", move |_, window| {
            type_text("And milk. ");
            let id = people_view::names::named(&card(window, PLAN).unwrap_or_default().id).map(|(_, id)| id).unwrap_or_default();
            *hold.borrow_mut() = format!("/v1/artifacts/{id}");
            org_does("alpha", "hold", json!({"path": *hold.borrow()}));
            ctrl("s");
            press(Key::Escape);
        }),
        when("Escape closes the panel before it is saved", |_, window| !is_open(window), move |_, window| {
            check(wait.borrow().len() > "/v1/artifacts/".len(), "the organization takes its time");
            check(bridge(window).get_save_toast().is_empty(), "nobody says that it is saved");
            org_does("alpha", "release", json!({}));
        }),
        when("the person hears that it was saved", |_, window| bridge(window).get_save_toast() == "Saved as version 8", |app, _| app.focus_transcript()),
        when("K goes back to the plan", reach(PLAN), |_, _| type_text("o")),
        when("it says so", |_, window| is_open(window) && ["And milk.", "Bring tea.", "End at the mill."].iter().all(|words| text(window).contains(words)), |_, window| {
            check(!bridge(window).get_dirty(), "and nothing waits any more");
            press(Key::Escape);
        }),
    ]
}

/// What the person may read and not write in.
fn kept_back(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the plan is closed", |_, window| !is_open(window), |app, _| {
            let notes = kept("long.md", "text/markdown");
            let long = org_does("alpha", "artifact", json!({"by": "bob", "title": LONG, "artifact_kind": "document", "content_type": "text/markdown",
                "content": "", "media_id": id_of(&notes), "scope": "room:room_alice_bob", "source_room_id": "room_alice_bob"}));
            let rules = org_does("alpha", "artifact", json!({"by": "bob", "title": RULES, "artifact_kind": "document", "content_type": "text/markdown",
                "content": "Close the gate.\n", "scope": "private"}));
            for (made, words) in [(long, "All my notes"), (rules, "And the rules")] {
                org_does("alpha", "say", json!({"from": "bob", "body": words, "artifacts": [made["artifact_id"]]}));
            }
            app.focus_transcript();
        }),
        when("K reaches the long notes", reach(LONG), |_, _| type_text("o")),
        when("they are read from their file", |_, window| is_beside(window) && text(window).contains("Everything from the boat."), |_, window| {
            type_text("e");
            check(!bridge(window).get_editing() && drawn("artifact-panel-edit-toggle").is_none(), "they are not written in here");
            check(!bridge(window).get_can_save_edit(), "and no version of them is saved here");
            press(Key::Escape);
        }),
        when("the notes are closed", |_, window| !is_open(window) && report().transcript_focused, |_, _| {}),
        when("J reaches the rules", reach(RULES), |_, _| type_text("o")),
        when("the rules are beside the chat", |_, window| is_beside(window) && text(window).contains("Close the gate."), |_, window| {
            check(!bridge(window).get_editing() && drawn("artifact-panel-edit-toggle").is_none(), "nobody but their writer changes them");
            org_does("alpha", "change_artifact", json!({"titled": RULES, "by": "bob", "content": "Close both gates.\n"}));
        }),
        when("bob changes the rules", |_, window| bridge(window).get_newer(), |_, _| type_text("u")),
        when("U shows the new rules", |_, window| text(window).contains("Close both gates."), |_, _| type_text("h")),
        when("H lists both", |_, window| bridge(window).get_history_open() && versions(window).len() == 2, |_, _| {
            press(Key::DownArrow);
            press(Key::Return);
        }),
        when("the first rules are read again", |_, window| bridge(window).get_version_number() == 1 && text(window).contains("Close the gate."), move |_, window| {
            let [_, primary, secondary] = line(window);
            check(primary == "Current version" && secondary.is_empty(), &format!("there is no way to bring them back: {primary:?} {secondary:?}"));
            shot(&out, "writing-only-read");
            type_text("r");
            check(line(window)[1] == "Current version", "nor a key for it");
            for _ in 0..3 {
                press(Key::Escape);
            }
        }),
        when("Escape leaves all of it", |_, window| !is_open(window), |_, _| {}),
    ]
}
