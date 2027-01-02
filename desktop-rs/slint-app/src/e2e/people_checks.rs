//! `--check people`, started by slint-app/tests/people.py. Everything a chat
//! has is done twice, with an agent of the fake Host and with a teammate of a
//! fake organization, by the same keys and the same controls, and what the
//! window then shows is compared. After that comes what only a chat with a
//! person has, and the member's own page.
//!
//! There are two organizations with the same member IDs and names, so whatever
//! lands in the wrong one shows. The script reads the request logs afterwards.
//!
//! `CLARP_CHECK_PASS` names the part of the walk: `both` for the two chats,
//! `person` and `account` for the rest, `things`, `lists`, `versions` and
//! `page` for what is shared, `drawn` for what the web view makes of it on a
//! display of its own, `history`, `writing` and `rewriting` for what it
//! was before and what the person makes of it, `own_page` for what somebody
//! else makes of a form of theirs, `sharing` for who they let read it,
//! `copying` for what they give others of a chat, `calls`, `calls_behind` and
//! `calls_back` for calls with a teammate, `calls_real` for one over the real
//! servers, which another script starts, `joining` for coming into an
//! organization, `signed_out` for when that is over, `deciding` for what the
//! member lets their agents do, `again` for a start while one is away, `alone`
//! without a Host.

mod account;
mod again;
mod asking;
mod both;
mod calls;
mod calls_real;
mod choices;
mod copying;
mod covered;
mod deciding;
mod deleting;
#[cfg(feature = "embedded-webview")]
mod drawn;
mod history;
mod joining;
mod own_page;
mod page;
mod person;
mod places;
mod saving;
mod sharing;
mod signed_out;
mod things;
mod versions;
mod writing;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use clarp_core::chat_key::{ChatKey, Session, UserId};
use serde_json::{Value, json};
use slint::Model;
use i_slint_backend_testing::ElementHandle;
use slint::platform::Key;

use super::native_ui_checks::{click, element};
use super::{Rect, Stage, app_now, check, control, control_at, headless, posts, rect, report, requests, run_with_timeout, sends, shot, view};
use crate::{App, AppWindow, MessageRow};

/// How long one step may take on a busy machine, which draws a frame or two in
/// a second. Some go up through a whole chat, one key after the other.
fn step() -> Duration {
    // Somebody talks there, and what they said is written down by another machine.
    let real = std::env::var("CLARP_CHECK_PASS").is_ok_and(|pass| pass == "calls_real");
    Duration::from_secs(if real { 90 } else { 45 })
}

thread_local! {
    /// What was seen in the first of the two chats, by what it is about.
    static SEEN: RefCell<BTreeMap<String, Value>> = const { RefCell::new(BTreeMap::new()) };
    /// Where pictures go.
    static OUT: RefCell<String> = const { RefCell::new(String::new()) };
    static STUCK: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn run(out: String) {
    OUT.set(out.clone());
    let pass = std::env::var("CLARP_CHECK_PASS").unwrap_or_default();
    let steps = match pass.as_str() {
        "person" => person::walk(&out),
        "account" => account::walk(&out),
        "things" => things::walk(&out),
        "lists" => things::lists(&out),
        "versions" => versions::walk(&out),
        "page" => page::walk(&out),
        "history" => history::walk(&out),
        "writing" => writing::walk(&out),
        "rewriting" => writing::again(&out),
        "own_page" => own_page::walk(&out),
        "sharing" => sharing::walk(&out),
        "copying" => copying::walk(&out),
        "calls" => calls::walk(&out),
        "calls_behind" => calls::behind(),
        "calls_back" => calls::back(),
        "calls_real" => calls_real::walk(&out),
        "joining" => joining::walk(&out),
        "signed_out" => signed_out::walk(&out),
        "deciding" => deciding::walk(&out),
        #[cfg(feature = "embedded-webview")]
        "drawn" => drawn::walk(&out),
        "again" => again::away(&out),
        "alone" => again::alone(&out),
        _ => {
            let mut steps = both::start();
            for side in Side::BOTH {
                steps.extend(both::walk(side, &out));
            }
            steps.extend(both::side_by_side(&out));
            steps
        }
    };
    run_with_timeout(steps, step());
}

/// What is said in the chat in front. Whatever is read or played beside it has
/// the keyboard, but no messages.
fn rows(_: &AppWindow) -> Vec<MessageRow> {
    let app = app_now();
    let Some(chat) = crate::control::composer_chat(&app) else { return Vec::new() };
    let panes = app.pane_state.borrow();
    let shows = |pane: &&crate::panes::PaneState| pane.content.chat() == Some(&chat);
    panes.iter().find(shows).map(|pane| pane.messages.iter().collect()).unwrap_or_default()
}

/// The Host and both organizations have answered.
fn everybody(act: impl FnMut(&Rc<App>, &AppWindow) + 'static) -> Stage {
    when("everybody is there", |app, _| {
        let people = app.people.borrow();
        let connected = people.organizations().iter().filter(|org| org.link == clarp_engine::people::Link::Connected).count();
        app.engine.borrow().connection_state() == "live" && connected == 2 && people.chats().len() >= 2
    }, act)
}

/// A step waits until `ready`, then goes on with `act`.
fn when(
    name: impl Into<String>,
    mut ready: impl FnMut(&Rc<App>, &AppWindow) -> bool + 'static,
    mut act: impl FnMut(&Rc<App>, &AppWindow) + 'static,
) -> Stage {
    let name: &'static str = Box::leak(name.into().into_boxed_str());
    (name, Box::new(move |_, window, elapsed| {
        let app = app_now();
        if ready(&app, window) {
            println!("     {name}");
            act(&app, window);
            return true;
        }
        if elapsed + Duration::from_secs(1) > step() && !STUCK.replace(true) {
            let seen: Vec<_> = rows(window).iter().rev().take(4).map(words).collect();
            println!("stuck at {name}: overlay {:?}, last rows {seen:?}, view {:?} {:?}", window.get_overlay(), view().name, view().draft);
            if window.get_switcher_open() {
                let found: Vec<_> = window.get_switcher_rows().iter().take(12).map(|row| format!("{} {} ({})", row.kind, row.label, row.detail)).collect();
                println!("     the list has {found:?}");
            }
            let pass = std::env::var("CLARP_CHECK_PASS").unwrap_or_default();
            OUT.with_borrow(|out| {
                let _ = headless::save_frame(&format!("{out}/stuck-{pass}.png"));
                #[cfg(feature = "embedded-webview")]
                drawn::stuck(out);
            });
        }
        false
    }))
}

/// The two chats everything is done in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Side {
    Agent,
    Person,
}

impl Side {
    const BOTH: [Self; 2] = [Self::Agent, Self::Person];

    fn other(self) -> Self {
        if self == Self::Agent { Self::Person } else { Self::Agent }
    }

    fn name(self) -> &'static str {
        if self == Self::Agent { "Rachel" } else { "bob" }
    }

    fn chat(self) -> ChatKey {
        match self {
            Self::Agent => ChatKey::Agent(Session::new("rachel")),
            Self::Person => person("org-alpha", "bob"),
        }
    }

    /// The other end writes. `at` is the time of the message.
    fn writes(self, id: &str, text: &str, at_ms: i64) {
        let done = match self {
            Self::Agent => {
                let stamp = chrono::DateTime::from_timestamp_millis(at_ms).unwrap_or_default().to_rfc3339();
                control("/__control/upsert", &json!({"session": "rachel", "turns": [{"id": id, "role": "assistant", "text": text, "timestamp": stamp}]}))
            }
            Self::Person => org("alpha", "say", json!({"from": "bob", "body": text, "ts_ms": at_ms})).map(drop),
        };
        check(done.is_ok(), &format!("{} writes: {done:?}", self.name()));
    }

    /// The same, now, and as something the person is to be told of.
    fn tells(self, id: &str, text: &str) {
        let now = chrono::Utc::now().timestamp_millis();
        self.writes(id, text, now);
        if self == Self::Agent {
            let told = control("/__control/event", &json!({
                "type": "user-notification", "event": "reply", "alert": true, "unread": true, "notification_id": id, "message_id": id,
                "session": "rachel", "agent_id": "a1", "persona": "Rachel", "preview": text, "order_epoch": "people", "event_at_ms": now, "event_seq": now,
            }));
            check(told.is_ok(), &format!("the Host tells of it: {told:?}"));
            // Its Host says so in the list too, as its turn ends.
            let row = json!({"busy": false, "latest_state": "idle", "latest_state_ts": now, "turn_started_at": null, "last_message": text, "last_activity": now});
            let ended = control("/__control/agent", &json!({"session": "rachel", "set": row}));
            check(ended.is_ok(), &format!("the turn ends: {ended:?}"));
        }
    }

    /// What the other end was sent, in order.
    fn received(self) -> Vec<String> {
        let text = |entry: &Value, key: &str| entry["body"][key].as_str().unwrap_or_default().to_owned();
        match self {
            Self::Agent => sends().iter().filter(|entry| entry["body"]["session"] == "rachel").map(|entry| text(entry, "text")).collect(),
            Self::Person => posted("alpha", "/v1/rooms/room_alice_bob/messages").iter().map(|entry| text(entry, "body")).collect(),
        }
    }

    /// The chat's row in the list.
    fn row(self) -> String {
        row_of(&self.chat())
    }
}

/// Clicks a chat in the list and takes the pointer away: the list keeps its
/// order for as long as the pointer rests on it.
fn click_row(row: &str) {
    check(click(row), &format!("{row} takes the click"));
    headless::pointer_exit();
}

fn row_of(chat: &ChatKey) -> String {
    format!("sidebar-row:{}", app_now().name_for(chat))
}

/// A member of one of the fake organizations.
fn person(organization: &str, name: &str) -> ChatKey {
    let app = app_now();
    let people = app.people.borrow();
    let org = people.organizations().iter().find(|org| org.name == organization).expect("the member belongs to it").key.clone();
    ChatKey::Teammate { org, user: UserId::new(&format!("usr_{name}")).expect("an ID") }
}

// ---- the fake organizations

/// One of the addresses and logs the script has given.
fn fixture(word: &str, what: &str) -> String {
    let given: Value = std::env::var("CLARP_TEST_ORGS").ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    given[word][what].as_str().unwrap_or_default().to_owned()
}

/// Asks the fake organization `word` to do something, or to go wrong.
fn org(word: &str, what: &str, ask: Value) -> Result<Value, String> {
    let answer = control_at(&fixture(word, "url"), &format!("/__control/{what}"), &ask)?;
    serde_json::from_str(&answer).map_err(|error| error.to_string())
}

fn org_does(word: &str, what: &str, ask: Value) -> Value {
    let done = org(word, what, ask);
    check(done.is_ok(), &format!("org-{word}: {what} {}", done.as_ref().err().cloned().unwrap_or_default()));
    done.unwrap_or_default()
}

/// The requests an organization got, in order. What a check prints of them
/// is no place for the sign-in.
fn asked(word: &str) -> Vec<Value> {
    let log = std::fs::read_to_string(fixture(word, "log")).unwrap_or_default();
    let entry = |line: &str| {
        let mut entry: Value = serde_json::from_str(line).ok()?;
        entry.as_object_mut()?.remove("token");
        Some(entry)
    };
    log.lines().filter_map(entry).collect()
}

fn with_method(word: &str, method: &str, path: &str) -> Vec<Value> {
    asked(word).into_iter().filter(|entry| entry["method"] == method && entry["path"] == path && entry["away"] == false).collect()
}

fn posted(word: &str, path: &str) -> Vec<Value> {
    with_method(word, "POST", path)
}

// ---- what the desktop was asked to show

/// The last popup about this chat that says `text`.
fn popup_of(side: Side, text: &str) -> Option<Value> {
    let log = std::fs::read_to_string(std::env::var_os("CLARP_TEST_NOTIFY_LOG")?).ok()?;
    let name = app_now().name_for(&side.chat());
    log.lines().rev().filter_map(|line| serde_json::from_str::<Value>(line).ok()).find(|popup| popup["session"] == name && popup["body"] == text)
}

// ---- what the window shows

/// The words of a message as they are drawn.
fn words(row: &MessageRow) -> String {
    if row.spoken.is_empty() {
        row.blocks.iter().map(|block| block.text.to_string()).collect::<Vec<_>>().join("\n")
    } else {
        row.spoken.to_string()
    }
}

/// The newest message in the open chat that says `text`.
fn saying(window: &AppWindow, text: &str) -> Option<MessageRow> {
    rows(window).into_iter().rev().find(|row| words(row).contains(text))
}

/// The newest message the person at this computer wrote that says `text`.
fn mine(window: &AppWindow, text: &str) -> Option<MessageRow> {
    rows(window).into_iter().rev().find(|row| row.author == "user" && words(row).contains(text))
}

/// The bubble of a message, without the cards that came with it.
fn bubble(row: &str) -> Option<Rect> {
    let row = element(&format!("row:{row}"))?;
    let bubble = row.query_descendants().match_predicate(|e| e.type_name().is_some_and(|name| name == "HoverBubble")).find_first();
    bubble.map(|bubble| rect(&bubble))
}

/// Nothing in the open chat moves any more.
fn at_rest() -> impl FnMut(&Rc<App>, &AppWindow) -> bool {
    let mut still = things::still();
    move |_, window| still(rows(window).iter().map(|row| json!(bubble(&row.id))).collect())
}

fn drawn(id: &str) -> Option<Rect> {
    element(id).map(|e| rect(&e))
}

/// Each of these is there, whole and with nothing else of them over it, so
/// that it can be read and pressed in the smallest window too.
fn can_be_reached(window: &AppWindow, ids: &[&str]) {
    let shown = slint::ComponentHandle::window(window);
    let size = shown.size().to_logical(shown.scale_factor());
    let mut before: Vec<(&str, Rect)> = Vec::new();
    for id in ids {
        let Some(at) = drawn(id) else {
            check(false, &format!("{id} is there"));
            continue;
        };
        let whole = at.0 >= 0.0 && at.1 >= 0.0 && at.0 + at.2 <= size.width - 8.0 && at.1 + at.3 <= size.height;
        check(whole, &format!("{id} is not cut off: {at:?} in {}x{}", size.width, size.height));
        let over = before.iter().find(|(_, other)| {
            at.0 + 1.0 < other.0 + other.2 && other.0 + 1.0 < at.0 + at.2 && at.1 + 1.0 < other.1 + other.3 && other.1 + 1.0 < at.1 + at.3
        });
        check(over.is_none(), &format!("{id} lies over nothing: {at:?} {over:?}"));
        before.push((*id, at));
    }
}

/// A message is drawn wholly inside its chat.
fn in_view(row: &str) -> bool {
    let chat = drawn(&format!("chat:{}", app_now().active_id()));
    let (Some(row), Some(chat)) = (drawn(&format!("row:{row}")), chat) else { return false };
    row.1 >= chat.1 - 1.0 && row.1 + row.3 <= chat.1 + chat.3 + 1.0
}

/// What is drawn of a control: the kind, place and size of every part.
fn parts(id: &str) -> Vec<String> {
    element(id).map(|root| parts_of(&root)).unwrap_or_default()
}

fn parts_of(root: &ElementHandle) -> Vec<String> {
    let origin = root.absolute_position();
    let found = root.query_descendants().match_predicate(|e| e.size().width > 0.0 && e.size().height > 0.0).find_all();
    found.iter().map(|e| {
        let (at, size) = (e.absolute_position(), e.size());
        format!("{} {:.0}x{:.0} at {:.0},{:.0}", e.type_name().unwrap_or_default(), size.width, size.height, at.x - origin.x, at.y - origin.y)
    }).collect()
}

/// What is seen in the second chat has to be what was seen in the first.
fn same(what: &str, seen: impl Into<Value>) {
    let seen = seen.into();
    let before = SEEN.with_borrow_mut(|all| match all.get(what) {
        Some(before) => Some(before.clone()),
        None => {
            all.insert(what.to_owned(), seen.clone());
            None
        }
    });
    match before {
        None => println!("     {what}, with an agent: {}", short(&seen)),
        Some(before) if before == seen => check(true, &format!("{what}: as with an agent")),
        Some(before) => {
            let differs = match (&before, &seen) {
                (Value::Array(a), Value::Array(b)) => {
                    let only = |x: &[Value], y: &[Value]| x.iter().filter(|part| !y.contains(part)).cloned().collect::<Vec<_>>();
                    format!("only with an agent {}, only with a person {}", Value::from(only(a, b)), Value::from(only(b, a)))
                }
                _ => format!("{} is not {}", seen, before),
            };
            check(false, &format!("{what}: {differs}"));
        }
    }
}

fn short(seen: &Value) -> String {
    let text = seen.to_string();
    text.char_indices().nth(240).map_or(text.clone(), |(at, _)| format!("{}…", &text[..at]))
}

// ---- what a person does

fn press(key: Key) {
    press_with(&[], key);
}

fn ctrl(key: impl Into<slint::SharedString>) {
    press_with(&[Key::Control], key);
}

fn ctrl_shift(key: impl Into<slint::SharedString>) {
    press_with(&[Key::Control, Key::Shift], key);
}

fn ctrl_alt(key: impl Into<slint::SharedString>) {
    press_with(&[Key::Control, Key::Alt], key);
}

/// As the window does for every key: one that nobody would get goes to what
/// had the keyboard, or to the page or dialog that is open.
fn press_with(held: &[Key], key: impl Into<slint::SharedString>) {
    if let Some(window) = crate::window() {
        crate::commands::regain_keyboard(&app_now(), &window);
    }
    headless::press_with(held, key);
}

/// What a person types, one key after the other.
fn type_text(text: &str) {
    for character in text.chars() {
        press_with(&[], character.to_string());
    }
}

/// Goes to a chat by keyboard: its name is typed into the list of chats, and
/// its row, which says `about`, is chosen with the arrow keys. The list leaves
/// out the chat that is open, and there is no need to go there.
fn go(name: &'static str, about: &'static str, chat: impl Fn() -> ChatKey + 'static) -> Vec<Stage> {
    let there = Rc::new(move || app_now().active_chat() == Some(chat()));
    let (opens, types, picks, ends) = (there.clone(), there.clone(), there.clone(), there);
    let (typed, picked) = (types.clone(), picks.clone());
    let at = move |window: &AppWindow| window.get_switcher_rows().iter().position(|row| row.label == name && row.detail.contains(about));
    vec![
        when(format!("Ctrl+R for {name} {about}"), |_, window| window.get_overlay().is_empty() && !window.get_switcher_open(), move |app, _| {
            if opens() { app.focus_composer() } else { ctrl("r") }
        }),
        when(format!("{name} {about} is typed"), move |_, window| typed() || window.get_switcher_open(), move |_, _| {
            if !types() {
                type_text(name);
            }
        }),
        when(format!("{name} {about} is chosen"), move |_, window| picked() || at(window).is_some(), move |_, window| {
            if picks() {
                return;
            }
            for _ in 0..at(window).unwrap_or_default() {
                press(Key::DownArrow);
            }
            press(Key::Return);
        }),
        when(format!("{name} {about} is open"), move |_, window| {
            !window.get_switcher_open() && ends() && !view().loading_messages && report().composer_focused
        }, |_, _| {}),
    ]
}

/// What a command does, whoever it is from.
fn run_command(command: &str, mut params: Value) -> Result<(), String> {
    if let Some(key) = command.strip_prefix("shortcut.") {
        params["action"] = json!(key);
    }
    crate::control::registry::DesktopCommandRegistry::named(command, params)
}

/// Somebody whom the computer doesn't name asks for a command. It can be an
/// agent.
fn commanded(command: &str, params: Value) -> Result<(), String> {
    crate::control::commanded(|| run_command(command, params))
}

/// It was not done, because it is for the person, or waits for their yes.
fn is_refused(done: &Result<(), String>) -> bool {
    done.as_ref().is_err_and(|why| why.starts_with("only the person at this computer can do that"))
}

/// The dialog or page that is open closes with Escape, and the keyboard is
/// where it was.
fn escape(name: &str, back: impl Fn(&AppWindow) -> bool + 'static) -> Vec<Stage> {
    let what = name.to_owned();
    vec![
        when(format!("Escape closes {name}"), |_, _| true, |_, _| press(Key::Escape)),
        when(format!("{name} is closed"), |_, window| window.get_overlay().is_empty() && !window.get_switcher_open(), move |_, window| {
            check(back(window), &format!("closing {what} gives the keyboard back"));
        }),
    ]
}
