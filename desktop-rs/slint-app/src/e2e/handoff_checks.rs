//! A browser an agent hands over (tests/handoff_host.py): its card in the
//! chat, the browser seen and worked in the app's own window, and each way it
//! ends.
use clarp_core::chat_key::Session;
use std::time::Duration;

use i_slint_backend_testing::ElementQuery;
use serde_json::{Value, json};
use slint::ComponentHandle;
use slint::platform::Key;

use super::{Rect, Stage, check, control, posts, rect, requests, run_stages, shot};
use crate::{AppWindow, ArtifactItem, BrowserHandoffBridge, handoff_view, headless};

const SESSION: &str = "mila";
/// What the page draws in the box that wants a click.
const MARK: [u8; 3] = [0xd6, 0x00, 0x6e];

fn placed(window: &AppWindow, id: &str) -> Option<Rect> {
    let id = id.to_owned();
    ElementQuery::from_root(window)
        .match_predicate(move |item| {
            item.accessible_id().as_deref() == Some(&id) && item.size().width > 0.0 && item.size().height > 0.0
        })
        .find_first()
        .map(|item| rect(&item))
}

/// Clicks a card's button once it is well inside the chat, scrolling back to it.
fn click_card(window: &AppWindow, id: &str) -> bool {
    let size = window.window().size().to_logical(window.window().scale_factor());
    match placed(window, id) {
        Some((x, y, w, h)) if y > 90.0 && y + h < size.height - 75.0 => {
            headless::click(x + w / 2.0, y + h / 2.0);
            true
        }
        found => {
            let up = found.is_none_or(|(_, y, _, _)| y < size.height / 2.0);
            headless::wheel(size.width * 0.6, size.height * 0.4, if up { 60.0 } else { -60.0 });
            false
        }
    }
}

fn click(window: &AppWindow, id: &str) -> bool {
    let Some((x, y, w, h)) = placed(window, id) else { return false };
    headless::click(x + w / 2.0, y + h / 2.0);
    true
}

fn card(name: &str) -> Option<ArtifactItem> {
    use slint::Model;
    let id = format!("browser-handoff-{name}");
    crate::app()?.active_messages()?.iter().flat_map(|row| row.artifacts.iter().collect::<Vec<_>>()).find(|card| card.id == id.as_str())
}

/// The browser's picture on show, in its own pixels.
struct Picture {
    width: u32,
    height: u32,
    /// The middle of the marked box, while it is marked.
    mark: Option<(f32, f32)>,
}

fn picture(window: &AppWindow) -> Option<Picture> {
    let bridge = window.global::<BrowserHandoffBridge>();
    let pixels = bridge.get_picture().to_rgba8().filter(|_| bridge.get_shown())?;
    let width = pixels.width();
    let marked: Vec<(f32, f32)> = pixels
        .as_slice()
        .iter()
        .enumerate()
        .filter(|(_, pixel)| [pixel.r, pixel.g, pixel.b] == MARK)
        .map(|(at, _)| ((at as u32 % width) as f32, (at as u32 / width) as f32))
        .collect();
    let count = marked.len() as f32;
    let mark = (count > 0.0)
        .then(|| (marked.iter().map(|spot| spot.0).sum::<f32>() / count, marked.iter().map(|spot| spot.1).sum::<f32>() / count));
    Some(Picture { width, height: pixels.height(), mark })
}

/// What the browser of handoff `id` was sent.
fn heard(id: &str) -> Vec<Value> {
    requests("RFB", id)
}

fn is_open() -> bool {
    crate::app().is_some_and(|app| handoff_view::is_open(&app))
}

/// How a resolved card looks: its badge, and nothing left to press.
fn resolved(window: &AppWindow, name: &str, badge: &str) {
    let Some(item) = card(name) else { return check(false, &format!("the card of {name} is in the chat")) };
    check(item.badge == badge, &format!("the card of {name} says {badge} ({})", item.badge));
    let left = ["open", "done", "cancel"].iter().any(|what| placed(window, &format!("handoff-{what}:browser-handoff-{name}")).is_some());
    check(!item.handoff_active && !left, &format!("the card of {name} has nothing left to press"));
}

pub(super) fn run(out: String) {
    let shots = move |name: &'static str| {
        let out = out.clone();
        move || shot(&out, name)
    };
    let (asked, opened, passed, done, gone, over) = (
        shots("handoff-card-active"),
        shots("handoff-viewer-asks"),
        shots("handoff-viewer-verified"),
        shots("handoff-card-done"),
        shots("handoff-viewer-browser-closed"),
        shots("handoff-cards-over"),
    );
    let stages: Vec<Stage> = vec![
        (
            "load",
            Box::new(|app, _, _| {
                if app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                let loaded = control("/__control/artifact-chat", &json!({"session": SESSION, "types": []}));
                check(loaded.is_ok(), &format!("the Host takes the chat {}", loaded.err().unwrap_or_default()));
                true
            }),
        ),
        (
            "open the chat",
            Box::new(|app, _, _| {
                if app.engine.borrow().roster().find(SESSION).is_none() {
                    return false;
                }
                app.engine.borrow_mut().select(&Session::new(SESSION));
                crate::pump();
                true
            }),
        ),
        (
            "the card of an open handoff",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(600) || placed(window, "handoff-open:browser-handoff-tickets").is_none() {
                    return false;
                }
                let Some(item) = card("tickets") else { return false };
                check(item.handoff_active && item.title == "Pass the human check", "the card says what the agent needs");
                check(item.context.starts_with("The ticket office wants") && item.summary.is_empty(), "the card gives the reason once");
                check(item.action == "Open live browser", "the card opens the live browser");
                let left = item.handoff_until - window.global::<crate::ArtifactBridge>().get_now();
                check((3500..=3600).contains(&left), &format!("the card counts down to its end ({left} s left)"));
                let buttons = ["open", "done", "cancel"].map(|what| placed(window, &format!("handoff-{what}:browser-handoff-tickets")));
                check(buttons.iter().all(Option::is_some), "it has Open live browser, Done and Cancel");
                resolved(window, "receipt", "Done");
                asked();
                true
            }),
        ),
        ("open the browser", Box::new(|_, window, _| click_card(window, "handoff-open:browser-handoff-tickets"))),
        (
            "the browser's own picture",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(400) || !is_open() {
                    return false;
                }
                let Some(Picture { width, height, mark: Some(_) }) = picture(window) else { return false };
                let Some(stage) = placed(window, "browser-handoff-stage") else { return false };
                check((stage.2 / stage.3 - width as f32 / height as f32).abs() < 0.02, "the picture keeps the browser's proportions");
                let encodings = heard("bh_tickets").into_iter().find(|entry| entry["encodings"].is_array());
                let known = encodings.is_some_and(|entry| [16, 5, 1, 0].iter().all(|kind| entry["encodings"].as_array().is_some_and(|all| all.contains(&json!(kind)))));
                check(known, "it asks for ZRLE, Hextile, CopyRect and Raw");
                opened();
                true
            }),
        ),
        (
            "click the box on the page",
            Box::new(|_, window, _| {
                let (Some(Picture { width, height, mark: Some(mark) }), Some(stage)) = (picture(window), placed(window, "browser-handoff-stage")) else {
                    return false;
                };
                headless::click(
                    stage.0 + (mark.0 + 0.5) / width as f32 * stage.2,
                    stage.1 + (mark.1 + 0.5) / height as f32 * stage.3,
                );
                true
            }),
        ),
        (
            "the page lets the person through",
            Box::new(move |_, window, elapsed| {
                let presses: Vec<Value> = heard("bh_tickets").into_iter().filter(|entry| entry["buttons"].is_u64()).collect();
                let pressed = presses.iter().position(|entry| entry["buttons"] == 1);
                let Some(pressed) = pressed.filter(|_| elapsed > Duration::from_millis(500)) else { return false };
                if picture(window).is_none_or(|picture| picture.mark.is_some()) {
                    return false;
                }
                check(presses[..pressed].iter().any(|entry| entry["buttons"] == 0), "the pointer moves there before it presses");
                check(presses[pressed..].iter().any(|entry| entry["buttons"] == 0), "the button is let go");
                passed();
                true
            }),
        ),
        (
            "type in the page",
            Box::new(|_, _, _| {
                headless::press("k");
                headless::press(Key::Escape);
                headless::press(Key::Tab);
                true
            }),
        ),
        (
            "every key is the browser's",
            Box::new(|_, window, _| {
                let keys: Vec<(u64, bool)> = heard("bh_tickets")
                    .iter()
                    .filter_map(|entry| Some((entry["key"].as_u64()?, entry["down"].as_bool()?)))
                    .collect();
                if keys.len() < 6 {
                    return false;
                }
                let typed = [(0x6b, true), (0x6b, false), (0xff1b, true), (0xff1b, false), (0xff09, true), (0xff09, false)];
                check(keys == typed, &format!("k, Escape and Tab reach the page ({keys:x?})"));
                check(is_open(), "Escape does not close the window over the browser");
                click(window, "browser-handoff-done")
            }),
        ),
        (
            "Done gives it back",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(500) || card("tickets").is_none_or(|item| item.handoff_active) {
                    return false;
                }
                if !heard("bh_tickets").iter().any(|entry| entry["look"] == "closed") {
                    return false;
                }
                check(posts("/browser-handoffs/bh_tickets/done").len() == 1, "Done is said once");
                check(!is_open(), "the window over the browser is gone");
                check(!window.global::<BrowserHandoffBridge>().get_shown(), "and so is the browser's picture");
                resolved(window, "tickets", "Done");
                done();
                true
            }),
        ),
        ("open another", Box::new(|_, window, _| click_card(window, "handoff-open:browser-handoff-parcel"))),
        (
            "its time runs out while it is looked at",
            Box::new(|_, window, _| {
                if !is_open() || picture(window).is_none() {
                    return false;
                }
                let ended = control("/__control/handoff-expire/bh_parcel", &json!({}));
                check(ended.is_ok(), "the handoff expires on the Host");
                true
            }),
        ),
        (
            "the window closes with it",
            Box::new(|_, window, _| {
                if is_open() || card("parcel").is_none_or(|item| item.handoff_active) {
                    return false;
                }
                resolved(window, "parcel", "Expired");
                true
            }),
        ),
        (
            "another browser closes before it is opened",
            Box::new(|_, _, _| {
                let gone = control("/__control/handoff-gone/bh_lease", &json!({}));
                check(gone.is_ok(), "the agent's browser closes");
                true
            }),
        ),
        ("open it", Box::new(|_, window, _| click_card(window, "handoff-open:browser-handoff-lease"))),
        (
            "the window says that the browser has closed",
            Box::new(move |_, window, elapsed| {
                let problem = window.global::<BrowserHandoffBridge>().get_problem();
                if elapsed < Duration::from_millis(400) || problem.is_empty() || placed(window, "browser-handoff-again").is_none() {
                    return false;
                }
                check(problem.starts_with("The agent's browser has closed."), &format!("it says so plainly ({problem})"));
                gone();
                let back = control("/__control/handoff-back/bh_lease", &json!({}));
                check(back.is_ok(), "the agent starts it again");
                click(window, "browser-handoff-again")
            }),
        ),
        (
            "Try again shows it",
            Box::new(|_, window, _| {
                if picture(window).is_none() {
                    return false;
                }
                check(window.global::<BrowserHandoffBridge>().get_problem().is_empty(), "the message is gone");
                window.global::<BrowserHandoffBridge>().invoke_leave();
                true
            }),
        ),
        (
            "putting the window away leaves it handed over",
            Box::new(|_, _, elapsed| {
                if elapsed < Duration::from_millis(300) || is_open() {
                    return false;
                }
                check(card("lease").is_some_and(|item| item.handoff_active), "the card is still open");
                true
            }),
        ),
        ("cancel one from its card", Box::new(|_, window, _| click_card(window, "handoff-cancel:browser-handoff-lease"))),
        (
            "Cancel ends it",
            Box::new(move |_, window, elapsed| {
                if elapsed < Duration::from_millis(400) || card("lease").is_none_or(|item| item.handoff_active) {
                    return false;
                }
                check(posts("/browser-handoffs/bh_lease/cancel").len() == 1, "Cancel is said once");
                resolved(window, "lease", "Cancelled");
                resolved(window, "visa", "Expired");
                over();
                true
            }),
        ),
    ];
    run_stages(stages);
}
