use super::*;

#[test]
fn an_answer_is_taken_whole_or_not_at_all() {
    let nothing = verdict(r#"{"reason":"Only thinking aloud.","actions":[]}"#).unwrap();
    assert_eq!(
        (nothing.wanted.len(), &*nothing.reason),
        (0, "Only thinking aloud.")
    );
    let one = r#"{"do":"open.video","params_json":"{\"id\":\"v\"}","segment":4,"because":"put it on","chip":"Playing it","ask_first":false}"#;
    // Without a reason it is an answer still: nothing asked for is lost for it.
    let read = verdict(&format!(r#"{{"actions":[{one}]}}"#)).unwrap();
    assert_eq!(read.reason, "");
    assert_eq!(
        read.wanted,
        vec![Wanted {
            what: "open.video".into(),
            params: json!({"id": "v"}),
            segment: Some(4),
            because: "put it on".into(),
            chip: "Playing it".into(),
            ask_first: false,
        }]
    );
    let broken = one.replace(r#""{\"id\":\"v\"}""#, r#""the video""#);
    let refused = verdict(&format!(r#"{{"actions":[{one},{broken}]}}"#)).unwrap_err();
    assert!(refused.contains("no object"), "{refused}");
    assert!(verdict("They seem to be thinking.").is_err());
    assert!(verdict(r#"{"actions":[{"do":"open.video"}]}"#).is_err());
}

#[test]
fn the_one_that_listens_says_whether_to_wake_and_why() {
    let said = heard(r#"{"reason":"Asks for the tour.","wake":true}"#).unwrap();
    assert_eq!((said.wake, &*said.reason), (true, "Asks for the tour."));
    let bare = heard(r#"{"wake":false}"#).unwrap();
    assert_eq!((bare.wake, &*bare.reason), (false, ""));
    assert!(heard(r#"{"reason":"Asks for the tour."}"#).is_err());
}

#[test]
fn every_field_of_the_schemas_is_required_and_closed() {
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let listens: Value = serde_json::from_str(LISTENS).unwrap();
    let action = &schema["properties"]["actions"]["items"];
    for object in [&schema, action, &listens] {
        let fields = object["properties"].as_object().unwrap();
        let required = object["required"].as_array().unwrap();
        assert_eq!(fields.len(), required.len());
        assert!(fields.keys().all(|field| required.contains(&json!(field))));
        assert_eq!(object["additionalProperties"], false);
    }
}

#[test]
fn the_model_is_told_everything_the_phone_can_do_and_what_waits_for_a_tap() {
    let phone = json!({
        "commands": [
            {"id": "agent.prompt", "reversible": true},
            {"id": "pod_provider.connect_oauth", "reversible": true},
            {"id": "pod_provider.top_up_sandbox", "reversible": true},
            {"id": "open.video", "description": "Play a video", "params_schema": {"type": "object"},
             "available": true, "disabled_reason": null},
            {"id": "lockdown.note_add", "description": "The phone's own", "params_schema": true,
             "available": true},
            {"id": "decision.resolve", "description": "The phone's own", "available": true,
             "params_schema": {"id": "string", "option_id": "string?", "custom_text": "string?"}},
            {"id": "lamp.sell", "description": "Sell it", "params_schema": true,
             "available": false, "disabled_reason": "No lamp"}
        ],
        "supported_actions": ["open.video", "old.trick", "agent.prompt", "setting.patch", "chat.archive"]
    });
    let can = can(&phone);
    let told = |what: &str| -> Vec<&Value> { can.iter().filter(|row| row["do"] == what).collect() };
    for what in act::OWN {
        // One way of making an agent is offered, not the app's beside it.
        let offered = usize::from(what != act::NEW_CHAT);
        assert_eq!(told(what).len(), offered, "{what}");
    }
    assert!(told("agent.prompt").is_empty());
    for what in ["pod_provider.connect_oauth", "pod_provider.top_up_sandbox"] {
        assert_eq!(told(what)[0]["tap"], true);
    }
    for what in ["agent.message", "chat.archive", "setting.patch"] {
        assert_eq!(told(what)[0]["tap"], false);
    }
    assert_eq!(told("open.video").len(), 1);
    assert_eq!(told("open.video")[0]["tap"], false);
    // The Host gives that answer, and takes no words of the model's for the user's.
    let card = json!({"id": "string", "option_id": "string"});
    assert_eq!(told("decision.resolve")[0]["params"], card);
    assert_eq!(told("decision.resolve")[0]["tap"], true);
    assert_eq!(told("lamp.sell")[0]["tap"], true);
    assert_eq!(told("lamp.sell")[0]["not_now"], "No lamp");
    assert_eq!(told("old.trick")[0]["tap"], true);
}

#[test]
fn a_private_agents_chat_on_the_screen_is_shown_to_no_other_model() {
    let private = BTreeSet::from(["vault"]);
    let ui = |chat: &str| json!({"active_chat": chat, "composer_text": "a draft"});
    assert_eq!(screen(&ui("wren"), &private), ui("wren"));
    let shown = screen(&ui("vault"), &private).to_string();
    assert!(
        !shown.contains("draft") && !shown.contains("vault"),
        "{shown}"
    );
}

#[test]
fn a_moment_reads_as_a_player_shows_it() {
    assert_eq!(at(Some(61_200)).as_deref(), Some("1:01"));
    assert_eq!(at(None), None);
}

#[test]
fn a_conversation_is_told_only_what_is_new_and_all_of_it() {
    let before = json!({
        "local_time": "10:20", "stream": [{"segment": 0, "text": "The pier."}, {"segment": 1, "text": "Is old."}],
        "unsettled": "and i", "phone": {"settings": {"theme": "light"}}, "done": [], "lockdown": null,
        "can": [{"do": "audio.mute"}, {"do": "audio.unmute", "not_now": "nothing plays"}],
        "agents": [{"session": "harbor"}, {"session": "garden"}], "playable": [{"id": "tour"}], "dashboards": [],
    });
    // Nothing changed: the unsettled words alone, as they are the ones to be read.
    assert_eq!(since(&before, &before), json!({"unsettled": "and i"}));

    let mut now = before.clone();
    now["unsettled"] = json!("");
    now["stream"] = json!([
        {"segment": 0, "text": "The pier."}, {"segment": 1, "text": "Is cold."}, {"segment": 2, "text": "Unmute it."},
    ]);
    now["phone"]["settings"]["theme"] = json!("dark");
    now["can"][1] = json!({"do": "audio.unmute"});
    now["agents"] = json!([{"session": "harbor"}, {"session": "books"}]);
    assert_eq!(
        since(&before, &now),
        json!({
            "unsettled": "",
            // One written again, and one that came.
            "stream": [{"segment": 1, "text": "Is cold."}, {"segment": 2, "text": "Unmute it."}],
            "phone": {"settings": {"theme": "dark"}},
            "can": {"changed": [{"do": "audio.unmute"}], "gone": []},
            "agents": {"changed": [{"session": "books"}], "gone": ["garden"]},
        })
    );
}
