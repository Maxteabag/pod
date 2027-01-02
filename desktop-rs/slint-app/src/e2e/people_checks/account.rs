//! The member's own page: picture, name and few words in each organization,
//! devices that wait for a yes, and leaving.

use slint::ComponentHandle;

use super::page::{at, focused, is_on, tab_to};
use super::things::is_open;
use super::versions::{copies_are_gone, copy, given, open_elsewhere};
use super::*;
use crate::{AccountBridge, AccountDevice, people_view};

const GATE: &str = "Meet me at the **north** gate.";
const GOODBYE: &str = "/v1/devices/dev_desktop";

/// How often org-beta was told that the person has signed out here.
pub(super) fn heard_goodbye() -> usize {
    with_method("beta", "DELETE", GOODBYE).len()
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    [opened(out), written(), everywhere(), picture(out), device(), lost(out), beside(), left(out), leads_on()].into_iter().flatten().collect()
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
        when("and the keyboard is there", |_, window| window.get_setting_rows().iter().any(|row| row.id == "account"), crate::account_view::open),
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
            type_text("alice a.");
            press(Key::Tab);
            ctrl("a");
            type_text("counts herons");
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
            check(is_refused(&asked), &format!("nobody changes it without saying who they are: {asked:?}"));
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
            check(profile_changes("beta").len() == 1, "it was asked once");
            click("account-save-everywhere");
        }),
        when("and it can be tried again", move |_, window| {
            let mut told: Vec<_> = results(window).into_iter().map(|(text, _)| text).collect();
            told.sort();
            told == ["Saved in org-alpha.", "Saved in org-beta."]
        }, |_, _| {
            let asked = profile_changes("beta");
            check(asked.len() == 2 && asked[1]["body"]["display_name"] == "alice a.", &format!("now it is there too: {asked:?}"));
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
            // Of two on their way the older one could stay, so the second is not taken.
            let key = crate::app().and_then(|app| crate::account_view::whose(&app)).expect("a profile is shown");
            let photo = std::fs::read(std::env::var("CLARP_TEST_ATTACH_FILE").unwrap_or_default()).expect("the photo");
            let bridge = window.global::<AccountBridge>();
            crate::account_view::pasted(&key, photo.clone());
            check(bridge.get_upload() == 0.0, "the page says that one is on its way");
            let here = bridge.get_profile_index();
            bridge.invoke_choose_profile(1 - here);
            check(bridge.get_upload() < 0.0, "the other profile gets none");
            bridge.invoke_choose_profile(here);
            check(bridge.get_upload() == 0.0 && bridge.get_profile_index() == here, "and back there it still is");
            crate::account_view::pasted(&key, photo);
        }),
        when("only the first of two goes out", move |_, window| sent().len() > 2 && window.global::<AccountBridge>().get_upload() < 0.0, move |_, window| {
            check(sent().len() == 3, &format!("one for each that was taken: {}", sent().len()));
            check(window.global::<AccountBridge>().get_picture_problem().is_empty(), "without a problem");
        }),
    ]
}

/// How a device was signed out, each time.
fn signed_out(device: &str) -> Vec<Value> {
    with_method("alpha", "DELETE", &format!("/v1/devices/{device}")).iter().map(|entry| entry["query"].clone()).collect()
}

/// A new device waits until the person here lets it in, or sends it away.
fn device() -> Vec<Stage> {
    let waiting = |window: &AppWindow, name: &str| window.global::<AccountBridge>().get_devices().iter().find(|row| row.name == name).map(|row| row.id.to_string());
    let refuse = move |window: &AppWindow| format!("account-device-refuse:{}", waiting(window, "a kiosk").unwrap_or_default());
    let names_stall = |window: &AppWindow| window.global::<AccountBridge>().get_devices().iter().any(|row| row.question.contains("stall"));
    let has_stall = |window: &AppWindow| window.global::<AccountBridge>().get_own_devices().iter().any(|row| row.name == "stall");
    vec![
        when("a tablet signs in as alice", |_, _| true, |app, window| {
            // Then the organization says which computers they have there.
            org_does("alpha", "own", json!({}));
            org_does("alpha", "device", json!({"id": "dev_tablet", "name": "alice tablet"}));
            crate::account_view::close(app, window);
            crate::account_view::open(app, window);
        }),
        when("it waits for a yes", move |_, window| waiting(window, "alice tablet").is_some(), move |_, window| {
            check(click(&format!("account-device-allow:{}", waiting(window, "alice tablet").unwrap_or_default())), "Allow takes the click");
        }),
        when("and is let in", move |_, window| waiting(window, "alice tablet").is_none() && posted("alpha", "/v1/me/devices/dev_tablet/approve").len() == 1, |_, _| {
            org_does("alpha", "device", json!({"id": "dev_kiosk", "name": "a kiosk"}));
            org_does("alpha", "host", json!({"host_id": "hst_stall", "name": "stall", "let_in_by": "dev_kiosk"}));
        }),
        when("nobody knows the next one", move |_, window| drawn(&refuse(window)).is_some() && names_stall(window), move |_, window| {
            check(click(&refuse(window)), "the button that sends it away takes the click");
        }),
        when("that is asked first", |_, _| drawn("account-sign-out-yes").is_some(), move |_, window| {
            check(has_stall(window) && signed_out("dev_kiosk").is_empty(), "nothing has happened yet");
            check(drawn("account-sign-out-stolen").is_none(), "one answer is enough: what was allowed on it goes in any case");
            click("account-sign-out-yes");
        }),
        when("and it is out, with its computer", move |_, window| waiting(window, "a kiosk").is_none() && !has_stall(window), |_, window| {
            check(signed_out("dev_kiosk") == [json!({})], &format!("in the ordinary way: {:?}", signed_out("dev_kiosk")));
            check(window.global::<AccountBridge>().get_device_problem().is_empty(), "without a problem");
        }),
    ]
}

/// The person's computers that run agents stand with their devices. What was
/// allowed on one that is lost goes with it.
fn lost(out: &str) -> Vec<Stage> {
    let (out, later) = (out.to_owned(), out.to_owned());
    let all = |window: &AppWindow| window.global::<AccountBridge>().get_own_devices().iter().collect::<Vec<AccountDevice>>();
    let names = move |window: &AppWindow| all(window).into_iter().map(|row| row.name.to_string()).collect::<Vec<_>>();
    let tablet = move |window: &AppWindow| all(window).into_iter().find(|row| row.name == "alice tablet").unwrap_or_default();
    let button = move |window: &AppWindow| format!("account-device-sign-out:{}", tablet(window).id);
    let asks = |window: &AppWindow| !window.global::<AccountBridge>().get_signing_out().is_empty() && drawn("account-sign-out-stolen").is_some();
    vec![
        when("the tablet stands with the others", move |_, window| names(window).contains(&"alice tablet".to_owned()), |_, _| {
            org_does("alpha", "host", json!({"host_id": "hst_shed", "name": "shed", "let_in_by": "dev_tablet"}));
        }),
        when("and so do the computers", move |_, window| names(window) == ["alice desktop", "alice phone", "alice tablet", "workstation", "shed"], |_, _| {}),
        when("Tab goes to the tablet", tab_to(move |window, row| is_on(&button(window), row)), move |_, _| {
            shot(&out, "people-account-devices");
            press(Key::Return);
        }),
        when("it says what goes along", move |_, window| asks(window), move |_, window| {
            let tablet = tablet(window);
            check(tablet.question.contains("shed") && !tablet.question.contains("workstation"), &format!("{:?}", tablet.question));
            shot(&later, "people-account-sign-out");
            let done = commanded("ui.account.sign_out_device", json!({"arg0": tablet.id.as_str(), "arg1": true}));
            check(is_refused(&done) && asks(window), &format!("no agent answers that: {done:?}"));
            press(Key::Return);
        }),
        when("Enter keeps it, and the keyboard is where it was", move |_, window| !asks(window) && is_on(&button(window), focused(window)), |_, _| {
            check(signed_out("dev_tablet").is_empty(), "nothing has happened yet");
            press(Key::Return);
        }),
        when("it is asked again", move |_, window| asks(window) && at("account-sign-out-no")(window, focused(window)), |_, _| {
            press_with(&[Key::Shift], Key::Backtab);
        }),
        when("it is lost", |_, window| at("account-sign-out-stolen")(window, focused(window)), |_, _| press(Key::Return)),
        when("the tablet and its computer are out", move |_, window| names(window) == ["alice desktop", "alice phone", "workstation"], move |_, window| {
            check(signed_out("dev_tablet") == [json!({"stolen": "true"})], &format!("as a lost one: {:?}", signed_out("dev_tablet")));
            check(!asks(window), "nothing is asked any more");
        }),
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

/// Leaving asks first, and then nothing of that organization is left here. It
/// can't be reached at that moment, and hears of it after the next start.
fn left(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let beta = |window: &AppWindow| organization(window, "org-beta").map(|row| row.id.to_string()).unwrap_or_default();
    vec![
        when("Tab goes down to org-beta", tab_to(move |window, row| is_on(&format!("account-org-leave:{}", beta(window)), row)), |_, _| {
            org_does("beta", "offline", json!({}));
            press(Key::Return);
        }),
        when("it is asked first", |_, window| drawn("account-leaving").is_some() && at("account-leave-no")(window, focused(window)), move |_, window| {
            shot(&out, "people-account-leave");
            check(window.get_chats().iter().filter(|row| row.name == "bob").count() == 2, "nothing has happened yet");
            press_with(&[Key::Shift], Key::Backtab);
        }),
        when("it is to be left", |_, window| at("account-leave-yes")(window, focused(window)), |_, _| press(Key::Return)),
        when("nothing of it is left", |_, window| organization(window, "org-beta").is_none() && window.get_chats().iter().filter(|row| row.name == "bob").count() == 1, |_, _| {}),
        when("nor a copy of what was said there", |_, window| !is_open(window) && copies_are_gone(1), |_, _| {}),
        when("it was told, and did not hear it", |_, _| asked("beta").iter().any(|entry| entry["method"] == "DELETE" && entry["path"] == GOODBYE && entry["away"] == true), |_, _| {
            check(heard_goodbye() == 0, "the sign-in there is not over yet");
            press(Key::Escape);
        }),
        when("the page is closed", |_, window| window.get_overlay().is_empty(), |_, _| {}),
    ]
}

/// The page leads to the Organization page, and nothing that it was opened
/// over lies over that.
fn leads_on() -> Vec<Stage> {
    vec![
        when("nothing is open", |_, window| window.get_overlay().is_empty(), |app, window| {
            crate::people_view::person::open(app, window, &person("org-alpha", "bob"));
        }),
        when("the page is opened over a profile", |_, window| window.get_overlay() == "person", crate::account_view::open),
        when("it leads to the organization", |_, window| window.get_overlay() == "account" && organization(window, "org-alpha").is_some(), |_, window| {
            window.global::<AccountBridge>().invoke_open_organization(organization(window, "org-alpha").unwrap_or_default().id);
        }),
        when("the profile does not lie over that", |_, window| window.get_surface() == "organization", |_, window| {
            check(window.get_overlay().is_empty(), &format!("nor anything else: {:?}", window.get_overlay()));
            ctrl("1");
        }),
        when("Ctrl+1 goes back to the chats", |_, window| window.get_surface() == "chats", |_, _| {}),
    ]
}
