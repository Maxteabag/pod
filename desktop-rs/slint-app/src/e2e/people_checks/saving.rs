//! What bob wrote is kept as an artifact of the person's own. It opens beside
//! the chat, and there the person says who else reads it.

use super::sharing::{is_down, is_up, panel, people, readers, says, shift_s, titled};
use super::things::is_open;
use super::versions::text;
use super::*;

const WORDS: &str = "# Where to meet\n\nAt the **old** pier, before dusk.\n\nBring the list.";
const SAYS: &str = "before dusk";

fn said(window: &AppWindow) -> String {
    saying(window, SAYS).map(|row| row.id.to_string()).unwrap_or_default()
}

/// A button beside the message can be seen.
fn is_offered(what: &str, window: &AppWindow) -> bool {
    element(&format!("{what}:{}", said(window))).is_some_and(|button| button.computed_opacity() > 0.9)
}

/// The pointer rests on the message.
fn rest(window: &AppWindow) {
    let (x, y, width, height) = bubble(&said(window)).unwrap_or_default();
    headless::pointer_move(x + width / 2.0, y + height / 2.0);
}

fn kept_by_the_organization() -> usize {
    asked("alpha").iter().filter(|entry| entry["method"] == "POST" && entry["path"] == "/v1/artifacts").count()
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("bob says where to meet", |_, window| window.get_overlay().is_empty(), |_, _| {
            org_does("alpha", "say", json!({"from": "bob", "body": WORDS}));
        }),
        when("his words are there", |_, window| bubble(&said(window)).is_some() && in_view(&said(window)), |_, window| rest(window)),
        when("they can be kept", |_, window| is_offered("msg-save-artifact", window), |_, window| {
            check(click(&format!("msg-save-artifact:{}", said(window))), "the button takes the click");
        }),
        when("the copy opens beside the chat", |_, window| is_open(window) && panel(window).get_title() == "Where to meet", move |_, window| {
            says(window, "Saved as artifact");
            check(text(window).contains("before dusk"), &format!("with his words: {:?}", text(window)));
            check(readers("Where to meet") == ["private"], &format!("nobody else can read it: {:?}", readers("Where to meet")));
            let row = titled("Where to meet");
            check(row["source_room_id"].is_null() && row["artifact_kind"] == "document", &format!("and it says nothing of the chat: {row}"));
            headless::pointer_exit();
        }),
        when("the panel is drawn", |_, _| drawn("reader-viewport").is_some(), move |_, _| {
            shot(&out, "sharing-kept");
            shift_s();
        }),
        when("Shift+S asks who else reads it", |_, window| is_up(window) && people(window) == ["You: Owner"], |_, _| press(Key::Escape)),
        when("Escape goes back to the copy", |_, window| is_down(window) && is_open(window), |_, _| press(Key::Escape)),
        when("the next one closes the panel", |_, window| !is_open(window), |_, window| rest(window)),
        when("his words can be opened beside the chat", |_, window| is_offered("msg-panel", window), |_, window| {
            check(click(&format!("msg-panel:{}", said(window))), "the button takes the click");
        }),
        when("they are there", |_, window| is_open(window) && panel(window).get_title() == "bob", |_, window| {
            check(panel(window).get_can_save_artifact(), "and can be kept from there");
            headless::type_text("e");
        }),
        when("E writes in the copy", |_, window| panel(window).get_editing(), |_, _| headless::type_text("Tonight. ")),
        when("what is typed is there", |_, window| panel(window).get_dirty(), |_, _| ctrl("s")),
        when("Ctrl+S keeps it as it is now", |_, window| is_open(window) && panel(window).get_title().starts_with("Tonight."), |app, window| {
            check(!panel(window).get_dirty() && text(window).contains("before dusk"), &format!("all of it: {:?}", text(window)));
            check(saying(window, SAYS).is_some_and(|row| !words(&row).contains("Tonight")), "bob’s words stay as he wrote them");
            let made = kept_by_the_organization();
            let (pane, row) = (app.active_id().to_string(), said(window));
            let done = commanded("ui.block.save_message_artifact", json!({"arg0": pane, "arg1": row}));
            check(kept_by_the_organization() == made, &format!("an agent keeps nothing in the person’s name: {done:?}"));
            press(Key::Escape);
        }),
        when("Escape closes the panel once more", |_, window| !is_open(window), |_, window| {
            org_does("alpha", "offline", json!({}));
            rest(window);
        }),
        when("they can be kept while the organization is away", |_, window| is_offered("msg-save-artifact", window), |_, window| {
            check(click(&format!("msg-save-artifact:{}", said(window))), "the button takes the click");
            headless::pointer_exit();
        }),
        when("the person hears that it didn’t work", |_, window| window.get_error().starts_with("Could not save artifact"), |_, window| {
            check(window.get_error().contains("couldn’t be reached"), &format!("and why: {}", window.get_error()));
            check(!is_open(window), "nothing opens");
            org_does("alpha", "online", json!({}));
        }),
        when("it is there again", |app, _| super::sharing::is_connected(app), |_, _| {}),
    ]
}
