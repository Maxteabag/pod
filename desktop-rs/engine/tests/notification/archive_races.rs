//! The lookup, the stream and the list can each reach the desktop first.
use clarp_core::chat_key::Session;
use super::*;

fn check_owner(d: &mut Driver, session: &str, owner: &str) -> ClickState {
    let first = d
        .engine
        .check_notification_click(session, HOME, owner, None);
    assert!(matches!(first, ClickState::CheckingOwner(..)));
    verify_click(d, session, HOME, owner, first)
}

#[test]
fn a_hidden_preview_cannot_lend_the_next_conversation_to_the_old_owner() {
    let (host, mut d) = connected("preview-before-roster");
    load_card(&host, &mut d, &decision_item("old", "a2"));
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(d.engine.artifact_count_for_session("mike"), 1);
    host.control(ROSTER, json!({"hold":true}));
    let before = host.requests("GET", "/agents/snapshot").len();
    change(&host);
    d.until("new owner absent from the desktop", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    host.control(
        "/__control/preview",
        json!({"session":"mike","fields":{
            "conversation_id":"conversation-next","head_revision":2,"last_message_id":"first"
        }}),
    );
    // The boundary rides the same stream as the preview.
    assert!(popups(&mut d, &host, &[]).is_empty());
    d.engine.select(&Session::new("mike"));
    d.until("replacement log beat the roster", |e| {
        e.conversation("mike")
            .is_some_and(|c| c.conversation_id() == "conversation-next" && !c.is_empty())
    });
    let held = d.engine.roster().find("mike").unwrap();
    assert_eq!(held.agent_id, "a2");
    assert_eq!(held.conversation_id, "c-mike", "a preview crossed owners");
    assert_eq!(d.engine.transcript_identity("mike"), None);
    assert!(d.engine.artifacts_for_session("mike").is_empty());
    host.control(ROSTER, json!({}));
    listed(&mut d);
    assert_eq!(
        d.engine.transcript_identity("mike"),
        Some((HOME, "next", "conversation-next"))
    );
    assert!(d.engine.artifacts_for_session("mike").is_empty());
}

#[test]
fn an_archived_open_that_beats_the_active_snapshot_keeps_its_transcript() {
    let host = Host::start_with("archive-after-click", &["--chat-read-cursor"]);
    host.control("/__control/roster-rows", json!({"active_only":true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.select(&Session::new("rachel"));
    d.until("active-only snapshot", |e| e.snapshot_without_archived());
    assert_eq!(popups(&mut d, &host, &[question("first")]), ["first"]);
    host.control(ROSTER, json!({"hold":true}));
    let before = host.requests("GET", "/agents/snapshot").len();
    host.control(
        "/__control/agent",
        json!({"session":"mike","set":{"archived_at":1700000000}}),
    );
    d.until("archive snapshot held", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    assert!(d.engine.roster().find("mike").is_some());
    assert_eq!(check_owner(&mut d, "mike", "a2"), ClickState::Ready);
    d.engine.select(&Session::new("mike"));
    d.until("opened with the old list", |e| {
        e.transcript_identity("mike") == Some((HOME, "a2", "c-mike"))
    });
    host.control(ROSTER, json!({}));
    d.until("archive count landed", |e| {
        e.archived_count() == 1 && e.roster().find("mike").is_none()
    });
    barrier(&mut d, &host);
    assert_eq!(d.engine.selected_session(), "mike");
    assert_eq!(
        d.engine.transcript_identity("mike"),
        Some((HOME, "a2", "c-mike"))
    );
    assert!(d.engine.conversation("mike").is_some_and(|c| !c.is_empty()));
    assert!(host.requests("GET", "/agents/archived").is_empty());
}

fn answer_offscreen(deleted: bool) {
    let (host, mut d) = active_only(if deleted {
        "archive-undo-deleted"
    } else {
        "archive-undo"
    });
    host.control(
        "/__control/attention",
        json!({"items":[{"id":"waiting","decision_id":"waiting",
        "session":"mike","agent_id":"a2","response_type":"approval","revision":3}]}),
    );
    d.until("waiting is pending", |e| {
        e.attention_items()
            .iter()
            .any(|i| i["decision_id"] == "waiting")
    });
    assert_eq!(check_owner(&mut d, "mike", "a2"), ClickState::Ready);
    let path = "/decisions/waiting/resolve";
    host.control(RELEASE, json!({"path":path}));
    assert!(d.engine.answer_popup(
        "mike",
        (HOME, "a2"),
        "waiting",
        Some(3),
        "approval",
        "accepted"
    ));
    d.until("offscreen answer committed", |_| {
        !host.requests("HELD", path).is_empty()
    });
    let id = probe(&host, &mut d, true);
    d.changes.clear();
    host.control(RELEASE, json!({}));
    d.until("offscreen answer returned", |e| {
        !e.update_action_pending("decision", "waiting")
    });
    if deleted {
        host.control("/__control/remove-agent", json!({"session":"mike"}));
        d.until("archived owner deleted", |e| e.archived_count() == 0);
    }
    barrier(&mut d, &host);
    let count = |d: &Driver| {
        d.changes
            .iter()
            .filter(|c| {
                matches!(c, Change::Notification(p)
                    if p.notification.response_type == "answered"
                        && p.notification.decision_id == "waiting")
            })
            .count()
    };
    assert_eq!(count(&d), 0);
    confirm(&host, &mut d, true, id);
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(
        count(&d),
        usize::from(!deleted),
        "Undo belongs only to the verified archived owner"
    );
    let undo = "/decisions/waiting/undo";
    if deleted {
        assert!(!d.engine.answer_popup(
            "mike",
            (HOME, "a2"),
            "waiting",
            Some(4),
            "answered",
            "undo"
        ));
        assert!(host.requests("POST", undo).is_empty());
    } else {
        assert_eq!(check_owner(&mut d, "mike", "a2"), ClickState::Ready);
        assert!(d.engine.answer_popup(
            "mike",
            (HOME, "a2"),
            "waiting",
            Some(4),
            "answered",
            "undo"
        ));
        d.until("one Undo", |_| host.requests("POST", undo).len() == 1);
    }
}

#[test]
fn an_unselected_archived_answer_keeps_undo_through_same_host_catchup() {
    answer_offscreen(false);
}

#[test]
fn deleting_the_unselected_archived_owner_withdraws_undo() {
    answer_offscreen(true);
}

#[test]
fn a_second_open_looks_up_its_owner_after_the_click_even_with_a_list_in_flight() {
    let (host, mut d) = active_only("overlapping-archive-clicks");
    for name in ["snapshot", "import"] {
        host.control("/__control/add-agent", json!({"session":name}));
    }
    d.until("both fixed names active", |e| {
        ["snapshot", "import"]
            .iter()
            .all(|s| e.roster().find(s).is_some())
    });
    let path = "/agents/snapshot";
    host.control(RELEASE, json!({"path":path}));
    let first = d
        .engine
        .check_notification_click("snapshot", HOME, "snapshot-id", None);
    d.until("first click captured the active list", |_| {
        host.requests("HELD", path).len() == 1
    });
    // The other device has archived the chat but the list nudge is delayed.
    host.control(
        "/__control/agent",
        json!({
            "session":"import","announce":false,"set":{"archived_at":1700000000}
        }),
    );
    let second = d
        .engine
        .check_notification_click("import", HOME, "import-id", None);
    d.until("the second click initiated a separate read", |_| {
        host.requests("HELD", path).len() == 2
    });
    host.control(RELEASE, json!({}));
    assert_eq!(
        verify_click(&mut d, "snapshot", HOME, "snapshot-id", first),
        ClickState::Ready
    );
    assert_eq!(
        verify_click(&mut d, "import", HOME, "import-id", second),
        ClickState::Ready
    );
    d.engine.select(&Session::new("import"));
    barrier(&mut d, &host);
    assert_eq!(d.engine.archived_count(), 2);
    assert!(d.engine.roster().find("import").is_none());
    assert_eq!(d.engine.selected_session(), "import");
    assert!(
        d.engine
            .notification_target_matches("import", HOME, "import-id")
    );
}

#[test]
fn muting_an_unselected_archive_cannot_preempt_its_earlier_guarded_read() {
    unselected_actions(History::Archived);
}

#[test]
fn an_archive_after_both_clicks_keeps_the_same_pending_read() {
    unselected_actions(History::ArchiveAfterClicks);
}

#[test]
fn a_new_empty_archive_retires_the_held_active_answer_even_without_a_delete_event() {
    unselected_actions(History::ArchiveThenDelete);
}

enum History {
    Archived,
    ArchiveAfterClicks,
    ArchiveThenDelete,
}

fn unselected_actions(history: History) {
    let archive_later = !matches!(history, History::Archived);
    let (host, mut d) = if archive_later {
        let host = Host::start_with("unselected-while-active", &["--chat-read-cursor"]);
        host.control("/__control/roster-rows", json!({"active_only":true}));
        let mut d = Driver::new(&host.base);
        d.connect();
        d.engine.select(&Session::new("rachel"));
        d.until("both chats active", |e| {
            e.snapshot_without_archived() && e.roster().find("mike").is_some()
        });
        (host, d)
    } else {
        active_only("unselected-clicks")
    };
    let path = "/agents/mike";
    host.control(RELEASE, json!({"path":path,"once":true}));
    let held = d.engine.check_notification_click("mike", HOME, "a2", None);
    d.until("held Mark Read", |_| host.requests("HELD", path).len() == 1);
    assert_eq!(check_owner(&mut d, "mike", "a2"), ClickState::Ready);
    let before = host.requests("GET", "/agents/snapshot").len();
    d.engine.mute_from_notification("mike", HOME, "a2");
    d.until("Mute refreshed the active list", |_| {
        host.requests("GET", "/agents/snapshot").len() > before
    });
    if archive_later {
        d.until("Mute finished before archive", |e| {
            e.roster().find("mike").is_some_and(|r| r.muted)
        });
        host.control(
            "/__control/agent",
            json!({"session":"mike","set":{"archived_at":1700000000}}),
        );
        d.until("same owner put away while the read was waiting", |e| {
            e.roster().find("mike").is_none() && e.archived_count() == 1
        });
    }
    barrier(&mut d, &host);
    assert_eq!(d.engine.selected_session(), "rachel");
    let mutes = host.requests("POST", "/agent-mute");
    assert_eq!(mutes.len(), 1);
    assert_eq!(
        mutes[0]["body"],
        json!({"session":"mike","muted":true,"if_agent_id":"a2"})
    );
    assert!(host.requests("POST", "/chat-read").is_empty());
    if matches!(history, History::ArchiveThenDelete) {
        host.control(
            "/__control/remove-agent",
            json!({"session":"mike","announce":false}),
        );
        d.engine.refresh_agents();
        d.until("new active list and an empty archive", |e| {
            e.archived_count() == 0 && e.roster().find("mike").is_none()
        });
        host.control(RELEASE, json!({}));
        assert_eq!(
            verify_click(&mut d, "mike", HOME, "a2", held),
            ClickState::Rejected
        );
        assert!(!d.engine.notification_target_matches("mike", HOME, "a2"));
        assert_eq!(d.engine.selected_session(), "rachel");
        assert!(host.requests("POST", "/chat-read").is_empty());
        return;
    }
    host.control(RELEASE, json!({}));
    assert_eq!(
        verify_click(&mut d, "mike", HOME, "a2", held),
        ClickState::Ready
    );
    d.engine.mark_notification_read("mike", HOME, "a2");
    d.until("one earlier read", |_| {
        !host.requests("POST", "/chat-read").is_empty()
    });
    let reads = host.requests("POST", "/chat-read");
    assert_eq!(reads.len(), 1);
    assert_eq!(
        reads[0]["body"],
        json!({"session":"mike","if_agent_id":"a2"})
    );
    assert_eq!(d.engine.selected_session(), "rachel");
    assert!(d.engine.roster().find("mike").is_none());
}

#[test]
fn an_earlier_click_returning_last_cannot_retire_the_open_archive_route() {
    let (host, mut d) = active_only("same-owner-reversed");
    host.control("/__control/add-agent", json!({"session":"import"}));
    d.until("active fixed name", |e| e.roster().find("import").is_some());
    let path = "/agents/snapshot";
    host.control(RELEASE, json!({"path":path,"once":true}));
    let mark = d
        .engine
        .check_notification_click("import", HOME, "import-id", None);
    d.until("first click held the active row", |_| {
        host.requests("HELD", path).len() == 1
    });
    host.control(
        "/__control/agent",
        json!({
            "session":"import","announce":false,"set":{"archived_at":1700000000}
        }),
    );
    assert_eq!(
        check_owner(&mut d, "import", "import-id"),
        ClickState::Ready
    );
    d.engine.select(&Session::new("import"));
    assert!(d.engine.roster().find("import").is_some());
    host.control(RELEASE, json!({}));
    assert_eq!(
        verify_click(&mut d, "import", HOME, "import-id", mark),
        ClickState::Ready
    );
    d.engine.mark_notification_read("import", HOME, "import-id");
    d.until("the earlier read still reaches the same owner", |_| {
        host.requests("POST", "/chat-read")
            .iter()
            .any(|r| r["body"] == json!({"session":"import","if_agent_id":"import-id"}))
    });
    barrier(&mut d, &host);
    assert!(d.engine.roster().find("import").is_none());
    assert_eq!(d.engine.selected_session(), "import");
    assert!(
        d.engine
            .notification_target_matches("import", HOME, "import-id")
    );
}

#[test]
fn an_older_click_cannot_reopen_a_target_that_the_host_has_since_rejected() {
    for removed in [true, false] {
        let (host, mut d) = connected(if removed {
            "missing-after-lookup"
        } else {
            "reused-after-lookup"
        });
        let path = "/agents/mike";
        host.control(RELEASE, json!({"path":path,"once":true}));
        let earlier = d.engine.check_notification_click("mike", HOME, "a2", None);
        d.until("old positive response held", |_| {
            host.requests("HELD", path).len() == 1
        });
        if removed {
            host.control(
                "/__control/remove-agent",
                json!({"session":"mike","announce":false}),
            );
        } else {
            host.control(
                "/__control/agent",
                json!({
                    "session":"mike","announce":false,
                    "set":{"agent_id":"new","conversation_id":"new-log"}
                }),
            );
        }
        assert_eq!(check_owner(&mut d, "mike", "a2"), ClickState::Rejected);
        assert_eq!(d.engine.roster().find("mike").unwrap().agent_id, "a2");
        host.control(RELEASE, json!({}));
        assert_eq!(
            verify_click(&mut d, "mike", HOME, "a2", earlier),
            ClickState::Rejected
        );
        assert_eq!(d.engine.selected_session(), "rachel");
        assert!(host.requests("POST", "/chat-read").is_empty());
    }
}

#[test]
fn sessions_named_after_fixed_routes_are_verified_from_a_fresh_full_list() {
    let (host, mut d) = active_only("reserved-route-names");
    for session in ["snapshot", "archived", "import"] {
        let owner = format!("{session}-id");
        host.control(
            "/__control/add-agent",
            json!({"session":session,"announce":false}),
        );
        host.control(
            "/__control/agent",
            json!({"session":session,"set":{"archived_at":1700000000}}),
        );
        d.until("second archived agent", |e| e.archived_count() == 2);
        assert!(d.engine.roster().find(session).is_none());
        assert_eq!(check_owner(&mut d, session, &owner), ClickState::Ready);
        assert_eq!(
            check_owner(&mut d, session, "someone-else"),
            ClickState::Rejected
        );
        host.control("/__control/remove-agent", json!({"session":session}));
        d.until("archived name absent", |e| e.archived_count() == 1);
        assert_eq!(check_owner(&mut d, session, &owner), ClickState::Rejected);
    }
}
