//! What others can read too is thrown away on the person's own computer. The
//! question before that says that they keep it, on every page that asks. An
//! agent answers it only where the person asked it to.

use clarp_core::org_client::Turn;
use slint::ComponentHandle;

use super::deciding::{agent, has_to_ask};
use super::sharing::{TIDES, TIDES_ID, readers};
use super::things::{card, reach};
use super::*;
use crate::{ArtifactsLibraryBridge, UpdatesBridge};

const HERE: &str = "Delete only here";

fn asked() -> usize {
    requests("POST", &format!("/artifacts/{TIDES_ID}/discard")).len()
}

/// What stands beside Delete on its card in the chat.
fn on_its_card(window: &AppWindow) -> String {
    let hint = card(window, TIDES).and_then(|card| card.hints.iter().find(|hint| hint.action == "discard"));
    hint.map(|hint| hint.label.to_string()).unwrap_or_default()
}

/// Its row on the Updates page: where it is, whose it is, and whether the
/// second press is waited for.
fn on_updates(window: &AppWindow) -> Option<(usize, String, bool)> {
    let rows = window.global::<UpdatesBridge>().get_artifacts();
    rows.iter().enumerate().find(|(_, row)| row.title == TIDES).map(|(at, row)| (at, row.session.to_string(), row.confirm_delete))
}

fn in_the_library(window: &AppWindow) -> Option<(usize, String, bool)> {
    let rows = window.global::<ArtifactsLibraryBridge>().get_items();
    rows.iter().enumerate().find(|(_, row)| row.title == TIDES).map(|(at, row)| (at, row.session.to_string(), row.confirm_delete))
}

fn stands(window: &AppWindow, words: &str) -> bool {
    ElementHandle::find_by_accessible_label(window, words).any(|it| it.size().width > 0.0)
}

/// Nobody does it who does not say who they are, nor an agent because of what
/// somebody else wrote.
fn no_agent(command: &str, params: Value) {
    let done = (commanded(command, params.clone()), agent(Turn::Person, command, params));
    check(is_refused(&done.0) && has_to_ask(&done.1), &format!("no agent throws away what others read: {command}: {done:?}"));
}

/// Down to the row at `at`, and Delete.
fn delete(at: usize) {
    (0..=at).for_each(|_| press(Key::DownArrow));
    press(Key::Delete);
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let [updates, library, chat] = ["updates", "library", "card"].map(|page| (out.to_owned(), format!("sharing-delete-{page}")));
    let mut steps = vec![
        when("Ctrl+2 opens the Updates page", |_, window| window.get_surface() == "chats" && window.get_overlay().is_empty(), |_, _| ctrl("2")),
        when("the table is on it", |_, window| window.get_surface() == "updates" && on_updates(window).is_some(), |_, window| {
            let Some((at, session, _)) = on_updates(window) else { return };
            no_agent("ui.updates.delete_artifact", json!({"arg0": TIDES_ID, "arg1": session}));
            delete(at);
        }),
        when("Delete asks there first", |_, window| on_updates(window).is_some_and(|(.., asks)| asks), move |_, window| {
            check(stands(window, "Others keep it. Delete it only here?"), "and says that others keep it");
            shot(&updates.0, &updates.1);
            window.global::<UpdatesBridge>().invoke_cancel_delete_artifact();
            ctrl("3");
        }),
        when("Ctrl+3 opens the library", |_, window| window.get_surface() == "artifacts" && in_the_library(window).is_some(), |_, window| {
            let Some((_, session, _)) = in_the_library(window) else { return };
            let row = json!({"arg0": TIDES_ID, "arg1": session});
            no_agent("ui.artifactslibrary.delete_artifact", row.clone());
            let done = agent(Turn::Owner, "ui.artifactslibrary.delete_artifact", row);
            check(done.is_ok(), &format!("but for the person it does: {done:?}"));
        }),
        when("it is asked like them", |_, window| in_the_library(window).is_some_and(|(.., asks)| asks), |_, window| {
            check(asked() == 0, "nothing was deleted so far");
            window.global::<ArtifactsLibraryBridge>().invoke_cancel_delete_artifact();
        }),
        when("and leaves it", |_, window| in_the_library(window).is_some_and(|(.., asks)| !asks), |_, window| {
            if let Some((at, ..)) = in_the_library(window) {
                delete(at);
            }
        }),
        when("Delete asks there too", |_, window| in_the_library(window).is_some_and(|(.., asks)| asks), move |_, window| {
            check(stands(window, HERE), "and says the same");
            shot(&library.0, &library.1);
            window.global::<ArtifactsLibraryBridge>().invoke_cancel_delete_artifact();
            ctrl("1");
        }),
        when("Ctrl+1 goes back to the chats", |_, window| window.get_surface() == "chats" && window.get_overlay().is_empty(), |app, _| {
            app.focus_composer();
        }),
    ];
    steps.extend(go(Side::Agent.name(), "", || Side::Agent.chat()));
    steps.extend([
        when("the agent’s chat is in front", |_, window| card(window, TIDES).is_some() && window.get_overlay().is_empty(), |app, _| app.focus_transcript()),
        when("its card is reached", reach(TIDES), |_, window| {
            no_agent("ui.artifact.discard", json!({"arg0": TIDES_ID}));
            no_agent("shortcut.artifact-discard", json!({}));
            check(on_its_card(window) == "Delete", &format!("nobody is asked yet: {:?}", on_its_card(window)));
            press(Key::Delete);
        }),
        when("Delete asks on the card", |_, window| on_its_card(window) == HERE, move |_, _| {
            check(asked() == 0, "nothing was deleted so far");
            shot(&chat.0, &chat.1);
            press(Key::Delete);
        }),
        when("the second press deletes it here", |_, window| asked() == 1 && card(window, TIDES).is_none(), |_, _| {
            check(readers(TIDES) == ["private", "usr_bob view", "usr_carol view"], &format!("the others still read it: {:?}", readers(TIDES)));
        }),
    ]);
    steps
}
