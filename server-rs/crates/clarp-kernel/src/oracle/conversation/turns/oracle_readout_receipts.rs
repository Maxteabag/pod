#![allow(clippy::unwrap_used)]

use super::*;

#[derive(Default)]
struct Queue {
    events: Vec<Value>,
    function: Option<String>,
}

impl Wire for Queue {
    fn voice(&mut self, event: Value) {
        self.events.push(event);
    }
    fn readout(&mut self, event: Value) -> Option<ReadoutWrite> {
        let id = event["event_id"].as_str().unwrap().to_owned();
        self.voice(event);
        Some(match &self.function {
            Some(function) => ReadoutWrite::Function(function.clone()),
            None => ReadoutWrite::Append(id),
        })
    }
    fn phone(&mut self, _: Value) {}
    fn hook(&mut self, _: Hook) {}
}

fn at(ms: i64) -> Now {
    Now { ms, wall_ms: ms }
}

fn call(saved: &Value, time: i64) -> Conversation {
    let work = ["a".to_owned(), "alias".to_owned()];
    let thread = Thread {
        thread_id: "thread",
        saved,
        work: &work,
        contexts: &[],
        told: &[],
    };
    Conversation::begin(
        Begin {
            provider_session: "provider",
            principal: "phone",
            contact: "demo",
            direct_prefix: "direct",
            strategy: Strategy::DirectContact,
            thread,
            ids: Ids::new(&format!("socket-{time}-")),
        },
        time,
    )
}

fn result(id: &str, bytes: usize) -> Delegation {
    serde_json::from_value(json!({
        "delegation_id":id,"owner_principal":"phone","trace_id":"trace","client_msg_id":"msg",
        "agent_id":"demo-id","session":"demo","backend_session_id":"backend",
        "request_text":"Report","status":"completed","result_message_id":"same-reply",
        "result_text":"a".repeat(bytes),"error":"","created_at":1,"updated_at":2,"delivered_at":null
    }))
    .unwrap()
}

fn advance(call: &mut Conversation, queue: &mut Queue, ms: i64) -> ReadoutWrite {
    let sound = json!({"type":"session.output_audio.delta","delta":"6AM="});
    call.voice(&sound, queue, at(ms - 1_600));
    call.tick(queue, at(ms));
    assert!(call.ticked(&[], None, queue, at(ms)).is_none());
    call.next_readout().unwrap().clone()
}

#[test]
fn a_failed_first_write_cannot_suppress_an_alias_and_a_written_one_is_told_once() {
    let saved = json!({"call_active_ms":0,"call_work":["a","alias"]});
    let mut c = call(&saved, 0);
    let rows = [result("a", 10), result("alias", 10)];
    let mut q = Queue::default();
    assert!(c.ticked(&rows, None, &mut q, at(1_000)).is_none());
    let first = c.next_readout().unwrap().clone();
    assert_eq!(c.pending().collect::<Vec<_>>(), ["a", "alias"]);
    assert!(c.ticked(&rows, None, &mut q, at(6_000)).is_none());
    assert_eq!(q.events.len(), 1);
    c.ends(at(7_000));
    let saved = c.to_keep().unwrap();
    assert_eq!(saved["results_sent"], json!([]));
    assert_eq!(saved["relay_cursors"], json!({}));
    assert_eq!(saved["forwarded_findings"], json!({}));

    let mut next = call(&saved, 7_001);
    assert!(next.ticked(&rows, None, &mut q, at(8_000)).is_none());
    next.readout_written(&first, at(8_001));
    assert!(next.active_relay().is_none());
    let written = next.next_readout().unwrap().clone();
    next.readout_written(&written, at(8_002));
    next.readout_written(&written, at(8_003));
    assert!(next.ticked(&rows, None, &mut q, at(13_000)).is_none());
    assert_eq!(q.events.len(), 2);
    assert_eq!(next.pending().count(), 0);
    let saved = next.to_keep().unwrap();
    assert_eq!(saved["relay_cursors"], json!({"a":1}));
    assert_eq!(saved["results_sent"], json!(["a", "alias"]));
    assert_eq!(
        saved["forwarded_findings"][finding_identity(&rows[0]).unwrap()],
        "a"
    );
}

#[test]
fn a_row_that_cannot_be_rendered_is_seen_but_never_reported_as_sent() {
    let mut c = call(&json!({"call_active_ms":0,"call_work":["a"]}), 0);
    let mut row = result("a", 1);
    row.session = "s".repeat(APPEND_CHARS);
    let mut q = Queue::default();
    assert!(c.ticked(&[row], None, &mut q, at(1_000)).is_none());
    assert!(q.events.is_empty() && c.results_seen().contains("a"));
    c.ends(at(1_001));
    assert_eq!(c.to_keep().unwrap()["results_sent"], json!([]));
}

#[test]
fn a_cancelled_last_part_preserves_the_previous_write_across_reconnect() {
    let saved = json!({"call_active_ms":0,"call_work":["a"]});
    let mut c = call(&saved, 0);
    let rows = [result("a", 1_500)];
    let mut q = Queue::default();
    assert!(c.ticked(&rows, None, &mut q, at(1_000)).is_none());
    let first = c.next_readout().unwrap().clone();
    c.readout_written(&first, at(1_100));
    let before = c.to_keep().unwrap();
    assert_eq!(before["relay_cursors"], json!({"a":1}));
    let second = advance(&mut c, &mut q, 4_000);
    assert!(
        q.events[1]["content"]
            .as_str()
            .unwrap()
            .contains("part 2 of 2")
    );
    assert_eq!(c.active_relay().unwrap().next, 1);
    c.handoff_hold();
    c.handoff_resume();
    c.readout_written(&second, at(4_100));
    c.ends(at(4_200));
    let saved = c.to_keep().unwrap();
    assert_eq!(saved["relay_cursors"], before["relay_cursors"]);
    assert_eq!(saved["forwarded_findings"], before["forwarded_findings"]);
    assert_eq!(saved["results_sent"], json!([]));
    let mut resumed = call(&saved, 4_201);
    assert!(resumed.ticked(&rows, None, &mut q, at(5_000)).is_none());
    assert!(
        q.events[2]["content"]
            .as_str()
            .unwrap()
            .contains("part 2 of 2")
    );
    let write = resumed.next_readout().unwrap().clone();
    resumed.readout_written(&write, at(5_100));
    assert_eq!(resumed.to_keep().unwrap()["results_sent"], json!(["a"]));
}

#[test]
fn a_pause_after_eight_parts_and_a_requested_restart_both_wait_for_their_writes() {
    let saved = json!({"call_active_ms":0,"call_work":["a"]});
    let mut c = call(&saved, 0);
    let rows = [result("a", 12_000)];
    let mut q = Queue::default();
    assert!(c.ticked(&rows, None, &mut q, at(1_000)).is_none());
    let first = c.next_readout().unwrap().clone();
    c.readout_written(&first, at(1_100));
    for n in 2..8 {
        let write = advance(&mut c, &mut q, n * 2_000);
        c.readout_written(&write, at(n * 2_000 + 1));
    }
    let eighth = advance(&mut c, &mut q, 16_000);
    let before = c.to_keep().unwrap();
    assert_eq!(before["relay_cursors"]["a"], 7);
    assert!(before.get("silenced_results").is_none());
    c.readout_written(&eighth, at(16_001));
    let paused = c.to_keep().unwrap();
    assert_eq!(paused["relay_cursors"]["a"], 8);
    assert_eq!(paused["silenced_results"], json!(["a"]));

    let read = (&json!("a"), &json!(1), &json!(true));
    assert!(c.read_result(read, &rows, &mut q, at(17_000)));
    let restart = c.next_readout().unwrap().clone();
    c.discard_readout(&restart);
    c.readout_written(&restart, at(17_001));
    let relay = c.active_relay().unwrap();
    assert_eq!(
        (relay.next, relay.sent, relay.auto, relay.verbatim),
        (8, 8, 8, false)
    );
    c.ends(at(18_000));
    let ended = c.to_keep().unwrap();
    assert_eq!(ended["relay_cursors"], paused["relay_cursors"]);
    assert_eq!(ended["silenced_results"], paused["silenced_results"]);
}

#[test]
fn two_reads_advance_together_only_when_they_share_a_provider_write() {
    let saved = json!({"call_active_ms":0,"call_work":["a"]});
    let rows = [result("a", 1_500)];
    for combined in [false, true] {
        let mut c = call(&saved, 0);
        let mut q = Queue {
            function: combined.then(|| "outer".to_owned()),
            ..Queue::default()
        };
        for id in [json!("a"), Value::Null] {
            assert!(c.read_result((&id, &Value::Null, &Value::Null), &rows, &mut q, at(1)));
        }
        assert!(
            q.events[0]["content"]
                .as_str()
                .unwrap()
                .contains("part 1 of 2")
        );
        assert!(
            q.events[1]["content"]
                .as_str()
                .unwrap()
                .contains("part 2 of 2")
        );
        assert!(c.active_relay().is_none());
        let write = c.next_readout().unwrap().clone();
        c.readout_written(&write, at(2));
        assert_eq!(c.next_readout().is_none(), combined);
        c.ends(at(3));
        let kept = c.to_keep().unwrap();
        assert_eq!(kept["relay_cursors"]["a"], if combined { 2 } else { 1 });
        assert_eq!(
            kept["results_sent"],
            if combined { json!(["a"]) } else { json!([]) }
        );
    }
}

#[test]
fn a_later_stop_still_holds_the_remainder_of_a_buffered_manual_read() {
    let saved = json!({"call_active_ms":0,"call_work":["a"]});
    let mut c = call(&saved, 0);
    let rows = [result("a", 1_500)];
    let mut q = Queue::default();
    assert!(c.read_result(
        (&json!("a"), &Value::Null, &Value::Null),
        &rows,
        &mut q,
        at(1)
    ));
    let write = c.next_readout().unwrap().clone();
    c.supersede("demo", &rows, at(2));
    c.readout_written(&write, at(3));
    assert!(c.active_relay().unwrap().held);
    let saved = c.to_keep().unwrap();
    assert_eq!(saved["silenced_results"], json!(["a"]));
    assert_eq!(saved["relay_cursors"]["a"], 1);
}

#[test]
fn a_cancelled_new_transcript_keeps_the_previous_text_and_live_cursor() {
    let mut c = call(&Value::Null, 0);
    let mut q = Queue {
        function: Some("first".into()),
        ..Queue::default()
    };
    let text = |suffix: &str| {
        json!({
            "agent":"demo", "messages":[{"role":"assistant", "timestamp":"now",
            "text":format!("{} {suffix}", "x".repeat(1_400))}]
        })
    };
    c.deliver_tool_output("read_agent_transcript", &text("old ending"), &mut q, at(1))
        .unwrap();
    let first = c.next_readout().unwrap().clone();
    c.readout_written(&first, at(2));
    let previous = c.active_relay().unwrap().clone();
    assert_eq!(previous.next, 1);

    q.function = Some("second".into());
    c.deliver_tool_output("read_agent_transcript", &text("new ending"), &mut q, at(3))
        .unwrap();
    let second = c.next_readout().unwrap().clone();
    let latest = (&Value::Null, &Value::Null, &Value::Null);
    assert!(c.read_result(latest, &[], &mut q, at(4)));
    assert!(
        q.events[2]["content"]
            .as_str()
            .unwrap()
            .contains("new ending")
    );
    assert_eq!(c.active_relay(), Some(&previous));

    c.handoff_hold();
    c.handoff_resume();
    c.readout_written(&second, at(5));
    assert_eq!(c.active_relay(), Some(&previous));
    q.function = Some("third".into());
    assert!(c.read_result(latest, &[], &mut q, at(6)));
    assert!(
        q.events[3]["content"]
            .as_str()
            .unwrap()
            .contains("old ending")
    );
}
