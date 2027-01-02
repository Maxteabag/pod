//! A live turn that is over beside a transcript that leaves it out: `/log`
//! is read without the Host's own turns (a check-in, a watcher), and `/live`
//! shows the last turn whatever began it.

use clarp_core::history_fold;
use clarp_core::json::Object;
use clarp_core::live::LiveView;
use clarp_core::live_present::{Options, present};
use clarp_core::protocol::Message;
use serde_json::{Value, json};

const CHAT: &str = "chat-1";

fn object(value: Value) -> Object {
    value.as_object().cloned().unwrap()
}

fn row(id: &str, role: &str, turn: &str, text: &str) -> Message {
    Message::from_json(&object(json!({"id": id, "role": role, "trace_id": turn, "text": text, "timestamp": "2026-11-20T10:00:00Z",
        "phase": if role == "user" { "" } else { "final" }})))
}

fn said() -> Vec<Message> {
    vec![row("u-1", "user", "asked", "Is the build green?"), row("r-1", "assistant", "asked", "It is green.")]
}

fn message(turn: &str, name: &str, phase: &str, ordinal: i64) -> Value {
    json!({"id": format!("{turn}-{name}"), "turn_id": turn, "kind": "message", "status": "completed", "phase": phase, "ordinal": ordinal,
        "row_id": format!("row-{name}"), "text": "Nothing has changed."})
}

/// A turn with one command and what it `said`. `closed`: the revision that
/// ended it, where the Host names one.
fn turn(id: &str, status: &str, closed: Option<i64>) -> Object {
    let mut turn = json!({"turn_id": id, "status": status, "started_at_ms": 1_795_255_200_000_i64});
    if let Some(revision) = closed {
        turn["head_revision"] = json!(revision);
    }
    object(json!({"epoch": "e", "lseq": 1, "conv": CHAT, "turn": turn, "items": [
        {"id": format!("{id}-tool"), "turn_id": id, "kind": "tool", "status": "completed", "ordinal": 1,
         "tool": {"call_id": format!("{id}-call"), "category": "exec", "label": "make check"}},
        message(id, "said", "final", 2)]}))
}

fn shown(view: &LiveView, rows: &[Message]) -> Vec<String> {
    present(view, rows, &Options::default()).entries.into_iter().map(|entry| entry.key).collect()
}

const ALL: [&str; 2] = ["live:fold:check", "live:check-said"];

#[test]
fn what_the_transcript_leaves_out_goes_once_it_was_read_past_the_end_of_the_turn() {
    let mut view = LiveView::new();
    view.apply_snapshot(&turn("check", "completed", Some(9)));
    assert_eq!(shown(&view, &said()), ALL, "nothing was read yet");
    assert!(!view.log_read(CHAT, 8));
    assert_eq!(shown(&view, &said()), ALL, "the row of its reply may be late");
    assert!(!view.log_read("another", 40));
    assert_eq!(shown(&view, &said()), ALL, "another conversation knows nothing of it");
    let generation = view.generation();
    assert!(view.log_read(CHAT, 9) && view.generation() > generation, "a read without a new row is enough");
    assert!(shown(&view, &said()).is_empty());
    assert!(!view.log_read(CHAT, 12), "once");
}

/// The person wrote into such a turn: what it answered since is theirs.
#[test]
fn a_turn_that_has_rows_keeps_its_work_and_the_replies_that_have_one() {
    let mut told = turn("check", "completed", Some(9));
    let items = told["items"].as_array_mut().unwrap();
    items.push(message("check", "aside", "commentary", 3));
    items.push(message("check", "answer", "final", 4));
    let mut view = LiveView::new();
    view.apply_snapshot(&told);
    let mut rows = said();
    rows.push(row("u-2", "user", "check", "Still green?"));
    rows.push(row("row-answer", "assistant", "check", "Nothing has changed."));
    assert!(shown(&view, &rows).contains(&"live:check-said".to_owned()));
    view.log_read(CHAT, 9);
    assert_eq!(shown(&view, &rows), ["live:fold:check", "live:check-answer"]);
    let open = Options { expanded: ["live:fold:check".to_owned()].into(), ..Options::default() };
    let keys: Vec<String> = present(&view, &rows, &open).entries.into_iter().map(|entry| entry.key).collect();
    assert!(keys.contains(&"live:check-aside".to_owned()), "what it said along the way stays in its work: {keys:?}");
}

#[test]
fn a_reply_kept_beside_the_next_turn_waits_for_its_row_and_no_longer() {
    let mut view = LiveView::new();
    view.apply_snapshot(&turn("asked", "completed", Some(9)));
    let mut next = turn("next", "running", None);
    next["lseq"] = json!(2);
    view.apply_snapshot(&next);
    let rows = &said()[..1];
    let kept = |view: &LiveView| history_fold::present(rows, Some(view), &history_fold::Options::default()).folds.len();
    view.log_read(CHAT, 8);
    assert_eq!(kept(&view), 1);
    view.log_read(CHAT, 9);
    assert_eq!(kept(&view), 0, "the transcript has no such row");
}

#[test]
fn a_host_that_names_no_revision_is_asked_once_more_when_the_chat_opens() {
    let mut view = LiveView::new();
    view.log_asked();
    view.apply_snapshot(&turn("check", "completed", None));
    assert!(!view.log_read(CHAT, 9));
    assert_eq!(shown(&view, &said()), ALL, "that read began before the turn was known to be over");
    assert!(!view.wants_log(|id| id == "row-said"), "its reply is there");
    assert!(view.wants_log(|_| false));
    view.log_asked();
    assert!(!view.wants_log(|_| false), "once");
    assert!(view.log_read(CHAT, 9));
    assert!(shown(&view, &said()).is_empty());
    assert!(!view.wants_log(|_| false));
}

#[test]
fn a_turn_that_ran_here_keeps_its_reply_where_no_revision_is_named() {
    let mut view = LiveView::new();
    view.apply_snapshot(&turn("check", "running", None));
    let over = json!({"epoch": "e", "lseq": 2, "ops": [{"op": "turn", "conv": CHAT, "turn": {"turn_id": "check", "status": "completed"}}]});
    view.apply_event(&object(over));
    assert!(!view.wants_log(|_| false));
    view.log_asked();
    assert!(!view.log_read(CHAT, 9));
    assert_eq!(shown(&view, &said()), ALL);
}
