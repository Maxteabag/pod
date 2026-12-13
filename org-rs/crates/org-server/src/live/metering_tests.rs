use super::{meter::Meter, Config};
use serde_json::{json, Value};

pub(super) fn settings() -> Value {
    json!({"project":"test-project", "max_seconds":60, "token_file":"/test-only",
       "prices":{
        "usd":{"input_text":1000000,"input_audio":2000000,"output_text":3000000,"output_audio":4000000,"cached_text":500000,"cached_audio":1000000},
        "nok":{"input_text":2000000,"input_audio":4000000,"output_text":6000000,"output_audio":8000000,"cached_text":1000000,"cached_audio":2000000}
    }})
}

pub(super) fn snapshot() -> Value {
    json!({"usageMetadata":{
        "promptTokenCount":9,"promptTokensDetails":[{"modality":"TEXT","tokenCount":5},{"modality":"AUDIO","tokenCount":4}],
        "responseTokenCount":2,"responseTokensDetails":[{"modality":"AUDIO","tokenCount":2}],
        "cachedContentTokenCount":2,"cacheTokensDetails":[{"modality":"TEXT","tokenCount":2}],
        "totalTokenCount":11
    }})
}

#[test]
fn vertex_targets_keep_the_dial_and_setup_in_the_same_location() {
    let config = Config::parse(&settings().to_string()).unwrap();
    assert_eq!(
        config.endpoint(),
        "wss://europe-west4-aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent"
    );
    assert_eq!(
        config.setup()["setup"]["model"],
        "projects/test-project/locations/europe-west4/publishers/google/models/gemini-4-live"
    );
    for (location, host) in [
        ("global", "aiplatform.googleapis.com"),
        ("eu", "aiplatform.eu.rep.googleapis.com"),
        ("us", "aiplatform.us.rep.googleapis.com"),
        ("europe-west4", "europe-west4-aiplatform.googleapis.com"),
        (
            "asia-northeast1",
            "asia-northeast1-aiplatform.googleapis.com",
        ),
    ] {
        let config = Config::parse_with_env(&settings().to_string(), |key| match key {
            "VERTEX_LOCATION" => Some(location.into()),
            "VERTEX_LIVE_MODEL" => Some("gemini-4.1-live-test".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(
            config.endpoint(),
            format!(
                "wss://{host}/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent"
            )
        );
        assert_eq!(
            config.setup()["setup"]["model"],
            format!("projects/test-project/locations/{location}/publishers/google/models/gemini-4.1-live-test")
        );
    }
}

#[test]
fn live_specific_settings_take_precedence_and_invalid_pins_disable_live() {
    let parse = |location: &str, model: &str| {
        Config::parse_with_env(&settings().to_string(), |key| match key {
            "POD_LIVE_VERTEX_LOCATION" => Some(location.into()),
            "POD_LIVE_GEMINI_MODEL" => Some(model.into()),
            "VERTEX_LOCATION" => Some("global".into()),
            "VERTEX_LIVE_MODEL" => Some("gemini-4-live".into()),
            _ => None,
        })
    };
    let config = parse("eu", "gemini-4-live-test").unwrap();
    assert_eq!(
        config.setup()["setup"]["model"],
        "projects/test-project/locations/eu/publishers/google/models/gemini-4-live-test"
    );
    for location in [
        "",
        "EU",
        " global",
        "eu\n",
        "europe-west",
        "us-east1.example",
        "global@evil.invalid",
        "us-west1:123",
        "eu/../../global",
        "eu?x",
        "us-central1#x",
    ] {
        assert!(parse(location, "gemini-4-live").is_none(), "{location:?}");
    }
    assert!(parse(&format!("{}-west1", "a".repeat(50)), "gemini-4-live").is_none());
    for model in [
        "",
        "gemini-",
        "gemini-..",
        "models/gemini-4-live",
        "gemini-4/live",
        "gemini-4-live?x",
        "gemini-4-live\n",
    ] {
        assert!(parse("eu", model).is_none(), "{model:?}");
    }
}

#[cfg(unix)]
#[test]
fn non_unicode_location_cannot_fall_back_to_global() {
    use std::os::unix::ffi::OsStringExt;
    let config = Config::parse_with_env(&settings().to_string(), |key| match key {
        "POD_LIVE_VERTEX_LOCATION" => Some(std::ffi::OsString::from_vec(vec![0xff])),
        "VERTEX_LOCATION" => Some("global".into()),
        _ => None,
    });
    assert!(config.is_none());
}

#[test]
fn pinned_config_rejects_ambiguous_prices_and_project_paths() {
    for invalid in [json!("test/../global"), json!(""), json!("a@b.example")] {
        let mut value = settings();
        value["project"] = invalid;
        assert!(Config::parse(&value.to_string()).is_none());
    }
    for invalid in [json!(null), json!(-10), json!(0.3), json!(0)] {
        let mut value = settings();
        value["prices"]["nok"]["output_audio"] = invalid;
        assert!(Config::parse(&value.to_string()).is_none());
    }
    for field in ["endpoint", "location", "model"] {
        let mut value = settings();
        value[field] = json!("ws://localhost");
        assert!(Config::parse(&value.to_string()).is_none());
    }
}

#[test]
fn repeats_and_cumulative_reports_inside_one_turn_then_rebilled_history() {
    let prices = Config::parse(&settings().to_string()).unwrap().prices;
    let mut meter = Meter::new();
    let first = meter.observe(&snapshot(), &prices).unwrap().unwrap();
    assert_eq!(
        (
            first.input,
            first.output,
            first.cached,
            first.usd,
            first.nok
        ),
        (9, 2, 2, 20, 40)
    );
    assert!(meter.observe(&snapshot(), &prices).unwrap().is_none());
    let last = json!({"server_content":{"turn_complete":true},"usage_metadata":{
        "prompt_token_count":9,"prompt_tokens_details":[{"modality":"AUDIO","token_count":4},{"modality":"TEXT","token_count":5}],
        "response_token_count":3,"response_tokens_details":[{"modality":"TEXT","token_count":1},{"modality":"AUDIO","token_count":2}],
        "cached_content_token_count":2,"cache_tokens_details":[{"modality":"TEXT","token_count":2}]
    }});
    let more = meter.observe(&last, &prices).unwrap().unwrap();
    assert_ne!(first.event_id, more.event_id);
    assert_eq!(
        (more.input, more.output, more.cached, more.usd, more.nok),
        (0, 1, 0, 3, 6)
    );
    assert!(meter.observe(&last, &prices).unwrap().is_none());
    meter
        .observe(
            &json!({"serverContent":{"modelTurn":{"parts":[]}}}),
            &prices,
        )
        .unwrap();
    let next = meter.observe(&last, &prices).unwrap().unwrap();
    assert_eq!(
        (next.input, next.output, next.cached, next.usd, next.nok),
        (9, 3, 2, 23, 46)
    );
}

#[test]
fn empty_end_marker_then_standalone_usage_and_its_final_do_not_charge_twice() {
    let prices = Config::parse(&settings().to_string()).unwrap().prices;
    let mut meter = Meter::new();
    let earlier = json!({"usageMetadata":{
        "promptTokensDetails":[{"modality":"TEXT","tokenCount":3}]
    }});
    assert_eq!(meter.observe(&earlier, &prices).unwrap().unwrap().input, 3);
    let marker = json!({"serverContent":{"turnComplete":true}});
    assert!(meter.observe(&marker, &prices).unwrap().is_none());
    let mut frame = json!({"usageMetadata":{
        "responseTokensDetails":[{"modality":"AUDIO","tokenCount":2}]
    }});
    assert_eq!(meter.observe(&frame, &prices).unwrap().unwrap().output, 2);
    frame["serverContent"] = marker["serverContent"].clone();
    assert!(meter.observe(&frame, &prices).unwrap().is_none());
}

#[test]
fn repeated_final_below_a_high_water_mark_preserves_the_next_turn() {
    let prices = Config::parse(&settings().to_string()).unwrap().prices;
    let mut meter = Meter::new();
    let end = |count| {
        json!({"serverContent":{"turnComplete":true},"usageMetadata":{
            "responseTokensDetails":[{"modality":"AUDIO","tokenCount":count}]
        }})
    };
    let first = meter.observe(&snapshot(), &prices).unwrap().unwrap();
    assert_eq!(first.output, 2);
    // The last frame carries only one of the audio tokens already seen.
    for frame in [
        end(1),
        json!({"serverContent":{"turnComplete":true}}),
        json!({"server_content":{"turn_complete":true},"usage_metadata":{
            "candidates_tokens_details":[{"modality":"AUDIO","token_count":1}]
        }}),
    ] {
        assert!(meter.observe(&frame, &prices).unwrap().is_none());
    }
    // A distinct final report can equal an older high. A new input starts
    // another turn even when the final counts then repeat exactly.
    let next = meter.observe(&end(2), &prices).unwrap().unwrap();
    assert_eq!((next.input, next.output, next.usd), (0, 2, 8));
    let input = json!({"serverContent":{"inputTranscription":{"text":"hello"}}});
    assert!(meter.observe(&input, &prices).unwrap().is_none());
    let last = meter.observe(&end(2), &prices).unwrap().unwrap();
    assert_eq!((last.input, last.output, last.usd), (0, 2, 8));
    assert_ne!(next.event_id, last.event_id);
}

#[test]
fn carry_over_fractional_micros_and_count_audio_cache_once() {
    let prices = Config::parse(&settings().to_string()).unwrap().prices;
    let mut meter = Meter::new();
    for (n, usd) in [(1, 1), (2, 0), (3, 1)] {
        let frame = json!({"usageMetadata":{"promptTokensDetails":[{"modality":"TEXT","tokenCount":n}],"cachedContentTokenCount":n}});
        let event = meter.observe(&frame, &prices).unwrap().unwrap();
        assert_eq!((event.usd, event.nok, event.cached), (usd, 1, 1));
    }
    let frame = json!({"usageMetadata":{"promptTokensDetails":[{"modality":"AUDIO","tokenCount":5}],
        "cacheTokensDetails":[{"modality":"AUDIO","tokenCount":2}],
        "candidatesTokensDetails":[{"modality":"TEXT","tokenCount":1}],"thoughtsTokenCount":1}});
    let event = Meter::new().observe(&frame, &prices).unwrap().unwrap();
    assert_eq!(
        (
            event.input,
            event.output,
            event.cached,
            event.usd,
            event.nok
        ),
        (5, 2, 2, 14, 28)
    );
}

#[test]
fn reject_unknown_or_unpriceable_usage_and_overflow() {
    let prices = Config::parse(&settings().to_string()).unwrap().prices;
    for metadata in [
        json!({"promptTokenCount":5}),
        json!({"promptTokensDetails":[{"modality":"VIDEO","tokenCount":4}]}),
        json!({"promptTokensDetails":[{"modality":"TEXT","tokenCount":-1}]}),
        json!({"promptTokensDetails":[{"modality":"TEXT","tokenCount":1}],"cachedContentTokenCount":2}),
        json!({"responseTokensDetails":[{"modality":"AUDIO","tokenCount":i64::MAX}]}),
        json!({"totalTokenCount":5}),
        json!({"promptTokenCount":1.7}),
        json!({"toolUsePromptTokenCount":1}),
    ] {
        assert!(Meter::new()
            .observe(&json!({"usageMetadata":metadata}), &prices)
            .is_err());
    }
    let mut meter = Meter::new();
    meter.observe(&snapshot(), &prices).unwrap();
    let mut changed = snapshot();
    changed["usageMetadata"]["cachedContentTokenCount"] = json!(3);
    changed["usageMetadata"]["cacheTokensDetails"][0]["tokenCount"] = json!(3);
    assert!(meter.observe(&changed, &prices).is_err());
}
