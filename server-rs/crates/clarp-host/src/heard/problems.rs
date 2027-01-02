//! Only the latest outcome of a real request, scoped to this running
//! Host and credential. No provider payloads, transcripts or key material.
use super::*;
use std::hash::{BuildHasher, RandomState};

#[derive(Default)]
pub(super) struct Problems {
    salt: RandomState,
    rows: Mutex<HashMap<String, (u64, &'static str)>>,
}

impl Problems {
    pub(super) fn record(&self, model: &str, stamp: u64, error: Option<&AttemptError>) {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = error {
            rows.insert(model.into(), (stamp, e.problem()));
        } else {
            rows.remove(model);
        }
    }
}

impl Ears {
    pub(super) fn credential_stamp(&self, provider: &str, model: &str) -> u64 {
        let key = match provider {
            "openrouter" => openrouter_key(&self.keys),
            "google" if clarp_heard::is_gemini_transcribe_model(model) => self.key("gemini"),
            "google" => self
                .keys
                .read()
                .as_ref()
                .and_then(owner::google_speech)
                .map(|a| a.project),
            other => self.key(other),
        };
        self.problems.salt.hash_one(key)
    }

    pub(super) fn last_problem(&self, id: &Value, provider: &Value) -> Option<&'static str> {
        let id = id.as_str()?;
        let (stamp, problem) = self
            .problems
            .rows
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .copied()?;
        (stamp == self.credential_stamp(provider.as_str()?, id)).then_some(problem)
    }
}
