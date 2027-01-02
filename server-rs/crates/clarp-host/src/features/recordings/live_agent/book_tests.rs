use super::*;

fn segment(seq: u32, text: &str) -> Segment {
    Segment {
        seq,
        text: text.into(),
        start_ms: None,
        end_ms: None,
        speaker: None,
    }
}

fn action(id: &str, segment: Option<u32>, status: Status) -> Action {
    Action {
        id: id.into(),
        what: "open.video".into(),
        params: json!({}),
        segment,
        because: String::new(),
        chip: String::new(),
        card_revision: None,
        status,
        asks: None,
        undo: None,
        receipt: Value::Null,
        error: None,
        decided_at_ms: 1,
        changed_at_ms: 1,
    }
}

/// A recording that runs, with its Live Agent on.
fn recording() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE recordings(client_id TEXT);
         CREATE TABLE recording_sessions(id TEXT, client_id TEXT, title TEXT, mime TEXT,
            status TEXT, recording_id TEXT, created_at_ms INTEGER, updated_at_ms INTEGER,
            kind TEXT NOT NULL DEFAULT 'recording', context_json TEXT);
         INSERT INTO recording_sessions VALUES(
            'r', 'c', '', '', 'recording', NULL, 0, 0, 'recording', NULL);",
    )
    .unwrap();
    db.execute_batch(TABLES).unwrap();
    switch(&db, "r", true, "phone").unwrap();
    db
}

#[test]
fn only_new_or_corrected_words_ask_for_another_reading() {
    let db = recording();
    let hear = |segments: &[Segment]| hear(&db, "r", segments).unwrap().revision;
    assert_eq!(hear(&[segment(0, "One"), segment(1, "Too")]), 1);
    assert_eq!(hear(&[segment(1, "Too")]), 1, "sent again");
    assert_eq!(hear(&[]), 1);
    assert_eq!(hear(&[segment(1, "Two")]), 2, "corrected");
    let kept = segments(&db, "r").unwrap();
    assert_eq!(kept, [segment(0, "One"), segment(1, "Two")]);
}

#[test]
fn nothing_decided_is_done_once_the_user_stopped_it() {
    let db = recording();
    let revision = hear(&db, "r", &[segment(0, "One")]).unwrap().revision;
    switch(&db, "r", false, "phone").unwrap();
    assert!(hear(&db, "r", &[segment(1, "Two")]).is_err());
    assert!(
        !decided(
            &db,
            "r",
            (revision, Some(0)),
            &[action("a", Some(0), Status::Doing)]
        )
        .unwrap()
    );
    assert!(actions(&db, "r").unwrap().is_empty());

    switch(&db, "r", true, "phone").unwrap();
    assert!(
        decided(
            &db,
            "r",
            (revision, Some(0)),
            &[action("a", Some(0), Status::Doing)]
        )
        .unwrap()
    );
    assert_eq!(live(&db, "r").unwrap().judged, revision);
}

#[test]
fn what_was_asked_right_before_saving_is_still_done() {
    let db = recording();
    let heard = hear(&db, "r", &[segment(0, "One")]).unwrap();
    assert_eq!(heard.saved_at_ms, None);
    db.execute(
        "UPDATE recording_sessions SET status='finalized', updated_at_ms=7",
        [],
    )
    .unwrap();
    let during = [action("a", Some(0), Status::Doing)];
    assert!(decided(&db, "r", (heard.revision, Some(0)), &during).unwrap());
    let late = hear(&db, "r", &[segment(1, "Two")]).unwrap();
    assert_eq!((late.saved_at_ms, late.revision), (Some(7), 2));
    assert!(
        decided(
            &db,
            "r",
            (2, Some(1)),
            &[action("b", Some(1), Status::Doing)]
        )
        .unwrap()
    );
}

#[test]
fn what_was_being_done_at_a_stop_is_unknown_and_what_waited_still_waits() {
    let db = recording();
    let at = [
        action("a", None, Status::Doing),
        action("b", None, Status::Undoing),
        action("c", None, Status::Waiting),
    ];
    decided(&db, "r", (0, None), &at).unwrap();
    after_a_stop(&db).unwrap();
    let now: Vec<Status> = actions(&db, "r")
        .unwrap()
        .iter()
        .map(|a| a.status)
        .collect();
    assert_eq!(now, [Status::Unknown, Status::Unknown, Status::Waiting]);
}

#[test]
fn each_action_stands_after_the_words_that_asked_for_it() {
    let segments = [segment(0, "One"), segment(1, "Two")];
    let actions = [
        action("b", Some(1), Status::Applied),
        action("a", Some(0), Status::Applied),
        action("lost", Some(7), Status::Applied),
    ];
    let rows = timeline(&segments, &actions);
    let read: Vec<String> = rows
        .iter()
        .map(|row| match row["kind"].as_str() {
            Some("words") => row["text"].as_str().unwrap().to_owned(),
            _ => row["id"].as_str().unwrap().to_owned(),
        })
        .collect();
    assert_eq!(read, ["One", "a", "Two", "b", "lost"]);
}

#[test]
fn an_action_asked_for_in_unsettled_words_gets_the_segment_they_settle_in() {
    let db = recording();
    let placed = || -> Vec<Option<u32>> {
        let actions = actions(&db, "r").unwrap();
        actions.iter().map(|action| action.segment).collect()
    };
    let asked = action("a", None, Status::Doing);
    hear(&db, "r", &[segment(3, "One")]).unwrap();
    decided(&db, "r", (1, Some(3)), std::slice::from_ref(&asked)).unwrap();
    hear(&db, "r", &[segment(3, "Won")]).unwrap();
    assert_eq!(placed(), [None], "a correction is not where it was asked");
    hear(&db, "r", &[segment(6, "Three"), segment(5, "Two")]).unwrap();
    assert_eq!(placed(), [Some(5)]);
    // What came of it is written by one who read it before.
    keep(&db, &asked).unwrap();
    assert_eq!(placed(), [Some(5)]);
    // These words settled while the model read them.
    let late = [action("b", None, Status::Doing)];
    decided(&db, "r", (2, Some(5)), &late).unwrap();
    assert_eq!(placed(), [Some(5), Some(6)]);
}

#[test]
fn a_recording_thrown_away_leaves_no_words() {
    let db = recording();
    hear(&db, "r", &[segment(0, "One")]).unwrap();
    decided(
        &db,
        "r",
        (1, Some(0)),
        &[action("a", None, Status::Waiting)],
    )
    .unwrap();
    note(&db, "r", &check("quiet", Stage::Listener)).unwrap();
    forget(&db, "r").unwrap();
    assert!(live(&db, "r").is_err());
    assert!(segments(&db, "r").unwrap().is_empty() && actions(&db, "r").unwrap().is_empty());
    assert!(checks(&db, "r").unwrap().is_empty());
    // A model that was still reading answers after that.
    note(&db, "r", &check("late", Stage::Handler)).unwrap();
    assert!(checks(&db, "r").unwrap().is_empty());
}

fn check(id: &str, stage: Stage) -> Check {
    Check {
        id: id.into(),
        at_ms: 1,
        latency_ms: 1,
        stage,
        outcome: Outcome::Quiet,
        reason: "Only thinking aloud.".into(),
        segment: Some(0),
        excerpt: None,
        action_ids: Vec::new(),
    }
}

#[test]
fn the_newest_checks_are_kept_and_the_many_of_the_listener_leave_those_of_the_other() {
    let db = recording();
    switch(&db, "other", true, "phone").unwrap_err();
    note(&db, "r", &check("acted", Stage::Handler)).unwrap();
    for n in 0..=CHECKS_KEPT {
        note(&db, "r", &check(&n.to_string(), Stage::Listener)).unwrap();
    }
    let kept = checks(&db, "r").unwrap();
    assert_eq!(kept.len(), CHECKS_KEPT as usize + 1);
    assert_eq!(kept[0], check("acted", Stage::Handler));
    assert_eq!((&*kept[1].id, kept[1].stage), ("1", Stage::Listener));
}

#[test]
fn an_excerpt_is_the_end_of_what_was_said() {
    assert_eq!(excerpt(&[], " "), None);
    let settled = [segment(0, "One."), segment(1, "The fog\nis in.")];
    let short = excerpt(&settled, "and the");
    assert_eq!(short.as_deref(), Some("The fog is in. and the"));
    let long = excerpt(&settled, &"båten kommer ".repeat(30)).unwrap();
    assert!(
        long.starts_with("…båten ") || long.starts_with("…kommer "),
        "{long}"
    );
    assert!(long.ends_with("båten kommer") && long.chars().count() <= EXCERPT + 1);
}
