use super::*;

mod unread_voice_events {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_event_of_the_voice_no_part_of_the_host_reads_is_named_by_its_type_alone() {
        for kind in VOICE_EVENTS {
            assert_eq!(unread_voice_event(&json!({ "type": kind })), None, "{kind}");
        }
        for (event, shown) in [
            (
                json!({ "type": "session.paused", "x": "never said" }),
                "session.paused",
            ),
            (json!({ "type": "session.resumed" }), "session.resumed"),
            (json!({ "type": "a kind\nwith signs" }), "a?kind?with?signs"),
            (json!({ "type": "k".repeat(80) }), &*"k".repeat(64)),
            (json!({ "type": 7 }), "(no type)"),
            (json!({}), "(no type)"),
        ] {
            assert_eq!(
                unread_voice_event(&event).as_deref(),
                Some(shown),
                "{event}"
            );
        }
    }
}

mod live_models {
    use super::*;

    #[test]
    fn the_owners_model_is_allowlisted_and_none_named_is_the_default() {
        assert_eq!(live_model(None), Ok("gpt-live-1.2"));
        assert_eq!(live_model(Some("gpt-live-1")), Ok("gpt-live-1"));
        assert_eq!(live_model(Some("gpt-live-1.1")), Ok("gpt-live-1.1"));
        assert_eq!(live_model(Some("gpt-live-1.2")), Ok("gpt-live-1.2"));
        for refused in [
            "gpt-live-2",
            "",
            "GPT-LIVE-1",
            " gpt-live-1",
            "gpt-live-1.1 ",
        ] {
            assert_eq!(
                live_model(Some(refused)),
                Err("gpt-live-1.2"),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn live_1_2_preserves_the_models_existing_mobile_clients_accept() {
        let minimums = [
            ("ios".into(), 1),
            ("android".into(), 1),
            ("Desktop".into(), 3),
        ];
        for (header, expected) in [
            ("ios/1 contract=74", "gpt-live-1"),
            ("ios/1 contract=75", "gpt-live-1.1"),
            ("ios/1 contract=128", "gpt-live-1.1"),
            ("ios/1 contract=129", "gpt-live-1.2"),
            ("android/1 contract=28", "gpt-live-1"),
            ("android/1 contract=29", "gpt-live-1.1"),
            ("android/1 contract=79", "gpt-live-1.1"),
            ("android/1 contract=80", "gpt-live-1.2"),
            ("Desktop/1 contract=3", "gpt-live-1.2"),
        ] {
            assert_eq!(
                agent_live_model(Some(header), LIVE_MODEL_DEFAULT, &minimums),
                expected,
            );
        }

        let higher = [("ios".into(), 140)];
        assert_eq!(
            agent_live_model(Some("ios/1 contract=129"), LIVE_MODEL_DEFAULT, &higher),
            "gpt-live-1",
        );
    }

    #[test]
    fn an_agents_live_call_runs_the_owners_model_only_for_a_client_that_accepts_it() {
        let minimums: Vec<(String, i64)> = AGENT_LIVE_MODEL_MIN_CLIENT
            .iter()
            .map(|(name, minimum)| ((*name).to_string(), *minimum))
            .collect();
        for (client, runs) in [
            (Some("ios/2985 contract=75"), "gpt-live-1.1"),
            (Some("ios/2984 contract=74"), "gpt-live-1"),
            (Some("android/120 contract=29"), "gpt-live-1.1"),
            (Some("android/119 contract=28"), "gpt-live-1"),
            (Some("IOS/2985 contract=99"), "gpt-live-1"),
            (Some("Android/120 contract=99"), "gpt-live-1"),
            (Some("desktop/1 contract=200"), "gpt-live-1"),
            (Some("ios/2985 contract="), "gpt-live-1"),
            (Some("ios contract=99"), "gpt-live-1"),
            (Some(""), "gpt-live-1"),
            (None, "gpt-live-1"),
        ] {
            assert_eq!(
                agent_live_model(client, "gpt-live-1.1", &minimums),
                runs,
                "{client:?}"
            );
        }
        // The owner's model is what runs for a client that accepts it, whichever it is.
        assert_eq!(
            agent_live_model(Some("ios/2985 contract=75"), "gpt-live-1", &minimums),
            "gpt-live-1"
        );
        // The release owner's cases (both Hosts answer them alike): the name as it is sent,
        // the contract a number of digits, and nothing more or less than the one blank.
        let long_name = format!("{}/1 contract=99", "i".repeat(33));
        let long_build = format!("ios/{} contract=99", "1".repeat(81));
        for (client, runs) in [
            ("iOS/2985 contract=75", "gpt-live-1"),
            ("Android/1 contract=29", "gpt-live-1"),
            ("ios/2985 contract=075", "gpt-live-1.1"),
            ("ios/2985 contract=74", "gpt-live-1"),
            ("ios/2985  contract=75", "gpt-live-1"),
            ("ios/2985 contract=75 ", "gpt-live-1"),
            ("ios/2985\tcontract=75", "gpt-live-1"),
            ("ios/2985 contract=75\n", "gpt-live-1"),
            ("ios/2985 contract=75x", "gpt-live-1"),
            (long_name.as_str(), "gpt-live-1"),
            (long_build.as_str(), "gpt-live-1"),
            ("ios/2985 contract=1000000000", "gpt-live-1"),
        ] {
            assert_eq!(
                agent_live_model(Some(client), "gpt-live-1.1", &minimums),
                runs,
                "{client:?}"
            );
        }
        for client in [
            Some("ios/2985 contract=75"),
            Some("android/1 contract=29"),
            None,
        ] {
            assert_eq!(
                agent_live_model(client, "gpt-live-1", &minimums),
                "gpt-live-1",
                "{client:?}"
            );
        }
        // The owner's table may name any client, and 0 for a name is never for that name.
        let owned = vec![
            ("ios".to_string(), 0),
            ("android".to_string(), 29),
            ("desktop".to_string(), 3),
        ];
        for (client, runs) in [
            ("ios/2985 contract=99", "gpt-live-1"),
            ("desktop/1 contract=3", "gpt-live-1.1"),
            ("desktop/1 contract=2", "gpt-live-1"),
            ("android/1 contract=29", "gpt-live-1.1"),
            ("windows/1 contract=99", "gpt-live-1"),
        ] {
            assert_eq!(
                agent_live_model(Some(client), "gpt-live-1.1", &owned),
                runs,
                "{client:?}"
            );
        }
        // No minimum named for a client: never.
        assert_eq!(
            agent_live_model(Some("ios/2985 contract=99"), "gpt-live-1.1", &[]),
            "gpt-live-1"
        );
    }
}
