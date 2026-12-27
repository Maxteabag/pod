//! A Second Thought that corrects an answer nobody has seen corrects it in place, with its first
//! version kept; one that was seen, or may have been, gets a message after it as ever. Either way
//! deep research follows, once.

use super::*;

const FOUND: &str = "On second thought: ask for the statement first.";
const REVISED: &str = "Two files: a.txt and b.txt.";

/// What the deep research was asked, and how each run was started.
fn research(place: &Place) -> Vec<Value> {
    std::fs::read_to_string(place.root.join("research.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn asked(check: &Value) -> &str {
    check["prompt"].as_str().unwrap()
}

/// The entries of the trail of this track, newest first.
fn trail(host: &Host, track: &str) -> Vec<Value> {
    let mut trail = host.get("/proactive-audit");
    let mut entries = std::mem::take(trail["entries"].as_array_mut().unwrap());
    entries.retain(|entry| entry["track"] == track);
    entries
}

/// The agent's own answers in its chat, oldest first.
fn answers(host: &Host, session: &str) -> Vec<Value> {
    let mut rows = host.turns(session);
    rows.retain(|row| row["role"] == "assistant" && row["phase"] == "final");
    rows
}

fn texts(host: &Host, session: &str, track: &str) -> Vec<String> {
    let mut rows = host.turns(session);
    rows.retain(|row| row["proactive"] == track);
    rows.iter()
        .map(|row| row["text"].as_str().unwrap().to_owned())
        .collect()
}

fn reader(host: &Host, name: &str) -> String {
    let made = host.post("/agents", json!({"name": name, "backend": "claude"}));
    made["session"].as_str().unwrap().to_owned()
}

/// The owner's app says whether it is in front, as it does every little while.
fn app_says(host: &Host, sequence: u64, foreground: bool) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = u64::try_from(now.unwrap().as_millis()).unwrap();
    let report = json!({"instance_id": "00000000-0000-4000-8000-000000000001",
                        "sequence": sequence, "foreground": foreground, "input_age_ms": 0,
                        "sent_at_ms": now});
    host.post("/application-activity", report);
}

fn turn_on(host: &Host, more: Value) {
    let mut settings = json!({"second_thought_enabled": true, "audit_log": true,
                              "daily_budget": 10, "quiet_hours_start": 0, "quiet_hours_end": 0});
    for (key, value) in more.as_object().unwrap() {
        settings[key] = value.clone();
    }
    let (status, changed) = host.ask("PUT", "/proactive-settings", Some(&settings));
    assert_eq!(status, 200, "{changed}");
}

/// Nobody has opened the chat: the answer itself is corrected, the first version is kept with
/// the reason, every app is told of the row, and nobody is notified. An edit notifies nobody, so
/// quiet hours do not hold it.
#[test]
fn an_answer_nobody_has_seen_is_corrected_in_place_and_its_first_version_is_kept() {
    let place = Place::new("self-edit");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    std::fs::write(place.root.join("revised"), REVISED).unwrap();
    std::fs::write(place.root.join("hold"), "").unwrap();
    let relay = StandInRelay::start();
    let relayed = format!("http://{}", relay.address);
    let args = ["--push-relay", relayed.as_str()];
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in("self-edit-owner", &args, &world);
    let features = host.get("/server-info")["capabilities"]["features"].clone();
    assert!(
        features
            .as_array()
            .unwrap()
            .contains(&json!("message_self_edit"))
    );
    let session = reader(&host, "Reader");
    phone(&host, &session);
    // Quiet all day but one hour that is not now.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let hour = now.unwrap().as_secs() / 3600 % 24;
    let quiet = json!({"quiet_hours_start": (hour + 23) % 24, "quiet_hours_end": (hour + 22) % 24});
    turn_on(&host, quiet);
    app_says(&host, 1, false);

    host.send(&session, "What is here?", "edit-1");
    wait_for("the check", || checks(&place).len() == 1);
    wait_for("the end of the turn", || host.state(&session) == "done");
    let log = |after: u64| host.get(&format!("/log?session={session}&after_revision={after}"));
    let first = answers(&host, &session).remove(0);
    assert_eq!(first["text"], "One file.");
    assert!(first.get("edited_at_ms").is_none() && first.get("edit_history").is_none());
    let rows = host.turns(&session).len();
    let head = log(0)["latest_revision"].as_u64().unwrap();
    let heard = host.listen_at(&format!(
        "/events?token={}&live={session}&rows=1",
        host.token
    ));
    wait_for("the stream to open", || !heard.lock().unwrap().is_empty());
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("the edited answer", || {
        answers(&host, &session)[0]["text"] == REVISED
    });

    // The same row, where it was, with what it said first.
    let row = answers(&host, &session).remove(0);
    assert_eq!(row["id"], first["id"]);
    assert_eq!(row["timestamp"], first["timestamp"]);
    assert_eq!(host.turns(&session).len(), rows);
    let edited_at = row["edited_at_ms"].as_i64().unwrap();
    assert_eq!(
        row["edit_history"],
        json!([{"text": "One file.", "edited_at_ms": edited_at, "reason": "counted again"}])
    );
    // An app that held the chat is given that row again, and told of it at once.
    let newer = log(head);
    let newer = newer["turns"].as_array().unwrap();
    assert_eq!(newer.len(), 1, "{newer:?}");
    assert_eq!(
        (&newer[0]["id"], &newer[0]["text"]),
        (&row["id"], &row["text"])
    );
    wait_for("the row on the event stream", || {
        heard.lock().unwrap().iter().any(|event| {
            event["type"] == "transcript-updated"
                && event["rows"].as_array().is_some_and(|rows| {
                    rows.iter().any(|carried| {
                        carried["id"] == row["id"]
                            && carried["text"] == REVISED
                            && carried["edit_history"] == row["edit_history"]
                    })
                })
        })
    });
    assert_eq!(super::row(&host, &session)["last_message"], REVISED);

    // The model knew that it could, and what to correct.
    let check = checks(&place).remove(0);
    assert!(
        asked(&check).contains("<reply_to_revise>\nOne file.\n</reply_to_revise>"),
        "{}",
        asked(&check)
    );

    // The trail tells an edit from a message, and the research that followed from both.
    wait_for("the research in the trail", || {
        trail(&host, "deep_research").len() == 1
    });
    let kept = trail(&host, "second_thought");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(kept[0]["outcome"], "edited_unseen");
    assert_eq!(kept[0]["private_note"], "a new fact\ncounted again");
    assert_eq!(kept[0]["message_preview"], REVISED);
    let deep = trail(&host, "deep_research").remove(0);
    assert_eq!(deep["outcome"], "silent", "{deep}");
    assert_eq!(deep["private_note"], "covered");
    assert_eq!(deep["turn_id"], kept[0]["turn_id"]);

    // It had the question, the first answer, the correction, and all an agent's turn has.
    let runs = research(&place);
    assert_eq!(runs.len(), 1);
    for said in [
        "User: What is here?",
        "Agent (the quick reply): One file.",
        "<correction>\nTwo files: a.txt and b.txt.\n</correction>",
        "corrected in place before they opened the chat",
        "You have full access",
    ] {
        assert!(
            asked(&runs[0]).contains(said),
            "{said}: {}",
            asked(&runs[0])
        );
    }
    assert_full_access(&words(&runs[0]["argv"]));
    assert_eq!(runs[0]["cwd"], check["cwd"]);
    assert_eq!(runs[0]["told"]["CLARP_SESSION"], session.as_str());

    // Nobody was told, no tap was taken, and nothing waits for the morning.
    std::thread::sleep(Duration::from_secs(3));
    assert!(tap_pushes(&relay).is_empty(), "{:?}", tap_pushes(&relay));
    assert!(taps(&host, &session, "second_thought").is_empty());
    assert_eq!(host.get("/proactive-settings")["taps_today"], 0);
    assert!(!place.root.join("data/proactive-held.json").exists());

    // The Host starts again: the edit stands, and nothing is researched anew.
    host.kill();
    let host = place.start_in("self-edit-owner", &args, &world);
    let again = answers(&host, &session).remove(0);
    for field in ["id", "text", "edited_at_ms", "edit_history"] {
        assert_eq!(again[field], row[field], "{field}");
    }
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((checks(&place).len(), research(&place).len()), (1, 1));
}

/// Nothing known of the apps, one in front, shown in a pane, or read while the model looked: the
/// answer stays as the user may have read it, and the correction is a message after it, as it was before there were
/// edits.
#[test]
fn an_answer_that_was_or_may_have_been_seen_stays_and_the_correction_follows_it() {
    let place = Place::new("self-edit-seen");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    std::fs::write(place.root.join("revised"), REVISED).unwrap();
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("self-edit-seen-owner", &[], &world);
    turn_on(&host, json!({}));
    let could_edit = |check: usize| asked(&checks(&place)[check]).contains("<reply_to_revise>");
    let followed = |session: &str, corrections: usize| {
        wait_for("the correction after the answer", || {
            texts(&host, session, "second_thought") == [FOUND]
        });
        wait_for("its research", || research(&place).len() == corrections);
        let answer = answers(&host, session).remove(0);
        assert_eq!(answer["text"], "One file.", "{answer}");
        assert!(answer.get("edited_at_ms").is_none(), "{answer}");
        assert!(answer.get("edit_history").is_none(), "{answer}");
        assert!(
            asked(&research(&place)[corrections - 1]).contains("as a message after it"),
            "{}",
            asked(&research(&place)[corrections - 1])
        );
        assert_eq!(host.get("/proactive-settings")["taps_today"], corrections);
    };

    // No app said a word of itself: whether the chat is open is not known.
    let unknown = reader(&host, "Unknown");
    host.send(&unknown, "What is here?", "seen-1");
    followed(&unknown, 1);
    assert!(!could_edit(0));

    app_says(&host, 1, true);
    let opened = reader(&host, "Opened");
    host.send(&opened, "What is here?", "seen-2");
    followed(&opened, 2);
    assert!(!could_edit(1));

    app_says(&host, 2, false);
    let shown = reader(&host, "Shown");
    let pane = host.listen_at(&format!(
        "/events?token={}&live={shown}&visible={shown}&live_change=1&chat_previews=1",
        host.token
    ));
    wait_for("the pane's stream", || !pane.lock().unwrap().is_empty());
    host.send(&shown, "What is here?", "seen-3");
    followed(&shown, 3);
    assert!(!could_edit(2));

    // Nobody had seen it when the model was asked, and somebody had when it answered.
    std::fs::write(place.root.join("hold"), "").unwrap();
    let meanwhile = reader(&host, "Meanwhile");
    host.send(&meanwhile, "What is here?", "seen-4");
    wait_for("the fourth check", || checks(&place).len() == 4);
    assert!(could_edit(3));
    host.post("/chat-read", json!({ "session": meanwhile }));
    std::fs::write(place.root.join("go"), "").unwrap();
    followed(&meanwhile, 4);

    wait_for("all of it in the trail", || {
        trail(&host, "second_thought").len() == 4 && trail(&host, "deep_research").len() == 4
    });
    let kept = trail(&host, "second_thought");
    assert!(
        kept.iter().all(|entry| entry["outcome"] == "spoke"),
        "{kept:?}"
    );
}

/// What deep research finds is a message of its own, for one of the day's taps. It is followed by
/// no check and no research, a check that stays silent by none either, and a Host that starts
/// again begins none anew.
#[test]
fn deep_research_follows_a_correction_once_and_never_itself_or_a_silent_check() {
    const DEEPER: &str = "I dug further: b.txt is only a link to a.txt.";
    let place = Place::new("deep-research");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let relay = StandInRelay::start();
    let relayed = format!("http://{}", relay.address);
    let args = ["--push-relay", relayed.as_str()];
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in("deep-research-owner", &args, &world);
    let session = reader(&host, "Reader");
    phone(&host, &session);
    turn_on(&host, json!({}));
    app_says(&host, 1, false);

    // A check that finds nothing calls for no research.
    std::fs::write(place.root.join("silent"), "").unwrap();
    host.send(&session, "What is here?", "deep-1");
    wait_for("the silent check", || {
        trail(&host, "second_thought").len() == 1
    });
    std::thread::sleep(Duration::from_secs(3));
    assert!(research(&place).is_empty());
    std::fs::remove_file(place.root.join("silent")).unwrap();

    std::fs::write(place.root.join("revised"), REVISED).unwrap();
    std::fs::write(place.root.join("deeper"), DEEPER).unwrap();
    host.send(&session, "And now?", "deep-2");
    wait_for("what the research found", || {
        texts(&host, &session, "deep_research") == [DEEPER]
    });
    assert_eq!(answers(&host, &session)[1]["text"], REVISED);
    wait_for("its push", || !tap_pushes(&relay).is_empty());
    wait_for("its entry", || trail(&host, "deep_research").len() == 1);
    let entry = trail(&host, "deep_research").remove(0);
    assert_eq!(entry["outcome"], "spoke", "{entry}");
    assert_eq!(entry["private_note"], "more to it");
    assert_eq!(entry["message_preview"], DEEPER);

    let nothing_more = |host: &Host| {
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!((checks(&place).len(), research(&place).len()), (2, 1));
        assert_eq!(texts(host, &session, "deep_research"), [DEEPER]);
        assert!(texts(host, &session, "second_thought").is_empty());
        assert_eq!(tap_pushes(&relay).len(), 1, "{:?}", tap_pushes(&relay));
        assert_eq!(host.get("/proactive-settings")["taps_today"], 1);
    };
    nothing_more(&host);
    host.kill();
    nothing_more(&place.start_in("deep-research-owner", &args, &world));
}
