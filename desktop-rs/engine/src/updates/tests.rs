use clarp_core::chat_key::Session;
use super::*;
    

    #[test]
    fn transient_caches_enforce_entry_and_byte_caps() {
        let mut u = Updates::default();
        for i in 0..(MAX_JOB_DETAILS_ENTRIES + 8) {
            u.put_job_detail(format!("job-{i}"), Ok(Object::new()));
        }
        assert_eq!(u.job_details.len(), MAX_JOB_DETAILS_ENTRIES);
        assert!(!u.job_details.contains_key("job-0"));
        assert!(u.job_details.contains_key(&format!("job-{}", MAX_JOB_DETAILS_ENTRIES + 7)));

        for i in 0..(MAX_ARTIFACT_BYTES_ENTRIES + 4) {
            u.put_artifact_bytes(format!("preview:a-{i}"), Ok(vec![1u8; 1024]));
        }
        assert_eq!(u.artifact_bytes.len(), MAX_ARTIFACT_BYTES_ENTRIES);
        assert_eq!(u.artifact_bytes_total, MAX_ARTIFACT_BYTES_ENTRIES * 1024);
        assert!(u.take_artifact_bytes("preview:a-0").is_none());
        assert!(u.take_artifact_bytes(&format!("preview:a-{}", MAX_ARTIFACT_BYTES_ENTRIES + 3)).is_some());
        assert_eq!(u.artifact_bytes_total, (MAX_ARTIFACT_BYTES_ENTRIES - 1) * 1024);

        for i in 0..(MAX_STATUS_ENTRIES + 10) {
            u.put_artifact_status(format!("a-{i}"), ("ok".into(), StatusTone::Success));
            u.put_job_outcome(format!("j-{i}"), "Stopped".into());
        }
        assert_eq!(u.artifact_status.len(), MAX_STATUS_ENTRIES);
        assert_eq!(u.job_outcomes.len(), MAX_STATUS_ENTRIES);

        u.clear_transient_caches();
        assert!(u.job_details.is_empty());
        assert!(u.artifact_bytes.is_empty());
        assert_eq!(u.artifact_bytes_total, 0);
        assert!(u.artifact_status.is_empty());
        assert!(u.job_outcomes.is_empty());
    }

#[test]
fn artifact_reconnect_releases_pending_writes_and_only_refreshes_the_list() {
    let mut engine = Engine::new(crate::Config {
        base_url: "http://127.0.0.1:1".into(),
        token: "fixture".into(),
        settings: clarp_core::settings::Settings::in_memory(),
        workspace_store: None,
        keyring: false,
        transcript_cache: None,
        form_events: None,
    }, || {}).unwrap();
    let info = json!({"server_id":"primary"});
    let info = info.as_object().unwrap();
    engine.artifact_summary_server_info(info);
    engine.discard_artifact("report:7", 3);
    let old = engine.updates.discards["report:7"].tag.clone().unwrap();
    assert!(engine.update_action_pending("artifact-discard", "report:7"));
    engine.post_html_form("survey", json!(1), json!({"answer":1}));
    engine.send_local_decision("poll", "vote", "resolve", json!({"choice":"a"}), 1);
    engine.cancel_background_job("build");
    engine.set_artifact_problem("other", "keep this error");
    engine.changes.clear();
    engine.reset_artifact_summary();
    assert!(engine.changes.contains(&Change::Updates));
    assert_eq!(engine.updates.feed(Feed::Artifacts).owed, Owed::User);
    assert!(!engine.updates.feed(Feed::Artifacts).pending);
    assert!(!engine.updates.artifact_status.contains_key("survey"));
    assert!(!engine.updates.artifact_status.contains_key("report:7"));
    assert_eq!(engine.updates.artifact_status_order.len(), 2);
    // Whether the Host took them is not known: they can be sent again.
    assert!(!engine.update_action_pending("decision", "vote") && !engine.update_action_pending("job", "build"));
    assert!(engine.updates.job_outcomes["build"].contains("interrupted"));
    engine.discard_artifact("report:7", 3);
    assert!(engine.updates.discards["report:7"].tag.is_none());
    engine.artifact_summary_server_info(info);
    assert!(engine.updates.feed(Feed::Artifacts).pending);
    assert!(!engine.update_action_pending("artifact-discard", "report:7"));
    assert_eq!(engine.artifact_status("other"), "keep this error");
    assert_eq!(engine.artifact_status_tone("poll"), StatusTone::Danger);
    assert!(engine.artifact_status("poll").contains("interrupted"));
    // Only another explicit confirmation can issue the write. Neither
    // success nor failure queued on the old connection can settle it.
    engine.discard_artifact("report:7", 4);
    let new = engine.updates.discards["report:7"].tag.clone().unwrap();
    assert_ne!(new, old);
    assert!(engine.updates_failure(&old, "stale", 409, "stale"));
    assert!(engine.updates_json(&old, &Object::new()));
    assert!(engine.update_action_pending("artifact-discard", "report:7"));
    assert!(engine.updates_failure(&new, "changed", 409, "changed"));
    assert!(!engine.update_action_pending("artifact-discard", "report:7"));
    assert_eq!(engine.artifact_status_tone("report:7"), StatusTone::Danger);
    engine.reset_artifact_summary();
    engine.artifact_summary_server_info(info);
    assert!(engine.artifact_status("report:7").contains("changed"));
}

#[test]
fn an_evicted_discard_progress_message_cannot_leave_a_stuck_action() {
    let mut updates = Updates::default();
    updates.discards.insert("old".into(), Discard { scope: "owner".into(), tag: Some("sent".into()) });
    updates.pending_artifact_status("old", "deleting".into());
    for i in 0..MAX_STATUS_ENTRIES {
        updates.put_artifact_status(i.to_string(), ("done".into(), StatusTone::Success));
    }
    assert!(!updates.artifact_status.contains_key("old"));
    assert!(updates.retire_reads());
    assert!(updates.discards["old"].tag.is_none());
    assert!(updates.pending_actions.is_empty());
    assert_eq!(updates.artifact_status_order.len(), MAX_STATUS_ENTRIES);
    assert_eq!(updates.feed(Feed::Artifacts).owed, Owed::User);
}

#[test]
fn replacement_picture_survives_both_server_info_orders_but_not_a_new_host() {
    for bytes_first in [true, false] {
        let mut engine = Engine::new(crate::Config {
            base_url: "http://127.0.0.1:1".into(),
            token: "old".into(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        }, || {}).unwrap();
        let info = json!({"server_id":"first"});
        let info = info.as_object().unwrap();
        engine.artifact_summary_server_info(info);
        engine.updates.put_artifact_bytes("old".into(), Ok(vec![7]));
        engine.reset_transient_state();
        engine.reset_artifact_summary();
        engine.token = "replacement".into();
        engine.api.set_endpoint(engine.base_url.parse().unwrap(), &engine.token);
        // Insert the same connection-owned tag as fetch_inline_picture,
        // controlling the order of the two replies without a race.
        let request = TranscriptImageRequest {
            session: "chat".into(),
            pairing: engine.transcript_image_pairing("chat").unwrap(),
            tag: "transcript-image:inline:replacement".into(),
        };
        engine.transcript_images.insert(request.tag.clone(), None);
        if bytes_first {
            engine.transcript_image_bytes(&request.tag, vec![42]);
        }
        engine.artifact_summary_server_info(info);
        assert!(engine.updates.take_artifact_bytes("old").is_none());
        if !bytes_first {
            assert!(matches!(engine.take_transcript_image(&request), TranscriptImageReply::Pending));
            engine.changes.clear();
            engine.transcript_image_bytes(&request.tag, vec![42]);
            assert_eq!(engine.changes, [Change::Media]);
        }
        assert!(matches!(engine.take_transcript_image(&request),
            TranscriptImageReply::Received(Ok(bytes)) if bytes == [42]));

        engine.transcript_images.insert(request.tag.clone(), Some(Ok(vec![43])));
        engine.artifact_summary_server_info(json!({"server_id":"second"}).as_object().unwrap());
        assert!(engine.transcript_image_pairing("chat").as_ref() != Some(&request.pairing));
        assert!(matches!(engine.take_transcript_image(&request), TranscriptImageReply::Abandoned));
        assert!(engine.transcript_images.is_empty());
    }
}

#[test]
fn an_answer_is_said_to_be_saved_when_the_host_has_saved_it() {
    let mut engine = crate::connection::forget_order::idle_engine("https://host.test");
    engine.artifact_summary_server_info(json!({"server_id":"primary"}).as_object().unwrap());
    let save = |engine: &mut Engine, id: &str| {
        let ticket = engine.save_answer_as_artifact(&Session::new("rachel"), id, "# Plan").expect("it is asked for");
        (format!("save-artifact:{ticket}"), ticket)
    };
    let (tag, ticket) = save(&mut engine, "m1");
    assert!(engine.take_saved_answers().is_empty() && engine.is_saving_answer(&ticket), "only asked");
    assert!(engine.updates_json(&tag, &Object::new()));
    assert!(!engine.is_saving_answer(&ticket));
    assert_eq!(engine.take_saved_answers(), [SavedAnswer { ticket, message_id: "m1".into() }]);
    assert!(engine.take_saved_answers().is_empty(), "said once");

    let (tag, ticket) = save(&mut engine, "m2");
    assert!(engine.updates_failure(&tag, "full", 507, "full"));
    assert!(engine.take_saved_answers().is_empty() && !engine.is_saving_answer(&ticket));
    assert!(engine.error().contains("full"));

    // Nobody knows whether it was saved: say so.
    let (_, ticket) = save(&mut engine, "m3");
    engine.reset_artifact_summary();
    assert!(engine.take_saved_answers().is_empty() && !engine.is_saving_answer(&ticket));
    assert!(engine.outage.unanswered.contains("interrupted"));
}

#[test]
fn two_saves_of_one_answer_are_told_apart() {
    let mut engine = crate::connection::forget_order::idle_engine("https://host.test");
    engine.artifact_summary_server_info(json!({"server_id":"primary"}).as_object().unwrap());
    let mut save = |text: &str| engine.save_answer_as_artifact(&Session::new("rachel"), "m1", text).expect("it is asked for");
    let (first, second) = (save("Edit A"), save("Edit B"));
    assert_ne!(first, second);
    // The second one is answered first, and refused.
    assert!(engine.updates_failure(&format!("save-artifact:{second}"), "no", 409, "no"));
    assert!(engine.is_saving_answer(&first) && !engine.is_saving_answer(&second));
    assert!(engine.updates_json(&format!("save-artifact:{first}"), &Object::new()));
    assert_eq!(engine.take_saved_answers(), [SavedAnswer { ticket: first, message_id: "m1".into() }], "the first alone is saved");
}

#[test]
fn discard_requires_one_active_decision_at_the_displayed_revision() {
    let mut engine = Engine::new(crate::Config {
        base_url: "http://127.0.0.1:1".into(),
        token: "fixture".into(),
        settings: clarp_core::settings::Settings::in_memory(),
        workspace_store: None,
        keyring: false,
        transcript_cache: None,
        form_events: None,
    }, || {}).unwrap();
    let row = json!({"decision_id": "ferry", "session": "chat", "revision": 4});
    engine.updates.attention_items.push(row.clone());
    engine.dismiss_attention("ferry", 3);
    assert!(!engine.update_action_pending("decision", "ferry"));
    engine.updates.attention_items.push(row);
    engine.dismiss_attention("ferry", 4);
    assert!(!engine.update_action_pending("decision", "ferry"));
    engine.updates.attention_items.pop();
    engine.dismiss_attention("ferry", 4);
    assert!(engine.update_action_pending("decision", "ferry"));
}

#[test]
fn decision_targets_only_name_recordings_on_the_same_host() {
    for (kind, id, expected) in [
        ("recording", "rec_one", Some("rec_one")),
        ("recording", "rec_../wrong", None),
        ("future", "rec_one", None),
    ] {
        let row = json!({"about":{"kind":kind,"id":id}});
        assert_eq!(decision_target(&row), expected);
    }
}

#[test]
fn the_same_janitor_decision_leaves_updates_and_its_chat_together() {
    let mut engine = crate::connection::forget_order::idle_engine("https://host.test");
    engine.roster.apply_snapshot(json!({"agents":[
        {"agent_id":"garden","session":"notes","persona":"Maple","is_janitor":true,"quiet":true}
    ]}).as_object().unwrap());
    let row = json!({"agent_id":"garden","session":"notes","artifact_id":"card","decision_id":"q","revision":3});
    engine.updates.attention_items.push(row);
    assert_eq!(engine.janitor_questions("notes").len(), 1);
    assert_eq!(engine.attention_queue(), ["notes"]);
    engine.answer_attention("notes", "q", 2, "choice", "accepted");
    assert!(!engine.update_action_pending("decision", "q"));
    engine.answer_attention("notes", "q", 3, "choice", "accepted");
    assert!(engine.update_action_pending("decision", "q"));
    let receipt = json!({"artifact":{"artifact_id":"card","decision":{"decision_id":"q","revision":4,"status":"accepted"}}});
    engine.updates_json("decision-answer:card|q", receipt.as_object().unwrap());
    assert!(engine.janitor_questions("notes").is_empty());
    assert_eq!(engine.attention_count(), 0);
}
