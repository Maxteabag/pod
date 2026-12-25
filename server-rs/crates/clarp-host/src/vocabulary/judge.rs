//! Optional transcript junk filtering service for voice transcription.
//! Reads this Host's settings and keys, and leaves provider resolution, circuit breaking and
//! settings validation to [`clarp_vocabulary::judge`].
use crate::edge::App;
use clarp_vocabulary::judge::{self as domain, ProviderAvailability, SITES, SettingsSnapshot};
use serde_json::{Value, json};

pub(crate) use clarp_vocabulary::judge::{Judge, Resolved};

fn budget(dir: &crate::fleet::Directory) -> u64 {
    domain::parse_timeout_setting(dir.setting("judgments.timeout_ms"))
}

fn configured_provider(dir: &crate::fleet::Directory) -> &'static str {
    dir.setting("judgments.provider")
        .and_then(domain::normalize_provider)
        .unwrap_or("auto")
}

fn configured_model(dir: &crate::fleet::Directory) -> String {
    domain::normalize_model_override(dir.setting("judgments.model"))
}

/// Resolve the active decision-model provider, credential, and model for this Host.
/// In `"auto"` mode, preserves backwards compatibility by preferring `"typesafe"` when its key is
/// configured, otherwise selecting the first available key among OpenAI, Anthropic, and Google.
pub(crate) fn resolve(app: &App) -> Option<Resolved> {
    let dir = app.fleet.directory();
    let configured = configured_provider(&dir);
    let model_override = configured_model(&dir);
    domain::resolve_provider(configured, &model_override, |name| app.ears.key(name))
}

pub(super) fn provider_availability(app: &App) -> ProviderAvailability {
    ProviderAvailability {
        openai: app.ears.key("openai").is_some(),
        anthropic: app.ears.key("anthropic").is_some(),
        google: app.ears.key("gemini").is_some(),
        typesafe: app.ears.key("typesafe").is_some(),
    }
}

pub(super) fn status(app: &App) -> Value {
    let dir = app.fleet.directory();
    let sites: serde_json::Map<_, _> = SITES
        .iter()
        .map(|s| {
            (
                s.to_string(),
                json!(dir.setting(&format!("judgments.{s}")) == Some("true")),
            )
        })
        .collect();
    let provider = configured_provider(&dir);
    let model = configured_model(&dir);
    let resolved = resolve(app);
    domain::build_status(SettingsSnapshot {
        enabled: dir.setting("judgments.enabled") == Some("true"),
        timeout_ms: budget(&dir),
        breaker_remaining_secs: app.ears.judge.remaining(),
        provider,
        model: &model,
        sites,
        resolved: resolved.as_ref(),
    })
}
