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
