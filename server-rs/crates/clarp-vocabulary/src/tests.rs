use std::time::{Duration, SystemTime};

use crate::*;
use serde_json::json;

#[test]
fn audio_clip_framing_validation_and_retention_eviction() {
    assert!(valid_trace_id("01234567abcdef"));
    assert!(!valid_trace_id("short"));
    assert!(!valid_trace_id("01234567ABCDEF"));
    assert!(!valid_trace_id("../escape00"));

    let audio = b"OggS-mock-audio-payload";
    let meta = ClipMeta {
        trace_id: "0123456789abcdef",
        content_type: "audio/ogg",
        session: "alpha",
        run_id: 7,
        model: "whisper",
        bytes: audio.len(),
        created_at: 1_700_000_000_000,
        utterance_id: Some("utt-123"),
        job_id: Some("job-456"),
    };
    let encoded = encode_clip_frame(&meta, audio);
    assert!(encoded.is_some());
    if let Some(frame) = encoded {
        let decoded = decode_clip_frame(&frame);
        assert!(decoded.is_some());
        if let Some((parsed_meta, parsed_audio)) = decoded {
            assert_eq!(parsed_audio, audio);
            assert_eq!(clip_content_type(&parsed_meta), "audio/ogg");
            assert_eq!(parsed_meta["run_id"], 7);
            assert_eq!(parsed_meta["utterance_id"], "utt-123");
            assert_eq!(parsed_meta["job_id"], "job-456");
        }
        // Truncated frame must be rejected.
        assert!(decode_clip_frame(&frame[..frame.len() - 1]).is_none());
    }

    // P1-2: non-audio or active content types must fall back to application/octet-stream.
    assert_eq!(
        clip_content_type(&json!({"content_type": "text/html; charset=utf-8"})),
        "application/octet-stream"
    );
    assert_eq!(
        clip_content_type(&json!({"content_type": "image/svg+xml"})),
        "application/octet-stream"
    );
    assert_eq!(
        clip_content_type(&json!({"content_type": "audio/webm; codecs=opus"})),
        "audio/webm"
    );

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(2_000_000_000);
    let expired = select_expired_clips(
        vec![
            (now - Duration::from_secs(10), "newest"),
            (now - Duration::from_secs(20), "second"),
            (now - Duration::from_secs(30), "over_count"),
            (now - CLIP_MAX_AGE - Duration::from_secs(1), "too_old"),
        ],
        now,
        2,
        CLIP_MAX_AGE,
    );
    assert_eq!(expired, vec!["over_count", "too_old"]);
}

#[test]
fn run_indexing_provider_selection_pack_totals_and_git_parsers() {
    let mut ids = Vec::new();
    for id in [3, 1, 5, 5, 2, 4] {
        remember_id(&mut ids, id, 3);
    }
    assert_eq!(ids, vec![5, 4, 3]);
    assert_eq!(clamp_runs_limit(None), 20);
    assert_eq!(clamp_runs_limit(Some(0)), 1);
    assert_eq!(clamp_runs_limit(Some(999)), PAGE_SIZE);

    assert_eq!(
        select_provider_model("server-default", "large-v3"),
        ("faster-whisper", "large-v3")
    );
    assert_eq!(
        select_provider_model("elevenlabs:scribe_v2", "large-v3"),
        ("elevenlabs", "scribe_v2")
    );

    let audit = json!({
        "unit": "terms",
        "capacity": 100,
        "used": 2,
        "form": "terms",
        "payload": "alpha, beta",
        "included": [
            { "text": "alpha", "pack": "glossary" },
            { "text": "beta", "pack": "workspace" }
        ],
        "dropped": [
            { "text": "gamma", "pack": "glossary" }
        ]
    });
    let totals = summarize_pack_totals(&audit);
    assert_eq!(
        totals,
        vec![
            json!({ "pack": "glossary", "included": 1, "dropped": 1 }),
            json!({ "pack": "workspace", "included": 1, "dropped": 0 }),
        ]
    );

    let run = Run {
        session: "alpha".into(),
        trace: "01234567".into(),
        agent: "ag-1".into(),
        profile: Some("prof-1".into()),
        provider: "openai".into(),
        model: "gpt-4o-transcribe".into(),
        audit,
        transcript: "hello world".into(),
        latency: 45,
        now: 1234,
    };
    let row = run.row(9);
    assert_eq!(row["run_id"], 9);
    assert_eq!(row["used"], 2);
    assert_eq!(row["transcript"], "hello world");

    let stream_audit = build_stream_run_audit(&["Clarp".into(), "Axum".into()], 50);
    assert_eq!(stream_audit["used"], 2);
    assert_eq!(stream_audit["payload"], "Clarp, Axum");

    assert_eq!(
        parse_git_branches("* main\n  remotes/origin/main\n  remotes/origin/HEAD\n  feat/x\n"),
        vec!["main", "feat/x"]
    );
    assert_eq!(
        parse_git_subjects("fix one\n\nadd two\n"),
        vec!["fix one", "add two"]
    );
    assert_eq!(parse_git_paths("a.rs\0b.rs"), vec!["a.rs", "b.rs"]);
}
