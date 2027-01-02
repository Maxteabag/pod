//! Only the latest outcome of a real request, scoped to this running
//! Host and credential. No provider payloads, transcripts or key material.
use super::*;
use std::hash::{BuildHasher, RandomState};

#[derive(Default)]
pub(super) struct Problems {
    salt: RandomState,
    announced: Mutex<std::collections::HashSet<(String, String, &'static str)>>,
    rows: Mutex<HashMap<String, (u64, &'static str)>>,
}

impl Problems {
    pub(super) fn record(&self, model: &str, stamp: u64, error: Option<&AttemptError>) {
        let mut rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(e) = error {
            rows.insert(model.into(), (stamp, e.problem()));
        } else {
            rows.remove(model);
            self.announced
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|(_, id, _)| id != model);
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

/// Accumulated for one upload, separate from the latest status shown in Settings.
/// A short outage never posts a billing or sign-in notice in a chat.
#[derive(Default)]
pub(super) struct Recovery {
    retryable: Option<Told>,
    cause: Option<(String, &'static str)>,
}
impl Recovery {
    pub(super) fn failed(&mut self, model: &str, error: &AttemptError) {
        if heard::cloud_model(model).is_none() {
            return;
        }
        let problem = error.problem();
        // A later billing refusal must not stop automatic retry of a
        // temporary service failure. Keep the client-safe error only.
        if self.retryable.is_none()
            && let AttemptError::Failed {
                kind: Failure::Failed,
                detail,
            } = error
            && matches!(
                problem,
                "provider_unavailable" | "provider_rate_limited" | "transcription_failed"
            )
        {
            self.retryable = Some(errors::failed_response(detail.as_deref()));
        }
        if self.cause.is_some() {
            return;
        }
        if matches!(problem, "provider_quota_exceeded" | "provider_auth_failed") {
            self.cause = Some((model.to_owned(), problem));
        }
    }

    pub(super) fn final_error(self, last: AttemptError) -> Told {
        if let Some(earlier) = self.retryable
            && matches!(
                last.problem(),
                "provider_auth_failed" | "provider_quota_exceeded" | "missing_api_key"
            )
        {
            return earlier;
        }
        last.told()
    }

    pub(super) async fn heard(&self, app: &App, session: &str, model: &str, said: &Heard) {
        let local = !heard::is_cloud(model);
        if local {
            eprintln!("clarp-host: local transcription fallback succeeded");
        }
        let Some((failed, cause)) = &self.cause else {
            return;
        };
        let Some((provider, _)) = heard::cloud_model(failed) else {
            return;
        };
        let Some(member) = app.fleet.directory().named(session).cloned() else {
            return;
        };
        if said.segments.is_empty() || member.record.is_janitor {
            return;
        }
        let key = (member.record.agent_id.clone(), failed.clone(), *cause);
        let seen = &app.ears.problems.announced;
        if !seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone())
        {
            return;
        }
        let name = match provider.id {
            "elevenlabs" => "ElevenLabs",
            _ => provider.name,
        };
        let reason = if *cause == "provider_quota_exceeded" {
            "is out of credits"
        } else {
            "refused the API key"
        };
        let backup = if local {
            "A model on your computer wrote this down, so it may be less exact.".to_owned()
        } else {
            format!(
                "{} wrote this down instead.",
                clarp_kernel::voice_profile::engine_label(model)
            )
        };
        let text = format!("{name} {reason}. {backup}");
        if member
            .agent
            .note(format!("speech-fallback-{}", crate::ids::hex(16)), text)
            .await
            .is_err()
        {
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&key);
        }
    }
}
