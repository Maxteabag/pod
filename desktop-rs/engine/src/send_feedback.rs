//! The clock belongs to one direct send on this Host. It never changes
//! the roster, queue, Stop permissions or the delivery receipt.
use std::time::Instant;

use clarp_core::json::Object;
use serde_json::Value;

use crate::{Change, Engine};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Preview(u64),
    Dispatched,
    Live,
}

pub(crate) struct Feedback {
    agent: String,
    client: String,
    trace: String,
    started: Instant,
    // Only the preview expires with the send timer. A real turn owns its
    // lifetime once it appears, even if it takes longer than the POST.
    source: Source,
}

impl Feedback {
    fn preview(&self) -> bool {
        matches!(self.source, Source::Preview(_))
    }
}

impl Engine {
    /// The send's trace and elapsed milliseconds, including the time before
    /// the Host took it up. Host clock corrections cannot move this backwards.
    pub fn send_feedback(&self, session: &str) -> Option<(&str, i64)> {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .send_feedback(local));
        let work = self.feedback.get(session)?;
        let agent = self.roster.find(session)?;
        if agent.agent_id != work.agent {
            return None;
        }
        if work.source == Source::Dispatched && !agent.busy {
            return None;
        }
        let active = self
            .live_view(session)
            .and_then(|v| v.turn())
            .filter(|turn| running(turn));
        if work.source == Source::Live && active.is_none() {
            return None;
        }
        // A snapshot may outrun both the dispatch and the HTTP answer.
        // Never apply the local time to an unidentified or different turn.
        if active.is_some_and(|turn| {
            turn.get("turn_id").and_then(Value::as_str) != Some(work.trace.as_str())
        }) {
            return None;
        }
        Some((&work.trace, work.started.elapsed().as_millis() as i64))
    }

    pub(crate) fn begin_feedback(
        &mut self,
        session: &str,
        client: &str,
        token: u64,
        body: &mut Value,
    ) {
        let Some(agent) = self.roster.find(session) else {
            return;
        };
        if !self.connected
            || body["hands_free"] == true
            || body["queue_if_busy"] == true
            || agent.busy
            || agent.queue_paused
            || agent.queued_turn_count > 0
            || self
                .live_view(session)
                .and_then(|v| v.turn())
                .is_some_and(running)
            || self
                .feedback
                .get(session)
                .is_some_and(|w| w.agent == agent.agent_id && w.preview())
        {
            return;
        }
        // Use the existing optional trace field so both orders of arrival
        // (live first or POST first) reuse exactly the same working row.
        // A direct dictation already has a trace. Keep that identity and
        // its independent transcription receipt exactly as supplied.
        let trace = if let Some(trace) = body["trace_id"].as_str().filter(|s| !s.is_empty()) {
            trace.to_owned()
        } else {
            body["trace_id"] = Value::String(client.to_owned());
            client.to_owned()
        };
        self.feedback.insert(
            session.to_owned(),
            Feedback {
                agent: agent.agent_id.clone(),
                client: client.to_owned(),
                trace,
                started: Instant::now(),
                source: Source::Preview(token),
            },
        );
        self.changes.push(Change::Live(session.to_owned()));
    }

    /// Prompt identity remains the client message even if an older Host
    /// assigns another trace. It does not confirm delivery.
    pub fn feedback_prompt(&self, session: &str) -> Option<(&str, &str)> {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .feedback_prompt(local));
        let (trace, _) = self.send_feedback(session)?;
        Some((&self.feedback.get(session)?.client, trace))
    }

    pub(crate) fn feedback_answer(&mut self, session: &str, client: &str, answer: &Object) {
        let other = |key: &str, expected: &str| {
            answer
                .get(key)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty() && s != expected)
        };
        if answer.get("queued").and_then(Value::as_bool) == Some(true)
            || other("session", session)
            || matches!(
                answer.get("while_busy").and_then(Value::as_str),
                Some("steer" | "after_turn")
            )
            || matches!(
                answer
                    .get("orchestrator")
                    .and_then(|route| route.get("action"))
                    .and_then(Value::as_str),
                Some("route" | "fallback")
            )
        {
            self.end_preview(session, client);
        } else if let Some(work) = self.feedback.get_mut(session)
            && work.client == client
            && work.preview()
            && let Some(trace) = answer
                .get("trace_id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            work.trace = trace.to_owned();
            self.feedback_live(session);
            self.changes.push(Change::Live(session.to_owned()));
        }
    }

    pub(crate) fn feedback_expired(&mut self, session: &str, client: &str, token: u64) {
        if self
            .feedback
            .get(session)
            .is_some_and(|w| w.source == Source::Preview(token))
        {
            self.end_preview(session, client);
        }
    }

    pub(crate) fn end_preview(&mut self, session: &str, client: &str) {
        if self
            .feedback
            .get(session)
            .is_some_and(|w| w.preview() && w.client == client)
        {
            self.feedback.remove(session);
            self.changes.push(Change::Live(session.to_owned()));
        }
    }

    pub(crate) fn feedback_state(&mut self, session: &str, event: &Object) {
        let Some(work) = self.feedback.get_mut(session) else {
            return;
        };
        if event
            .get("agent_id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty() && id != work.agent)
        {
            return;
        }
        let trace = event
            .get("trace_id")
            .or_else(|| event.get("detail")?.get("trace_id"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let state = event
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let same_client =
            event.get("client_msg_id").and_then(Value::as_str) == Some(work.client.as_str());
        if state == "thinking" && work.preview() && same_client {
            if !trace.is_empty() {
                work.trace = trace.to_owned();
            }
            // Dispatch itself is authoritative while the live snapshot
            // is in transit. It never confirms HTTP delivery.
            work.source = Source::Dispatched;
            self.feedback_live(session);
            self.changes.push(Change::Live(session.to_owned()));
            return;
        }
        let terminal = matches!(
            state,
            "done" | "idle" | "stopped" | "interrupted" | "failed"
        );
        // An untraced idle event from an earlier turn can be in flight
        // when the next bubble appears. Only a bound turn can end that way.
        if terminal && (trace == work.trace || same_client || (trace.is_empty() && !work.preview()))
        {
            self.feedback.remove(session);
            self.changes.push(Change::Live(session.to_owned()));
        }
    }

    pub(crate) fn feedback_live(&mut self, session: &str) {
        let Some(work) = self.feedback.get_mut(session) else {
            return;
        };
        let Some(turn) = self.live.views.get(session).and_then(|view| view.turn()) else {
            if work.source == Source::Live {
                self.feedback.remove(session);
            }
            return;
        };
        let same = turn.get("turn_id").and_then(Value::as_str) == Some(work.trace.as_str());
        if same && running(turn) {
            work.source = Source::Live;
        } else if same || work.source == Source::Live {
            // A snapshot of the previous settled turn must not cancel a new send.
            self.feedback.remove(session);
        }
    }

    pub(crate) fn stop_preview(&mut self, session: &str) {
        if self
            .feedback
            .get(session)
            .is_some_and(|work| work.preview())
        {
            self.feedback.remove(session);
            self.changes.push(Change::Live(session.to_owned()));
        }
    }

    pub(crate) fn drop_feedback(&mut self) {
        for (session, _) in self.feedback.drain() {
            self.changes.push(Change::Live(session));
        }
    }
}

fn running(turn: &Object) -> bool {
    matches!(
        turn.get("status").and_then(Value::as_str),
        Some("running") | None
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use clarp_core::{live::LiveView, protocol::Agent, roster::Roster, settings::Settings};
    use serde_json::json;

    fn engine() -> Engine {
        let mut engine = Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.connected = true;
        engine.live.enabled = true;
        engine.roster = Roster::from_agents(vec![
            Agent {
                session: "one".into(),
                ..Agent::default()
            },
            Agent {
                session: "two".into(),
                ..Agent::default()
            },
            Agent {
                session: "busy".into(),
                busy: true,
                ..Agent::default()
            },
            Agent {
                session: "paused".into(),
                queue_paused: true,
                ..Agent::default()
            },
        ]);
        engine
    }

    fn update(engine: &mut Engine, trace: &str, status: &str) {
        let mut view = LiveView::new();
        let snapshot = json!({"epoch":"epoch","lseq":1,"items":[],"activity":{},
            "turn":{"turn_id":trace,"status":status,"started_at_ms":1}});
        view.apply_snapshot(snapshot.as_object().unwrap());
        engine.live.views.insert("one".to_owned(), view);
        engine.feedback_live("one");
    }

    #[test]
    fn the_live_turn_owns_the_same_clock_even_if_it_beats_the_post() {
        let mut e = engine();
        let mut request = json!({});
        e.begin_feedback("one", "first", 1, &mut request);
        assert_eq!(request["trace_id"], "first");
        let clock = e.feedback["one"].started;
        update(&mut e, "previous", "completed");
        assert_eq!(e.feedback["one"].started, clock);
        update(&mut e, "first", "running");
        e.feedback_answer(
            "one",
            "first",
            json!({"queued":false,"trace_id":"first"})
                .as_object()
                .unwrap(),
        );
        e.feedback_expired("one", "first", 1);
        assert_eq!(e.feedback["one"].started, clock);
        e.begin_feedback("one", "second", 2, &mut json!({}));
        assert_eq!(e.send_feedback("one").unwrap().0, "first");
        update(&mut e, "first", "completed");
        assert!(e.send_feedback("one").is_none());
    }

    #[test]
    fn an_early_live_snapshot_can_bind_after_the_host_assigns_another_trace() {
        for dispatched in [true, false] {
            let mut e = engine();
            e.begin_feedback("one", "first", 1, &mut json!({}));
            let start = e.feedback["one"].started;
            update(&mut e, "assigned", "running");
            assert!(e.send_feedback("one").is_none());
            let receipt = json!({"kind":"thinking","client_msg_id":"first","trace_id":"assigned"});
            if dispatched {
                e.feedback_state("one", receipt.as_object().unwrap());
            } else {
                e.feedback_answer("one", "first", receipt.as_object().unwrap());
            }
            assert_eq!(e.feedback_prompt("one"), Some(("first", "assigned")));
            e.feedback_expired("one", "first", 1);
            assert_eq!(e.feedback["one"].started, start);
        }
    }

    #[test]
    fn failures_and_timeouts_never_clear_another_send() {
        let mut e = engine();
        e.begin_feedback("one", "first", 3, &mut json!({}));
        e.begin_feedback("two", "other", 4, &mut json!({}));
        e.end_preview("one", "first");
        e.begin_feedback("one", "first", 5, &mut json!({}));
        e.feedback_expired("one", "first", 3);
        e.feedback_state(
            "one",
            json!({"kind":"done","detail":{"trace_id":"old"}})
                .as_object()
                .unwrap(),
        );
        assert!(e.send_feedback("one").is_some());
        e.feedback_expired("one", "first", 5);
        assert!(e.send_feedback("one").is_none());
        assert!(e.send_feedback("two").is_some());
        e.live_stream_dropped();
        assert!(e.send_feedback("two").is_none());
    }

    #[test]
    fn a_missing_turn_or_replaced_agent_cannot_inherit_an_old_clock() {
        let mut e = engine();
        e.begin_feedback("one", "first", 1, &mut json!({}));
        e.live.views.insert("one".into(), LiveView::new());
        e.feedback_live("one");
        assert!(
            e.send_feedback("one").is_some(),
            "the idle snapshot can predate the send"
        );
        update(&mut e, "first", "running");
        e.live.views.insert("one".into(), LiveView::new());
        e.feedback_live("one");
        assert!(e.send_feedback("one").is_none());
        e.begin_feedback("one", "old", 2, &mut json!({}));
        e.roster = Roster::from_agents(vec![Agent {
            session: "one".into(),
            agent_id: "replacement".into(),
            ..Agent::default()
        }]);
        assert!(e.send_feedback("one").is_none());
        e.begin_feedback("one", "new", 3, &mut json!({}));
        assert_eq!(e.send_feedback("one").unwrap().0, "new");
    }

    #[test]
    fn dispatch_names_the_run_without_confirming_the_send() {
        let mut e = engine();
        e.begin_feedback("one", "first", 1, &mut json!({}));
        e.deliveries.insert("first".into(), ("one".into(), 1));
        for (client, expected) in [("earlier", "first"), ("first", "host-trace")] {
            let event = json!({"session":"one", "kind":"thinking","client_msg_id":client,"trace_id":"host-trace"});
            let event = event.as_object().unwrap();
            e.roster.apply_state_event(event);
            e.feedback_state("one", event);
            assert_eq!(e.feedback_prompt("one"), Some(("first", expected)));
        }
        // Simulate a live snapshot that is slower than the delivery timer.
        // A stale snapshot and a late HTTP echo cannot unbind the dispatch.
        update(&mut e, "previous", "completed");
        e.feedback_expired("one", "first", 1);
        e.feedback_answer(
            "one",
            "first",
            json!({"trace_id":"older"}).as_object().unwrap(),
        );
        assert_eq!(e.feedback_prompt("one"), Some(("first", "host-trace")));
        update(&mut e, "host-trace", "running");
        assert_eq!(e.feedback_prompt("one"), Some(("first", "host-trace")));
        assert!(e.deliveries.contains_key("first"));
        e.begin_feedback("two", "second", 2, &mut json!({}));
        e.stop_preview("two");
        assert!(e.send_feedback("two").is_none());
        e.stop_preview("one");
        assert!(
            e.send_feedback("one").is_some(),
            "a live turn waits for its real end"
        );
    }

    #[test]
    fn stale_state_before_dispatch_and_a_legacy_host_do_not_reset_the_clock() {
        let mut e = engine();
        e.live.enabled = false;
        e.begin_feedback("one", "first", 1, &mut json!({}));
        let clock = e.feedback["one"].started;
        for event in [
            json!({"kind":"idle"}),
            json!({"kind":"done","trace_id":"older"}),
            json!({"kind":"thinking","client_msg_id":"older","trace_id":"older"}),
        ] {
            e.feedback_state("one", event.as_object().unwrap());
            assert!(e.feedback["one"].preview());
        }
        e.roster = Roster::from_agents(vec![Agent {
            session: "one".into(),
            busy: true,
            ..Agent::default()
        }]);
        let dispatch = json!({"kind":"thinking","client_msg_id":"first","trace_id":"bound"});
        e.feedback_state("one", dispatch.as_object().unwrap());
        e.feedback_expired("one", "first", 1);
        assert_eq!(e.feedback_prompt("one"), Some(("first", "bound")));
        assert_eq!(e.feedback["one"].started, clock);
        e.feedback_state("one", json!({"kind":"done"}).as_object().unwrap());
        assert!(e.send_feedback("one").is_none());
    }

    #[test]
    fn a_late_failure_cannot_fail_a_new_attempt_for_the_same_bubble() {
        let mut e = engine();
        e.begin_feedback("one", "first", 2, &mut json!({}));
        e.deliveries.insert("first".into(), ("one".into(), 2));
        e.send_owners.insert(
            "first".into(),
            crate::SendOwner {
                session: "one".into(),
                unanswered: 2,
                latest: 2,
            },
        );
        e.send_in_flight.insert("one".into(), "first".into());
        e.handle_failure("send:1:first", "late", 500);
        assert_eq!(e.feedback_prompt("one"), Some(("first", "first")));
        assert_eq!(e.send_owners["first"].unanswered, 1);
        assert_eq!(e.deliveries["first"].1, 2);
        assert_eq!(e.send_in_flight["one"], "first");
        e.handle_failure("send:2:first", "new", 500);
        assert!(e.send_feedback("one").is_none());
        assert!(e.deliveries.is_empty() && e.send_in_flight.is_empty());
    }

    #[test]
    fn a_successful_retry_owns_delivery_when_an_old_error_arrives_last() {
        let mut e = engine();
        e.ensure_conversation("one");
        e.with_conversation("one", |c| c.add_optimistic("first", "hello"));
        e.begin_feedback("one", "first", 2, &mut json!({}));
        e.deliveries.insert("first".into(), ("one".into(), 2));
        e.send_owners.insert(
            "first".into(),
            crate::SendOwner {
                session: "one".into(),
                unanswered: 2,
                latest: 2,
            },
        );
        let received = json!({"trace_id":"bound","orchestrator":{"action":"direct"}});
        e.handle_json("send:2:first", received.as_object().unwrap());
        assert_eq!(e.feedback_prompt("one"), Some(("first", "bound")));
        e.handle_failure("send:1:first", "stale", 500);
        assert!(e.feedback_prompt("one").is_some());
        assert!(e.send_owners.is_empty() && e.deliveries.is_empty());
        let row = &e.conversation("one").unwrap().rows()[0];
        assert!(!row.pending && !row.delivery_failed);
    }

    #[test]
    fn direct_dictation_keeps_its_existing_trace_and_transcription() {
        let mut e = engine();
        let mut request = json!({"trace_id":"spoken","transcription_id":"dictation"});
        let original = request.clone();
        e.begin_feedback("one", "user", 7, &mut request);
        assert_eq!(e.feedback_prompt("one"), Some(("user", "spoken")));
        assert_eq!(request, original);
    }

    #[test]
    fn no_idle_preview_for_queue_or_routing() {
        let mut e = engine();
        for session in ["busy", "paused", "missing"] {
            e.begin_feedback(session, "first", 1, &mut json!({}));
            assert!(e.send_feedback(session).is_none());
        }
        for mut request in [
            json!({"queue_if_busy":true}),
            json!({"hands_free":true}),
            json!({"trace_id":"spoken", "hands_free":true}),
        ] {
            let original = request.clone();
            e.begin_feedback("one", "first", 1, &mut request);
            assert_eq!(request, original);
            assert!(e.send_feedback("one").is_none());
        }
        for answer in [
            json!({"queued":true}),
            json!({"session":"two"}),
            json!({"orchestrator":{"action":"route"}}),
        ] {
            e.begin_feedback("one", "first", 1, &mut json!({}));
            e.feedback_answer("one", "first", answer.as_object().unwrap());
            assert!(e.send_feedback("one").is_none());
        }
    }
}
