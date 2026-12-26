//! What this Host lately told the phones, and what the arbiter said of each event.
//!
//! Both are kept in memory: a restarted Host begins with neither.

use std::collections::VecDeque;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::sync::{Arc, OnceLock};

use serde::Serialize;

use super::Verdict;

/// How long a push counts as recent, and the most of them the model is shown: the newest. The
/// prompt says both.
pub(super) const RECENT_MS: i64 = 24 * 60 * 60 * 1_000;
pub(super) const MOST_PUSHES: usize = 60;
/// How many verdicts are kept for the other phones of an event, and for its retries.
const MOST_VERDICTS: usize = 256;

/// A push that went out.
#[derive(Debug, Clone)]
pub struct Sent {
    pub at_ms: i64,
    /// The event it told of ([`event_key`]).
    pub event: String,
    pub event_kind: &'static str,
    pub agent_name: String,
    /// The words the phone was handed.
    pub text: String,
}

/// The same as the model is shown it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecentPush {
    pub agent_name: String,
    pub event_kind: &'static str,
    pub secs_ago: i64,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct PushHistory {
    sent: VecDeque<Sent>,
    verdicts: VecDeque<(String, Arc<OnceLock<Verdict>>)>,
}

impl PushHistory {
    /// The pushes of the last day, newest first, but for those of `event` itself: that another
    /// phone was already told of it makes it no repetition.
    pub fn recent(&self, event: &str, now_ms: i64) -> Vec<RecentPush> {
        self.sent
            .iter()
            .rev()
            .filter(|sent| sent.event != event && now_ms.saturating_sub(sent.at_ms) <= RECENT_MS)
            .take(MOST_PUSHES)
            .map(|sent| RecentPush {
                agent_name: sent.agent_name.clone(),
                event_kind: sent.event_kind,
                secs_ago: now_ms.saturating_sub(sent.at_ms).max(0) / 1_000,
                text: sent.text.clone(),
            })
            .collect()
    }

    /// Keeps a push that went out, once for all the phones it went to.
    pub fn record(&mut self, sent: Sent) {
        if self.sent.iter().any(|kept| kept.event == sent.event) {
            return;
        }
        // One more than is shown: the event being judged is left out of what is shown.
        while self.sent.len() > MOST_PUSHES {
            self.sent.pop_front();
        }
        self.sent.push_back(sent);
    }

    /// The place of the one verdict on `round` of an event. Whoever comes first fills it; the
    /// event's other phones and its retries wait for it and read it.
    pub fn verdict(&mut self, round: &str) -> Arc<OnceLock<Verdict>> {
        if let Some((_, kept)) = self.verdicts.iter().find(|(key, _)| key == round) {
            return kept.clone();
        }
        if self.verdicts.len() >= MOST_VERDICTS {
            self.verdicts.pop_front();
        }
        let place = Arc::new(OnceLock::new());
        self.verdicts.push_back((round.to_owned(), place.clone()));
        place
    }
}

/// What tells one event from another: its id, and its words, as one id can come with new ones.
pub fn event_key(id: &str, message: &str) -> String {
    let mut words = DefaultHasher::new();
    message.hash(&mut words);
    format!("{id}:{:x}", words.finish())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::pusher::attention_arbiter::{Decision, VerdictSource};

    fn sent(event: &str, at_ms: i64, text: &str) -> Sent {
        Sent {
            at_ms,
            event: event.into(),
            event_kind: "reply",
            agent_name: "Harbor".into(),
            text: text.into(),
        }
    }

    #[test]
    fn the_model_is_shown_what_the_phone_was_told_newest_first_and_never_the_event_itself() {
        let mut history = PushHistory::default();
        history.record(sent("a", 1_000, "The shop is down."));
        history.record(sent("b", 61_000, "The shop is up."));
        // A second phone of the same event is the same push.
        history.record(sent("b", 62_000, "The shop is up."));
        let texts = |event: &str, now| -> Vec<(i64, String)> {
            history
                .recent(event, now)
                .into_iter()
                .map(|push| (push.secs_ago, push.text))
                .collect()
        };
        assert_eq!(
            texts("c", 121_000),
            [
                (60, "The shop is up.".to_owned()),
                (120, "The shop is down.".to_owned())
            ]
        );
        assert_eq!(texts("b", 121_000), [(120, "The shop is down.".to_owned())]);
        // A day later the first has left, and the second has not.
        assert_eq!(texts("c", 1_001 + RECENT_MS).len(), 1);
    }

    #[test]
    fn the_newest_pushes_are_kept_when_there_are_too_many() {
        let mut history = PushHistory::default();
        for n in 0..200_i64 {
            history.record(sent(&n.to_string(), n, &n.to_string()));
        }
        let shown = history.recent("199", 200);
        assert_eq!(shown.len(), MOST_PUSHES);
        assert_eq!(shown[0].text, "198");
        assert_eq!(history.recent("other", 200).len(), MOST_PUSHES);
    }

    #[test]
    fn an_event_is_judged_once_for_all_its_phones_and_again_in_its_next_round() {
        let history = std::sync::Mutex::new(PushHistory::default());
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let judge = |round: &str| {
            let place = history.lock().unwrap().verdict(round);
            place
                .get_or_init(|| {
                    asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    Verdict {
                        decision: Decision::PushNow,
                        reasoning: String::new(),
                        source: VerdictSource::FrontierModel,
                        overruled: None,
                    }
                })
                .decision
        };
        // Two lanes come at the same moment: one asks, the other waits for the answer.
        std::thread::scope(|scope| {
            for _ in 0..2 {
                scope.spawn(|| assert_eq!(judge("d1/0"), Decision::PushNow));
            }
        });
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        judge("d1/1");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn one_id_with_new_words_is_a_new_event() {
        assert_eq!(event_key("run", "a"), event_key("run", "a"));
        assert_ne!(event_key("run", "a"), event_key("run", "b"));
    }
}
