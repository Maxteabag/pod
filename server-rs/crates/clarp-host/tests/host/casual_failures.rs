//! A casual chat whose agent's log fails for a moment, or for good: no message of the user's is
//! lost without a word, and nothing is said or stopped on the strength of a failure.

use super::casual_front_desk::{Desk, LATER, SESSION, hands_on, later, replies, stops, with};
use super::*;

/// The agent's log refuses rows that `when` holds for, until the trigger is dropped.
fn refuse(log: &rusqlite::Connection, when: &str) {
    log.execute_batch(&format!(
        "CREATE TRIGGER refused BEFORE INSERT ON item WHEN {when}
         BEGIN SELECT RAISE(FAIL, 'no space left'); END"
    ))
    .unwrap();
}

fn back() -> Value {
    with(replies("It stays."), "take_back", json!(["u-wish"]))
}

fn accept(log: &rusqlite::Connection) {
    log.execute_batch("DROP TRIGGER refused").unwrap();
}

/// Long enough for the front desk to have failed at what it was about to do.
fn let_it_fail() {
    std::thread::sleep(std::time::Duration::from_millis(500));
}

/// The row under this id, also of an agent that is opening its log again now and then.
fn said(desk: &Desk, id: &str) -> String {
    let mut text = String::new();
    wait_for("the front desk's reply", || {
        let path = format!("/log?session={SESSION}&view=casual&limit=50");
        let (_, page) = desk.host.ask("GET", &path, None);
        let rows = page["turns"].as_array().cloned().unwrap_or_default();
        let row = rows.iter().find(|row| row["id"] == id);
        text = row
            .map_or("", |row| row["text"].as_str().unwrap())
            .to_owned();
        row.is_some()
    });
    text
}

fn waits(desk: &Desk, messages: usize) {
    wait_for("the messages to wait", || {
        let path = format!("/turn-queue?session={SESSION}");
        let (_, queue) = desk.host.ask("GET", &path, None);
        queue["items"]
            .as_array()
            .is_some_and(|items| items.len() == messages)
    });
}

#[test]
fn a_message_the_log_refuses_for_a_moment_still_reaches_the_worker_once() {
    let desk = Desk::new(
        "casual-log-recovers",
        json!([
            [["until", "finish"], ["say", "First."]],
            [["say", "Second."]]
        ]),
        json!({"later": later()}),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    let log = desk.log();
    refuse(&log, "NEW.key = 'director-work-u-later'");
    desk.host.send(SESSION, "then the CHANGELOG", "later");
    wait_for("the front desk to read it", || {
        !desk.lines("given.jsonl").is_empty()
    });
    let_it_fail();
    let promised = |desk: &Desk| desk.chat().iter().any(|(id, _)| id == "director-u-later");
    assert!(!promised(&desk), "nothing is promised that is not queued");
    accept(&log);
    desk.reply("later");
    wait_for("the changelog to wait", || {
        let queue = desk.host.get(&format!("/turn-queue?session={SESSION}"));
        queue["items"].as_array().unwrap().len() == 1
    });
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    let prompts = desk.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[1].contains("then the CHANGELOG"), "{prompts:?}");
}

#[test]
fn a_correction_that_cannot_be_handed_over_stops_nothing_and_says_so() {
    let desk = Desk::patient(
        "casual-log-fails",
        json!([[["until", "finish"], ["say", "First."]]]),
        json!({"oops": stops("Stopped it, on the new one.")}),
        "600000",
        "400",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    let log = desk.log();
    refuse(&log, "NEW.key = 'director-work-u-oops'");
    desk.host.send(SESSION, "Oops, the other one", "oops");
    let told = desk.reply_under("director-failed-u-oops");
    assert!(told.contains("send it again"), "{told}");
    accept(&log);
    assert!(!desk.worker_did(0, "stopped"));
    desk.touch("finish");
    desk.settled();
    let chat = desk.chat();
    assert!(chat.iter().any(|(_, text)| text == "First."), "{chat:?}");
    assert!(
        !chat.iter().any(|(_, text)| text.starts_with("Stopped")),
        "{chat:?}"
    );
}

#[test]
fn a_queue_that_cannot_be_changed_is_no_reason_to_stop_the_worker() {
    let desk = Desk::new(
        "casual-queue-fails",
        json!([[["until", "finish"], ["say", "First."]]]),
        json!({
            "wish": later(),
            "back": with(back(), "until", json!("decide")),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    desk.host.send(SESSION, "then delete the folder", "wish");
    desk.reply("wish");
    let waiting = || {
        let queue = desk.host.get(&format!("/turn-queue?session={SESSION}"));
        queue["items"].as_array().unwrap().len()
    };
    wait_for("the folder to wait", || waiting() == 1);
    desk.host.send(SESSION, "never mind the folder", "back");
    wait_for("the front desk to read it", || {
        desk.lines("given.jsonl").len() == 2
    });
    let log = desk.log();
    refuse(&log, "1");
    desk.touch("decide");
    let_it_fail();
    accept(&log);
    wait_for("the agent to have opened its log again", || {
        let chat = format!("/log?session={SESSION}&view=casual&limit=1");
        desk.host.ask("GET", &chat, None).0 == 200
    });
    assert_eq!(desk.reply("back"), "It stays.");
    assert_eq!(waiting(), 0);
    assert!(!desk.worker_did(0, "stopped"));
    desk.touch("finish");
    desk.settled();
    assert_eq!(desk.prompts().len(), 1, "nothing was left to do");
}

#[test]
fn a_take_back_the_agent_never_answered_stops_nothing_whatever_was_decided_with_it() {
    let desk = Desk::patient(
        "casual-take-back-fails",
        json!([
            [["until", "finish"], ["say", "First."]],
            [["say", "Second."]]
        ]),
        json!({
            "wish": later(),
            "back": [
                with(with(stops("Stopped, and dropped it."), "take_back", json!(["u-wish"])),
                     "until", json!("decide")),
                replies("I can't drop that one just now."),
            ],
        }),
        "600000",
        "1500",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    desk.host.send(SESSION, "then delete the folder", "wish");
    desk.reply("wish");
    waits(&desk, 1);
    desk.host.send(SESSION, "never mind the folder", "back");
    wait_for("the front desk to read it", || {
        desk.lines("given.jsonl").len() == 2
    });
    let log = desk.log();
    // What the agent decides is not written; what it says is.
    refuse(&log, "NEW.kind = 1");
    desk.touch("decide");
    let told = said(&desk, "director-u-back");
    accept(&log);
    assert!(told.starts_with("I can't drop that one"), "{told}");
    waits(&desk, 1);
    assert!(!desk.worker_did(0, "stopped"));
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    assert!(desk.prompts()[1].contains("never mind the folder"));
}

#[test]
fn a_message_that_is_tried_again_holds_up_no_other_message_that_need_not_wait_for_it() {
    let desk = Desk::new(
        "casual-retry-alone",
        json!([
            [["until", "finish"], ["say", "First."]],
            [["say", "Second."]]
        ]),
        json!({
            "wish": later(),
            "stuck": later(),
            "back": back(),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    desk.host.send(SESSION, "then delete the folder", "wish");
    desk.reply("wish");
    waits(&desk, 1);
    let log = desk.log();
    refuse(&log, "NEW.key = 'director-work-u-stuck'");
    desk.host.send(SESSION, "then the CHANGELOG", "stuck");
    wait_for("the front desk to read it", || {
        desk.lines("given.jsonl").len() == 2
    });
    let_it_fail();
    // The agent may be opening its log again just then, and refuse the send itself.
    wait_for("the message to be taken", || {
        let sent = json!({"session": SESSION, "text": "never mind the folder",
                          "client_msg_id": "back"});
        desk.host.ask("POST", "/send", Some(&sent)).0 == 200
    });
    assert_eq!(said(&desk, "director-u-back"), "It stays.");
    // All that while the changelog was refused.
    accept(&log);
    wait_for("the changelog alone to wait", || {
        let path = format!("/turn-queue?session={SESSION}");
        let (status, queue) = desk.host.ask("GET", &path, None);
        let items = queue["items"].as_array();
        status == 200
            && items
                .is_some_and(|items| items.len() == 1 && items[0].to_string().contains("CHANGELOG"))
    });
    desk.touch("finish");
    desk.began(2);
    desk.settled();
}

#[test]
fn an_answer_that_knows_nothing_of_what_was_said_meanwhile_is_judged_again() {
    let desk = Desk::new(
        "casual-crossed",
        json!([[["until", "finish"], ["say", "First."]]]),
        json!({
            "wish": later(),
            "ask-2": [
                with(replies("Nothing is planned."), "until", json!("decide")),
                replies("The changelog is next."),
            ],
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    let log = desk.log();
    refuse(&log, "NEW.key = 'director-work-u-wish'");
    desk.host.send(SESSION, "then the CHANGELOG", "wish");
    wait_for("the first to be read", || {
        desk.lines("given.jsonl").len() == 1
    });
    let_it_fail();
    wait_for("the second to be taken", || {
        let sent = json!({"session": SESSION, "text": "what is next?",
                          "client_msg_id": "ask-2"});
        desk.host.ask("POST", "/send", Some(&sent)).0 == 200
    });
    wait_for("the second to be read", || {
        desk.lines("given.jsonl").len() == 2
    });
    accept(&log);
    assert_eq!(said(&desk, "director-u-wish"), LATER);
    desk.touch("decide");
    assert_eq!(said(&desk, "director-u-ask-2"), "The changelog is next.");
    let again = desk.lines("given.jsonl").pop().unwrap();
    let why = again["not_carried_out"].to_string();
    assert!(why.contains("told something else in your name"), "{why}");
    let chat = again["snapshot"]["published_chat_turns"].to_string();
    assert!(chat.contains(LATER), "{chat}");
    desk.touch("finish");
    desk.settled();
}

#[test]
fn a_worker_that_is_slow_to_stop_holds_up_no_other_message() {
    let desk = Desk::new(
        "casual-slow-stop",
        json!([
            [["until", "finish"], ["say", "First."]],
            [["say", "Second."]]
        ]),
        json!({
            "wish": later(),
            "oops": stops("Stopped. On the other one."),
            "back": back(),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    desk.host.send(SESSION, "then delete the folder", "wish");
    desk.reply("wish");
    waits(&desk, 1);
    desk.touch("slow-to-stop");
    desk.host.send(SESSION, "Oops, the OTHER one", "oops");
    waits(&desk, 2);
    desk.host.send(SESSION, "never mind the folder", "back");
    assert_eq!(desk.reply("back"), "It stays.");
    assert_eq!(desk.prompts().len(), 1, "the worker was not gone yet");
    desk.touch("let-go");
    assert!(desk.reply("oops").starts_with("Stopped."));
    desk.began(2);
    desk.settled();
    let told = &desk.prompts()[1];
    assert!(told.contains("Oops, the OTHER one"), "{told}");
    assert!(told.contains("then delete the folder [taken out"), "{told}");
}

#[test]
fn news_the_log_refused_is_told_by_the_next_check() {
    let news = "Eight of nine batches are through.";
    let desk = Desk::new(
        "casual-news-refused",
        json!([[["tools", 2], ["until", "finish"], ["say", "Done."]]]),
        json!({"progress": {"do": "tell", "say": news, "look_again_in_secs": 0}}),
        "1000",
    );
    // Before the first check can have its answer: every update is refused.
    desk.host.send(SESSION, "Run the batches", "ask");
    desk.began(1);
    let log = desk.log();
    refuse(&log, "NEW.key LIKE 'director-progress-%'");
    let told = || desk.chat().iter().any(|(_, text)| text == news);
    let before = desk.lines("given.jsonl").len();
    if told() {
        panic!("the update came before the log could refuse it");
    }
    wait_for("two refused checks", || {
        desk.lines("given.jsonl").len() >= before + 2
    });
    assert!(!told());
    accept(&log);
    wait_for("the news", told);
    desk.touch("finish");
    desk.settled();
}

#[test]
fn another_agents_turn_is_not_stopped_and_makes_way() {
    let desk = Desk::new(
        "casual-hidden-stop",
        json!([
            [["until", "finish"], ["say", "Released."]],
            [["say", "It lost the last row."]]
        ]),
        json!({"why": [stops("Stopped that. Looking now."), hands_on("after_the_turn", "Looking.")]}),
        "600000",
    );
    desk.boss_says("HIDDEN: release your lock.");
    desk.began(1);
    desk.host.send(SESSION, "why was a row lost?", "why");
    wait_for("the answer in the chat", || {
        desk.chat()
            .iter()
            .any(|(_, text)| text == "It lost the last row.")
    });
    let refused = desk.lines("given.jsonl")[1]["not_carried_out"].to_string();
    assert!(refused.contains("another agent's"), "{refused}");
    desk.touch("finish");
    desk.settled();
}
