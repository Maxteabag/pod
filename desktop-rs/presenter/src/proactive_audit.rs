//! The Proactive Audit's rows and words (`clarp_core::proactive_audit`).

use chrono::{DateTime, TimeZone};
use clarp_core::proactive_audit::Entry;
use clarp_core::tr;

// i18n-screen: proactive thinking

/// One check as the list draws it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Row {
    /// The agent it was about, else the track itself.
    pub title: String,
    /// The track, unless the title names it, and when.
    pub detail: String,
    pub outcome: String,
    pub failed: bool,
    /// The model's own words, else the Host's reason; empty when the outcome
    /// says it all.
    pub line: String,
}

pub fn rows<Tz: TimeZone>(entries: &[Entry], now: &DateTime<Tz>) -> Vec<Row>
where
    Tz::Offset: std::fmt::Display,
{
    entries
        .iter()
        .map(|entry| {
            let (track, when) = (track_name(&entry.track), crate::edit_history::moment(entry.timestamp_ms, now));
            let named = !entry.agent_name.is_empty();
            let facts: Vec<&str> = [if named { track.as_str() } else { "" }, when.as_str()].into_iter().filter(|fact| !fact.is_empty()).collect();
            Row {
                detail: facts.join(" · "),
                title: if named { entry.agent_name.clone() } else { track.clone() },
                outcome: outcome_name(&entry.outcome),
                failed: entry.outcome == "error",
                line: if entry.private_note.is_empty() { reason_text(&entry.reason) } else { entry.private_note.clone() },
            }
        })
        .collect()
}

/// A track's name; one this app does not know, as the Host wrote it.
pub fn track_name(track: &str) -> String {
    match track {
        // i18n: Proactive thinking audit, which part of the feature made the check (product name: Second Thought)
        "second_thought" => tr!("Second Thought"),
        // i18n: Proactive thinking audit, which part of the feature made the check (product name: Lingering)
        "lingering" => tr!("Lingering"),
        // i18n: Proactive thinking audit, which part of the feature made the check (noun phrase): the agent looked into something thoroughly by itself
        "deep_research" => tr!("proactive message" => "Deep research"),
        other => other.to_owned(),
    }
}

/// What a check did; an outcome this app does not know, as the Host wrote it.
pub fn outcome_name(outcome: &str) -> String {
    match outcome {
        // i18n: Proactive thinking audit, outcome of a check (past tense): it sent the user a message
        "spoke" => tr!("audit outcome" => "Spoke"),
        // i18n: Proactive thinking audit, outcome of a check (past tense): it corrected the agent's answer before the user had seen it
        "edited_unseen" => tr!("audit outcome" => "Edited the reply"),
        // i18n: Proactive thinking audit, outcome of a check (adjective): it found nothing worth saying
        "silent" => tr!("audit outcome" => "Silent"),
        // i18n: Proactive thinking audit, outcome of a check (past participle): what it had to say waits for a better time
        "held" => tr!("audit outcome" => "Held for later"),
        // i18n: Proactive thinking audit, outcome of a check (past participle): it did not run
        "skipped" => tr!("audit outcome" => "Skipped"),
        // i18n: Proactive thinking audit, outcome of a check (past participle): what it had to say was thrown away
        "dropped" => tr!("audit outcome" => "Dropped"),
        // i18n: Proactive thinking audit, outcome of a check (past tense): it could not be completed
        "error" => tr!("audit outcome" => "Failed"),
        other => other.to_owned(),
    }
}

/// The Host's common reasons in the app's language, a rarer one as written.
fn reason_text(reason: &str) -> String {
    match reason {
        // i18n: Proactive thinking audit, why a check did not run (noun phrase): the user's quiet hours
        "quiet hours" => tr!("Quiet hours"),
        // i18n: Proactive thinking audit, why a check did not run: the day's messages were used up
        "daily budget spent" => tr!("Daily limit reached"),
        // i18n: Proactive thinking audit, why a check said nothing: the conversation had already continued
        "no longer matters" | "chat went on, not judged" => tr!("The chat had moved on"),
        // i18n: Proactive thinking audit, why a check failed: the AI model gave no answer
        "no answer" => tr!("The model didn’t answer"),
        other => other.to_owned(),
    }
}

/// Said in place of the list when it could not be read.
pub fn unread() -> String {
    // i18n: Proactive thinking audit, shown in place of the list when it could not be loaded
    tr!("Couldn’t read the audit from the computer.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn entry(track: &str, agent: &str, outcome: &str, reason: &str, note: &str) -> Entry {
        Entry {
            timestamp_ms: 1_798_369_200_000,
            track: track.into(),
            agent_name: agent.into(),
            outcome: outcome.into(),
            reason: reason.into(),
            private_note: note.into(),
            ..Entry::default()
        }
    }

    #[test]
    fn a_correction_and_a_deep_research_read_in_plain_words() {
        let now = Utc.timestamp_millis_opt(1_798_369_200_000).unwrap();
        let time = clarp_core::time_format::time_of(1_798_369_200_000, &now);
        let shown = rows(&[
            entry("second_thought", "Mike", "edited_unseen", "", "The rate changed in October."),
            entry("deep_research", "Rachel", "spoke", "", ""),
            entry("lingering", "", "skipped", "quiet hours", ""),
            entry("lingering", "Mike", "error", "no answer", ""),
        ], &now);
        let words: Vec<_> = shown.iter().map(|r| (r.title.as_str(), r.outcome.as_str(), r.line.as_str(), r.failed)).collect();
        assert_eq!(words, [
            ("Mike", "Edited the reply", "The rate changed in October.", false),
            ("Rachel", "Spoke", "", false),
            ("Lingering", "Skipped", "Quiet hours", false),
            ("Mike", "Failed", "The model didn’t answer", true),
        ]);
        assert_eq!(shown[1].detail, format!("Deep research · {time}"));
        assert_eq!(shown[2].detail, time, "the title names the track already");
    }

    #[test]
    fn what_a_newer_host_adds_shows_as_it_wrote_it() {
        let now = Utc::now();
        let shown = rows(&[entry("night_watch", "Mike", "postponed", "by the moon", "")], &now);
        assert_eq!((shown[0].outcome.as_str(), shown[0].line.as_str()), ("postponed", "by the moon"));
        assert!(shown[0].detail.starts_with("night_watch"));
    }
}
