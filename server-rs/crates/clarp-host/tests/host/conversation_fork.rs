//! What the user writes in Conversation view while the agent works, where the owner has
//! conversation forks on (issue 718): the front desk judges it, so the user gets one answer, what
//! they correct is acted on without another word of theirs, and nothing they sent is lost.

use super::casual_front_desk::{Desk, SESSION, hands_on, replies, steerable, stops, with};
use super::*;

const QUIET: &str = "600000";

/// The agent at work on the user's first message, `ask`, in Conversation view.
fn at_work(name: &str, plan: Value, decisions: Value) -> Desk {
    let desk = Desk::new(name, plan, decisions, QUIET);
    desk.is_read_in("conversation");
    desk.host.send(SESSION, "Why did the export fail?", "ask");
    desk.began(1);
    desk
}

/// Handed over without a word.
fn silent(when: &str) -> Value {
    with(hands_on(when, ""), "say", Value::Null)
}

/// What the user reads: who said it, and what.
fn read(host: &Host) -> Vec<(String, String)> {
    let chat = host.get(&format!(
        "/log?session={SESSION}&view=conversation&limit=200"
    ));
    let of = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_owned();
    let rows = chat["turns"].as_array().unwrap().iter();
    rows.map(|row| (of(row, "role"), of(row, "text"))).collect()
}

fn answers(host: &Host) -> Vec<String> {
    let said = read(host).into_iter();
    said.filter(|(role, text)| role == "assistant" && !text.is_empty())
        .map(|(_, text)| text)
        .collect()
}

fn waiting(host: &Host) -> Vec<String> {
    let queue = host.get(&format!("/turn-queue?session={SESSION}"));
    let items = queue["items"].as_array().unwrap().iter();
    items
        .map(|item| item["text"].as_str().unwrap_or_default().to_owned())
        .collect()
}

/// Each is found in `text`, one after the other.
fn in_order(text: &str, words: &[&str]) {
    let at: Vec<_> = words.iter().map(|word| text.rfind(word)).collect();
    assert!(
        at.iter().all(Option::is_some) && at.is_sorted(),
        "{words:?} in {text}"
    );
}

#[test]
fn the_second_half_of_a_question_gets_no_answer_beside_the_one_that_is_coming() {
    let (place, host) = steerable(
        "fork-one-answer",
        "conversation",
        json!({"half": silent("now")}),
    );
    let sent = json!({"session": SESSION, "text": "Read-only?", "client_msg_id": "half",
                      "while_busy": "steer"});
    let receipt = host.post("/send", sent);
    assert_eq!(receipt["while_busy"], "steer", "{receipt:#}");
    assert!(receipt.get("fallback").is_none(), "{receipt:#}");
    wait_for("the words in the running turn", || {
        place.root.join("steered").exists()
    });
    wait_for("the turn to end", || host.state(SESSION) == "done");
    // The first is what the turn had said before.
    assert_eq!(answers(&host), ["Working.", "Both done."]);
}

#[test]
fn a_correction_runs_by_itself_when_the_turn_ends_and_is_promised_only_then() {
    let desk = at_work(
        "fork-wakes",
        json!([
            [["until", "finish"], ["say", "Used option A."]],
            [["say", "Used option B."]]
        ]),
        json!({"b": hands_on("after_the_turn", "Option B is next.")}),
    );
    desk.host
        .send(SESSION, "Actually use option B instead", "b");
    assert_eq!(desk.reply("b"), "Option B is next.");
    assert_eq!(waiting(&desk.host), ["Actually use option B instead"]);
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    assert!(desk.prompts()[1].ends_with("Actually use option B instead"));
    assert_eq!(
        answers(&desk.host),
        ["Option B is next.", "Used option A.", "Used option B."]
    );
}

#[test]
fn a_stop_ends_the_work_before_it_lands_and_is_said_after() {
    let desk = at_work(
        "fork-stops",
        json!([[["until", "land"], ["edit", ""], ["say", "Pushed."]]]),
        json!({"stop": stops("Stopped. Nothing went out.")}),
    );
    desk.touch("slow-to-stop");
    desk.host.send(SESSION, "Oops, stop!", "stop");
    wait_for("the stop to be asked for", || {
        waiting(&desk.host) == ["Oops, stop!"]
    });
    assert!(answers(&desk.host).is_empty(), "it is not gone yet");
    desk.touch("let-go");
    assert_eq!(desk.reply("stop"), "Stopped. Nothing went out.");
    assert!(desk.worker_did(0, "stopped"));
    desk.touch("land");
    desk.settled();
    assert!(!desk.worker_did(0, "edited"));
    assert!(!answers(&desk.host).contains(&"Pushed.".to_owned()));
}

#[test]
fn messages_sent_in_one_go_are_judged_together_and_answered_once() {
    let held = with(replies("Half an answer."), "until", json!("never"));
    let desk = at_work(
        "fork-burst",
        json!([[["until", "finish"], ["say", "It was full."]]]),
        json!({"one": held.clone(), "two": held, "three": replies("The disk, on Monday.")}),
    );
    for (text, id) in [
        ("The nightly one broke", "one"),
        ("on the sales server", "two"),
        ("what happened?", "three"),
    ] {
        desk.host.send(SESSION, text, id);
    }
    assert_eq!(desk.reply("three"), "The disk, on Monday.");
    let judged = desk.lines("given.jsonl").pop().unwrap()["incoming"].clone();
    assert_eq!(judged["text"], "what happened?");
    let before = json!([
        {"client_msg_id": "u-one", "text": "The nightly one broke"},
        {"client_msg_id": "u-two", "text": "on the sales server"},
    ]);
    assert_eq!(judged["sent_just_before"], before);
    desk.touch("finish");
    desk.settled();
    assert_eq!(
        answers(&desk.host),
        ["The disk, on Monday.", "It was full."]
    );
    assert_eq!(desk.prompts().len(), 1, "they are dealt with");
}

#[test]
fn a_front_desk_that_fails_leaves_every_message_to_the_worker_in_order() {
    // It has no decision for any of them, and fails.
    let desk = at_work(
        "fork-fails",
        json!([[["until", "finish"], ["say", "It was full."]]]),
        json!({}),
    );
    let burst = ["ALPHA broke", "BRAVO is why", "CHARLIE: what happened?"];
    for (n, text) in burst.into_iter().enumerate() {
        desk.host.send(SESSION, text, &format!("burst-{n}"));
    }
    wait_for("all of them to wait", || waiting(&desk.host) == burst);
    let acks = |desk: &Desk| {
        let said = answers(&desk.host).into_iter();
        said.filter(|text| text.starts_with("Got your message"))
            .count()
    };
    wait_for("the user to be told", || acks(&desk) > 0);
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    assert_eq!(desk.prompts().len(), 2, "one turn reads them all");
    in_order(&desk.prompts()[1], &burst);
    assert_eq!(acks(&desk), 1, "once is enough");
}

#[test]
fn a_host_that_goes_away_in_the_middle_of_a_judgement_leaves_nothing_behind() {
    let held = with(replies("Never said."), "until", json!("never"));
    let desk = at_work(
        "fork-restart",
        json!([[["until", "finish"], ["say", "It was full."]]]),
        json!({"one": held.clone(), "two": held}),
    );
    desk.host.send(SESSION, "ALPHA broke", "one");
    desk.host.send(SESSION, "BRAVO: what happened?", "two");
    let desk = desk.restarted();
    desk.touch("finish");
    // Nobody writes again.
    desk.began(2);
    desk.settled();
    in_order(
        &desk.prompts()[1],
        &["ALPHA broke", "BRAVO: what happened?"],
    );
    assert!(!answers(&desk.host).contains(&"Never said.".to_owned()));
}

#[test]
fn an_answer_that_comes_after_the_turn_is_the_workers_to_give() {
    let desk = at_work(
        "fork-late",
        json!([
            [["until", "finish"], ["say", "It was full."]],
            [["say", "Yes, since Monday."]]
        ]),
        json!({"late": with(replies("Maybe."), "until", json!("decide"))}),
    );
    desk.host.send(SESSION, "Since when?", "late");
    wait_for("the front desk to read it", || {
        !desk.lines("given.jsonl").is_empty()
    });
    desk.touch("finish");
    desk.settled();
    desk.touch("decide");
    desk.began(2);
    desk.settled();
    assert_eq!(
        answers(&desk.host),
        ["It was full.", "Yes, since Monday."],
        "two answers that cross are one too many"
    );
}

#[test]
fn long_words_reach_the_front_desk_and_the_worker_whole() {
    let long = |what: &str| -> String { (0..4_000).map(|n| format!("{what}{n} ")).collect() };
    let (asked, answer) = (long("ask"), long("say"));
    assert!(asked.len() > 25_000 && answer.len() > 25_000);
    let desk = at_work(
        "fork-long",
        json!([[["until", "finish"], ["say", "It was full."]]]),
        json!({"long": replies(&answer)}),
    );
    desk.host.send(SESSION, &asked, "long");
    assert_eq!(desk.reply("long"), answer.trim());
    let judged = desk.lines("given.jsonl").pop().unwrap();
    assert_eq!(judged["incoming"]["text"], asked.trim());
    desk.touch("finish");
    desk.settled();
    desk.host.send(SESSION, "And now?", "next");
    desk.began(2);
    let told = &desk.prompts()[1];
    assert!(told.contains(asked.trim()) && told.contains(answer.trim()));
}

#[test]
fn what_goes_to_the_worker_itself_goes_behind_words_nobody_has_judged_yet() {
    let held = with(replies("Never said."), "until", json!("never"));
    for (view, from) in [
        ("conversation", "user"),
        ("session", "user"),
        ("conversation", "oracle"),
    ] {
        let desk = at_work(
            &format!("fork-behind-{view}-{from}"),
            json!([[["until", "finish"], ["say", "It was full."]]]),
            json!({"one": held.clone()}),
        );
        desk.host.send(SESSION, "ALPHA broke", "one");
        desk.is_read_in(view);
        let sent = json!({"session": SESSION, "text": "BRAVO: what happened?",
                          "client_msg_id": "two", "while_busy": "after_turn",
                          "origin": from});
        desk.host.post("/send", sent);
        assert_eq!(
            waiting(&desk.host),
            ["ALPHA broke", "BRAVO: what happened?"]
        );
        desk.touch("finish");
        desk.began(2);
        desk.settled();
        assert!(!answers(&desk.host).contains(&"Never said.".to_owned()));
    }
}

#[test]
fn a_phone_that_hangs_up_or_sends_again_leaves_no_message_unjudged() {
    let desk = at_work(
        "fork-hangs-up",
        json!([
            [["until", "finish"], ["say", "It was full."]],
            [["say", "All eight."]]
        ]),
        json!({}),
    );
    for n in 0..8 {
        let body = json!({"session": SESSION, "text": format!("word {n}"),
                          "client_msg_id": format!("w{n}")})
        .to_string();
        let mut phone = std::net::TcpStream::connect(&desk.host.address).unwrap();
        let head = format!(
            "POST /send HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            desk.host.token,
            body.len()
        );
        std::io::Write::write_all(&mut phone, head.as_bytes()).unwrap();
        drop(phone);
        desk.host
            .send(SESSION, &format!("word {n}"), &format!("w{n}"));
    }
    let all: Vec<String> = (0..8).map(|n| format!("word {n}")).collect();
    wait_for("all of them to wait", || waiting(&desk.host) == all);
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    in_order(&desk.prompts()[1], &["word 0", "word 3", "word 7"]);
}

#[test]
fn an_answer_the_log_never_took_leaves_the_message_to_the_worker() {
    let desk = Desk::patient(
        "fork-log-fails",
        json!([
            [["until", "finish"], ["say", "It was full."]],
            [["say", "Yes, only for reading."]]
        ]),
        json!({"q": replies("From the front desk.")}),
        QUIET,
        "300",
    );
    desk.is_read_in("conversation");
    desk.host.send(SESSION, "Why did the export fail?", "ask");
    desk.began(1);
    // Neither what the front desk says nor what it hands over can be written.
    let log = desk.log();
    log.execute_batch(
        "CREATE TRIGGER refused BEFORE INSERT ON item WHEN NEW.key LIKE 'director-%'
         BEGIN SELECT RAISE(FAIL, 'no space left'); END",
    )
    .unwrap();
    desk.host.send(SESSION, "Read-only?", "q");
    wait_for("the front desk to have chosen in vain", || {
        desk.lines("given.jsonl").len() >= 3
    });
    std::thread::sleep(std::time::Duration::from_millis(1_500));
    // What would overtake it is refused, soon and whole, and can be sent again.
    desk.is_read_in("session");
    let more = json!({"session": SESSION, "text": "Then tidy up", "client_msg_id": "more",
                      "while_busy": "after_turn"});
    let refused = desk.host.ask("POST", "/send", Some(&more));
    assert_eq!(refused.0, 503, "{refused:?}");
    log.execute_batch("DROP TRIGGER refused").unwrap();
    wait_for("the next word to be taken", || {
        desk.host.ask("POST", "/send", Some(&more)).0 == 200
    });
    wait_for("the question to wait", || {
        let queue = format!("/turn-queue?session={SESSION}");
        let (_, queue) = desk.host.ask("GET", &queue, None);
        queue["items"]
            .as_array()
            .is_some_and(|items| items.len() == 2)
    });
    desk.touch("finish");
    desk.began(2);
    desk.settled();
    in_order(&desk.prompts()[1], &["Read-only?", "Then tidy up"]);
}

#[test]
fn a_send_that_says_what_it_does_and_session_view_have_no_front_desk() {
    for (view, asked) in [
        ("conversation", "after_turn"),
        ("conversation", "take_over"),
        ("session", "after_turn"),
        ("session", "take_over"),
        ("session", "steer"),
    ] {
        let desk = at_work(
            &format!("fork-{view}-{asked}"),
            json!([[["until", "finish"], ["say", "It was full."]]]),
            json!({"second": replies("From the front desk.")}),
        );
        desk.is_read_in(view);
        let sent = json!({"session": SESSION, "text": "And the second?",
                          "client_msg_id": "second", "while_busy": asked});
        let receipt = desk.host.post("/send", sent);
        let done = receipt["while_busy"].as_str().unwrap();
        assert!(done == asked || receipt["fallback"]["from"] == asked);
        if done == "take_over" {
            desk.began(2);
            assert!(desk.worker_did(0, "stopped"), "{view} {asked}");
        }
        desk.touch("finish");
        desk.settled();
        assert_eq!(desk.prompts().len(), 2, "{view} {asked}");
        assert!(desk.lines("given.jsonl").is_empty(), "{view} {asked}");
    }
}

#[test]
fn the_setting_is_on_unless_the_owner_says_otherwise() {
    let forks = |name: &str, config: Option<&str>| {
        let place = Place::new(name);
        let xdg = place.root.join("xdg");
        std::fs::create_dir_all(xdg.join("clarp-host")).unwrap();
        if let Some(config) = config {
            std::fs::write(xdg.join("clarp-host/config.toml"), config).unwrap();
        }
        let host = place.start_in("", &[], &[("XDG_CONFIG_HOME", xdg.to_str().unwrap())]);
        for (name, session, backend) in [
            ("Oak", "oak", "claude"),
            ("Birch", "birch", "codex"),
            ("Muse One", "muse-one", "muse"),
        ] {
            let agent = json!({"name": name, "session": session, "backend": backend});
            host.post("/agents", agent);
        }
        let info = host.get("/server-info");
        let features = &info["contract"]["features"];
        assert_eq!(features["conversation_fork_front_desk"], 326);
        assert!(features.get("conversation_fork_own_turns").is_none());
        let rows = host.get("/agents/snapshot")["agents"].clone();
        let allowed = |session: &str| {
            let mut rows = rows.as_array().unwrap().iter();
            rows.find(|row| row["session"] == session).unwrap()["conversation_fork"] == true
        };
        ["oak", "birch", "muse-one"].map(allowed)
    };
    let section = "[conversation_forks]\n";
    for (name, line, allowed) in [
        ("fork-off", "enabled = false\n", [false; 3]),
        ("fork-all", "agents = [\"*\"]\n", [true; 3]),
        ("fork-one", "agents = [\"oak\"]\n", [true, false, false]),
        ("fork-none", "agents = []\n", [false; 3]),
        // What an older Host read is no error, and changes nothing.
        ("fork-old-key", "own_turns = false\n", [true; 3]),
    ] {
        let config = format!("{section}{line}");
        assert_eq!(forks(name, Some(&config)), allowed, "{line}");
    }
    assert_eq!(forks("fork-absent", None), [true; 3]);
}
