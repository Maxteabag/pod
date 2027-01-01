//! What is the same in a chat with an agent and in one with a person.

use slint::ComponentHandle;

use super::*;
use crate::{ChatMenu, FindBridge};

/// How many messages wait in each chat, more than it opens with.
const HISTORY: usize = 260;
/// The first of them: 1 January 2026, and one more each second.
const FIRST_MS: i64 = 1_767_225_600_000;
/// The rows of the history that hold the word that is looked for.
const HERONS: [usize; 3] = [7, 130, 251];

/// Everything Markdown gives a message.
const NOTES: &str = "## Field notes\n\nThe **lakes** are `quiet`, see [the map](https://example.test/map).\n\n- north shore\n- south shore\n\n| Lake | Birds |\n|---|---|\n| North | 12 |\n| South | 7 |\n\n```rust\nfn count(birds: &[Bird]) -> usize {\n    birds.len()\n}\n```\n\n> Bring the scope.";

fn line(number: usize) -> String {
    if HERONS.contains(&number) { format!("Row {number}: a heron by the lakes.") } else { format!("Row {number}: a note about the lakes.") }
}

/// Both computers are there, and both chats have the same long history.
pub(super) fn start() -> Vec<Stage> {
    vec![
        everybody(|_, window| {
            let turns: Vec<_> = (0..HISTORY).map(|number| {
                let at = chrono::DateTime::from_timestamp_millis(FIRST_MS + 1000 * number as i64).unwrap_or_default();
                json!({"id": format!("r-{number}"), "role": "assistant", "text": line(number), "timestamp": at.to_rfc3339()})
            }).collect();
            check(control("/__control/turns", &json!({"session": "rachel", "turns": turns})).is_ok(), "Rachel has a long chat");
            // Times and day lines are drawn when the person wants them.
            crate::look::set_pref(&app_now(), window, "timestamps", "on");
            let bodies: Vec<_> = (0..HISTORY).map(line).collect();
            org_does("alpha", "say", json!({"from": "bob", "bodies": bodies, "ts_ms": FIRST_MS, "step_ms": 1000}));
        }),
        when("both are in one list", |_, _| Side::BOTH.iter().all(|side| drawn(&side.row()).is_some()), |app, window| {
            let list = window.get_chats();
            let names: Vec<_> = list.iter().map(|row| row.name.to_string()).collect();
            check(names.iter().filter(|name| *name == "bob").count() == 2 && names.iter().any(|name| name == "Rachel"), &format!("one list holds agents and teammates: {names:?}"));
            check(list.iter().filter(|row| row.team).all(|row| row.has_mark), "with two organizations each teammate's row says whose it is");
            let shape = |side: Side| drawn(&side.row()).map(|(x, _, width, height)| (x, width, height));
            check(shape(Side::Agent) == shape(Side::Person), &format!("their rows have one size: {:?} {:?}", shape(Side::Agent), shape(Side::Person)));
            check(app.active_chat().is_some_and(|chat| !chat.is_teammate()), "nobody's chat opened by itself");
        }),
    ]
}

pub(super) fn walk(side: Side, out: &str) -> Vec<Stage> {
    [opened(side), history(side), looks(side, out), reading(side), draft(side), sent(side), refused(side, out), files(side), spoken(side), words_of(side), found(side, out), menu(side, out), away(side), popup(side), profile(side)]
        .into_iter().flatten().collect()
}

fn opened(side: Side) -> Vec<Stage> {
    vec![
        // Something else is open, so that this is a change for both.
        when(format!("{side:?}: Mike's chat is open"), |_, _| drawn("sidebar-row:mike").is_some(), |_, _| click_row("sidebar-row:mike")),
        when(format!("{side:?}: the row is clicked"), |app, _| app.active_chat() == Some(ChatKey::Agent(Session::new("mike"))), move |_, _| {
            click_row(&side.row());
        }),
        when(format!("{side:?}: the chat opens at its end"), move |app, window| {
            app.active_chat() == Some(side.chat()) && saying(window, &line(HISTORY - 1)).is_some_and(|row| in_view(&row.id)) && report().reading_the_end()
        }, move |_, window| {
            let last = saying(window, &line(HISTORY - 1)).unwrap_or_default();
            same("a message", parts(&format!("row:{}", last.id)));
            same("the day above it", json!(rows(window).iter().map(|row| row.day.to_string()).rfind(|day| !day.is_empty())));
            same("the time of a message", json!(last.stamp.as_str()));
            check(report().composer_focused, "the composer has the keyboard");
            let view = view();
            check(view.name == side.name(), &format!("the header has the name: {:?}", view.name));
            same("what the header holds", json!([drawn(&format!("chat-menu:{}", view.id)).is_some(), drawn(&format!("pane-name:{}", view.id)).is_some(), view.can_send, view.portrait.size().width > 0 || !view.initial.is_empty()]));
        }),
    ]
}

/// Reading back by keyboard alone, to the first message and back to the last.
fn history(side: Side) -> Vec<Stage> {
    let asked_before = Rc::new(Cell::new(0));
    let asked_then = asked_before.clone();
    let pages = move || match side {
        Side::Agent => requests("GET", "/log").iter().filter(|entry| entry["query"]["session"] == "rachel").count(),
        Side::Person => with_method("alpha", "GET", "/v1/rooms/room_alice_bob/history").len(),
    };
    vec![
        when(format!("{side:?}: Ctrl+H goes to the messages"), |_, _| true, move |_, _| {
            asked_before.set(pages());
            ctrl("h");
        }),
        when(format!("{side:?}: Home reads back to the first message"), |_, window| {
            let first = rows(window).iter().find(|row| words(row) == line(0)).is_some_and(|row| in_view(&row.id));
            if !first && report().transcript_focused {
                press(Key::Home);
            }
            first
        }, move |_, window| {
            // The Host had told of all of Rachel's messages when they were written.
            check(side == Side::Agent || pages() > asked_then.get(), "older messages came a page at a time");
            let numbered: Vec<_> = rows(window).iter().map(words).filter(|text| text.starts_with("Row ")).collect();
            let expected: Vec<_> = (0..HISTORY).map(line).collect();
            check(numbered == expected, &format!("every message is there once and in order: {}", numbered.len()));
            check(!report().at_end, "the reader is not taken to the end");
            press(Key::End);
        }),
        when(format!("{side:?}: End goes to the newest message"), |_, _| report().reading_the_end(), |_, _| { press(Key::Home); }),
        when(format!("{side:?}: so does Ctrl+End"), |_, _| !report().at_end, |_, _| ctrl(Key::End)),
        when(format!("{side:?}: and the keyboard goes back to the composer"), |_, _| report().reading_the_end(), |_, _| type_text("i")),
        when(format!("{side:?}: the composer has it"), |_, _| report().composer_focused, |_, _| {}),
    ]
}

/// Markdown is drawn by the same parts, in the same places.
fn looks(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when(format!("{side:?}: a message with everything arrives"), |_, _| true, move |_, _| side.writes("notes", NOTES, FIRST_MS + 86_400_000)),
        when(format!("{side:?}: it is drawn"), |_, window| saying(window, "Bring the scope").is_some_and(|row| element(&format!("row:{}", row.id)).is_some()) && report().reading_the_end(), move |_, window| {
            let row = saying(window, "Bring the scope").unwrap_or_default();
            let kinds: Vec<_> = row.blocks.iter().map(|block| block.kind.to_string()).collect();
            same("Markdown", json!(kinds));
            same("how Markdown is drawn", parts(&format!("row:{}", row.id)));
            shot(&out, &format!("people-{side:?}-markdown").to_lowercase());
        }),
    ]
}

/// Reading mode leaves the messages alone on screen.
fn reading(side: Side) -> Vec<Stage> {
    let keys = || headless::press_with(&[Key::Control, Key::Shift], Key::F11);
    vec![
        when(format!("{side:?}: Ctrl+Shift+F11 leaves the messages alone"), |_, _| report().composer_focused, move |_, _| keys()),
        when(format!("{side:?}: they are"), |_, window| window.get_zen_active() && report().transcript_focused, |_, _| {
            same("what is left in reading mode", json!([drawn("composer-editor").is_some(), drawn("sidebar-row:mike").is_some()]));
            press(Key::Escape);
        }),
        when(format!("{side:?}: Escape brings the rest back"), |_, window| !window.get_zen_active() && report().composer_focused, |_, _| {}),
    ]
}

/// What is written stays with its chat.
fn draft(side: Side) -> Vec<Stage> {
    let other = side.other();
    let mut steps = vec![when(format!("{side:?}: half a thought"), |_, _| report().composer_focused, move |_, _| {
        type_text("half a");
        headless::press_with(&[Key::Shift], Key::Return);
        type_text("thought");
        check(app_now().active_draft() == "half a\nthought", &format!("Shift+Return starts a line: {:?}", app_now().active_draft()));
    })];
    let about = |side: Side| if side == Side::Person { "org-alpha" } else { "" };
    steps.extend(go(other.name(), about(other), move || other.chat()));
    steps.push(when(format!("{side:?}: the other chat has none of it"), |_, _| true, |app, _| check(app.active_draft().is_empty(), &format!("no draft here: {:?}", app.active_draft()))));
    steps.extend(go(side.name(), about(side), move || side.chat()));
    steps.push(when(format!("{side:?}: the draft waited"), |app, _| app.active_draft() == "half a\nthought", |app, _| app.set_draft_at(&app.active_id(), "", 0)));
    steps
}

/// A message is there as soon as it is sent, and reaches the other end once.
fn sent(side: Side) -> Vec<Stage> {
    let mut landed = things::still();
    vec![
        when(format!("{side:?}: a message is sent"), |app, _| app.active_draft().is_empty(), move |app, window| {
            type_text("the survey is done");
            press(Key::Return);
            check(app.active_draft().is_empty(), "sending empties the composer");
            check(saying(window, "the survey is done").is_some_and(|row| row.author == "user"), "one's own words are there at once");
        }),
        when(format!("{side:?}: it arrives"), move |_, window| {
            let there = side.received().iter().any(|text| text == "the survey is done");
            // A new bubble flies in, and is not drawn before it does.
            let row = saying(window, "the survey is done").filter(|row| there && !row.pending && !row.id.is_empty());
            row.is_some_and(|row| bubble(&row.id).is_some() && landed(parts(&format!("row:{}", row.id)).into()))
        }, move |_, window| {
            let own: Vec<_> = rows(window).into_iter().filter(|row| row.author == "user" && words(row) == "the survey is done").collect();
            check(own.len() == 1, &format!("one bubble: {}", own.len()));
            same("one's own message", parts(&format!("row:{}", own[0].id)));
            same("its state", json!([own[0].failed, own[0].failure.as_str(), own[0].caption.as_str()]));
        }),
    ]
}

/// A refused message says so, and one shortcut sends it again.
fn refused(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when(format!("{side:?}: the next message is refused"), |_, _| true, move |_, _| {
            match side {
                Side::Agent => check(control("/__control/fail", &json!({"path": "/send", "status": 500, "count": 1})).is_ok(), "the Host fails once"),
                Side::Person => { org_does("alpha", "fail", json!({"method": "POST", "path": "/messages", "status": 422, "error": "not_now", "message": "not now"})); }
            }
            type_text("one more thing");
            press(Key::Return);
        }),
        when(format!("{side:?}: it says so"), |_, window| saying(window, "one more thing").is_some_and(|row| row.failed), move |_, window| {
            let row = saying(window, "one more thing").unwrap_or_default();
            check(!row.failure.is_empty(), &format!("the reason is in words: {:?}", row.failure));
            check(!side.received().iter().filter(|text| *text == "one more thing").nth(1).is_some_and(|_| true), "it was tried once");
            shot(&out, &format!("people-{side:?}-refused").to_lowercase());
            ctrl_alt("r");
        }),
        when(format!("{side:?}: Ctrl+Alt+R sends it again"), move |_, window| {
            side.received().iter().filter(|text| *text == "one more thing").count() == 2 && saying(window, "one more thing").is_some_and(|row| !row.failed && !row.pending)
        }, |_, window| {
            let own = rows(window).into_iter().filter(|row| row.author == "user" && words(row) == "one more thing").count();
            check(own == 1, &format!("still one bubble: {own}"));
        }),
    ]
}

/// Files wait with the draft, whichever way they came, and go with it.
fn files(side: Side) -> Vec<Stage> {
    let uploads = || posted("alpha", "/v1/media").len();
    let before = Rc::new(Cell::new(0));
    let (first, then) = (before.clone(), before);
    let error = |window: &AppWindow| window.get_error().to_string();
    vec![
        when(format!("{side:?}: Escape takes the last error away"), |_, _| report().composer_focused, move |_, window| {
            if !error(window).is_empty() {
                press(Key::Escape);
            }
        }),
        when(format!("{side:?}: a file that is not there is dropped"), move |_, window| error(window).is_empty(), |_, _| {
            crate::platform::desktop::dropped(vec!["/var/tmp/not-there.txt".into()]);
        }),
        when(format!("{side:?}: it is said why that cannot be"), move |_, window| !error(window).is_empty(), move |app, window| {
            same("a file that cannot be read", json!(error(window)));
            // It stays with a teammate's draft, so that nothing goes without it unseen.
            for chip in view().attachments.iter() {
                check(chip.status == "failed", &format!("it is marked: {:?}", chip.status));
                window.invoke_remove_attachment(app.active_id(), chip.id);
            }
            press(Key::Escape);
        }),
        when(format!("{side:?}: a file is attached by shortcut"), move |_, window| report().composer_focused && error(window).is_empty() && view().attachments.row_count() == 0, move |_, _| {
            first.set(uploads());
            ctrl_shift("o");
        }),
        when(format!("{side:?}: a picture is pasted"), |_, _| view().attachments.row_count() == 1, |_, _| {
            let file = std::env::var("CLARP_TEST_CLIPBOARD").unwrap_or_default();
            let copied = std::fs::copy(std::env::var("CLARP_TEST_ATTACH_FILE").unwrap_or_default(), file);
            check(copied.is_ok(), "a picture is in the clipboard");
            ctrl("v");
        }),
        when(format!("{side:?}: a file is dropped"), |_, _| view().attachments.row_count() == 2, |_, _| {
            crate::platform::desktop::dropped(vec![std::env::var("CLARP_TEST_DROP_FILE").unwrap_or_default().into()]);
        }),
        when(format!("{side:?}: three files wait"), |_, _| {
            // The two pictures are decoded beside what the window does.
            let drawn = view().attachments.iter().filter(|chip| chip.thumbnail.size().width > 0).count();
            view().attachments.row_count() == 3 && drawn == 2 && view().attachments.iter().all(|chip| chip.status == "ready")
        }, move |_, window| {
            // An agent finds the picture under the name it has on this computer, a person is told what it is.
            let name = |at: usize, name: &str| if at == 1 { name.ends_with(".png").to_string() } else { name.to_owned() };
            let chips: Vec<_> = view().attachments.iter().enumerate().map(|(at, chip)| json!([name(at, &chip.name), chip.thumbnail.size().width > 0])).collect();
            same("files that wait", json!(chips));
            check(error(window).is_empty(), &format!("nothing is wrong with them: {:?}", error(window)));
            type_text("three for you");
            press(Key::Return);
        }),
        when(format!("{side:?}: they go with the words"), move |_, _| {
            let Some(sent) = side.received().into_iter().find(|text| text.contains("three for you")) else { return false };
            match side {
                // Its Host is on this computer and reads the files where they are.
                Side::Agent => ["photo.png", "clipboard-images", "notes.txt"].iter().all(|file| sent.contains(file)),
                Side::Person => uploads() == then.get() + 3,
            }
        }, |_, _| {
            check(view().attachments.row_count() == 0, "no file waits any more");
        }),
        when(format!("{side:?}: they stand with what the person wrote"), move |_, window| {
            // An agent is told where they are, a person gets them.
            let cards = if side == Side::Person { 3 } else { 0 };
            mine(window, "three for you").is_some_and(|row| row.artifacts.row_count() == cards && bubble(&row.id).is_some())
        }, |_, window| {
            let words = mine(window, "three for you").and_then(|row| bubble(&row.id)).unwrap_or_default();
            let chat = drawn(&format!("chat:{}", app_now().active_id())).unwrap_or_default();
            same("how far one’s own words with files are from the edge", json!(format!("{:.0}", chat.0 + chat.2 - words.0 - words.2)));
        }),
    ]
}

/// The same control writes down what is said, on the person's own computer.
fn spoken(side: Side) -> Vec<Stage> {
    let started = Rc::new(Cell::new(None));
    let begun = started.clone();
    let heard = |app: &App| app.engine.borrow().panes().active_chat().is_some() && view().recording;
    vec![
        when(format!("{side:?}: Ctrl+Shift+Space records"), |_, _| report().composer_focused, |_, _| ctrl_shift(" ")),
        when(format!("{side:?}: the recording shows"), move |app, _| heard(app), move |_, _| {
            begun.set(Some(std::time::Instant::now()));
            same("while recording", json!([drawn("composer-recording-notice").is_some(), drawn("composer-voice").is_some(), drawn("composer-send").is_some()]));
        }),
        when(format!("{side:?}: the same keys end it"), move |_, _| started.get().is_some_and(|at: std::time::Instant| at.elapsed() > Duration::from_millis(500)), |_, _| ctrl_shift(" ")),
        when(format!("{side:?}: what was said is sent"), move |_, _| side.received().iter().any(|text| text == "dictated words"), move |_, _| {
            let asked = posts("/transcribe");
            check(asked.len() == if side == Side::Agent { 1 } else { 2 }, &format!("this computer's Host wrote it down: {}", asked.len()));
            check(!view().recording, "the recording is over");
        }),
    ]
}

/// The words of a message can be copied and selected.
fn words_of(side: Side) -> Vec<Stage> {
    let copied = || std::env::var("CLARP_TEST_CLIPBOARD").ok().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
    let mut steps = vec![
        when(format!("{side:?}: a message is copied"), |_, window| saying(window, "Bring the scope").is_some(), move |app, window| {
            let row = saying(window, "Bring the scope").unwrap_or_default();
            window.invoke_copy_message(app.active_id(), row.id.clone());
            check(copied() == NOTES, &format!("as it was written: {:?}", copied()));
            window.invoke_select_message(app.active_id(), row.id);
        }),
        when(format!("{side:?}: its words can be selected"), |_, window| window.get_overlay() == "select-text", |_, _| {}),
    ];
    steps.extend(escape("the words", |_| report().composer_focused || report().transcript_focused));
    steps
}

/// The find bar and the search of all messages.
fn found(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let bar = |window: &AppWindow| {
        let bar = window.global::<FindBridge>();
        (bar.get_open(), bar.get_number(), bar.get_total())
    };
    let mut steps = vec![
        when(format!("{side:?}: Ctrl+F opens the find bar"), |_, _| true, |_, _| {
            type_text("");
            ctrl("f");
        }),
        when(format!("{side:?}: a word is looked for"), move |_, window| bar(window).0, |_, _| type_text("heron")),
        when(format!("{side:?}: the newest is shown"), move |app, window| bar(window) == (true, 3, 3) && app.marked_row().as_str() == saying(window, &line(HERONS[2])).unwrap_or_default().id.as_str() && in_view(&app.marked_row()), move |_, _| {
            shot(&out, &format!("people-{side:?}-find").to_lowercase());
            press(Key::Return);
            press(Key::Return);
        }),
        when(format!("{side:?}: Return goes to the older ones"), move |app, window| bar(window) == (true, 1, 3) && app.marked_row().as_str() == saying(window, &line(HERONS[0])).unwrap_or_default().id.as_str() && in_view(&app.marked_row()), |_, _| press(Key::Escape)),
        when(format!("{side:?}: Escape closes it"), move |_, window| !bar(window).0, |_, _| {
            check(app_now().marked_row().is_empty(), "nothing is marked any more");
            ctrl_shift("f");
        }),
        when(format!("{side:?}: Ctrl+Shift+F searches every chat"), |_, window| window.get_switcher_open(), |_, _| type_text("scope")),
        when(format!("{side:?}: both kinds of chat are found"), move |_, window| {
            window.get_switcher_rows().iter().any(|row| row.kind == "message" && row.label.contains(side.name()))
        }, move |_, window| {
            let at = window.get_switcher_rows().iter().position(|row| row.kind == "message" && row.label.contains(side.name())).unwrap_or_default();
            for _ in 0..at {
                press(Key::DownArrow);
            }
            press(Key::Return);
        }),
        when(format!("{side:?}: Return opens the chat at the message"), move |app, window| {
            app.active_chat() == Some(side.chat()) && !window.get_switcher_open() && saying(window, "Bring the scope").is_some_and(|row| row.id == app.marked_row())
        }, |_, _| press(Key::Escape)),
    ];
    steps.push(when(format!("{side:?}: Escape leaves the search"), move |_, window| !bar(window).0, |_, _| ctrl(Key::End)));
    steps
}

/// The chat's menu, by keyboard: what a person's has is what an agent's has,
/// without what only an agent does.
fn menu(side: Side, out: &str) -> Vec<Stage> {
    const ENTRIES: [&str; 11] = ["search", "view", "coordination", "activity", "snooze", "mute", "agents", "profile", "artifacts", "skills", "terminal"];
    let out = out.to_owned();
    vec![
        when(format!("{side:?}: Ctrl+Shift+I opens the menu"), |_, _| report().reading_the_end(), |_, _| ctrl_shift("i")),
        when(format!("{side:?}: the menu is there"), |_, _| drawn("chat-menu-search").is_some(), move |_, window| {
            let there: Vec<_> = ENTRIES.into_iter().filter(|entry| drawn(&format!("chat-menu-{entry}")).is_some()).collect();
            println!("     the menu with {side:?}: {there:?}");
            for entry in ["search", "snooze", "profile", "artifacts"] {
                check(there.contains(&entry), &format!("it has {entry}"));
            }
            if side == Side::Person {
                for entry in ["view", "coordination", "activity", "skills", "terminal", "agents"] {
                    check(!there.contains(&entry), &format!("a person has no {entry}"));
                }
                check(there.contains(&"mute"), "a person can be muted for a while");
            }
            shot(&out, &format!("people-{side:?}-menu").to_lowercase());
            window.global::<ChatMenu>().set_open("".into());
        }),
    ]
}

/// Where a part of a control is, and how large: left, top, width, height.
fn place(part: &str) -> Option<[f32; 4]> {
    let (what, at) = part.rsplit_once(" at ")?;
    let (width, height) = what.rsplit(' ').next()?.split_once('x')?;
    let (left, top) = at.split_once(',')?;
    Some([left.parse().ok()?, top.parse().ok()?, width.parse().ok()?, height.parse().ok()?])
}

/// The parts of a row in the list without the badge that only a person's has,
/// and with the preview as wide as it is where it makes no room for one.
fn without_badge(parts: Vec<String>) -> Vec<String> {
    let badge = parts.iter().find(|part| part.starts_with("Badge ")).and_then(|part| place(part));
    let Some([start, top, width, height]) = badge else { return parts };
    let (end, bottom) = (start + width, top + height);
    parts.into_iter().filter_map(|part| match place(&part) {
        Some([x, y, wide, high]) if x >= start - 1.0 && x + wide <= end + 1.0 && y >= top - 1.0 && y + high <= bottom + 1.0 => None,
        Some([x, y, wide, high]) if part.starts_with("Text ") && x + wide <= start => Some(format!("Text {:.0}x{high:.0} at {x:.0},{y:.0}", end - x)),
        _ => Some(part),
    }).collect()
}

/// While another chat is open, the list counts what is new, a shortcut goes
/// there, and what was read is told.
fn away(side: Side) -> Vec<Stage> {
    let first = move |window: &AppWindow| window.get_chats().iter().next().is_some_and(|row| format!("sidebar-row:{}", row.session) == side.row());
    let count = move || app_now().window.upgrade().and_then(|window| window.get_chats().iter().find(|row| format!("sidebar-row:{}", row.session) == side.row()).map(|row| (row.unread, row.preview.to_string())));
    vec![
        when(format!("{side:?}: Mike's chat is open again"), |_, _| drawn("sidebar-row:mike").is_some(), |_, _| click_row("sidebar-row:mike")),
        when(format!("{side:?}: something new is written"), |app, _| app.active_chat() == Some(ChatKey::Agent(Session::new("mike"))), move |_, _| side.tells("news", "are you there?")),
        when(format!("{side:?}: the list says so, with the newest chat on top"), move |_, window| count().is_some_and(|(unread, preview)| unread && preview.contains("are you there?")) && first(window), move |_, _| {
            // The line with the name has a dot where nobody counts: only its
            // time and its height are alike.
            let (named, rest): (Vec<_>, Vec<_>) = parts(&side.row()).into_iter().partition(|part| {
                place(part).is_some_and(|[_, top, ..]| (16.0..30.0).contains(&top))
            });
            check(rest.iter().any(|part| part.starts_with("Badge ")) == (side == Side::Person), &format!("the line under it says whether it is a person: {rest:?}"));
            same("the row of an unread chat", without_badge(rest));
            // Not every minute is as wide as another.
            let high = |part: &String| part.split(" at ").next().and_then(|size| size.rsplit('x').next()).map(str::to_owned);
            same("how high the time in the row is", json!(named.iter().find(|part| part.starts_with("Text ")).and_then(high)));
            check(named.iter().any(|part| part.starts_with("UnreadDot") || part.starts_with("RoomUnreadValue")), &format!("it is marked as unread: {named:?}"));
            ctrl("j");
        }),
        when(format!("{side:?}: Ctrl+J goes there, and an answer can be typed at once"), move |app, window| {
            app.active_chat() == Some(side.chat()) && saying(window, "are you there?").is_some() && report().composer_focused
        }, |_, _| {}),
        when(format!("{side:?}: and it is read"), move |_, _| count().is_some_and(|(unread, _)| !unread), |_, _| {}),
    ]
}

/// A message in a chat that is not open raises a popup. A click on it opens
/// the chat, and its Mark read reads the chat from where one is.
fn popup(side: Side) -> Vec<Stage> {
    const CLICKED: &str = "the kettle is on";
    const MARKED: &str = "and the cake is out";
    let elsewhere = |app: &Rc<App>| app.active_chat() == Some(ChatKey::Agent(Session::new("mike")));
    let press = move |text: &str, button: &str| {
        let popup = popup_of(side, text).unwrap_or_default();
        crate::platform::desktop::act_on(&app_now().name_for(&side.chat()), popup["message_id"].as_str().unwrap_or_default(), "", "", button);
    };
    vec![
        when(format!("{side:?}: one goes to Mike"), |_, _| drawn("sidebar-row:mike").is_some(), |_, _| click_row("sidebar-row:mike")),
        when(format!("{side:?}: a message comes meanwhile"), move |app, _| elsewhere(app), move |_, _| side.tells("popup-1", CLICKED)),
        when(format!("{side:?}: a popup says so"), move |_, _| popup_of(side, CLICKED).is_some(), move |_, _| {
            let popup = popup_of(side, CLICKED).unwrap_or_default();
            check(popup["title"].as_str().is_some_and(|title| title.contains(side.name())), &format!("it names who wrote: {}", popup["title"]));
            same("what a popup offers", json!([popup["category"], popup["actions"], popup["sound"]]));
            press(CLICKED, "default");
        }),
        when(format!("{side:?}: a click opens the chat at the message"), move |app, window| {
            app.active_chat() == Some(side.chat()) && saying(window, CLICKED).is_some_and(|row| in_view(&row.id))
        }, |_, _| click_row("sidebar-row:mike")),
        when(format!("{side:?}: another one comes"), move |app, _| elsewhere(app), move |_, _| side.tells("popup-2", MARKED)),
        when(format!("{side:?}: with a popup of its own"), move |_, _| popup_of(side, MARKED).is_some(), move |_, _| press(MARKED, "mark-read")),
        when(format!("{side:?}: Mark read reads it from here"), move |app, window| {
            let read = match side {
                Side::Agent => posts("/chat-read").iter().any(|entry| entry["body"]["session"] == "rachel"),
                Side::Person => window.get_chats().iter().any(|row| format!("sidebar-row:{}", row.session) == side.row() && !row.unread && row.preview.contains(MARKED)),
            };
            read && elsewhere(app)
        }, move |_, _| click_row(&side.row())),
        when(format!("{side:?}: back in the chat"), move |app, window| app.active_chat() == Some(side.chat()) && saying(window, MARKED).is_some(), |_, _| {}),
    ]
}

/// One shortcut opens who the chat is with, and Escape goes back.
fn profile(side: Side) -> Vec<Stage> {
    let overlay = if side == Side::Agent { "profile" } else { "person" };
    let mut steps = vec![
        when(format!("{side:?}: Ctrl+I opens the profile"), |_, _| report().composer_focused, |_, _| ctrl("i")),
        when(format!("{side:?}: it is open"), move |_, window| window.get_overlay() == overlay, |_, _| {}),
    ];
    steps.extend(escape("the profile", |_| report().composer_focused));
    steps
}

/// The two kinds of chat stand beside each other as any two chats do.
pub(super) fn side_by_side(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("Ctrl+Alt+V splits the pane", |_, _| report().composer_focused, |_, _| ctrl_alt("v")),
        when("the agent's chat opens in the new one", |app, _| app.pane_drafts().len() == 2, |_, _| click_row(&Side::Agent.row())),
        when("both are drawn", |app, window| {
            app.active_chat() == Some(Side::Agent.chat()) && saying(window, "Row ").is_some() && window.get_panes().iter().filter(|pane| pane.shown && pane.messages.row_count() > 0).count() == 2
        }, move |_, window| {
            let sizes: Vec<_> = window.get_panes().iter().filter(|pane| pane.shown).map(|pane| (pane.width, pane.height)).collect();
            check(sizes.len() == 2 && sizes[0] == sizes[1], &format!("they share the room: {sizes:?}"));
            shot(&out, "people-side-by-side");
            ctrl_alt("x");
        }),
        when("one is left", |app, _| app.pane_drafts().len() == 1, |_, _| {}),
    ]
}
