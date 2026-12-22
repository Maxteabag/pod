//! Host routes and first-class module registration for custom widgets.

mod routes;

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use clarp_widgets::{Error, Widgets};

use super::{EventKinds, FeatureBuild, PodHostFeature};
use crate::edge::{ApiError, App};
use crate::modules::Module;

pub const CAPABILITIES: &[&str] = &["custom_widgets"];

pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &[],
    prefixes: &[],
    roster_prefixes: &[],
    artifact_types: &["widget"],
};

/// Default cooldown window for identical `prompt_agent` widget taps.
pub const PROMPT_COOLDOWN_MS: i64 = 15_000;

/// Upper bound on active cooldown entries kept in memory at once.
const MAX_PROMPT_COOLDOWN_ENTRIES: usize = 1024;

pub fn build(input: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    let root = input.config.data_dir.join("widgets");
    Ok(Arc::new(WidgetFeature(Arc::new(WidgetService::new(
        Widgets::new(root),
    )))))
}

pub(super) struct WidgetService {
    pub(super) store: Widgets,
    pub(super) prompt_cooldown: PromptCooldown,
}

impl WidgetService {
    fn new(store: Widgets) -> Self {
        Self {
            store,
            prompt_cooldown: PromptCooldown::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PromptKey {
    widget_id: String,
    target: String,
    prompt: String,
}

impl PromptKey {
    pub(super) fn new(widget_id: &str, target: &str, prompt: &str) -> Self {
        let normalized = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        Self {
            widget_id: widget_id.to_owned(),
            target: target.to_owned(),
            prompt: normalized,
        }
    }
}

pub(super) struct PromptCooldown {
    cooldown_ms: i64,
    entries: Mutex<HashMap<PromptKey, i64>>,
}

impl Default for PromptCooldown {
    fn default() -> Self {
        Self::with_window_ms(PROMPT_COOLDOWN_MS)
    }
}

impl PromptCooldown {
    pub(super) fn with_window_ms(cooldown_ms: i64) -> Self {
        Self {
            cooldown_ms: cooldown_ms.max(0),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Atomically reserves a dispatch slot for `key` at `now_ms`.
    /// Returns `false` if an identical prompt was already reserved within `cooldown_ms`.
    pub(super) fn try_acquire(&self, key: PromptKey, now_ms: i64) -> bool {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries.retain(|_, ts| now_ms >= *ts && now_ms.saturating_sub(*ts) < self.cooldown_ms);
        if entries.contains_key(&key) {
            return false;
        }
        if entries.len() >= MAX_PROMPT_COOLDOWN_ENTRIES
            && let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, ts)| **ts)
                .map(|(entry_key, _)| entry_key.clone())
        {
            entries.remove(&oldest);
        }
        entries.insert(key, now_ms);
        true
    }

    /// Releases a previously reserved dispatch slot if its dispatch failed.
    pub(super) fn release(&self, key: &PromptKey, reserved_at_ms: i64) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if entries.get(key) == Some(&reserved_at_ms) {
            entries.remove(key);
        }
    }
}

struct WidgetFeature(Arc<WidgetService>);

impl PodHostFeature for WidgetFeature {
    fn id(&self) -> &'static str {
        Module::Widgets.key()
    }

    fn capabilities(&self) -> &'static [&'static str] {
        CAPABILITIES
    }

    fn event_kinds(&self) -> &'static EventKinds {
        &EVENT_KINDS
    }

    fn service(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        Some(self.0.clone())
    }

    fn routes(&self) -> Router<App> {
        routes::routes()
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        let status = match error {
            Error::Invalid(_) => StatusCode::BAD_REQUEST,
            Error::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Error::Missing => StatusCode::NOT_FOUND,
            Error::Storage(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Error::Command(_) => StatusCode::BAD_GATEWAY,
        };
        ApiError::new(status, error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_cooldown_deduplicates_within_window_and_allows_after_expiry() {
        let cooldown = PromptCooldown::with_window_ms(15_000);
        let key = PromptKey::new("score", "agent-1", "Summarize   this\nscoreboard ");
        let same = PromptKey::new("score", "agent-1", "Summarize this scoreboard");
        let other_prompt = PromptKey::new("score", "agent-1", "Different prompt");
        let other_target = PromptKey::new("score", "agent-2", "Summarize this scoreboard");

        assert!(cooldown.try_acquire(key.clone(), 1_000));
        assert!(!cooldown.try_acquire(same.clone(), 1_500));
        assert!(!cooldown.try_acquire(same.clone(), 15_999));
        assert!(cooldown.try_acquire(other_prompt, 1_500));
        assert!(cooldown.try_acquire(other_target, 1_500));
        assert!(cooldown.try_acquire(same, 16_000));
    }

    #[test]
    fn prompt_cooldown_release_restores_retry_only_for_matching_reservation() {
        let cooldown = PromptCooldown::with_window_ms(15_000);
        let key = PromptKey::new("score", "agent-1", "Retry me");

        assert!(cooldown.try_acquire(key.clone(), 10_000));
        cooldown.release(&key, 9_999);
        assert!(!cooldown.try_acquire(key.clone(), 10_500));
        cooldown.release(&key, 10_000);
        assert!(cooldown.try_acquire(key, 10_500));
    }

    #[test]
    fn prompt_cooldown_evicts_oldest_when_bounded_capacity_is_reached() {
        let cooldown = PromptCooldown::with_window_ms(15_000);
        for i in 0..(MAX_PROMPT_COOLDOWN_ENTRIES + 5) {
            let key = PromptKey::new("score", "agent-1", &format!("prompt-{i}"));
            assert!(cooldown.try_acquire(key, 1_000 + i as i64));
        }
        let entries = cooldown
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(entries.len(), MAX_PROMPT_COOLDOWN_ENTRIES);
        assert!(!entries.contains_key(&PromptKey::new("score", "agent-1", "prompt-0")));
    }
}
