//! The versions of a reply its agent corrected in place, as the Edit history
//! dialog lists them, and the small caption over what proactive thinking
//! wrote (`clarp_core::message_edit`).

use chrono::{DateTime, TimeZone};
use clarp_core::message_edit;
use clarp_core::protocol::Message;
use clarp_core::{time_format, tr};

// i18n-screen: chat

/// One version of a reply.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Version {
    /// What it is: the current version, a revised one or the original.
    pub label: String,
    /// When it was written; empty when the Host gives no usable time.
    pub when: String,
    /// Why it replaced the version before it. The original replaced nothing,
    /// so it never has one.
    pub reason: String,
    pub text: String,
}

/// Today's time of day, or the day and the time.
pub fn moment<Tz: TimeZone>(at_ms: i64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let today = now.timezone().timestamp_millis_opt(at_ms).single().is_some_and(|at| at.date_naive() == now.date_naive());
    if today { time_format::time_of(at_ms, now) } else { time_format::day_and_time(at_ms, now) }
}

/// A version's words, read as the chat reads a reply: without voice markup.
fn readable(text: &str) -> String {
    if clarp_core::text::carries_speech(text) {
        clarp_core::text::reply_parts(text, false).1
    } else {
        clarp_core::text::cleaned_display_text(text, false)
    }
}

/// Every version of `message`, the current one first and the original last;
/// empty for a message that was never corrected. A history entry carries the
/// time and the reason of the version that replaced it, so each is shown on
/// the version after the entry's own text.
pub fn versions<Tz: TimeZone>(message: &Message, now: &DateTime<Tz>) -> Vec<Version>
where
    Tz::Offset: std::fmt::Display,
{
    if !message_edit::is_edited(message) {
        return Vec::new();
    }
    let history = &message.edit_history;
    let texts = history.iter().map(|entry| entry.text.as_str()).chain([message.text.as_str()]);
    let mut versions: Vec<Version> = texts
        .enumerate()
        .map(|(index, text)| {
            let replaced = index.checked_sub(1).and_then(|before| history.get(before));
            let current = index == history.len();
            let label = if index == 0 {
                // i18n: Edit history dialog, label of the first version of a reply (noun)
                tr!("message version" => "Original")
            } else if current {
                // i18n: Edit history dialog, label of the version of a reply the chat shows now
                tr!("message version" => "Current version")
            } else {
                // i18n: Edit history dialog, label of a version of a reply between the original and the current one (adjective)
                tr!("message version" => "Revised")
            };
            let at = match replaced {
                None => time_format::epoch_ms(&message.timestamp),
                Some(entry) => entry.edited_at_ms.or(if current { message.edited_at_ms } else { None }),
            };
            Version {
                label,
                when: at.map(|at| moment(at, now)).unwrap_or_default(),
                reason: replaced.map(|entry| entry.reason.trim().to_owned()).unwrap_or_default(),
                text: readable(text),
            }
        })
        .collect();
    versions.reverse();
    versions
}

/// The caption over a message proactive thinking wrote on its own, by its
/// track; empty for any other message.
pub fn proactive_caption(track: &str) -> String {
    match track {
        // i18n: chat, small caption over a message the agent sent by itself after double-checking its answer (noun phrase, the feature Second Thought)
        "second_thought" => tr!("proactive message" => "Second thought"),
        // i18n: chat, small caption over a message from the background mind that follows the chats (noun phrase, the feature Lingering)
        "lingering" => tr!("proactive message" => "Lingering thought"),
        // i18n: chat, small caption over a message the agent sent by itself after looking into something thoroughly (noun phrase)
        "deep_research" => tr!("proactive message" => "Deep research"),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::{Value, json};

    fn message(row: Value) -> Message {
        Message::from_json(row.as_object().unwrap())
    }

    fn at(text: &str) -> i64 {
        time_format::epoch_ms(text).unwrap()
    }

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 27, 18, 0, 0).unwrap()
    }

    #[test]
    fn a_time_and_a_reason_belong_to_the_version_that_replaced_the_entry() {
        let (first, second) = (at("2026-12-27T10:05:00Z"), at("2026-12-27T11:30:00Z"));
        let row = message(json!({"id": "a", "role": "assistant", "text": "Third", "timestamp": "2026-12-26T09:00:00Z",
            "edited_at_ms": second, "edit_history": [
                {"text": "First", "edited_at_ms": first, "reason": " Wrong year "},
                {"text": "Second", "edited_at_ms": second, "reason": "Found the source"}]}));
        let shown = versions(&row, &now());
        let words: Vec<_> = shown.iter().map(|v| (v.label.as_str(), v.text.as_str(), v.reason.as_str())).collect();
        assert_eq!(words, [
            ("Current version", "Third", "Found the source"),
            ("Revised", "Second", "Wrong year"),
            ("Original", "First", ""),
        ]);
        assert_eq!(shown[0].when, time_format::time_of(second, &now()));
        assert_eq!(shown[1].when, time_format::time_of(first, &now()));
        assert_eq!(shown[2].when, time_format::day_and_time(at("2026-12-26T09:00:00Z"), &now()), "the original was written when the row was");
    }

    #[test]
    fn a_damaged_entry_moves_no_reason_onto_another_version() {
        let row = message(json!({"id": "a", "role": "assistant", "text": "Now", "timestamp": "", "edited_at_ms": 5_000, "edit_history": [
            "not an entry", {"text": "Middle", "reason": "Second fix"}]}));
        let shown = versions(&row, &now());
        assert_eq!(shown.iter().map(|v| v.reason.as_str()).collect::<Vec<_>>(), ["Second fix", "", ""]);
        assert_eq!(shown[0].when, time_format::day_and_time(5_000, &now()), "the row's own time stands in for the last edit's");
        assert_eq!((shown[1].when.as_str(), shown[2].when.as_str()), ("", ""));
    }

    #[test]
    fn only_a_corrected_reply_has_versions() {
        let entry = json!([{"text": "Before", "edited_at_ms": 5, "reason": ""}]);
        for row in [
            json!({"id": "a", "role": "assistant", "text": "Now"}),
            json!({"id": "a", "role": "assistant", "text": "Now", "edited_at_ms": 5, "edit_history": []}),
            json!({"id": "a", "role": "assistant", "text": "Now", "edit_history": entry}),
            json!({"id": "a", "role": "user", "text": "Now", "edited_at_ms": 5, "edit_history": entry}),
        ] {
            assert!(versions(&message(row.clone()), &now()).is_empty(), "{row}");
        }
    }

    #[test]
    fn each_track_has_its_caption() {
        assert_eq!(proactive_caption("second_thought"), "Second thought");
        assert_eq!(proactive_caption("lingering"), "Lingering thought");
        assert_eq!(proactive_caption("deep_research"), "Deep research");
        assert_eq!(proactive_caption(""), "");
        assert_eq!(proactive_caption("something_new"), "");
    }
}
