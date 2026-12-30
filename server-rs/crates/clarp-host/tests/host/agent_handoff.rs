//! A long Antigravity chat goes on in a new one that opens with a handoff the agent wrote itself,
//! in a copy of its own conversation. One file a piece, declared in `host.rs`.

use super::*;

/// More than Antigravity passes on of one message, over all of a chat.
const LONG: usize = 60_000;

fn remembering(name: &str) -> (Place, Host, String) {
    let place = Place::new(name);
    std::fs::write(place.root.join("fake_acp.py"), agy_acp::FAKE).unwrap();
    let agy = place.root.join("agy");
    program(&agy, include_str!("../fixtures/agy-remembers.py"));
    let world = [
        ("HOME", place.root.to_str().unwrap()),
        ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Keep", "backend": "agy-acp"}));
    let session = made["session"].as_str().unwrap().to_string();
    (place, host, session)
}

fn touch(place: &Place, name: &str) {
    std::fs::write(place.root.join(name), "").unwrap();
}

fn told(host: &Host, session: &str, text: &str, id: &str) {
    let before = answers(host, session);
    host.send(session, text, id);
    wait_for("the answer", || {
        answers(host, session) > before && host.state(session) == "done"
    });
}

fn answers(host: &Host, session: &str) -> usize {
    let said = host.conversation(session);
    said.iter().filter(|(role, _)| role == "assistant").count()
}

fn sessions(host: &Host, session: &str) -> Value {
    host.get(&format!("/agents/{session}/sessions"))
}

fn native(host: &Host, session: &str) -> String {
    let active = &sessions(host, session)["active"]["backend_session"];
    active.as_str().unwrap().to_string()
}

fn compacted(host: &Host, session: &str, when: &str) -> (u16, Value) {
    host.ask(
        "POST",
        &format!("/agents/{session}/sessions/new"),
        Some(&json!({"mode": "compacted", "when": when})),
    )
}

/// What Antigravity was asked in one of the agent's own conversations.
fn steps(place: &Place, conversation: &str) -> Vec<String> {
    let store = place
        .root
        .join(".gemini/antigravity-cli/conversations")
        .join(format!("{conversation}.db"));
    let db = rusqlite::Connection::open(store).unwrap();
    let mut rows = db.prepare("SELECT said FROM steps ORDER BY rowid").unwrap();
    let said = rows.query_map([], |row| row.get(0)).unwrap();
    said.map(Result::unwrap).collect()
}

#[test]
fn a_long_chat_goes_on_from_the_agents_own_handoff_and_stays_whole_in_the_history() {
    let (place, host, session) = remembering("agy-handoff");
    let filler = "word ".repeat(LONG / 5);
    for (n, fact) in [
        "port is 48213",
        "branch is fix-1a2b",
        "codec is zstd-19",
        "newest is quartz",
    ]
    .iter()
    .enumerate()
    {
        let text = format!("{filler}\nRemember: the {fact}.");
        told(&host, &session, &text, &format!("long-{n}"));
    }
    let old = native(&host, &session);
    let first = sessions(&host, &session)["active"]["conversation_id"].clone();
    let before = steps(&place, &old);
    assert_eq!(before.len(), 4);

    let (status, answer) = compacted(&host, &session, "now");
    assert_eq!(status, 200, "{answer}");
    let summary = answer["compacted_summary"].as_str().unwrap();
    for fact in ["48213", "fix-1a2b", "zstd-19", "quartz", "End of handoff."] {
        assert!(summary.contains(fact), "{fact}: {summary}");
    }
    // It was asked in a copy, held to reading, which is gone again. Its conversation is as it was.
    let asked = agy_acp::written(&place, "handoffs");
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (&asked[0]["session"], &asked[0]["known"]),
        (&json!(old), &json!(4))
    );
    let argv = asked[0]["argv"].as_array().unwrap();
    assert!(argv.contains(&json!("--sandbox")), "{argv:?}");
    assert!(!argv.contains(&json!("--dangerously-skip-permissions")));
    let copy = std::path::Path::new(asked[0]["store"].as_str().unwrap());
    assert!(!copy.exists() && !copy.starts_with(place.root.join(".gemini")));
    assert_eq!(
        std::fs::read_dir(copy.ancestors().nth(6).unwrap())
            .unwrap()
            .count(),
        0
    );
    assert_eq!(steps(&place, &old), before);

    // Every message is in the history, under the name of the old conversation.
    let archived = &answer["archived_session"];
    assert_eq!(archived["backend_session"], old);
    assert_eq!(archived["message_count"], 8);
    let id = archived["history_id"].as_str().unwrap();
    let kept = host.get(&format!("/agents/{session}/sessions/{id}"));
    let kept = kept["messages"].as_array().unwrap();
    assert_eq!(kept.len(), 8);
    assert!(
        kept[6]["text"]
            .as_str()
            .unwrap()
            .ends_with("newest is quartz.")
    );

    // The chat goes on in a new conversation, which opens with the handoff and nothing older.
    let active = sessions(&host, &session)["active"].clone();
    assert_ne!(active["conversation_id"], first);
    assert!(active["backend_session"].is_null(), "{active}");
    told(&host, &session, "What is the newest?", "after");
    let new = native(&host, &session);
    assert_ne!(new, old);
    let opened = steps(&place, &new);
    assert_eq!(opened.len(), 1);
    assert!(opened[0].contains("newest is quartz") && opened[0].contains("End of handoff."));
    assert!(opened[0].ends_with("What is the newest?"));
    assert!(opened[0].len() < 40_000, "{}", opened[0].len());
    assert_eq!(steps(&place, &old), before);

    // The old chat can be taken up again where it was.
    host.post(
        &format!("/agents/{session}/sessions/{id}/restore"),
        json!({}),
    );
    told(&host, &session, "Here again", "restored");
    assert_eq!(native(&host, &session), old);
    assert_eq!(steps(&place, &old).len(), 5);
}

#[test]
fn a_message_that_comes_while_the_handoff_is_written_is_answered_and_nothing_is_switched() {
    let (place, host, session) = remembering("agy-handoff-overtaken");
    told(&host, &session, "Remember: the port is 48213.", "first");
    let old = native(&host, &session);
    let before = sessions(&host, &session)["active"]["conversation_id"].clone();
    touch(&place, "hold-handoff");
    let (status, refused) = std::thread::scope(|scope| {
        let asking = scope.spawn(|| compacted(&host, &session, "now"));
        wait_for("the handoff to begin", || {
            !agy_acp::written(&place, "handoffs").is_empty()
        });
        told(&host, &session, "Remember: the late word is opal.", "late");
        asking.join().unwrap()
    });
    assert_eq!(status, 409, "{refused}");
    let now = sessions(&host, &session);
    assert_eq!(now["active"]["conversation_id"], before);
    assert_eq!(now["sessions"], json!([]));
    assert_eq!(native(&host, &session), old);
    assert_eq!(steps(&place, &old).len(), 2);
    assert_eq!(host.conversation(&session).len(), 4);

    // Asked again, it has the message too.
    touch(&place, "release-handoff");
    let (status, answer) = compacted(&host, &session, "now");
    assert_eq!(status, 200, "{answer}");
    let summary = answer["compacted_summary"].as_str().unwrap();
    assert!(
        summary.contains("48213") && summary.contains("opal"),
        "{summary}"
    );
}

#[test]
fn a_switch_at_the_end_of_the_turn_waits_for_a_message_that_overtakes_its_handoff() {
    let (place, host, session) = remembering("agy-handoff-later");
    touch(&place, "hold-turn");
    touch(&place, "hold-handoff");
    host.send(&session, "Remember: the port is 48213.", "first");
    wait_for("the turn to run", || place.root.join("turn-held").exists());
    let (status, kept) = compacted(&host, &session, "turn_end");
    assert_eq!((status, &kept["scheduled"]), (202, &json!(true)), "{kept}");
    touch(&place, "release-turn");
    wait_for("the first handoff", || {
        agy_acp::written(&place, "handoffs").len() == 1
    });
    told(&host, &session, "Remember: the late word is opal.", "late");
    wait_for("the second handoff", || {
        agy_acp::written(&place, "handoffs").len() == 2
    });
    touch(&place, "release-handoff");
    wait_for("the switch", || {
        sessions(&host, &session)["sessions"]
            .as_array()
            .unwrap()
            .len()
            == 1
    });
    let archived = &sessions(&host, &session)["sessions"][0];
    let summary = archived["compacted_summary"].as_str().unwrap();
    assert!(
        summary.contains("48213") && summary.contains("opal"),
        "{summary}"
    );
    assert_eq!(archived["message_count"], 4);
}

#[test]
fn a_handoff_that_fails_or_is_empty_changes_nothing_and_says_why() {
    let (place, host, session) = remembering("agy-handoff-fails");
    told(&host, &session, "Remember: the port is 48213.", "first");
    let old = native(&host, &session);
    let (chat, before) = (host.turns(&session), sessions(&host, &session));
    for how in ["fail-handoff", "empty-handoff"] {
        touch(&place, how);
        let (status, answer) = compacted(&host, &session, "now");
        assert_eq!(status, 502, "{how}: {answer}");
        let why = answer["error"].as_str().unwrap();
        assert!(why.contains("could not write its handoff"), "{how}: {why}");
        assert!(why.ends_with("The current session is unchanged."), "{why}");
        assert_eq!(host.turns(&session), chat, "{how}");
        assert_eq!(sessions(&host, &session), before, "{how}");
        assert_eq!(steps(&place, &old).len(), 1, "{how}");
        std::fs::remove_file(place.root.join(how)).unwrap();
    }
    told(&host, &session, "Still here?", "second");
    assert_eq!(native(&host, &session), old);
    assert_eq!(steps(&place, &old).len(), 2);
}
