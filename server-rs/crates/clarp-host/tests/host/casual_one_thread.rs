//! The front desk of a casual chat and its worker are one to the user: what either said or was
//! asked, the other knows, and what was asked first is read first.

use super::casual_front_desk::{Desk, SESSION, hands_on};
use super::*;

#[test]
fn the_worker_is_told_once_what_was_said_in_its_name_and_another_agents_turn_is_not() {
    let desk = Desk::new(
        "casual-one-thread",
        json!([[["until", "finish"], ["say", "Tidy."]]]),
        json!({"aside": {"action": "reply_now", "text": "210 minutes.", "basis": "verified"}}),
        "600000",
    );
    desk.host.send(SESSION, "Tidy the header", "tidy");
    desk.began(1);
    desk.host.send(SESSION, "3.5 hours in minutes?", "aside");
    desk.reply("aside");
    desk.touch("finish");
    desk.settled();
    desk.boss_says("HIDDEN: rebase.");
    desk.began(2);
    desk.settled();
    for (n, text) in ["what was that number?", "thanks"].into_iter().enumerate() {
        desk.host.send(SESSION, text, &format!("next-{n}"));
        desk.began(3 + n);
        desk.settled();
    }
    let prompts = desk.prompts();
    let (told, after) = (&prompts[2], &prompts[3]);
    assert!(!prompts[1].contains("210 minutes."), "{}", prompts[1]);
    assert!(told.contains("the user: 3.5 hours in minutes?"), "{told}");
    assert!(
        told.contains("said to the user in your name: 210 minutes."),
        "{told}"
    );
    assert!(
        told.contains("you finished your turn on: Tidy the header"),
        "{told}"
    );
    assert!(told.ends_with("what was that number?"), "{told}");
    assert!(!after.contains("210 minutes."), "{after}");
}

#[test]
fn work_reaches_the_worker_in_the_order_it_was_sent_however_it_was_judged() {
    let desk = Desk::new(
        "casual-tickets",
        json!([[["until", "finish"], ["say", "First."]]]),
        json!({
            "slow": hands_on("wait_then_switch", json!({"until": "judged"})),
            "fast": hands_on("wait_then_switch", json!({})),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "first");
    desk.began(1);
    desk.host.send(SESSION, "ALPHA: add a summary", "slow");
    desk.host.send(SESSION, "BRAVO: then mail it", "fast");
    desk.reply("fast");
    desk.touch("judged");
    desk.reply("slow");
    let waiting = || {
        let queue = desk.host.get(&format!("/turn-queue?session={SESSION}"));
        queue["items"].as_array().unwrap().len()
    };
    wait_for("both to wait", || waiting() == 2);
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    let prompts = desk.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(
        prompts[1].rfind("ALPHA").unwrap() < prompts[1].rfind("BRAVO").unwrap(),
        "{}",
        prompts[1]
    );
}

#[test]
fn a_correction_takes_along_what_was_sent_before_it_and_not_yet_judged() {
    let desk = Desk::new(
        "casual-undecided",
        json!([[["until", "never"], ["say", "First."]]]),
        json!({
            "slow": hands_on("wait_then_switch", json!({"until": "judged"})),
            "oops": hands_on("hard_cancel_and_restart", json!({
                "corrects_running_work": true, "user_ack": "Stopped.",
                "ack_promises": "before_current_work_changes_anything",
            })),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "first");
    desk.began(1);
    desk.host.send(SESSION, "ALPHA: add a summary", "slow");
    desk.host.send(SESSION, "Oops, BRAVO is wrong", "oops");
    desk.began(2);
    desk.settled();
    desk.touch("judged");
    desk.reply("slow");
    desk.settled();
    let prompts = desk.prompts();
    assert_eq!(prompts.len(), 2, "handed over once: {prompts:?}");
    assert!(
        prompts[1].rfind("ALPHA").unwrap() < prompts[1].rfind("BRAVO").unwrap(),
        "{}",
        prompts[1]
    );
}

#[test]
fn what_the_user_takes_back_leaves_the_queue_and_the_worker_is_told_so() {
    let desk = Desk::new(
        "casual-taken-back",
        json!([[["until", "finish"], ["say", "First."]]]),
        json!({
            "wish": hands_on("wait_then_switch", json!({})),
            "back": {"action": "reply_now", "text": "It stays.", "basis": "chitchat",
                     "takes_back": ["u-wish", "u-made-up"]},
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "first");
    desk.began(1);
    desk.host
        .send(SESSION, "then delete the legacy folder", "wish");
    desk.reply("wish");
    desk.host
        .send(SESSION, "never mind the folder, keep it", "back");
    assert_eq!(desk.reply("back"), "It stays.");
    desk.touch("finish");
    desk.settled();
    assert_eq!(desk.prompts().len(), 1, "nothing was left to do");
    assert!(!desk.worker_did(0, "stopped"));
    desk.host.send(SESSION, "what's next?", "next");
    desk.began(2);
    let told = &desk.prompts()[1];
    assert!(
        told.contains("then delete the legacy folder [taken out of your queue"),
        "{told}"
    );
}

#[test]
fn a_question_whose_turn_was_stopped_stays_open_for_both() {
    let desk = Desk::new(
        "casual-open-question",
        json!([
            [["until", "never"]],
            [["until", "finish"], ["say", "Gone."]]
        ]),
        json!({"hi": {"action": "reply_now", "text": "Hi!", "basis": "chitchat"}}),
        "600000",
    );
    desk.host.send(SESSION, "Did the lab run?", "lab");
    desk.began(1);
    desk.host.post("/stop", json!({"session": SESSION}));
    wait_for("the stop", || desk.worker_did(0, "stopped"));
    desk.host.send(SESSION, "Remove the icon", "icon");
    desk.began(2);
    let told = &desk.prompts()[1];
    assert!(
        told.contains("Did the lab run? [you were stopped before you answered this]"),
        "{told}"
    );
    desk.host.send(SESSION, "Hi", "hi");
    desk.reply("hi");
    let snapshot = desk.given("hi");
    let became: Vec<&Value> = snapshot["published_chat_turns"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|turn| turn["role"] == "user")
        .map(|turn| &turn["became"])
        .collect();
    assert_eq!(
        became,
        [
            &json!("stopped_before_an_answer"),
            &json!("in_work"),
            &Value::Null
        ]
    );
    desk.touch("finish");
    desk.settled();
}

#[test]
fn a_check_for_progress_is_not_given_what_a_failed_tool_printed() {
    let error = "Error: no such table: messages";
    let desk = Desk::new(
        "casual-errors",
        json!([[["fails", error], ["until", "finish"], ["say", "Found it."]]]),
        json!({
            "progress": {"action": "hold_silent", "reason": "still looking"},
            "why": {"action": "reply_now", "text": "Not yet.", "basis": "verified"},
        }),
        "100",
    );
    desk.host.send(SESSION, "Find out why", "ask");
    let checks = || -> Vec<Value> {
        desk.lines("given.jsonl")
            .into_iter()
            .filter(|given| given["incoming"]["event"] == "progress_check")
            .collect()
    };
    wait_for("a check that knows of the tool", || {
        checks()
            .iter()
            .any(|given| given.to_string().contains("sqlite3 log.db"))
    });
    assert!(
        !checks()
            .iter()
            .any(|given| given.to_string().contains(error))
    );
    // Asked by the user, the front desk does know.
    desk.host.send(SESSION, "why does it fail?", "why");
    desk.reply("why");
    assert!(desk.given("why").to_string().contains(error));
    desk.touch("finish");
    desk.settled();
}
