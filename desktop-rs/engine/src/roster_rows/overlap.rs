//! Deliver field events in between a row request and its response.
//! Hold the response by hand so overlap does not depend on machine load.
use super::*;
use serde_json::json;

fn event(value: Value) -> Object {
    value.as_object().cloned().expect("an object")
}

fn delayed() -> Engine {
    let mut engine = Engine::new(
        crate::Config {
            base_url: "http://127.0.0.1:9".into(),
            token: String::new(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        },
        || {},
    )
    .unwrap();
    engine.roster.apply_snapshot(&event(json!({"agents":[
        {"session":"p","agent_id":"p1","conversation_id":"one","latest_state_ts":100,
         "latest_state":"thinking","status_text":"Reading","busy":true,"turn_started_at":10,
         "last_message":"Original","head_revision":19},
        {"session":"h","agent_id":"h1","parent_agent_id":"p1","role":"helper","helper_state":"running"}
    ]})));
    engine.roster_rows.fields = true;
    engine.roster_rows.row = true;
    for session in ["h", "p"] {
        engine
            .roster_rows
            .in_flight
            .insert(session.into(), Reading::start(engine.roster.find(session)));
    }
    engine
}

fn helper_done(engine: &mut Engine) {
    engine.roster_event(&event(json!({"type":"agent-roster","kind":"helper-state","session":"h","agent_id":"h1",
        "fields":{"helper_state":"reported","archived_at":null},
        "parent":{"session":"p","agent_id":"p1","fields":{"running_children":0,"child_count":1,
            "background_jobs":{"count":0,"sub_agents":0},"latest_state":"idle","status_text":"Report ready"}}})));
}

#[test]
fn carried_updates_land_with_the_delayed_rows_without_another_read() {
    let mut e = delayed();
    helper_done(&mut e);
    for muted in [true, false, true] {
        e.roster_event(&event(
            json!({"kind":"mute-changed","session":"p","agent_id":"p1","fields":{"muted":muted}}),
        ));
    }
    e.roster_event(&event(
        json!({"kind":"chat_view","session":"h","agent_id":"h1","fields":{"chat_view":"session"}}),
    ));
    e.roster.apply_queue_event(&event(
        json!({"session":"p","queue_revision":9,"queue_depth":4}),
    ));
    e.roster.mark_unread("p");
    assert!(e.roster_rows_json(
        "agent-row:p",
        &event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one",
        "latest_state_ts":100,"latest_state":"thinking","busy":true,"turn_started_at":10,
        "avatar_symbol":"new","running_children":1,"background_jobs":{"count":1},"muted":false})
        )
    ));
    assert!(e.roster_rows_json(
        "agent-row:h",
        &event(
            json!({"session":"h","agent_id":"h1","role":"helper","parent_agent_id":"p1",
        "avatar_symbol":"other","helper_state":"running","chat_view":"conversation"})
        )
    ));
    let p = e.roster.find("p").unwrap();
    assert_eq!(
        (p.avatar_symbol.as_str(), p.status_text.as_str()),
        ("new", "Report ready")
    );
    assert_eq!(
        (p.child_count, p.running_children, p.background_job_count),
        (1, 0, 0)
    );
    assert!(!p.busy && p.turn_started_at.is_none() && p.muted && p.unread);
    assert_eq!(
        (p.queue_revision, p.queued_turn_count, p.head_revision),
        (9, 4, 19)
    );
    let h = e.roster.find("h").unwrap();
    assert_eq!(
        (
            h.avatar_symbol.as_str(),
            h.helper_state.as_str(),
            h.chat_view.as_str()
        ),
        ("other", "reported", "session")
    );
    assert!(e.roster_rows.in_flight.is_empty() && !e.snapshot_in_flight);
}

#[test]
fn newer_turn_state_wins_over_a_carried_helper_summary() {
    for from_event in [true, false] {
        let mut e = delayed();
        helper_done(&mut e);
        if from_event {
            e.roster.apply_state_event(&event(
                json!({"session":"p","kind":"thinking","status_text":"Next task","ts":200}),
            ));
        }
        let row = event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one",
            "latest_state_ts":if from_event { 100 } else { 200 }, "latest_state":"thinking",
            "status_text":if from_event { "Earlier task" } else { "Next task" }}),
        );
        e.roster_rows_json("agent-row:p", &row);
        let p = e.roster.find("p").unwrap();
        assert_eq!(
            (
                p.status_text.as_str(),
                p.latest_state_timestamp,
                p.child_count
            ),
            ("Next task", 200, 1)
        );
        assert!(p.busy);
    }
}

#[test]
fn a_second_invalidation_reads_once_more_without_showing_an_old_portrait() {
    let mut e = delayed();
    for _ in 0..3 {
        e.roster_event(&event(json!({"session":"p","kind":"portrait-selected"})));
    }
    let mut row = event(
        json!({"session":"p","agent_id":"p1","conversation_id":"one","avatar_symbol":"stale"}),
    );
    e.roster_rows_json("agent-row:p", &row);
    assert!(e.roster.find("p").unwrap().avatar_symbol.is_empty());
    assert!(!e.roster_rows.in_flight["p"].again);
    row.insert("avatar_symbol".into(), json!("current"));
    e.roster_rows_json("agent-row:p", &row);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
    assert_eq!(e.roster.find("p").unwrap().avatar_symbol, "current");
}

#[test]
fn a_fresh_snapshot_or_reconnect_retires_delayed_rows_and_their_updates() {
    for reconnect in [true, false] {
        let mut e = delayed();
        helper_done(&mut e);
        if reconnect {
            e.reset_roster_rows();
        } else {
            e.roster_rows.snapshot_received(&e.roster, false);
        }
        let current = event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one","status_text":"Fresh"}),
        );
        e.roster.apply_snapshot(&event(json!({"agents":[current]})));
        e.roster_rows_json(
            "agent-row:p",
            &event(
                json!({"session":"p","agent_id":"p1","conversation_id":"one","status_text":"Old"}),
            ),
        );
        assert_eq!(e.roster.find("p").unwrap().status_text, "Fresh");
        assert!(!e.roster_rows.in_flight.contains_key("p"));
    }
}

#[test]
fn a_reused_route_or_conversation_never_inherits_a_pending_patch() {
    for (session, owner, chat) in [("p", "p2", "one"), ("p", "p1", "two"), ("h", "h1", "")] {
        let mut e = delayed();
        helper_done(&mut e);
        e.snapshot_in_flight = true;
        e.roster_rows_json(
            "agent-row:p",
            &event(json!({"session":session,"agent_id":owner,"conversation_id":chat,"muted":true})),
        );
        assert!(e.snapshot_dirty);
        assert!(!e.roster.find(session).unwrap().muted);
    }
    let mut e = delayed();
    e.snapshot_in_flight = true;
    e.roster_event(&event(
        json!({"kind":"chat_view","session":"p","agent_id":"other","chat_view":"session",
        "fields":{"chat_view":"session","status_text":"Not theirs"}}),
    ));
    assert!(e.chat_view.outcomes.is_empty());
    assert!(e.roster.find("p").unwrap().chat_view.is_empty());
    assert_eq!(e.roster.find("p").unwrap().status_text, "Reading");
    assert!(e.snapshot_dirty);
}

#[test]
fn a_withheld_row_clears_earlier_words_before_reading_the_allowed_values() {
    let mut e = delayed();
    helper_done(&mut e);
    let row = event(
        json!({"session":"p","agent_id":"p1","conversation_id":"one","words_withheld":true,
        "latest_state_ts":90,"head_revision":12,"status_text":"","last_message":""}),
    );
    e.roster_rows_json("agent-row:p", &row);
    let p = e.roster.find("p").unwrap();
    assert!(p.status_text.is_empty() && p.last_message.is_empty());
    assert!(e.roster_rows.in_flight.contains_key("p"));
    e.roster_rows_json("agent-row:p", &row);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
}

#[test]
fn a_refused_row_discards_all_pending_fields_and_uses_the_scoped_list() {
    let mut e = delayed();
    helper_done(&mut e);
    e.snapshot_in_flight = true;
    assert!(e.roster_rows_failure("agent-row:p", 403));
    assert!(e.snapshot_dirty && !e.roster_rows.row);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
    e.snapshot_dirty = false;
    e.read_row("p");
    assert!(e.snapshot_dirty && !e.roster_rows.in_flight.contains_key("p"));
    e.roster_rows_json(
        "agent-row:p",
        &event(json!({
            "session":"p","agent_id":"p1","conversation_id":"one","status_text":"Delayed"
        })),
    );
    assert_eq!(e.roster.find("p").unwrap().status_text, "Report ready");
}

#[test]
fn an_unchanged_row_does_not_flash_back_or_notify_twice() {
    let mut e = delayed();
    helper_done(&mut e);
    e.changes.clear();
    e.roster_rows_json(
        "agent-row:h",
        &event(json!({"session":"h","agent_id":"h1",
        "role":"helper","parent_agent_id":"p1","helper_state":"running"})),
    );
    assert_eq!(e.roster.find("h").unwrap().helper_state, "reported");
    assert!(!e.changes.contains(&Change::Roster));
    assert!(!e.roster_rows.in_flight.contains_key("h"));
}

#[test]
fn an_active_only_snapshot_keeps_the_pending_archived_read() {
    let mut e = delayed();
    let row = json!({"session":"away","agent_id":"stored","archived_at":1});
    e.archived.apply_snapshot(&event(json!({"agents":[row]})));
    e.roster_rows
        .in_flight
        .insert("away".into(), Reading::start(e.archived.find("away")));
    e.roster_event(&event(
        json!({"kind":"mute-changed","session":"away","agent_id":"stored","fields":{"muted":true}}),
    ));
    e.roster_rows.snapshot_received(&e.roster, false);
    e.roster_rows_json(
        "agent-row:away",
        &event(json!({
            "session":"away","agent_id":"stored","archived_at":1,"avatar_symbol":"updated"
        })),
    );
    let kept = e.archived.find("away").unwrap();
    assert!(kept.muted);
    assert_eq!(kept.avatar_symbol, "updated");
    assert!(!e.roster_rows.in_flight.contains_key("away"));
}
