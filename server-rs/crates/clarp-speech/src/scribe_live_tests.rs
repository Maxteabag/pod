use serde_json::{Value, json};

use super::*;

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_string()).collect()
}

#[test]
fn keyterms_keep_the_order_and_stay_within_a_hundred_words_and_a_thousand_characters() {
    let many: Vec<String> = (0..150).map(|n| format!("T{n}")).collect();
    let kept = keyterms(&many);
    assert_eq!(kept.len(), MOST_TERMS);
    assert_eq!(kept[..3], words(&["T0", "T1", "T2"]));

    // Forty-nine characters each: twenty fit in a thousand, and the rest are passed over.
    let long: Vec<String> = (0..40)
        .map(|n| format!("{n:02}{}", "x".repeat(60)))
        .collect();
    let kept = keyterms(&long);
    assert_eq!(kept.len(), 20);
    assert!(
        kept.iter()
            .all(|term| term.chars().count() == MOST_TERM_CHARS)
    );
    assert_eq!(kept.iter().map(|t| t.chars().count()).sum::<usize>(), 980);

    // A shorter word after one that would not fit is still taken; the count is in
    // characters, not bytes.
    let mut mixed = long[..20].to_vec();
    mixed.push("y".repeat(40));
    mixed.push("Ærlig".to_string());
    let kept = keyterms(&mixed);
    assert_eq!(kept.last().unwrap(), "Ærlig");
    assert_eq!(kept.len(), 21);
}

#[test]
fn keyterms_are_each_taken_once_and_blanks_never() {
    let kept = keyterms(&words(&[
        " Koko ",
        "koko",
        "",
        "  ",
        "Ringerikskraft",
        "KOKO",
    ]));
    assert_eq!(kept, words(&["Koko", "Ringerikskraft"]));
}

#[test]
fn the_address_names_the_model_the_rate_vad_commits_and_each_keyterm() {
    let terms = words(&["Pod", "two words", "a&b=c/d", "über"]);
    assert_eq!(
        address(ENDPOINT, 16_000, &terms),
        "wss://api.elevenlabs.io/v1/speech-to-text/realtime?model_id=scribe_v3_live\
         &audio_format=pcm_16000&commit_strategy=vad&keyterms=Pod&keyterms=two+words\
         &keyterms=a%26b%3Dc%2Fd&keyterms=%C3%BCber"
    );
    assert_eq!(
        address("ws://127.0.0.1:9/v1/speech-to-text/realtime", 24_000, &[]),
        "ws://127.0.0.1:9/v1/speech-to-text/realtime?model_id=scribe_v3_live\
         &audio_format=pcm_24000&commit_strategy=vad"
    );
    assert!(takes_rate(16_000) && takes_rate(48_000));
    assert!(!takes_rate(11_025));
}

#[test]
fn audio_goes_as_base64_chunks_and_the_end_is_an_empty_commit() {
    let chunk: Value = serde_json::from_str(&audio_chunk(&[1, 2, 3, 4], 16_000)).unwrap();
    assert_eq!(
        chunk,
        json!({"message_type": "input_audio_chunk", "audio_base_64": "AQIDBA==",
               "commit": false, "sample_rate": 16000})
    );
    let end: Value = serde_json::from_str(&commit(16_000)).unwrap();
    assert_eq!(
        end,
        json!({"message_type": "input_audio_chunk", "audio_base_64": "",
               "commit": true, "sample_rate": 16000})
    );
}

#[test]
fn messages_are_read_by_their_kind() {
    let said = |value: Value| read(&value);
    assert_eq!(
        said(json!({"message_type": "session_started", "session_id": "s"})),
        Event::Started
    );
    assert_eq!(
        said(json!({"message_type": "partial_transcript", "text": " hei "})),
        Event::Partial("hei".into())
    );
    assert_eq!(
        said(json!({"message_type": "committed_transcript", "text": "Hei Koko."})),
        Event::Committed("Hei Koko.".into())
    );
    assert_eq!(
        said(
            json!({"message_type": "committed_transcript_with_timestamps",
                    "text": "Hei Koko.", "language_code": "nor"})
        ),
        Event::Language("nor".into())
    );
    for kind in [
        "auth_error",
        "quota_exceeded",
        "rate_limited",
        "transcriber_error",
        "error",
    ] {
        assert_eq!(
            said(json!({"message_type": kind, "error": "x"})),
            Event::Failed(kind.into())
        );
    }
    assert_eq!(
        said(json!({"message_type": "insufficient_audio_activity"})),
        Event::Note("insufficient_audio_activity".into())
    );
    assert_eq!(said(json!({"message_type": "something_new"})), Event::Other);
}

#[test]
fn partials_show_on_top_of_what_was_committed_and_commits_accumulate() {
    let mut heard = Transcript::default();
    assert_eq!(
        heard.take(&Event::Partial("hello".into())),
        Update::Interim {
            text: "hello".into(),
            delta: "hello".into()
        }
    );
    assert_eq!(
        heard.take(&Event::Committed("Hello there.".into())),
        Update::Segment {
            text: "Hello there.".into(),
            full_text: "Hello there.".into()
        }
    );
    assert!(heard.partial.is_empty());
    assert_eq!(
        heard.take(&Event::Partial("ask Koko".into())),
        Update::Interim {
            text: "Hello there. ask Koko".into(),
            delta: "ask Koko".into()
        }
    );
    // The commit that answers `commit: true` may carry nothing; it still counts as a commit.
    assert_eq!(
        heard.take(&Event::Committed(String::new())),
        Update::Nothing
    );
    assert_eq!(heard.commits, 2);
    assert_eq!(
        heard.take(&Event::Committed("Ask Koko.".into())),
        Update::Segment {
            text: "Ask Koko.".into(),
            full_text: "Hello there. Ask Koko.".into()
        }
    );
    assert_eq!(heard.committed, "Hello there. Ask Koko.");
    assert_eq!(heard.commits, 3);
}
