//! A casual chat whose agent's log fails for a moment, or for good: no message of the user's is
//! lost without a word, and nothing is said or stopped on the strength of a failure.

use super::casual_front_desk::{Desk, SESSION, hands_on};
use super::*;

/// The agent's log refuses rows that `when` holds for, until the trigger is dropped.
fn refuse(log: &rusqlite::Connection, when: &str) {
    log.execute_batch(&format!(
        "CREATE TRIGGER refused BEFORE INSERT ON item WHEN {when}
         BEGIN SELECT RAISE(FAIL, 'no space left'); END"
    ))
    .unwrap();
}

fn accept(log: &rusqlite::Connection) {
    log.execute_batch("DROP TRIGGER refused").unwrap();
}

/// Long enough for the front desk to have failed at what it was about to do.
fn let_it_fail() {
    std::thread::sleep(std::time::Duration::from_millis(500));
}

#[test]
fn a_message_the_log_refuses_for_a_moment_still_reaches_the_worker_once() {
    let desk = Desk::new(
        "casual-log-recovers",
        json!([
            [["until", "finish"], ["say", "First."]],
            [["say", "Second."]]
        ]),
        json!({"later": hands_on("wait_then_switch", json!({}))}),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "ask");
    desk.began(1);
    let log = desk.log();
    refuse(&log, "NEW.key = 'director-work-u-later'");
    desk.host.send(SESSION, "then the CHANGELOG", "later");
    desk.reply("later");
    let_it_fail();
    accept(&log);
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
        json!({"oops": hands_on("hard_cancel_and_restart", json!({
            "corrects_running_work": true, "user_ack": "Stopped it, on the new one.",
        }))}),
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
            "wish": hands_on("wait_then_switch", json!({})),
            "back": {"action": "reply_now", "text": "It stays.", "basis": "chitchat",
                     "takes_back": ["u-wish"], "until": "decide"},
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
fn news_the_log_refused_is_told_by_the_next_check() {
    let news = "Eight of nine batches are through.";
    let desk = Desk::new(
        "casual-news-refused",
        json!([[["tools", 2], ["until", "finish"], ["say", "Done."]]]),
        json!({"progress": {"action": "surface_urgent", "kind": "milestone",
                            "text": news, "basis": "finished_change"}}),
        "100",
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
fn a_hidden_turn_makes_way_and_is_not_said_to_be_stopped() {
    let desk = Desk::new(
        "casual-hidden-stop",
        json!([
            [["until", "finish"], ["say", "Released."]],
            [["say", "It lost the last row."]]
        ]),
        json!({"why": hands_on("hard_cancel_and_restart", json!({
            "user_ack": "Stopped that. Looking now.", "ack_promises": "nothing_about_order",
        }))}),
        "600000",
    );
    desk.boss_says("HIDDEN: release your lock.");
    desk.began(1);
    desk.host.send(SESSION, "why was a row lost?", "why");
    let ack = desk.reply("why");
    assert!(!ack.contains("Stopped"), "{ack}");
    wait_for("the answer in the chat", || {
        desk.chat()
            .iter()
            .any(|(_, text)| text == "It lost the last row.")
    });
    desk.touch("finish");
    desk.settled();
}
