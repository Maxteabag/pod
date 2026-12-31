use super::verdict::card;
use super::*;
use clarp_kernel::artifacts::{ArtifactBook, Ctx, Maker, decisions::Ask};
use clarp_kernel::conversation::{Entry, Message, Note, Reply};
use clarp_kernel::turn::Origin;
use serde_json::Map;

fn asks(id: &str, at: i64) -> Versioned {
    let entry = Entry::Message(Message {
        id: id.into(),
        text: format!("text of {id}"),
        ..Default::default()
    });
    Versioned::of(entry, 1, at)
}

fn says(id: &str, turn: u64, at: i64) -> Versioned {
    let entry = Entry::Reply(Reply {
        id: id.into(),
        turn,
        text: format!("text of {id}"),
        ..Default::default()
    });
    Versioned::of(entry, 1, at)
}

const START: Since<'static> = Since {
    judged: None,
    ms: 0,
};

fn new_of(rows: &[Versioned], running: Option<u64>, since: &Since<'_>) -> Vec<String> {
    window(rows, running, since, None, &[]).new
}

#[test]
fn only_original_user_facing_threads() {
    let whole = AgentRecord::default();
    assert!(eligible(&whole));
    let changes: [fn(&mut AgentRecord); 3] = [
        |a| a.is_janitor = true,
        |a| a.archived_at_ms = Some(42),
        |a| a.deleted_at_ms = Some(42),
    ];
    for change in changes {
        let mut agent = whole.clone();
        change(&mut agent);
        assert!(!eligible(&agent));
    }
}

#[test]
fn a_status_line_after_a_question_leaves_the_question_to_be_judged() {
    let rows = [
        says("before", 1, 5),
        asks("ask", 10),
        says("question", 2, 20),
        says("ack", 3, 22),
    ];
    let window = window(&rows, None, &START, None, &[]);
    assert_eq!(window.new, ["question", "ack"]);
    assert_eq!(window.begins_ms, Some(5));
    let marked: Vec<_> = window
        .conversation
        .iter()
        .map(|m| (m["id"].as_str().unwrap(), m["new"] == true))
        .collect();
    assert_eq!(
        marked,
        [
            ("before", false),
            ("ask", false),
            ("question", true),
            ("ack", true)
        ]
    );
}

#[test]
fn a_reply_counts_whatever_began_its_turn_and_also_when_work_followed_it() {
    let mut question = says("question", 2, 20);
    let Entry::Reply(reply) = &mut question.entry else {
        unreachable!()
    };
    reply.origin = Origin::Trigger {
        name: "decision".into(),
    };
    question.commentary = true;
    let rows = [asks("ask", 10), question.clone(), says("ack", 2, 22)];
    assert_eq!(new_of(&rows, None, &START), ["question", "ack"]);
    // What another agent was told is not the user's to answer.
    question.coordination = Some("other".into());
    assert_eq!(new_of(&[question], None, &START), [""; 0]);
}

#[test]
fn nothing_is_left_to_judge_once_the_user_spoke() {
    let row = says("question", 2, 20);
    for after in [
        vec![asks("answer", 20)],
        vec![asks("answer", 21), says("answered", 3, 22)],
    ] {
        let rows = [vec![row.clone()], after].concat();
        assert_eq!(new_of(&rows, Some(3), &START), [""; 0]);
    }
    // A message that still waits to be read has no row yet.
    let waiting = |ms| Since { judged: None, ms };
    assert_eq!(
        new_of(std::slice::from_ref(&row), None, &waiting(20)),
        [""; 0]
    );
    assert_eq!(new_of(&[row], None, &waiting(19)), ["question"]);
}

#[test]
fn a_running_turn_and_a_judged_reply_are_not_judged() {
    let rows = [
        asks("ask", 10),
        says("one", 2, 20),
        says("two", 3, 30),
        says("three", 4, 40),
    ];
    let since = Since {
        judged: Some("one"),
        ms: 0,
    };
    assert_eq!(new_of(&rows, None, &since), ["two", "three"]);
    assert_eq!(new_of(&rows, Some(4), &since), ["two"]);
    assert_eq!(new_of(&rows[..2], None, &since), [""; 0]);
}

#[test]
fn a_note_is_judged_as_a_reply_is() {
    let note = |id: &str, turn, at| {
        let text = format!("text of {id}");
        let trace_id = None;
        let id = id.into();
        Versioned::of(
            Entry::Note(Note {
                id,
                turn,
                text,
                trace_id,
            }),
            1,
            at,
        )
    };
    // The turn answered another agent: the note is all the user was shown of it.
    let rows = [asks("ask", 10), note("note", 2, 15)];
    assert_eq!(new_of(&rows, None, &START), ["note"]);
    assert_eq!(new_of(&rows, Some(2), &START), [""; 0]);
    let rows = [note("a", 1, 5), says("b", 2, 20), note("c", 3, 30)];
    assert_eq!(new_of(&rows, None, &START), ["a", "b", "c"]);
    let since = Since {
        judged: Some("b"),
        ms: 0,
    };
    assert_eq!(new_of(&rows, None, &since), ["c"]);
}

#[test]
fn a_card_the_janitor_was_not_shown_and_a_used_reference_hold_a_card_back() {
    let mut book = ArtifactBook::new();
    let ask = Ask {
        title: "Approval".into(),
        question: json!("Ready?"),
        reference_id: "source".into(),
        ..Default::default()
    };
    let maker = Maker {
        agent_id: "a",
        session: "alice",
        persona: "Alice",
    };
    let mut ctx = Ctx {
        now_ms: 42,
        token_hex: &mut |n| "ab".repeat(n),
        taken: &|_| false,
        published: &Default::default(),
        elsewhere: &|_| false,
        page: &|_| None,
        body: &|_| None,
    };
    let mut made = book.ask(maker, &ask, &mut ctx).unwrap();
    let mut guard = DecisionGuard {
        conversation: "c".into(),
        head: 1,
        queue_revision: 0,
        shown: Vec::new(),
    };
    book.apply(&ArtifactBook::record(&made, 42));
    assert!(guard.covered(&book, "other", 43));
    guard.shown = DecisionGuard::open_in(&book, 43);
    assert!(!guard.covered(&book, "other", 44));
    assert!(guard.covered(&book, "source", 44));
    let words = at(&[("before", 41), ("after", 43)]);
    let shown = &open_cards::cards(&book, 1_000, 44, &words)[0];
    assert_eq!(shown["status"], "open");
    assert_eq!(shown["options"], json!(["Yes", "No"]));
    assert_eq!(shown["user_said_since"], json!(["after"]));
    assert_eq!(
        shown["decision_id"],
        json!(made.decision.as_ref().unwrap().decision_id)
    );

    let decision = made.decision.as_mut().unwrap();
    decision.status = "accepted".into();
    decision.resolved_choice = "accepted".into();
    decision.resolved_at = Some(50);
    book.apply(&ArtifactBook::record(&made, 50));
    assert!(guard.covered(&book, "source", 51));
    let ended = &open_cards::cards(&book, 45, 51, &[])[0];
    assert_eq!(ended["status"], "accepted");
    assert_eq!(ended["decision_id"], Value::Null);
    assert!(open_cards::cards(&book, 51, 52, &[]).is_empty());
}

#[test]
fn an_approval_carries_only_what_a_card_takes() {
    let mut answer = json!({"action":"create_decision","response_type":"approval","question":"Skal jeg sende?",
        "yes_label":"Send","title":" ","blocks_progress":true,"urgency":"high","payload":{"unsafe":true}});
    assert!(card(&answer).is_err());
    answer["title"] = json!("ø".repeat(300));
    let fields = card(&answer).unwrap();
    assert_eq!(fields["title"].as_str().unwrap().chars().count(), 120);
    assert_eq!(fields["yes_label"], "Send");
    assert_eq!(fields["urgency"], "time_sensitive");
    assert_eq!(fields["priority_reason"], answer["question"]);
    for absent in ["no_label", "options", "payload"] {
        assert!(!fields.contains_key(absent), "{absent}");
    }
    answer["action"] = json!("execute");
    assert!(card(&answer).is_err());
}

#[test]
fn a_choice_keeps_every_alternative_the_agent_offered() {
    let labels = |fields: &Map<String, Value>| -> Vec<String> {
        let options = fields["options"].as_array().unwrap();
        let label = |o: &Value| o["label"].as_str().unwrap().to_owned();
        options.iter().map(label).collect()
    };
    let mut answer = json!({"action":"create_decision","response_type":"single_choice",
        "title":"Choose a location","question":"Which region?","recommended_option_id":"east",
        "options":[{"id":"east","label":"East"},{"id":"east","label":"Skip for now"},
        {"id":"bad id","label":"Other"},{"id":"west","label":"West"}]});
    let fields = card(&answer).unwrap();
    assert_eq!(labels(&fields), ["East", "Skip for now", "Other"]);
    let ids = fields["options"].as_array().unwrap().iter();
    let ids: Vec<_> = ids.map(|o| o["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["east", "option_2", "option_3"]);
    assert_eq!(fields["context"], "\n+ West");
    assert_eq!(fields["recommended_option_id"], "east");
    assert_eq!(fields["allow_custom_text"], true);
    for bad in [
        Value::Null,
        json!("invalid"),
        json!([{"id":"east","label":"East"}]),
        json!([{"id":"east","label":"East"},{"id":"west"}]),
    ] {
        answer["options"] = bad;
        assert!(card(&answer).is_err());
    }
}

#[test]
fn what_was_said_to_another_agent_is_shown_only_from_a_new_form_on() {
    let to_agent = |id: &str, at| {
        let mut row = says(id, 2, at);
        row.coordination = Some("other".into());
        row
    };
    let rows = [
        asks("ask", 10),
        to_agent("before", 15),
        to_agent("after", 25),
    ];
    assert!(window(&rows, None, &START, None, &[]).new.is_empty());
    let window = window(&rows, None, &START, Some(20), &[]);
    assert!(window.new.is_empty());
    let last = window.conversation.last().unwrap();
    assert_eq!(window.conversation.len(), 2);
    assert_eq!(
        (&last["id"], &last["to_another_agent"]),
        (&json!("after"), &json!(true))
    );
    assert_eq!(last["new"], Value::Null);
}

/// What an agent published, as its book has it.
fn published(id: &str, at: i64, schema: Value) -> clarp_kernel::artifacts::Artifact {
    serde_json::from_value(json!({
        "artifact_id": id, "agent_id": "a", "session": "alice", "type": "html_form",
        "title": format!("The {id}"), "summary": "What it is about", "status": "ready",
        "reference_id": "", "payload": {"version": "1", "answer_schema": schema},
        "created_at": at, "updated_at": at,
    }))
    .unwrap()
}

#[test]
fn every_form_made_is_judged_once_its_turn_is_over_and_the_janitor_sees_what_it_asks() {
    let asks = json!({"type":"object","properties":{"menu":{"type":"string"}}});
    let nothing = clarp_kernel::artifacts::reports::read_only_schema();
    let mut running = published("running", 30, asks.clone());
    running.source_trace_id = "turn-3".into();
    let answered = {
        let mut form = published("answered", 25, asks.clone());
        form.submissions = vec![
            serde_json::from_value(json!({"submission_id":"s","version":"1",
            "payload_hash":"","synthesize_audio":false,"created_at":26}))
            .unwrap(),
        ];
        form
    };
    let book = ArtifactBook::from_artifacts(vec![
        published("old", 5, asks.clone()),
        published("plan", 20, asks),
        published("report", 21, nothing),
        answered,
        running,
    ]);
    let ids = |trace: Option<&str>| -> Vec<String> {
        let forms = made::forms_in(&book, trace, 10, 40);
        forms.iter().map(|f| f.artifact_id.clone()).collect()
    };
    assert_eq!(ids(Some("turn-3")), ["plan"]);
    assert_eq!(ids(None), ["plan", "running"]);

    let (rows, not_shown) = made::rows(&book, &["plan".into()], 20, 40);
    assert_eq!(not_shown, 0);
    let of = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(
        (&of("plan")["new"], &of("plan")["answered"]),
        (&json!(true), &json!(false))
    );
    assert!(
        of("plan")["answer_schema"]
            .as_str()
            .unwrap()
            .contains("menu")
    );
    assert_eq!(of("old")["new"], Value::Null);
    assert_eq!(of("answered")["answered"], true);
    assert_eq!(of("report")["type"], "report");
    assert_eq!(of("report")["takes_answers"], Value::Null);
}

#[test]
fn a_request_for_a_form_offers_no_answer_in_its_place() {
    let answer = json!({"action":"create_decision","response_type":"form","form_id":"plan",
        "title":"Choose the menus","question":"Which menus?","options":[{"id":"a","label":"A"}]});
    assert_eq!(verdict::form(&answer), Some("plan"));
    let fields = card(&answer).unwrap();
    assert_eq!(fields["response_type"], "text_input");
    assert!(!fields.contains_key("options"));
    assert_eq!(
        verdict::form(&json!({"response_type":"approval","form_id":"plan"})),
        None
    );
}

fn at(words: &[(&str, i64)]) -> Vec<(String, i64)> {
    let owned = words.iter().map(|(id, sent)| ((*id).to_owned(), *sent));
    owned.collect()
}

#[test]
fn only_words_said_with_a_card_open_are_a_reason_to_ask_about_it_and_only_once() {
    let mut read_late = asks("read-late", 60);
    let Entry::Message(message) = &mut read_late.entry else {
        unreachable!()
    };
    message.sent_at_ms = Some(15);
    let words = open_cards::words(&[says("reply", 1, 5), read_late, asks("after", 40)]);
    assert_eq!(words, at(&[("read-late", 15), ("after", 40)]));

    let mut judged = HashSet::new();
    let open = at(&[("d2", 30), ("d1", 20)]);
    let unjudged = |judged: &HashSet<String>, open: &[(String, i64)], started| {
        open_cards::unjudged(&words, open, judged, started)
    };
    // The one that waited was sent before the user had any card.
    assert_eq!(unjudged(&judged, &open, 0), ["after"]);
    assert_eq!(unjudged(&judged, &[], 0), [""; 0]);
    assert_eq!(unjudged(&judged, &open, 41), [""; 0]);
    judged.insert("after".to_owned());
    assert_eq!(unjudged(&judged, &open, 0), [""; 0]);
}

#[test]
fn words_to_hold_against_a_card_are_shown_however_far_back_they_are() {
    let mut rows = vec![says("old", 1, 1), asks("comment", 2)];
    rows.extend((3..30).map(|n| says(&format!("r{n}"), 2, n)));
    rows.push(asks("later", 30));
    let first = |unjudged: &[String]| {
        let window = window(&rows, None, &START, None, unjudged);
        assert!(window.new.is_empty());
        window.conversation[0]["id"].clone()
    };
    assert_eq!(first(&[]), "r21");
    assert_eq!(first(&["comment".into(), "later".into()]), "comment");
}

#[test]
fn what_waits_for_a_busy_agent_is_read_where_it_was_said() {
    let waiting = |id: &str, sent, origin| -> clarp_actor::Waiting {
        clarp_actor::Waiting {
            turn: clarp_kernel::turn::TurnId(9),
            message_id: id.into(),
            client_id: id.into(),
            told_id: id.into(),
            text: format!("text of {id}"),
            speak: false,
            accepted_at_ms: sent,
            admission: Default::default(),
            status: clarp_actor::QueueItemStatus::Queued,
            origin,
            sender_agent_id: None,
            read_together: false,
        }
    };
    let mut rows = vec![asks("ask", 10), says("one", 1, 20), says("two", 1, 40)];
    let trigger = Origin::Trigger {
        name: "goal".into(),
    };
    let queue = [
        waiting("ask", 10, Origin::User),
        waiting("comment", 30, Origin::User),
        waiting("wake", 31, trigger),
    ];
    open_cards::with_waiting(&mut rows, &queue);
    let ids: Vec<_> = rows.iter().map(|row| row.entry.id()).collect();
    assert_eq!(ids, ["ask", "one", "comment", "two"]);
    assert_eq!(new_of(&rows, None, &START), ["two"]);
    assert_eq!(
        open_cards::words(&rows),
        at(&[("ask", 10), ("comment", 30)])
    );
}

#[test]
fn an_answer_can_keep_or_withdraw_an_open_card_and_nothing_else() {
    let open = ["d1".to_owned(), "d2".to_owned()];
    let says = |cards: Value| {
        let answer = json!({"action": "ignore", "open_cards": cards});
        verdict::withdrawals(&answer, &open)
    };
    assert_eq!(says(Value::Null), Ok(vec![]));
    let both = json!([
        {"decision_id": "d1", "verdict": "keep", "reason": "Not spoken of"},
        {"decision_id": "d2", "verdict": "withdraw", "reason": "The trip is off"},
    ]);
    let taken = says(both).unwrap();
    assert_eq!(taken.len(), 1);
    assert_eq!(
        (&*taken[0].decision_id, &*taken[0].reason),
        ("d2", "The trip is off")
    );
    for bad in [
        json!([{"decision_id": "d1", "verdict": "accepted"}]),
        json!([{"decision_id": "d1"}]),
        json!([{"decision_id": "of-another-chat", "verdict": "withdraw"}]),
    ] {
        assert!(says(bad).is_err());
    }
}
