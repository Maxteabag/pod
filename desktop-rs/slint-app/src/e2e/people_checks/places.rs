//! The person's computer works for two of their organizations. Where something
//! goes is theirs to say, and whom they look for is heard only there.

use super::page::tab_to;
use super::sharing::{TIDES, is_connected, is_down, is_up, offered, on, sheet, shift_s};
use super::things::{card, reach};
use super::*;

/// The computer works for these, as the person.
fn works_for(words: &[&str]) {
    let row = |word: &&str| json!({
        "org_id": format!("org_{word}"), "name": format!("org-{word}"), "url": fixture(word, "url"), "user_id": "usr_alice", "host_id": "hst_alice",
        "agents": ["rachel", "mike"],
    });
    let done = control("/__control/orgs", &json!({"rows": words.iter().map(row).collect::<Vec<_>>()}));
    check(done.is_ok(), &format!("the computer works for {words:?}"));
}

/// Every name that an organization was asked for.
fn looked_for(word: &str) -> Vec<String> {
    let asked = with_method(word, "GET", "/v1/members");
    asked.iter().filter_map(|entry| entry["query"]["q"].as_str()).map(str::to_owned).collect()
}

pub(super) fn heard(word: &str, name: &str) -> bool {
    looked_for(word).iter().any(|asked| asked == name)
}

/// Everywhere it can go, and where it goes as the sheet stands.
fn places(window: &AppWindow) -> (Vec<String>, String) {
    let all: Vec<_> = sheet(window).get_places().iter().map(|place| place.to_string()).collect();
    let chosen = usize::try_from(sheet(window).get_place()).ok().and_then(|at| all.get(at).cloned()).unwrap_or_default();
    (all, chosen)
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the computer works for org-beta too", |_, window| report().composer_focused && card(window, TIDES).is_some(), |_, _| {
            works_for(&["alpha", "beta"]);
            ctrl("h");
        }),
        when("the keyboard is on the table", reach(TIDES), |_, _| {
            org_does("alpha", "offline", json!({}));
        }),
        when("org-alpha is away when it is opened", |app, _| !is_connected(app), |_, _| shift_s()),
        when("the sheet knows whom they write to", |_, window| is_up(window) && offered(window) == ["bob"], |_, window| {
            check(places(window) == (vec!["org-alpha".to_owned(), "org-beta".to_owned()], "org-alpha".to_owned()), &format!("and where it can go: {:?}", places(window)));
            org_does("alpha", "online", json!({}));
        }),
        when("everybody is there once org-alpha is", |_, window| is_up(window) && offered(window) == ["bob", "carol"], |_, _| type_text("car")),
        when("org-alpha is asked for carol", |_, window| offered(window) == ["carol"] && heard("alpha", "car"), |_, _| {
            check(!heard("beta", "car"), "and nobody else hears whom they look for");
        }),
        when("Tab goes to where it is shared", tab_to(on("share-place")), |_, _| press(Key::DownArrow)),
        when("Down chooses org-beta", |_, window| places(window).1 == "org-beta" && offered(window) == ["bob", "carol"], move |_, window| {
            check(sheet(window).get_typed().is_empty(), "there they look for somebody else");
            check(!heard("beta", "car"), "org-beta never hears of carol in org-alpha");
            shot(&out, "sharing-place");
            // The field is next.
            press(Key::Tab);
            type_text("bo");
        }),
        when("org-beta is asked for bob", |_, window| offered(window) == ["bob"] && heard("beta", "bo"), |_, _| {
            check(!heard("alpha", "bo"), "and org-alpha is not");
            press(Key::Escape);
        }),
        when("Escape takes back what was typed", |_, window| is_up(window) && sheet(window).get_typed().is_empty(), |_, _| press(Key::Escape)),
        when("the next one closes the sheet", |_, window| is_down(window), |app, _| {
            works_for(&["alpha"]);
            app.focus_composer();
        }),
    ]
}
