//! Deliver field events in between a row request and its response.
//! Hold the response by hand so overlap does not depend on machine load.
use super::*;
use serde_json::json;

pub(super) fn event(value: Value) -> Object {
    value.as_object().cloned().expect("an object")
}

impl RosterRows {
    pub(super) fn reply_tag(&self, session: &str) -> String {
        // The fixtures install the first held request at generation zero.
        // A replay after retirement must still carry that original number.
        let request = self.in_flight.get(session).map_or(0, |read| read.request);
        format!("{TAG}{request}:{session}")
    }
}

pub(super) fn delayed() -> Engine {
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
        &e.roster_rows.reply_tag("p"),
        &event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one",
        "latest_state_ts":100,"latest_state":"thinking","busy":true,"turn_started_at":10,
        "avatar_symbol":"new","running_children":1,"background_jobs":{"count":1},"muted":false})
        )
    ));
    assert!(e.roster_rows_json(
        &e.roster_rows.reply_tag("h"),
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
                json!({"session":"p","kind":"thinking","status_text":"Next task","ts":200,
                    "audience":"agents","sender_name":"Elin"}),
            ));
        }
        let row = event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one",
            "latest_state_ts":if from_event { 100 } else { 200 }, "latest_state":"thinking",
            "status_text":if from_event { "Earlier task" } else { "Next task" }}),
        );
        e.roster_rows_json(&e.roster_rows.reply_tag("p"), &row);
        if !from_event {
            // The newer turn may have preceded or followed the helper.
            assert!(e.roster_rows.in_flight.contains_key("p"));
            let mut current = row.clone();
            current.insert("child_count".into(), json!(1));
            e.roster_rows_json(&e.roster_rows.reply_tag("p"), &current);
        }
        assert!(!e.roster_rows.in_flight.contains_key("p"));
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
        if from_event {
            assert_eq!(
                (p.working_audience.as_str(), p.working_with.as_str()),
                ("agents", "Elin")
            );
        }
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
    e.roster_rows_json(&e.roster_rows.reply_tag("p"), &row);
    assert!(e.roster.find("p").unwrap().avatar_symbol.is_empty());
    assert!(!e.roster_rows.in_flight["p"].again);
    row.insert("avatar_symbol".into(), json!("current"));
    e.roster_rows_json(&e.roster_rows.reply_tag("p"), &row);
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
        }
        // The helper updated state at 100. A snapshot without a timestamp
        // is older than that state and must not replace it.
        let current = event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one","status_text":"Fresh",
                   "latest_state_ts":101,"avatar_symbol":"current"}),
        );
        e.roster.apply_snapshot(&event(json!({"agents":[current]})));
        if !reconnect {
            e.roster_rows.snapshot_received(&e.roster, false);
        }
        assert_eq!(e.roster.find("p").unwrap().status_text, "Fresh");
        e.roster_rows_json(
            &e.roster_rows.reply_tag("p"),
            &event(
                json!({"session":"p","agent_id":"p1","conversation_id":"one","status_text":"Old",
                       "latest_state_ts":100,"avatar_symbol":"obsolete"}),
            ),
        );
        assert_eq!(e.roster.find("p").unwrap().status_text, "Fresh");
        assert_eq!(e.roster.find("p").unwrap().avatar_symbol, "current");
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
            &e.roster_rows.reply_tag("p"),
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
fn a_withheld_row_keeps_only_the_allowed_counts_without_another_read() {
    let mut e = delayed();
    helper_done(&mut e);
    let row = event(
        json!({"session":"p","agent_id":"p1","conversation_id":"one","words_withheld":true,
        "latest_state_ts":90,"head_revision":12,"status_text":"","last_message":""}),
    );
    e.roster_rows_json(&e.roster_rows.reply_tag("p"), &row);
    let p = e.roster.find("p").unwrap();
    assert!(p.status_text.is_empty() && p.last_message.is_empty());
    assert_eq!(p.child_count, 1);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
}

#[test]
fn a_refused_row_discards_all_pending_fields_and_uses_the_scoped_list() {
    let mut e = delayed();
    helper_done(&mut e);
    e.snapshot_in_flight = true;
    assert!(e.roster_rows_failure(&e.roster_rows.reply_tag("p"), 403));
    assert!(e.snapshot_dirty && !e.roster_rows.row);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
    e.snapshot_dirty = false;
    e.read_row("p");
    assert!(e.snapshot_dirty && !e.roster_rows.in_flight.contains_key("p"));
    e.roster_rows_json(
        &e.roster_rows.reply_tag("p"),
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
        &e.roster_rows.reply_tag("h"),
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
        &e.roster_rows.reply_tag("away"),
        &event(json!({
            "session":"away","agent_id":"stored","archived_at":1,"avatar_symbol":"updated"
        })),
    );
    let kept = e.archived.find("away").unwrap();
    assert!(kept.muted);
    assert_eq!(kept.avatar_symbol, "updated");
    assert!(!e.roster_rows.in_flight.contains_key("away"));
}

#[test]
fn a_masked_parent_stays_blank_across_a_delayed_read_and_snapshot() {
    let mut e = delayed();
    let old = json!({"session":"p","agent_id":"p1","conversation_id":"one","status_text":"Before",
        "last_message":"Preview","last_message_preview":{"kind":"text","text":"Before"},
        "last_completed_message":"Before","cwd":"/work","head_revision":19,"latest_state_ts":100});
    e.roster.patch_row("p", &event(old.clone()));
    e.snapshot_in_flight = true;
    e.roster_event(&event(json!({"kind":"helper-state","session":"h","agent_id":"h1",
        "fields":{"helper_state":"reported"},
        "parent":{"agent_id":"p1","session":"p","words_withheld":true,"fields":{"status_text":"","child_count":1}}})));
    let blank = |e: &Engine| {
        let p = e.roster.find("p").unwrap();
        assert!(
            p.status_text.is_empty()
                && p.last_message.is_empty()
                && p.last_message_preview.is_none()
        );
        assert!(p.last_completed_message.is_empty() && p.working_directory.is_empty());
    };
    blank(&e);
    assert!(e.roster_rows.in_flight["p"].narrowed);
    assert!(!e.roster_rows.in_flight["h"].narrowed);
    let list =
        event(json!({"agents":[old,{"session":"h","agent_id":"h1","last_message":"Other"}]}));
    let scoped = e.roster_rows.scoped_snapshot(&list, false);
    assert!(scoped["agents"][0]["words_withheld"] == true);
    assert!(scoped["agents"][0]["last_message"].is_null());
    assert_eq!(scoped["agents"][1]["last_message"], "Other");

    e.roster_rows_json(&e.roster_rows.reply_tag("p"), &event(old));
    blank(&e);
    assert!(e.roster_rows.in_flight.contains_key("p"));
    e.roster_event(&event(
        json!({"kind":"mute-changed","session":"p","agent_id":"p1",
        "words_withheld":true,"fields":{"muted":true}}),
    ));
    e.roster_rows_json(
        &e.roster_rows.reply_tag("p"),
        &event(json!({"session":"p","agent_id":"p1",
        "conversation_id":"one","words_withheld":true,"muted":false})),
    );
    blank(&e);
    assert!(e.roster.find("p").unwrap().muted);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
}

#[test]
fn a_preview_replaces_old_parts_and_a_later_restriction_masks_the_preview() {
    let mut e = delayed();
    e.roster.patch_row(
        "p",
        &event(json!({"last_message_preview":{"kind":"text","text":"Original"}})),
    );
    e.roster_event(&event(
        json!({"kind":"preview","session":"p","agent_id":"p1",
        "fields":{"head_revision":20,"conversation_id":"one","last_message":"Next"}}),
    ));
    let p = e.roster.find("p").unwrap();
    assert!(p.last_message_preview.is_none());
    assert_eq!(p.last_message, "Next");
    e.roster_event(&event(
        json!({"kind":"preview","session":"p","agent_id":"p1",
        "words_withheld":true,"fields":{"head_revision":18,"last_message":""}}),
    ));
    assert!(e.roster.find("p").unwrap().last_message.is_empty());
    e.roster_rows_json(
        &e.roster_rows.reply_tag("p"),
        &event(json!({"session":"p","agent_id":"p1",
        "conversation_id":"one","last_message":"Before","head_revision":20})),
    );
    assert!(e.roster.find("p").unwrap().last_message.is_empty());
}

#[test]
fn a_stall_start_and_an_explicit_clear_survive_a_delayed_row() {
    for was_stalled in [false, true] {
        let mut e = delayed();
        e.roster.set_stall_feature(true);
        let old = event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one",
            "latest_state":"thinking","latest_state_ts":100,
            "stalled_since":was_stalled.then_some(31),"stalled_action":was_stalled.then_some("stop")}),
        );
        e.roster.patch_row("p", &old);
        e.roster_event(&event(
            json!({"kind":"mute-changed","session":"p","agent_id":"p1",
            "fields":{"muted":true}}),
        ));
        e.handle_event(&event(
            json!({"type":"agent-activity","session":"p","agent_id":"p1",
            "activity_status":"running","stalled_since":(!was_stalled).then_some(44),
            "stalled_action":(!was_stalled).then_some("stop")}),
        ));
        e.roster_rows_json(&e.roster_rows.reply_tag("p"), &old);
        let p = e.roster.find("p").unwrap();
        assert_eq!(p.stalled_since, (!was_stalled).then_some(44));
        assert_eq!(
            p.stalled_action.as_deref(),
            (!was_stalled).then_some("stop")
        );
        assert_eq!(
            clarp_core::stall::stop_offered(p),
            (!was_stalled).then_some(44)
        );
        assert!(p.muted && !e.roster_rows.in_flight.contains_key("p"));
    }
}

#[test]
fn a_helper_summary_can_also_follow_the_newer_turn_seen_in_a_get() {
    let mut e = delayed();
    helper_done(&mut e);
    let delayed = event(
        json!({"session":"p","agent_id":"p1","conversation_id":"one",
        "latest_state_ts":200,"latest_state":"thinking","status_text":"Earlier task"}),
    );
    e.roster_rows_json(&e.roster_rows.reply_tag("p"), &delayed);
    assert!(e.roster_rows.in_flight.contains_key("p"));
    assert_eq!(e.roster.find("p").unwrap().status_text, "Report ready");
    e.roster_rows_json(
        &e.roster_rows.reply_tag("p"),
        &event(json!({"session":"p","agent_id":"p1",
        "conversation_id":"one","latest_state_ts":200,"latest_state":"idle",
        "status_text":"Report ready","child_count":1})),
    );
    assert_eq!(e.roster.find("p").unwrap().status_text, "Report ready");
    assert!(!e.roster_rows.in_flight.contains_key("p"));
}

#[test]
fn overlapping_reads_do_not_starve_an_unknown_row_or_repeat_a_covered_change() {
    let mut e = delayed();
    e.roster_rows
        .in_flight
        .insert("unknown".into(), Reading::start(None));
    e.read_row("unknown");
    e.snapshot_in_flight = true;
    e.roster_rows_json(
        &e.roster_rows.reply_tag("unknown"),
        &event(json!({"session":"unknown","agent_id":"new"})),
    );
    assert!(e.snapshot_dirty && !e.roster_rows.in_flight.contains_key("unknown"));
    for failed in [false, true] {
        let mut e = delayed();
        e.read_row("p");
        e.roster_rows.snapshot_received(&e.roster, false);
        if failed {
            e.roster_rows_failure(&e.roster_rows.reply_tag("p"), 503);
        } else {
            e.roster_rows_json(
                &e.roster_rows.reply_tag("p"),
                &event(json!({"session":"p","agent_id":"p1","conversation_id":"one"})),
            );
        }
        assert!(!e.roster_rows.in_flight.contains_key("p") && !e.snapshot_in_flight);
    }
    let mut e = delayed();
    e.roster_rows.snapshot_received(&e.roster, false);
    e.read_row("p");
    e.roster_rows_json(
        &e.roster_rows.reply_tag("p"),
        &event(json!({"session":"p","agent_id":"p1","conversation_id":"one"})),
    );
    assert!(
        e.roster_rows.in_flight.contains_key("p"),
        "only the later change needs a new read"
    );
}

#[test]
fn a_recycled_name_drops_earlier_notifications_queue_and_state() {
    let mut e = delayed();
    e.handle_event(&event(
        json!({"type":"user-notification","session":"p","agent_id":"p1","unread":true}),
    ));
    assert!(e.roster.find("p").unwrap().unread);
    e.roster.apply_snapshot(&event(json!({"agents":[{"session":"p","agent_id":"p2","queue_revision":1,"latest_state":"idle"}]})));
    e.restore_notification_badges();
    e.handle_event(&event(json!({"type":"queue-updated","session":"p","agent_id":"p1","queue_revision":99,"queue_depth":3})));
    e.handle_event(&event(
        json!({"type":"agent-state","session":"p","agent_id":"p1","kind":"thinking","ts":1000}),
    ));
    e.handle_event(&event(
        json!({"type":"user-notification","session":"p","agent_id":"p1","unread":true}),
    ));
    let p = e.roster.find("p").unwrap();
    assert!(!p.unread && !p.busy);
    assert_eq!(p.queue_revision, 1);
    e.handle_event(&event(json!({"type":"queue-updated","session":"p","agent_id":"p2","queue_revision":2,"queue_depth":1})));
    assert_eq!(e.roster.find("p").unwrap().queued_turn_count, 1);
    e.roster.apply_queue_event(&event(
        json!({"session":"later","agent_id":"old","queue_revision":55,"queue_depth":3}),
    ));
    e.roster.apply_snapshot(&event(
        json!({"agents":[{"session":"later","agent_id":"fresh","queue_revision":4}]}),
    ));
    assert_eq!(e.roster.find("later").unwrap().queue_revision, 4);
}

#[test]
fn changing_host_retires_old_row_reads_before_credentials_arrive() {
    let mut e = delayed();
    e.api
        .set_endpoint(url::Url::parse("http://127.0.0.1:9").unwrap(), "fixture");
    assert!(e.api.resolve("/agents/p").is_some());
    e.set_base_url("http://127.0.0.1:8");
    assert!(e.api.resolve("/agents/p").is_none());
    assert!(e.roster_rows.in_flight.is_empty());
    e.roster_rows_json(
        &e.roster_rows.reply_tag("p"),
        &event(json!({"session":"p","agent_id":"p1","conversation_id":"one"})),
    );
    e.request_snapshot();
    assert!(!e.snapshot_in_flight && !e.snapshot_scheduled);
    assert!(e.roster.find("p").is_none());
}

#[test]
fn later_archive_pages_preserve_changes_and_cover_only_the_rows_they_refresh() {
    let mut e = delayed();
    e.snapshot_without_archived = true;
    let first = json!({"session":"away","archived_at":2,"agent_id":"old","last_message":"Earlier"});
    let next = json!({"session":"also","archived_at":3,"agent_id":"second"});
    let tag = |e: &Engine, mode: &str| format!("archived-agents:{}:{mode}", e.archived_generation);
    e.handle_json(
        &tag(&e, "reset"),
        &event(json!({"agents":[first],"next_cursor":"more","total":2})),
    );
    e.roster_rows
        .in_flight
        .insert("away".into(), Reading::start(e.archived.find("away")));
    e.roster_event(&event(
        json!({"session":"away","agent_id":"old","kind":"mute-changed","fields":{"muted":true}}),
    ));
    e.roster_rows_json(
        &e.roster_rows.reply_tag("away"),
        &event(json!({"session":"away","agent_id":"old",
        "archived_at":2,"words_withheld":true,"last_message":""})),
    );
    e.handle_json(&tag(&e, "more"), &event(json!({"agents":[next],"total":2})));
    let visible = e.archived.find("away").unwrap();
    assert!(visible.muted && visible.last_message.is_empty());
    assert_eq!(e.archived.len(), 2);
    e.note_archive_mutation("also", false);
    assert!(e.archived.find("away").unwrap().last_message.is_empty());
    e.roster_rows
        .in_flight
        .insert("away".into(), Reading::start(e.archived.find("away")));
    e.handle_json(&tag(&e,"reset"), &event(json!({"agents":[{"session":"away","agent_id":"old","archived_at":2,"last_message":"Current"}]})));
    e.roster_rows_json(&e.roster_rows.reply_tag("away"), &event(first));
    assert_eq!(e.archived.find("away").unwrap().last_message, "Current");
}

#[test]
fn changing_conversations_does_not_carry_a_stalled_turn_to_the_empty_chat() {
    let mut e = delayed();
    e.roster.set_stall_feature(true);
    e.roster.apply_activity_event(&event(
        json!({"session":"p","stalled_since":44,"stalled_action":"stop"}),
    ));
    e.roster
        .apply_snapshot(&event(json!({"agents":[{"session":"p","agent_id":"p1",
        "conversation_id":"new","latest_state":"idle","latest_state_ts":0}]})));
    let row = e.roster.find("p").unwrap();
    assert!(!row.busy && row.status_text.is_empty() && row.last_message.is_empty());
    assert!(row.stalled_since.is_none() && row.stalled_action.is_none());
}

#[test]
fn a_duplicate_archive_item_can_narrow_visibility_without_replaying_the_page() {
    let mut e = delayed();
    e.snapshot_without_archived = true;
    let first =
        json!({"session":"away","archived_at":1,"agent_id":"prev","last_message":"Earlier"});
    let generation = e.archived_generation;
    e.handle_json(
        &format!("archived-agents:{generation}:reset"),
        &event(json!({"agents":[first],"next_cursor":"more","total":2})),
    );
    e.roster_event(&event(
        json!({"session":"away","kind":"mute-changed","fields":{"muted":true}}),
    ));
    e.handle_json(&format!("archived-agents:{generation}:more"),&event(json!({"agents":[
        {"session":"away","agent_id":"prev","archived_at":1,"words_withheld":true,"last_message":""},
        {"session":"other","agent_id":"s2","archived_at":2}
    ],"total":2})));
    assert_eq!(e.archived.len(), 2);
    let away = e.archived.find("away").unwrap();
    assert!(away.last_message.is_empty() && away.muted);
}
