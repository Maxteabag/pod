//! Another device of the member's has signed this computer out. Nothing of
//! that organization stays on it, and the chat that was open says why.

use std::path::PathBuf;

use super::versions::{folders, look_through};
use super::*;

const SAID: &str = "The marigold is in flower";
const UNSENT: &str = "half a marigold";

fn bob() -> ChatKey {
    person("org-alpha", "bob")
}

/// Where this app has kept `words`.
fn kept(words: &str) -> Vec<PathBuf> {
    let has = |bytes: &[u8]| bytes.windows(words.len()).any(|part| part == words.as_bytes());
    let mut found: Vec<PathBuf> = Vec::new();
    for folder in folders() {
        look_through(&folder, &mut |path, bytes| {
            if has(bytes) {
                found.push(path.to_owned());
            }
        });
    }
    let settings = std::env::var_os("CLARP_SETTINGS").map(PathBuf::from);
    found.extend(settings.filter(|path| has(&std::fs::read(path).unwrap_or_default())));
    found
}

fn is_over(app: &App) -> bool {
    app.people.borrow().organizations().iter().any(|org| org.name == "org-alpha" && org.is_over())
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let mut steps = vec![everybody(|_, _| {})];
    steps.extend(go("bob", "org-alpha", bob));
    steps.extend([
        when("bob says something", |_, _| report().composer_focused, |_, _| {
            org_does("alpha", "say", json!({"from": "bob", "body": SAID}));
        }),
        when("alice begins an answer", |_, window| saying(window, SAID).is_some(), |_, _| type_text(UNSENT)),
        when("both are on this computer", |_, _| !kept(SAID).is_empty() && !kept(UNSENT).is_empty(), |_, window| {
            window.invoke_dismiss_error();
            org_does("alpha", "expire", json!({"refresh": false}));
        }),
        when("nothing of it is left in the window", |app, window| {
            is_over(app) && drawn(&row_of(&bob())).is_none() && rows(window).is_empty() && !window.get_error().is_empty()
        }, move |app, window| {
            check(window.get_error().starts_with("You were signed out of org-alpha."), &format!("the person is told: {:?}", window.get_error()));
            check(app.active_chat() == Some(bob()) && view().name == "bob", &format!("whose chat it was stands over it: {:?}", view().name));
            check(view().draft.is_empty() && app.engine.borrow().draft(&bob()).is_empty(), "what was not sent is gone");
            check(drawn(&row_of(&person("org-beta", "bob"))).is_some(), "the other organization's chats are there");
            shot(&out, "people-signed-out");
        }),
        when("nor on this computer", |_, _| kept(SAID).is_empty() && kept(UNSENT).is_empty(), |_, _| {}),
    ]);
    steps
}
