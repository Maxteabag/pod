use super::*;

fn phone() -> Value {
    json!({
        "active_route": "updates",
        "settings": {"appearance": {"theme": "sumi"}, "voice.speed": 1.25, "lockdown": {"scope": "all"}},
        "ui": {"route": "chats", "audio_playback": {"artifact_id": "aud-1", "position_sec": 12.5}},
        "commands": [
            {"id": "lamp.toggle", "reversible": true},
            {"id": "lamp.sell"},
            {"id": "lamp.delete", "reversible": true},
            {"id": "lockdown.start", "reversible": true}
        ]
    })
}

fn back(what: &str, params: Value) -> Option<(String, Value)> {
    way_back(what, &params, &phone())
        .flatten()
        .map(|undo| (undo.what, undo.params))
}

#[test]
fn what_can_be_taken_back_goes_at_once_and_knows_the_way() {
    let theme = json!({"key": "appearance.theme", "value": "cobalt-pool"});
    for (what, params, undo) in [
        (
            "open.video",
            json!({"id": "vid-1"}),
            ("audio.stop", json!({})),
        ),
        (
            "setting.set",
            theme,
            (
                "setting.set",
                json!({"key": "appearance.theme", "value": "sumi"}),
            ),
        ),
        (
            "setting.set",
            json!({"key": "voice.speed", "value": 2}),
            ("setting.set", json!({"key": "voice.speed", "value": 1.25})),
        ),
        (
            "nav.open",
            json!({"route": "settings"}),
            ("nav.open", json!({"route": "chats"})),
        ),
        (
            "audio.stop",
            json!({}),
            (
                "audio.play_artifact",
                json!({"id": "aud-1", "position_sec": 12.5}),
            ),
        ),
        (
            "chat.pin",
            json!({"session": "wren"}),
            ("chat.unpin", json!({"session": "wren"})),
        ),
    ] {
        assert_eq!(asks(what, &params, &phone()), None, "{what}");
        assert_eq!(
            back(what, params),
            Some((undo.0.to_owned(), undo.1)),
            "{what}"
        );
    }
    for what in OWN {
        assert_eq!(asks(what, &json!({}), &phone()), None);
    }
}

#[test]
fn everything_else_waits_for_a_tap_and_no_app_can_say_otherwise_of_what_deletes_or_locks() {
    let set = |key: &str| json!({"key": key, "value": "x"});
    for (what, params) in [
        ("lockdown.start", json!({})),
        ("lockdown.extend", json!({})),
        ("lamp.delete", json!({})),
        ("host.remove", json!({"host_id": "h"})),
        ("host.add", json!({})),
        ("theme_studio.delete", json!({})),
        ("recording.discard", json!({})),
        ("call.start", json!({"session": "wren"})),
        ("composer.send", json!({})),
        // An agent is made at once, but not removed, and nothing is bought or sent to a person.
        ("agent.delete", json!({"session": "wren"})),
        ("chat.delete", json!({"session": "wren"})),
        ("artifact.delete", json!({"id": "vid-1"})),
        ("shop.buy", json!({"item": "paint"})),
        ("invoice.pay", json!({})),
        // Nobody knows them: a command of a newer app, and one the model made up.
        ("lamp.sell", json!({})),
        ("mail.send", json!({"to": "someone"})),
        // A setting the phone does not report cannot be put back.
        ("setting.set", set("appearance.unheard_of")),
        ("setting.set", set("lockdown.scope")),
        ("setting.set", json!({})),
    ] {
        assert_eq!(
            asks(what, &params, &phone()),
            Some(CANNOT_BE_UNDONE),
            "{what} {params}"
        );
    }
    // The app that has a command may say that it is harmless.
    assert_eq!(asks("lamp.toggle", &json!({}), &phone()), None);
}

#[test]
fn a_phones_answer_is_read_and_its_own_way_back_comes_first() {
    let hosts = || {
        Some(Undo {
            what: "sheet.dismiss".into(),
            params: json!({}),
        })
    };
    let done = answered(
        &json!({"command_id": "c", "status": "applied", "result": {"ok": 1}}),
        hosts(),
    );
    assert_eq!((done.status, done.undo), (Status::Applied, hosts()));
    assert_eq!(
        done.receipt,
        json!({"command_id": "c", "result": {"ok": 1}})
    );

    let own = json!({"action": "open.artifact", "params": {"id": "before"}});
    let done = answered(
        &json!({"status": "applied", "result": {"undo": own}}),
        hosts(),
    );
    assert_eq!(
        done.undo,
        Some(Undo {
            what: "open.artifact".into(),
            params: json!({"id": "before"})
        })
    );

    let done = answered(&json!({"status": "pending", "result": null}), hosts());
    assert_eq!((done.status, done.undo), (Status::Queued, hosts()));

    let done = answered(
        &json!({"status": "failed", "error": "no such video"}),
        hosts(),
    );
    assert_eq!((done.status, done.undo), (Status::Failed, None));
    assert_eq!(done.error.as_deref(), Some("no such video"));
}

#[test]
fn an_agent_is_heard_only_where_the_phone_says_that_it_is_not_muted() {
    for (settings, heard) in [
        (json!({"voice": {"muted": false}}), true),
        (json!({"voice.muted": false}), true),
        (json!({"voice": {"muted": true}}), false),
        (json!({"voice": {}}), false),
        (json!({"voice": {"muted": null}}), false),
        (json!({"voice": {"muted": "false"}}), false),
    ] {
        let phone = json!({"settings": settings});
        assert_eq!(heard_aloud(&phone), heard, "{settings}");
    }
    assert!(!heard_aloud(&Value::Null));
}

#[test]
fn only_patches_that_change_mute_run_before_messages() {
    for patch in [
        json!({"voice.muted": false, "voice.speed": 1}),
        json!({"voice": {"muted": true, "speed": 1}}),
    ] {
        let params = json!({"patch": patch});
        assert!(mutes_or_unmutes("setting.patch", &params));
    }
    let speed = json!({"patch": {"voice": {"speed": 1}}});
    assert!(!mutes_or_unmutes("setting.patch", &speed));
}

#[test]
fn a_reversible_label_cannot_authorize_a_purchase_login_deletion_send_or_decision() {
    for what in [
        "pod_provider.connect_oauth",
        "pod_provider.top_up_sandbox",
        "store.purchase",
        "shop.buy",
        "invoice.pay",
        "card.pay_now",
        "agent.prompt",
        "composer.send",
        "mail.send",
        "recording.send",
        "recording.agent_confirm",
        "decision.resolve",
        "decision.dismiss",
        "host.remove",
        "menubar.delete",
        "menubar.reset",
        "chat.delete",
        "recording.dismiss",
        "recording.discard",
        "files.erase",
        "file.remove_permanently",
        "lockdown.start",
        "lockdown.confirm_start",
        "lockdown.schedule_save",
        "call.start",
    ] {
        let phone = json!({"commands":[{"id":what,"reversible":true}]});
        assert!(always_asks(what), "{what}");
        assert_eq!(
            asks(what, &json!({}), &phone),
            Some(CANNOT_BE_UNDONE),
            "{what}"
        );
        assert!(usually_asks(what, &phone), "{what}");
    }
}

#[test]
fn every_menu_edit_restores_the_order_and_pins_together() {
    let menu = json!({"tabs":["chats","settings","recordings"],"pinned_dashboards":["harbor"]});
    let mut phone = phone();
    phone["settings"]["menubar"] = menu.clone();
    for what in [
        "menubar.remove",
        "menubar.add",
        "menubar.set",
        "menubar.reorder",
        "menubar.pin_dashboard",
        "menubar.unpin_dashboard",
    ] {
        assert!(!usually_asks(what, &phone), "{what}");
        let undo = way_back(what, &json!({}), &phone).flatten().unwrap();
        assert_eq!(undo.what, "menubar.set");
        assert_eq!(undo.params, menu);
    }
    phone["settings"]["menubar"]["pinned_dashboards"] = Value::Null;
    assert!(usually_asks("menubar.remove", &phone));
}

#[test]
fn a_patch_restores_each_leaf_or_waits_as_a_whole() {
    let patch = |fields: Value| json!({"patch": fields});
    let set = patch(json!({"voice.speed": 2, "appearance":{"theme":"dawn"}}));
    assert_eq!(asks("setting.patch", &set, &phone()), None);
    assert_eq!(
        back("setting.patch", set),
        Some((
            "setting.patch".into(),
            patch(json!({"voice.speed":1.25,"appearance.theme":"sumi"}))
        ))
    );
    let mut phone = phone();
    phone["commands"] = json!([{"id":"setting.patch","reversible":true}]);
    for bad in [
        json!({}),
        json!(null),
        json!([]),
        json!({"voice.speed":2,"missing":true}),
        json!({"voice.speed":2,"lockdown":{"scope":"none"}}),
        json!({"voice.speed":2,"lockdown.scope":"none"}),
        json!({"appearance.theme":"dawn","appearance":{"theme":"night"}}),
    ] {
        assert_eq!(
            asks("setting.patch", &patch(bad), &phone),
            Some(CANNOT_BE_UNDONE)
        );
    }
}

#[test]
fn chat_and_clip_edits_retain_only_the_target_and_old_value() {
    let mut phone = phone();
    phone["ui"] = json!({"active_chat":"wren","composer_text":"before",
       "recordings":[{"id":"a","title":"other"},{"id":"b","title":"before"}],
       "theme_studio":{"theme":"paper"}, "snoozes":{"wren":{"remaining_seconds":90}}});
    let session = json!({"session":"wren"});
    for (what, params, inverse, old) in [
        (
            "chat.archive",
            session.clone(),
            "chat.unarchive",
            session.clone(),
        ),
        (
            "chat.unarchive",
            session.clone(),
            "chat.archive",
            session.clone(),
        ),
        (
            "chat.unsnooze",
            session,
            "chat.snooze",
            json!({"session":"wren","duration_seconds":90}),
        ),
        (
            "recording.rename",
            json!({"id":"b","title":"after"}),
            "recording.rename",
            json!({"id":"b","title":"before"}),
        ),
        (
            "recording.play",
            json!({"id":"b"}),
            "recording.play",
            json!({"id":"b"}),
        ),
        (
            "theme_studio.set_token",
            json!({"key":"theme","value":"dark"}),
            "theme_studio.set_token",
            json!({"key":"theme","value":"paper"}),
        ),
    ] {
        assert_eq!(asks(what, &params, &phone), None);
        let undo = way_back(what, &params, &phone).flatten().unwrap();
        assert_eq!((undo.what.as_str(), undo.params), (inverse, old));
    }
    for what in ["composer.set", "composer.append", "composer.clear"] {
        let params = json!({"text":"after"});
        assert_eq!(asks(what, &params, &phone), None);
        let undo = way_back(what, &params, &phone).flatten().unwrap();
        assert_eq!(undo.what, "composer.set");
        assert_eq!(undo.params, json!({"text":"before","session":"wren"}));
    }
    for what in [
        "recording.seek",
        "recording.speed",
        "recording.search",
        "recording.draft",
        "recording.send_search",
        "recording.send_note",
        "state.refresh",
        "pod_provider.refresh",
    ] {
        assert!(!usually_asks(what, &phone), "{what}");
    }
    phone["ui"]["composer_text"] = Value::Null;
    assert!(usually_asks("composer.clear", &phone));
}

/// Others speak in a recording too. So the agent does nothing on it that only its user can ask for.
#[tokio::test]
async fn what_was_picked_up_is_not_its_users_word() {
    let host = crate::org::testing::Host::new("picked-up").await;
    host.agent("agent-wren", None).await;
    host.turns_run().await;
    let action = Action {
        id: "one".to_owned(),
        what: MESSAGE.to_owned(),
        params: json!({ "session": "agent-wren", "text": "Send Bob the plan." }),
        segment: None,
        because: "And send Bob the plan.".to_owned(),
        chip: String::new(),
        card_revision: None,
        status: Status::Doing,
        asks: None,
        undo: None,
        receipt: Value::Null,
        error: None,
        decided_at_ms: 0,
        changed_at_ms: 0,
    };
    let done = run(&host.app, "rec-1", "phone", &action, &phone()).await;
    assert_eq!(done.error, None);
    host.works_on("agent-wren", "u-live-one").await;
    let token = host.turn_of("agent-wren").await;
    let whose = crate::share_links::agents::whose_turn(&host.app, Some(&token)).await;
    assert!(!whose.unwrap().1);
    host.turns_end().await;
}
