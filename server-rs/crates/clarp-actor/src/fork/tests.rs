use super::*;

/// A fork's record written before its replies were kept by the agent's own rules still
/// loads with them, and is written again under the same names.
#[test]
fn a_question_written_before_keeps_its_open_replies() {
    let before = json!({
        "turn": 4, "message_seq": 9, "stage": "running", "read": true, "offset": 120,
        "last_row": "r-2", "open": ["r-1", "r-2"], "open_worked": true,
        "said": "what is it", "replied": "this", "did": [], "stopped": false,
    });
    let mut asked: Asked = serde_json::from_value(before).unwrap();
    let again = serde_json::to_value(&asked).unwrap();
    assert_eq!(again["open"], json!(["r-1", "r-2"]));
    assert_eq!(again["open_worked"], json!(true));
    assert!(again.get("plan").is_none());
    // Work that comes makes them said along the way.
    assert_eq!(asked.open.work(), ["r-1", "r-2"]);
    // A record with neither, as the first ones were written, loads with nothing open.
    let first = json!({"turn": 1, "message_seq": 2, "stage": "waiting"});
    let asked: Asked = serde_json::from_value(first).unwrap();
    assert!(asked.open.is_empty());
}

#[test]
fn a_mixed_reminder_never_claims_every_message_was_answered() {
    let mut record: Record = serde_json::from_value(json!({
        "from":1, "state":"open", "asked":[
            {"turn":2, "message_seq":4, "stage":"answered", "replied":"Yes."},
            {"turn":3, "message_seq":6, "stage":"answered", "replied":"  "}
        ]
    }))
    .unwrap();
    let reminder = note(&record).unwrap();
    assert!(reminder.contains("MUST answer the user now"));
    assert!(!reminder.contains("answered the user in this chat"));
    record.asked[1].stopped = true;
    assert!(!note(&record).unwrap().contains("MUST answer"));
}

#[test]
fn a_note_holds_what_was_said_whole_and_says_what_it_leaves_out() {
    let plan = format!("{} The last step matters most.", "å".repeat(5_000));
    assert_eq!(for_the_note(&plan), plan);
    let endless = "å".repeat(NOTE_TEXT_MOST + 7);
    let cut = for_the_note(&endless);
    assert!(cut.ends_with("[cut here: 7 more characters stand in this chat]"));
}
