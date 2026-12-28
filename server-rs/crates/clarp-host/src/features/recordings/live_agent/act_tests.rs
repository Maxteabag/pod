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
        ("chat.archive", json!({"session": "wren"})),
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
