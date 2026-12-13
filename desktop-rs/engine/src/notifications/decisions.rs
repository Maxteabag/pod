//! A quiet Host can still replay its retained history after a long wait.
//! Remember the last full window of displayed or closed decision identities
//! by arrival order. A local clock change cannot expire an entry early.
use super::{Object, Value, json};
use std::collections::{HashSet, VecDeque};

// `clarp-host::hub::KEEP_MAX`. Each entry corresponds to at least one
// event in the stream. Only the ids and the original receipt time persist.
pub(super) const REPLAY_LIMIT: usize = 20_000;

#[derive(Default)]
pub(super) struct Notices {
    seen: HashSet<(String, String)>,
    arrivals: VecDeque<(String, String, i64)>,
}

impl Notices {
    pub(super) fn remember(&mut self, session: &str, decision: &str) -> bool {
        self.add(
            session.into(),
            decision.into(),
            chrono::Utc::now().timestamp_millis(),
        )
    }

    fn add(&mut self, session: String, decision: String, received: i64) -> bool {
        if session.is_empty()
            || decision.is_empty()
            || !self.seen.insert((session.clone(), decision.clone()))
        {
            return false;
        }
        self.arrivals.push_back((session, decision, received));
        if self.arrivals.len() > REPLAY_LIMIT
            && let Some((name, id, _)) = self.arrivals.pop_front()
        {
            self.seen.remove(&(name, id));
        }
        true
    }

    pub(super) fn restore(&mut self, saved: &Object) {
        for row in json::array(saved, "decision_notices") {
            if let Ok((session, decision, at)) = serde_json::from_value(row.clone()) {
                self.add(session, decision, at);
            }
        }
    }

    pub(super) fn save(&self) -> Value {
        json!(self.arrivals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_clock_cannot_make_a_quiet_hosts_question_new_again() {
        let mut notices = Notices::default();
        let mut saved = Object::new();
        saved.insert(
            "decision_notices".into(),
            json!([["oak", "held", 1], ["oak", "closed", 2]]),
        );
        notices.restore(&saved);
        assert!(!notices.remember("oak", "held"));
        assert!(!notices.remember("oak", "closed"));
        assert!(notices.remember("pine", "held"));
        assert!(notices.remember("oak", "new"));
        saved.insert("decision_notices".into(), notices.save());
        let mut restored = Notices::default();
        restored.restore(&saved);
        assert!(!restored.remember("oak", "held"));
        for n in 0..REPLAY_LIMIT {
            assert!(restored.add("oak".into(), format!("later-{n}"), 1));
        }
        assert_eq!(restored.arrivals.len(), REPLAY_LIMIT);
        assert_eq!(restored.seen.len(), REPLAY_LIMIT);
        assert!(!restored.remember("oak", "later-0"));
        assert!(restored.remember("oak", "held"));
    }
}
