//! Replies crossing a change of reader, Host, agent or conversation.
use super::overlap::{delayed, event};
use super::*;
use clarp_core::transcript_cache::TranscriptCache;
use serde_json::json;

#[test]
fn a_restricted_preview_retires_a_finished_save_and_its_queued_replacement() {
    let dir = std::env::temp_dir().join(format!("row-cache-{}", uuid::Uuid::new_v4()));
    let cache = TranscriptCache::new(&dir);
    let mut e = delayed();
    let host = e.cache_key.clone();
    e.transcript_cache = Some(cache.clone());
    let roster = event(
        json!({"agents":[{"session":"p","agent_id":"p1","conversation_id":"one","last_message":"Original"}]}),
    );
    cache.save_roster(&host, &roster).unwrap();
    cache
        .save(
            &host,
            "p",
            &event(json!({"turns":[{"id":"old","text":"Original"}]})),
        )
        .unwrap();
    cache
        .save(
            &host,
            "other",
            &event(json!({"turns":[{"id":"kept","text":"Other"}]})),
        )
        .unwrap();
    let old_write = cache
        .clone()
        .prepare_roster_save(host.clone(), roster.clone());
    e.roster_saved = true;
    e.roster_event(&event(
        json!({"session":"p","agent_id":"p1","kind":"preview",
        "words_withheld":true,"fields":{"head_revision":19,"last_message":""}}),
    ));
    assert!(!e.roster_saved);
    assert!(cache.load_roster(&host).is_empty() && cache.load(&host, "p").is_empty());
    old_write().unwrap();
    let after_restart = TranscriptCache::new(&dir);
    assert!(after_restart.load_roster(&host).is_empty());
    assert!(!after_restart.load(&host, "other").is_empty());
    let waiting = cache.clone().prepare_roster_save(host.clone(), roster);
    let masked = event(json!({"agents":[{"session":"p","words_withheld":true,"last_message":""}]}));
    after_restart.save_roster(&host, &masked).unwrap();
    waiting().unwrap();
    assert_eq!(after_restart.load_roster(&host), masked);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_new_owners_first_alert_waits_for_identification_and_is_delivered_once() {
    let mut e = delayed();
    e.snapshot_generation = 7;
    e.snapshot_in_flight = true;
    e.handle_event(&event(
        json!({"type":"user-notification","notification_id":"only",
        "unread":true,"session":"p","agent_id":"p2"}),
    ));
    assert!(!e.roster.find("p").unwrap().unread && e.snapshot_dirty);
    e.resume_notifications(Some(7));
    assert!(!e.roster.find("p").unwrap().unread);
    e.roster
        .apply_snapshot(&event(json!({"agents":[{"session":"p","agent_id":"p2"}]})));
    e.resume_notifications(Some(8));
    assert!(e.roster.find("p").unwrap().unread);
    e.roster.clear_unread("p");
    e.resume_notifications(Some(9));
    assert!(!e.roster.find("p").unwrap().unread);
    e.restored_from_cache = true;
    e.roster
        .apply_snapshot(&event(json!({"agents":[{"session":"p","agent_id":"p1"}]})));
    e.restore_notification_badges();
    assert!(
        !e.roster.find("p").unwrap().unread,
        "another owner is still in the startup cache"
    );
    e.restored_from_cache = false;
    e.roster
        .apply_snapshot(&event(json!({"agents":[{"session":"p","agent_id":"p2"}]})));
    e.restore_notification_badges();
    assert!(
        e.roster.find("p").unwrap().unread,
        "the live owner gets its unread badge"
    );
}

#[test]
fn a_delayed_restricted_row_preserves_the_current_availability_and_no_words() {
    for (now, before) in [("unresponsive", "ok"), ("ok", "unresponsive")] {
        let mut e = delayed();
        e.roster.set_availability_feature(true);
        e.roster_event(&event(
            json!({"kind":"availability","session":"p","agent_id":"p1","words_withheld":true,
            "fields":{"availability":{"state":now,"text":"","last_alive_ms":123}}}),
        ));
        let row = event(
            json!({"session":"p","agent_id":"p1","conversation_id":"one","words_withheld":true,
            "availability":{"state":before}}),
        );
        e.roster_rows_json(&e.roster_rows.reply_tag("p"), &row);
        assert!(!e.roster_rows.in_flight.contains_key("p"));
        let warning = e.roster.find("p").unwrap().availability.as_ref();
        if now == "ok" {
            assert!(warning.is_none());
        } else {
            let warning = warning.unwrap();
            assert_eq!(warning.state, clarp_core::availability::State::Unresponsive);
            assert_eq!(warning.last_alive_ms, Some(123));
            assert!(warning.text.is_empty());
        }
    }
}

#[test]
fn a_preview_can_rotate_the_chat_before_the_full_snapshot() {
    let mut e = delayed();
    e.roster.set_stall_feature(true);
    e.roster.apply_activity_event(&event(
        json!({"session":"p","stalled_since":44,"stalled_action":"stop"}),
    ));
    let fresh = json!({"session":"p","agent_id":"p1","conversation_id":"two","latest_state":"idle",
        "head_revision":1,"latest_state_ts":0,"last_message":"First"});
    e.roster_event(&event(
        json!({"kind":"preview","session":"p","agent_id":"p1","fields":fresh}),
    ));
    let assert_idle = |e: &Engine| {
        let p = e.roster.find("p").unwrap();
        assert_eq!(
            (
                p.conversation_id.as_str(),
                p.latest_state_timestamp,
                p.head_revision
            ),
            ("two", 0, 1)
        );
        assert!(
            !p.busy
                && p.status_text.is_empty()
                && p.stalled_since.is_none()
                && p.turn_started_at.is_none()
        );
        assert_eq!(p.last_message, "First");
    };
    assert_idle(&e);
    e.roster.apply_snapshot(&event(json!({"agents":[fresh]})));
    assert_idle(&e);
}

#[test]
fn a_page_started_before_a_row_change_cannot_retire_or_overwrite_the_newer_read() {
    for page_first in [true, false] {
        let mut e = delayed();
        e.snapshot_without_archived = true;
        let old = json!({"session":"away","agent_id":"s1","archived_at":1,"avatar_symbol":"old"});
        let page = event(json!({"agents":[old]}));
        e.archived.apply_snapshot(&page);
        e.archived_loading = true;
        let tag = format!("archived-agents:{}:reset", e.archived_generation);
        e.roster_event(&event(
            json!({"kind":"portrait-selected","session":"away","agent_id":"s1"}),
        ));
        if page_first {
            e.handle_json(&tag, &page);
        }
        e.roster_rows_json(
            &e.roster_rows.reply_tag("away"),
            &event(
                json!({"session":"away","agent_id":"s1","archived_at":1,"avatar_symbol":"changed"}),
            ),
        );
        if !page_first {
            e.handle_json(&tag, &page);
        }
        assert_eq!(e.archived.find("away").unwrap().avatar_symbol, "changed");
    }
}

#[test]
fn queued_http_and_stream_messages_expire_with_the_old_endpoint() {
    let mut e = delayed();
    let old = e.api.media_generation();
    e.sender
        .send(crate::Message::Reply(
            e.api.reply_scope(),
            clarp_net::ApiReply::Json {
                tag: format!("server-info:{old}"),
                object: event(json!({"server_id":"previous","name":"Previous Host"})).into(),
            },
        ))
        .unwrap();
    e.sender
        .send(crate::Message::Sse(
            old,
            e.api.scope(),
            clarp_net::SseSignal::Event(event(json!({
                "type":"agent-state","session":"p","kind":"thinking","status_text":"Old Host"
            }))),
        ))
        .unwrap();
    e.set_base_url("http://127.0.0.1:8");
    e.api
        .set_endpoint(url::Url::parse("http://127.0.0.1:8").unwrap(), "fixture");
    e.roster_rows.awaiting_endpoint = false;
    e.roster.apply_snapshot(&event(
        json!({"agents":[{"session":"p","agent_id":"next","latest_state":"idle"}]}),
    ));
    e.pump();
    assert_ne!(e.server_id, "previous");
    assert_ne!(e.server_name, "Previous Host");
    assert!(!e.roster.find("p").unwrap().busy);
    assert!(e.roster.find("p").unwrap().status_text.is_empty());
}

#[test]
fn a_late_row_cannot_consume_the_new_read_of_the_same_chat_after_reconnect() {
    let mut e = delayed();
    let old = e.roster_rows.reply_tag("p");
    e.reset_roster_rows();
    e.roster_rows.row = true;
    e.read_row("p");
    let new = e.roster_rows.reply_tag("p");
    assert_ne!(old, new);
    let mut row = event(json!({
        "session":"p", "agent_id":"p1", "conversation_id":"one", "avatar_symbol":"old"
    }));
    e.roster_rows_json(&old, &row);
    e.roster_rows_failure(&old, 403);
    assert!(e.roster_rows.row && e.roster_rows.in_flight.contains_key("p"));
    assert!(e.roster.find("p").unwrap().avatar_symbol.is_empty());
    row.insert("avatar_symbol".into(), json!("current"));
    e.roster_rows_json(&new, &row);
    assert!(!e.roster_rows.in_flight.contains_key("p"));
    assert_eq!(e.roster.find("p").unwrap().avatar_symbol, "current");
}

#[test]
fn a_replacements_deferred_alert_keeps_its_badge_but_loses_withheld_text() {
    let mut e = delayed();
    e.snapshot_in_flight = true;
    e.handle_event(&event(json!({
        "type":"user-notification", "notification_id":"replacement", "event":"reply",
        "session":"p", "agent_id":"p2", "unread":true, "alert":true, "preview":"private"
    })));
    let roster = event(json!({"agents":[{"session":"p","agent_id":"p2","words_withheld":true}]}));
    e.list_visibility(&roster);
    e.roster.apply_snapshot(&roster);
    e.resume_notifications(Some(e.snapshot_generation + 1));
    assert!(e.roster.find("p").unwrap().unread);
    assert!(!e.changes.iter().any(|c| matches!(c, Change::Notification(_))));
}

#[test]
fn masked_reset_spares_neither_a_read_before_a_mute_nor_a_late_readable_reply() {
    for read_before_page in [true, false] {
        let mut e = delayed();
        e.snapshot_without_archived = true;
        let row =
            json!({"session":"away","agent_id":"old","archived_at":1,"last_message":"Visible"});
        e.archived.apply_snapshot(&event(json!({"agents":[row]})));
        if read_before_page {
            e.roster_rows
                .in_flight
                .insert("away".into(), Reading::start(e.archived.find("away")));
        }
        e.roster_rows.archive_started();
        e.archived_loading = true;
        if !read_before_page {
            e.read_row("away");
        }
        e.roster_event(&event(json!({"kind":"mute-changed","agent_id":"old","session":"away","fields":{"muted":true}})));
        let tag = format!("archived-agents:{}:reset", e.archived_generation);
        e.handle_json(
            &tag,
            &event(
                json!({"agents":[{"session":"away","agent_id":"old","archived_at":1,
            "words_withheld":true,"last_message":""}]}),
            ),
        );
        assert!(e.roster_rows.withheld.contains("away"));
        let read = &e.roster_rows.in_flight["away"];
        assert_eq!(read.superseded, read_before_page);
        assert!(read.narrowed);
        e.roster_rows_json(&e.roster_rows.reply_tag("away"), &event(row));
        assert!(e.archived.find("away").unwrap().last_message.is_empty());
        assert!(e.roster_rows.withheld.contains("away"));
    }
}

#[test]
fn changed_visibility_protects_both_cache_keys_and_a_cancelled_timer_stays_cancelled() {
    for peer in [false, true] {
        let dir = std::env::temp_dir().join(format!("key-{}", uuid::Uuid::new_v4()));
        let cache = TranscriptCache::new(&dir);
        let mut e = delayed();
        let url = e.base_url.clone();
        let stable = "clarp-server:known";
        if peer {
            e.cache_key = stable.into();
            e.server_id = "known".into();
        } else {
            clarp_core::hosts::remember(&mut e.settings, &url, "Known");
            clarp_core::hosts::set_identity(&mut e.settings, &url, "Known", "known");
        }
        e.transcript_cache = Some(cache.clone());
        let text = event(json!({"agents":[{"session":"p","last_message":"Visible"}]}));
        for key in [url.as_str(), stable, "unrelated"] {
            cache.save_roster(key, &text).unwrap();
            cache.save(key, "p", &text).unwrap();
            cache.save(key, "other", &text).unwrap();
        }
        e.apply_log(
            "p",
            &event(json!({"conversation_id":"one","latest_revision":19,
            "turns":[{"id":"old","role":"user","text":"Visible","revision":19}]})),
            clarp_core::conversation::LoadKind::Tail,
        );
        e.cache_save_due.insert("p".into());
        e.roster_event(&event(json!({"kind":"preview","session":"p","words_withheld":true,"fields":{"last_message":""}})));
        assert!(!e.cache_save_due.contains("p"));
        for key in [url.as_str(), stable] {
            assert!(cache.load_roster(key).is_empty() && cache.load(key, "p").is_empty());
            assert!(!cache.load(key, "other").is_empty());
        }
        assert!(
            !cache.load_roster("unrelated").is_empty() && !cache.load("unrelated", "p").is_empty()
        );
        e.roster_rows.withheld.clear();
        e.cache_saved_version.clear();
        e.roster
            .patch_row("p", &event(json!({"latest_state":"idle"})));
        let token = std::sync::Arc::new(cache.writer(&e.cache_key));
        e.cache_save_token = Some(token.clone());
        e.cache_save_due("p", token);
        assert!(!e.cache_saved_version.contains_key("p"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn a_replacement_alert_waits_across_a_prior_archive_and_respects_a_later_read() {
    for read in [false, true] {
        let mut e = delayed();
        e.server_id = "known".into();
        e.notifications_server_info(&event(
            json!({"capabilities":{"features":["notification_events"]}}),
        ));
        assert!(e.notification_events_offered());
        e.roster.apply_snapshot(&event(json!({"agents":[]})));
        e.archived.apply_snapshot(&event(
            json!({"agents":[{"session":"p","agent_id":"p1","archived_at":1}]}),
        ));
        e.snapshot_in_flight = true;
        e.handle_event(&event(
            json!({"type":"user-notification","session":"p","agent_id":"p2",
            "notification_id":"only","alert":true,"unread":true,"preview":"New owner",
            "order_epoch":"one","event_at_ms":42,"event_seq":3}),
        ));
        if read {
            e.handle_event(&event(
                json!({"type":"agent-focus","session":"p","agent_id":"p2",
                "order_epoch":"one","read_through_ms":42,"read_through_seq":3}),
            ));
        }
        e.roster
            .apply_snapshot(&event(json!({"agents":[{"session":"p","agent_id":"p2"}]})));
        e.changes.clear();
        e.resume_notifications(Some(e.snapshot_generation + 1));
        assert_eq!(e.roster.find("p").unwrap().unread, !read);
        assert_eq!(
            e.changes
                .iter()
                .any(|c| matches!(c, Change::Notification(_))),
            !read
        );
    }
}

#[test]
fn a_reconnect_keeps_queued_alerts_only_for_the_same_credentials() {
    for same in [false, true] {
        let mut e = delayed();
        let base = url::Url::parse(&e.base_url).unwrap();
        e.api.set_endpoint(base.clone(), "old");
        let generation = e.api.media_generation();
        let scope = e.api.scope();
        e.sender
            .send(crate::Message::Sse(
                generation,
                scope,
                clarp_net::SseSignal::Event(event(json!({
                    "type":"user-notification","session":"p","agent_id":"p1","unread":true,
                    "preview":"First alert","notification_id":"queued"
                }))),
            ))
            .unwrap();
        e.api.set_endpoint(base, if same { "old" } else { "new" });
        assert_ne!(generation, e.api.media_generation());
        assert_eq!(scope == e.api.scope(), same);
        e.pump();
        assert_eq!(e.roster.find("p").unwrap().unread, same);
    }
}

#[test]
fn a_host_change_retires_the_outstanding_room_read_and_refresh_timer() {
    let mut e = delayed();
    e.rooms_in_flight = true;
    e.rooms_dirty = true;
    let before = e.rooms_refresh;
    e.set_base_url("http://127.0.0.1:8");
    assert_ne!(e.rooms_refresh, before);
    assert!(!e.rooms_in_flight && !e.rooms_dirty);
    e.token = "fresh".into();
    e.load_agent_conversations();
    assert!(!e.rooms_in_flight);
    e.roster_rows.awaiting_endpoint = false;
    e.load_agent_conversations();
    assert!(e.rooms_in_flight);
}

fn identified_reader() -> Engine {
    let mut e = delayed();
    let base = url::Url::parse(&e.base_url).unwrap();
    e.token = "initial".into();
    e.api.set_endpoint(base, &e.token);
    e.server_id = "known".into();
    e.notifications_server_info(&event(
        json!({"capabilities":{"features":["notification_events"]}}),
    ));
    assert!(e.notification_events_offered());
    e
}

#[test]
fn reconnect_keeps_order_for_an_enqueued_alert_and_its_covering_read() {
    for read_queued in [false, true] {
        let mut e = identified_reader();
        let generation = e.api.media_generation();
        let scope = e.api.scope();
        let send = |e: &Engine, value: Value| {
            e.sender
                .send(crate::Message::Sse(
                    generation,
                    scope,
                    clarp_net::SseSignal::Event(event(value)),
                ))
                .unwrap()
        };
        send(
            &e,
            json!({"type":"user-notification","session":"p","agent_id":"p1",
            "notification_id":"before-read","unread":true,"preview":"Ready","alert":true,
            "order_epoch":"one","event_at_ms":42,"event_seq":3}),
        );
        let read = json!({"type":"chat-read","session":"p","agent_id":"p1",
            "order_epoch":"one","read_through_ms":42,"read_through_seq":3});
        if read_queued {
            send(&e, read.clone());
        }
        e.reconnect();
        assert!(e.server_id.is_empty());
        assert_eq!(e.api.scope(), scope);
        assert_ne!(e.api.media_generation(), generation);
        e.pump();
        if !read_queued {
            assert!(e.roster.find("p").unwrap().unread);
            e.server_id = "known".into();
            e.handle_event(&event(read));
        }
        assert!(!e.roster.find("p").unwrap().unread);
        e.restore_notification_badges();
        assert!(!e.roster.find("p").unwrap().unread);
    }
}

#[test]
fn an_alert_waiting_for_an_owner_does_not_cross_a_new_credentials_scope() {
    for same in [true, false] {
        let mut e = identified_reader();
        e.snapshot_in_flight = true;
        e.handle_event(&event(
            json!({"type":"user-notification","session":"p","agent_id":"replacement",
            "notification_id":"wait","unread":true,"alert":true,"preview":"Before reconnect",
            "order_epoch":"one","event_at_ms":42,"event_seq":2}),
        ));
        let old = e.api.scope();
        let base = e.base_url.clone();
        e.connect_to_server(&base, if same { "initial" } else { "replacement" });
        assert_eq!(old == e.api.scope(), same);
        e.roster.apply_snapshot(&event(
            json!({"agents":[{"session":"p","agent_id":"replacement"}]}),
        ));
        e.changes.clear();
        e.resume_notifications(Some(e.snapshot_generation));
        assert_eq!(e.roster.find("p").unwrap().unread, same);
        assert_eq!(
            e.changes
                .iter()
                .any(|change| matches!(change, Change::Notification(_))),
            same
        );
    }
}
