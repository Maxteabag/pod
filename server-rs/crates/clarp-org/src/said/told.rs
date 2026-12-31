//! What stands in an artifact, in words: for whoever reads it as one text.

use std::fmt::Write as _;

use serde_json::{Map, Value};

use super::{Said, words};

/// Where a chapter's file and its picture are. They are no words.
const FILES: [&str; 2] = ["url", "thumbnail_url"];

impl Said {
    /// Everything it says: what is written for people first, and what a player needs to know last.
    /// Of a recording that is what was said in it, and what its parts are called. `otherwise` is
    /// what came beside a kind that is no text here ([`super::Incoming`]).
    pub fn in_words(&self, otherwise: Option<&str>) -> String {
        let mut fields = self.payload.clone();
        let mut text = |name: &str| match fields.get(name) {
            Some(Value::String(_)) => fields.remove(name).and_then(|text| match text {
                Value::String(text) => Some(text),
                _ => None,
            }),
            _ => None,
        };
        let (content, transcript) = (text("content"), text("transcript"));
        let named = |what: &str, text: Option<String>| {
            text.filter(|text| !text.trim().is_empty())
                .map(|text| format!("{what}:\n{text}"))
        };
        let version = Some(self.version_label.trim()).filter(|label| !label.is_empty());
        let mut parts = vec![
            Some(self.title.clone()),
            Some(self.summary.clone()),
            version.map(|label| format!("Version: {label}")),
            self.text.clone(),
            content,
            otherwise.map(str::to_owned),
            named("Transcript", transcript),
            named("Chapters", chapters(&fields)),
        ];
        if parts.last().is_some_and(Option::is_some) {
            fields.remove("chapters");
            fields.remove("chapter_sections");
        }
        parts.push(Some(words::of(&fields)));
        let parts = parts.into_iter().flatten();
        let parts: Vec<String> = parts.filter(|part| !part.trim().is_empty()).collect();
        parts.join("\n\n")
    }
}

/// The parts of a recording, each with when it begins, and the headings they stand under.
fn chapters(payload: &Map<String, Value>) -> Option<String> {
    let rows = |name: &str| payload.get(name).and_then(Value::as_array);
    let sections = rows("chapter_sections")
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut said = String::new();
    for (at, chapter) in rows("chapters")?.iter().enumerate() {
        for section in sections
            .iter()
            .filter(|it| it["first_chapter_index"].as_u64() == Some(at as u64))
        {
            let _ = writeln!(said, "{}", line(section));
        }
        let begins = chapter["start_ms"]
            .as_u64()
            .map(|ms| format!("[{}] ", clock(ms)));
        let _ = writeln!(said, "{}{}", begins.unwrap_or_default(), line(chapter));
    }
    Some(said)
}

/// What a chapter or a heading is called, and what else is written of it.
fn line(row: &Value) -> String {
    let mut said = row["title"].as_str().unwrap_or_default().to_owned();
    for (name, value) in row.as_object().into_iter().flatten() {
        let known = name == "title" || FILES.contains(&name.as_str());
        if let Some(text) = value.as_str().filter(|text| !known && !text.is_empty()) {
            let _ = write!(said, "; {}: {text}", name.replace('_', " "));
        }
    }
    said
}

/// A time in a recording, as a player shows it.
fn clock(ms: u64) -> String {
    let (hours, minutes, seconds) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1_000 % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn said(kind: &str, payload: Value) -> Said {
        let payload = payload.as_object().unwrap().clone();
        Said::new(kind, "The plan", "What we agreed on", "v2", payload, None)
    }

    #[test]
    fn a_text_is_its_title_and_what_it_says() {
        let text = said("document", json!({ "content": "One.\n\nTwo." }));
        let words = "The plan\n\nWhat we agreed on\n\nVersion: v2\n\nOne.\n\nTwo.";
        assert_eq!(text.in_words(None), words);
        let bare = Said {
            title: "The plan".into(),
            text: Some("One.".into()),
            ..Said::default()
        };
        assert_eq!(bare.in_words(None), "The plan\n\nOne.");
        // Of a kind nobody here knows.
        let call = said("call_transcript", json!({ "call_id": "call_1" }));
        assert_eq!(
            call.in_words(Some("Bob: on Monday.")),
            "The plan\n\nWhat we agreed on\n\nVersion: v2\n\nBob: on Monday.\n\n\
             - **call id**: call_1\n"
        );
    }

    #[test]
    fn a_recording_is_what_was_said_in_it_and_what_its_parts_are_called() {
        let chapter = |title: &str, start_ms: u64| {
            json!({ "title": title, "start_ms": start_ms, "duration_ms": 1_000,
                    "url": "/v1/media/med_1", "thumbnail_url": "/v1/media/med_2" })
        };
        let mut last = chapter("The end", 3_723_000);
        last["notes"] = json!("With questions.");
        let mut podcast = said(
            "audio",
            json!({
                "url": "/v1/media/med_3", "file_name": "talk.mp3", "duration_ms": 4_000_000,
                "chapters": [chapter("Welcome", 0), chapter("The date", 65_000), last],
                "chapter_sections": [{ "title": "Act I", "first_chapter_index": 1 }],
                "transcript": "We meet on Friday.",
            }),
        );
        assert_eq!(
            podcast.in_words(None),
            "The plan\n\nWhat we agreed on\n\nVersion: v2\n\nTranscript:\nWe meet on Friday.\n\n\
             Chapters:\n[0:00] Welcome\nAct I\n[1:05] The date\n\
             [1:02:03] The end; notes: With questions.\n\n\n\
             - **url**: /v1/media/med_3\n- **file name**: talk.mp3\n\
             - **duration ms**: 4000000\n"
        );
        // What is no list of chapters, and no text, is told as it is.
        podcast.payload = json!({ "chapters": "none", "transcript": [{ "text": "We meet." }] })
            .as_object()
            .unwrap()
            .clone();
        let told = podcast.in_words(None);
        assert!(
            told.contains("**chapters**: none") && told.contains("We meet."),
            "{told}"
        );
    }
}
