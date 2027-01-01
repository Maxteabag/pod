//! The member's own page: picture, name and few words in each organization,
//! devices that wait for a yes, and leaving.

use slint::ComponentHandle;

use super::things::is_open;
use super::versions::{copies_are_gone, copy, given, open_elsewhere};
use super::*;
use crate::{AccountBridge, people_view};

const GATE: &str = "Meet me at the **north** gate.";

pub(super) fn walk(out: &str) -> Vec<Stage> {
    [opened(out), written(), everywhere(), picture(out), device(), beside(), left(out)].into_iter().flatten().collect()
}

fn organization(window: &AppWindow, name: &str) -> Option<crate::AccountOrganization> {
    window.global::<AccountBridge>().get_organizations().iter().find(|row| row.name == name)
}

fn profile_changes(word: &str) -> Vec<Value> {
    with_method(word, "PATCH", "/v1/me")
}

/// It opens from the picture at the top of Settings, by keyboard alone, and
/// Escape goes back there.
fn opened(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let settings = |window: &AppWindow| window.get_surface() == "settings";
    vec![
        everybody(|_, _| ctrl(",")),
        when("the member's own row is at the top", move |_, window| settings(window) && window.get_setting_rows().iter().any(|row| row.id == "account"), |_, window| {
            let first = window.get_setting_rows().iter().find(|row| row.kind == "action").map(|row| row.id.to_string());
            check(first.as_deref() == Some("account"), &format!("the first that can be opened: {first:?}"));
            check(commanded("org.account.open", json!({})).is_ok(), "a command opens it too");
        }),
        when("the page is open", |_, window| window.get_overlay() == "account", |_, _| press(Key::Escape)),
        when("Escape goes back to Settings", move |_, window| window.get_overlay().is_empty() && settings(window), |_, _| {
            press(Key::DownArrow);
        }),
        when("and the keyboard is there", |_, window| window.get_setting_rows().iter().any(|row| row.id == "account"), |app, window| crate::account_view::open(app, window)),
        when("both organizations are listed", |_, window| ["org-alpha", "org-beta"].iter().all(|name| organization(window, name).is_some_and(|row| row.state == "Connected")), move |_, window| {
            let bridge = window.global::<AccountBridge>();
            check(bridge.get_name() == "alice" && bridge.get_email() == "alice@example.test", &format!("who one is there: {:?} {:?}", bridge.get_name(), bridge.get_email()));
            shot(&out, "people-account");
        }),
    ]
}

/// A name and a few words are typed and saved in one organization.
fn written() -> Vec<Stage> {
    vec![
        when("the name is changed", |_, _| drawn("account-save").is_some(), |_, _| {
            click("account-name");
            ctrl("a");
            headless::type_text("alice a.");
            press(Key::Tab);
            ctrl("a");
            headless::type_text("counts herons");
        }),
        when("there is something to save", |_, window| window.global::<AccountBridge>().get_changed(), |_, _| {
            check(click("account-save"), "Save takes the click");
        }),
        when("it is saved in this organization", |_, window| !profile_changes("alpha").is_empty() && !window.global::<AccountBridge>().get_saving() && !window.global::<AccountBridge>().get_changed(), |_, window| {
            let change = profile_changes("alpha").pop().unwrap_or_default();
            check(change["body"] == json!({"display_name": "alice a.", "bio": "counts herons"}) && change["if_match"] == "\"1\"", &format!("against what was read: {} with {}", change["body"], change["if_match"]));
            check(profile_changes("beta").is_empty(), "and nowhere else");
            check(window.global::<AccountBridge>().get_problem().is_empty(), "without a problem");
            let asked = commanded("org.profile.set", json!({"org_id": "org_alpha", "bio": "counts herons and swans"}));
            check(asked.is_ok(), &format!("an agent may be asked to change it: {asked:?}"));
        }),
        when("a command changes only what it names", |_, window| profile_changes("alpha").len() == 2 && window.global::<AccountBridge>().get_bio() == "counts herons and swans", |_, _| {
            check(profile_changes("alpha")[1]["body"] == json!({"bio": "counts herons and swans"}), "the name is left alone");
        }),
    ]
}

/// The same is written to every organization, and each says what came of it.
fn everywhere() -> Vec<Stage> {
    let results = |window: &AppWindow| window.global::<AccountBridge>().get_results().iter().map(|row| (row.text.to_string(), row.failed)).collect::<Vec<_>>();
    vec![
        when("org-beta will refuse", |_, _| drawn("account-save-everywhere").is_some(), |_, _| {
            org_does("beta", "fail", json!({"method": "PATCH", "path": "/v1/me", "status": 403, "error": "profile_locked", "message": "locked"}));
            check(click("account-save-everywhere"), "it takes the click");
        }),
        when("each result stands by itself", move |_, window| results(window).len() == 2 && results(window).iter().any(|(_, failed)| *failed), move |_, window| {
            let failed: Vec<_> = results(window).into_iter().filter(|(_, failed)| *failed).collect();
            check(failed.len() == 1 && failed[0].0.contains("org-beta"), &format!("one refusal hides no success: {:?}", results(window)));
            click("account-save-everywhere");
        }),
        when("and it can be tried again", move |_, window| results(window).len() == 2 && results(window).iter().all(|(_, failed)| !failed), |_, _| {
            check(profile_changes("beta").last().is_some_and(|change| change["body"]["display_name"] == "alice a."), "now it is there too");
        }),
    ]
}

/// A picture comes from the clipboard, and is cut to a square here.
fn picture(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let sent = || with_method("alpha", "PUT", "/v1/me/avatar");
    vec![
        when("a photo is pasted", |_, window| window.get_overlay() == "account", |_, _| {
            let photo = std::fs::copy(std::env::var("CLARP_TEST_ATTACH_FILE").unwrap_or_default(), std::env::var("CLARP_TEST_CLIPBOARD").unwrap_or_default());
            check(photo.is_ok(), "a photo is in the clipboard");
            ctrl("v");
        }),
        when("it becomes the picture", move |_, window| !sent().is_empty() && window.global::<AccountBridge>().get_has_picture() && window.global::<AccountBridge>().get_upload() < 0.0, move |_, window| {
            check(sent()[0]["type"].as_str().is_some_and(|kind| kind.starts_with("image/")), &format!("as a picture: {}", sent()[0]["type"]));
            check(window.global::<AccountBridge>().get_picture_problem().is_empty(), "without a problem");
            shot(&out, "people-account-picture");
            org_does("alpha", "fail", json!({"method": "PUT", "path": "/v1/me/avatar", "status": 413, "error": "image_too_large", "message": "too large"}));
            click("account-picture-paste");
        }),
        when("a refusal is in words", |_, window| !window.global::<AccountBridge>().get_picture_problem().is_empty(), |_, window| {
            println!("     a refused picture: {:?}", window.global::<AccountBridge>().get_picture_problem());
            check(window.global::<AccountBridge>().get_has_picture(), "the one before stays");
        }),
    ]
}

/// A new device waits until the person here lets it in.
fn device() -> Vec<Stage> {
    let waiting = |window: &AppWindow| window.global::<AccountBridge>().get_devices().iter().map(|row| (row.id.to_string(), row.name.to_string())).collect::<Vec<_>>();
    vec![
        when("a tablet signs in as alice", |_, _| true, |app, window| {
            org_does("alpha", "device", json!({"id": "dev_tablet", "name": "alice tablet"}));
            crate::account_view::close(app, window);
            crate::account_view::open(app, window);
        }),
        when("it waits for a yes", move |_, window| waiting(window).iter().any(|(_, name)| name == "alice tablet"), move |_, window| {
            let id = waiting(window).into_iter().find(|(_, name)| name == "alice tablet").map(|(id, _)| id).unwrap_or_default();
            check(click(&format!("account-device-allow:{id}")), "Allow takes the click");
        }),
        when("and is let in", move |_, window| waiting(window).is_empty() && posted("alpha", "/v1/me/devices/dev_tablet/approve").len() == 1, |_, _| {}),
    ]
}

/// Another program has what bob of org-beta wrote.
fn beside() -> Vec<Stage> {
    let said = |window: &AppWindow| saying(window, "Meet me at the").map(|row| row.id.to_string());
    let mut steps = vec![
        when("Escape closes the page", |_, window| window.get_overlay() == "account", |_, _| press(Key::Escape)),
        when("Ctrl+1 goes to the chats", |_, window| window.get_overlay().is_empty(), |_, _| ctrl("1")),
    ];
    steps.extend(go("bob", "org-beta", || person("org-beta", "bob")));
    steps.extend([
        when("bob of org-beta says where to meet", |_, _| report().composer_focused, |_, _| {
            org_does("beta", "say", json!({"from": "bob", "body": GATE}));
        }),
        when("it is there", move |_, window| said(window).is_some(), move |app, window| {
            people_view::things::open_message(app, window, &app.active_id(), &said(window).unwrap_or_default());
        }),
        when("it is opened beside the chat", |_, window| is_open(window) && drawn("artifact-panel-open-external").is_some(), |_, _| open_elsewhere()),
        when("another program has it", |_, _| copy().is_some(), |app, window| {
            given(GATE.as_bytes());
            crate::account_view::open(app, window);
        }),
    ]);
    steps
}

/// Leaving asks first, and then nothing of that organization is left here.
fn left(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let beta = |window: &AppWindow| organization(window, "org-beta").map(|row| row.id.to_string()).unwrap_or_default();
    vec![
        when("org-beta is to be left", move |_, window| !beta(window).is_empty(), move |_, window| {
            check(click(&format!("account-org-leave:{}", beta(window))), "Leave takes the click");
        }),
        when("it is asked first", |_, _| drawn("account-leaving").is_some(), move |_, window| {
            shot(&out, "people-account-leave");
            check(window.get_chats().iter().filter(|row| row.name == "bob").count() == 2, "nothing has happened yet");
            click("account-leave-yes");
        }),
        when("nothing of it is left", |_, window| organization(window, "org-beta").is_none() && window.get_chats().iter().filter(|row| row.name == "bob").count() == 1, |_, _| {}),
        when("nor a copy of what was said there", |_, window| !is_open(window) && copies_are_gone(1), |_, _| {}),
        when("and the sign-in there is over", |_, _| with_method("beta", "DELETE", "/v1/devices/dev_desktop").len() == 1, |_, _| press(Key::Escape)),
        when("the page is closed", |_, window| window.get_overlay().is_empty(), |_, _| {}),
    ]
}
