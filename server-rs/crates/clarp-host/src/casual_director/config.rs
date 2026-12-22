//! Front-desk backend/model/effort resolution for `ConversationDirector`.
//!
//! By default, each unbound Casual Mode agent gets an empirically fast front-desk model on its
//! own backend while leaving the background coding worker untouched on its full frontier model.
//! Agents bound to their own model provider (`codex_provider` / `agy_provider`) keep their own
//! backend and model untouched to preserve `bound_privacy`. Explicit `CLARP_CASUAL_DIRECTOR_*`
//! (or shorter `CASUAL_DIRECTOR_*`) environment variables override unbound targets.

/// Environment variable overriding the `ConversationDirector` backend (`claude`, `codex`, `agy-acp`).
pub const BACKEND_ENV: &str = "CLARP_CASUAL_DIRECTOR_BACKEND";
/// Short alias for [`BACKEND_ENV`].
pub const BACKEND_ALIAS_ENV: &str = "CASUAL_DIRECTOR_BACKEND";
/// Environment variable overriding the `ConversationDirector` model ID.
pub const MODEL_ENV: &str = "CLARP_CASUAL_DIRECTOR_MODEL";
/// Short alias for [`MODEL_ENV`].
pub const MODEL_ALIAS_ENV: &str = "CASUAL_DIRECTOR_MODEL";
/// Environment variable overriding the `ConversationDirector` reasoning effort.
pub const EFFORT_ENV: &str = "CLARP_CASUAL_DIRECTOR_EFFORT";
/// Short alias for [`EFFORT_ENV`].
pub const EFFORT_ALIAS_ENV: &str = "CASUAL_DIRECTOR_EFFORT";

const DEFAULT_CLAUDE_FAST_MODEL: &str = "claude-sonnet-5-6";
const DEFAULT_CODEX_FAST_MODEL: &str = "gpt-6.3-astra";
const DEFAULT_AGY_FAST_MODEL: &str = "gemini-helium-medium";

/// Resolved backend, model, and reasoning effort for a single `ConversationDirector` read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectorTarget {
    pub backend: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl DirectorTarget {
    /// Resolves the effective front-desk target from environment overrides and agent defaults.
    pub fn from_env(agent_backend: &str, agent_model: &str, has_own_provider: bool) -> Self {
        let env_backend = env_non_empty(BACKEND_ENV).or_else(|| env_non_empty(BACKEND_ALIAS_ENV));
        let env_model = env_non_empty(MODEL_ENV).or_else(|| env_non_empty(MODEL_ALIAS_ENV));
        let env_effort = env_non_empty(EFFORT_ENV).or_else(|| env_non_empty(EFFORT_ALIAS_ENV));
        Self::resolve(
            agent_backend,
            agent_model,
            has_own_provider,
            env_backend.as_deref(),
            env_model.as_deref(),
            env_effort.as_deref(),
        )
    }

    /// Pure resolution helper for front-desk target selection.
    ///
    /// When `has_own_provider` is `true`, `bound_privacy` forbids switching backends or overriding
    /// the bound provider's model: the agent keeps its own backend and model (at `low` effort for
    /// non-AGY backends, `None` for `agy-acp`).
    pub fn resolve(
        agent_backend: &str,
        agent_model: &str,
        has_own_provider: bool,
        env_backend: Option<&str>,
        env_model: Option<&str>,
        env_effort: Option<&str>,
    ) -> Self {
        let canonical_agent = clarp_backend::canonical_id(agent_backend.trim());
        let trimmed_agent_model = agent_model.trim();
        let clean_effort = env_effort
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        if has_own_provider {
            let model = (!trimmed_agent_model.is_empty()).then(|| trimmed_agent_model.to_owned());
            let effort = if canonical_agent == clarp_backend::agy_acp::ID {
                None
            } else {
                clean_effort.or_else(|| Some("low".to_owned()))
            };
            return Self {
                backend: canonical_agent.to_owned(),
                model,
                effort,
            };
        }

        let backend = match env_backend.map(str::trim).filter(|s| !s.is_empty()) {
            Some(override_backend) => clarp_backend::canonical_id(override_backend).to_owned(),
            None => canonical_agent.to_owned(),
        };
        let model = match env_model.map(str::trim).filter(|s| !s.is_empty()) {
            Some(override_model) => Some(override_model.to_owned()),
            None if backend == canonical_agent => fast_default_model(&backend, trimmed_agent_model),
            None => fast_default_model(&backend, ""),
        };
        let effort = match clean_effort {
            Some(override_effort) => Some(override_effort),
            // Antigravity ACP model IDs (e.g. `gemini-helium-low`, `gemini-helium-medium`) carry
            // their own effort level; avoid overriding a `-medium` model back to `low`.
            None if backend == clarp_backend::agy_acp::ID => None,
            None => Some("low".to_owned()),
        };
        Self {
            backend,
            model,
            effort,
        }
    }
}

fn fast_default_model(backend: &str, agent_model: &str) -> Option<String> {
    let lower = agent_model.to_ascii_lowercase();
    match backend {
        "claude" => {
            if !agent_model.is_empty() && (lower.contains("sonnet") || lower.contains("haiku")) {
                Some(agent_model.to_owned())
            } else {
                Some(DEFAULT_CLAUDE_FAST_MODEL.to_owned())
            }
        }
        "codex" => {
            if !agent_model.is_empty() {
                Some(agent_model.to_owned())
            } else {
                Some(DEFAULT_CODEX_FAST_MODEL.to_owned())
            }
        }
        id if id == clarp_backend::agy_acp::ID => {
            if !agent_model.is_empty() && lower.starts_with("gemini-helium-") {
                Some(agent_model.to_owned())
            } else {
                Some(DEFAULT_AGY_FAST_MODEL.to_owned())
            }
        }
        _ => (!agent_model.is_empty()).then(|| agent_model.to_owned()),
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults_claude_heavy_or_blank_to_sonnet_low_and_keeps_fast_claude_models() {
        let opus = DirectorTarget::resolve("claude", "claude-opus-5-6", false, None, None, None);
        assert_eq!(opus.backend, "claude");
        assert_eq!(opus.model.as_deref(), Some("claude-sonnet-5-6"));
        assert_eq!(opus.effort.as_deref(), Some("low"));

        let blank = DirectorTarget::resolve("claude", "", false, None, None, None);
        assert_eq!(blank.model.as_deref(), Some("claude-sonnet-5-6"));
        assert_eq!(blank.effort.as_deref(), Some("low"));

        let sonnet =
            DirectorTarget::resolve("claude", "claude-sonnet-4-5", false, None, None, None);
        assert_eq!(sonnet.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(sonnet.effort.as_deref(), Some("low"));

        let haiku = DirectorTarget::resolve("claude", "claude-haiku-4-5", false, None, None, None);
        assert_eq!(haiku.model.as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(haiku.effort.as_deref(), Some("low"));
    }

    #[test]
    fn defaults_codex_to_agent_model_or_astra_at_low_effort() {
        let astra = DirectorTarget::resolve("codex", "gpt-6.3-astra", false, None, None, None);
        assert_eq!(astra.backend, "codex");
        assert_eq!(astra.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(astra.effort.as_deref(), Some("low"));

        let blank = DirectorTarget::resolve("codex", "", false, None, None, None);
        assert_eq!(blank.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(blank.effort.as_deref(), Some("low"));
    }

    #[test]
    fn defaults_agy_heavy_or_blank_to_helium_medium_with_no_effort_override() {
        let neon =
            DirectorTarget::resolve("agy-acp", "gemini-4-neon-high", false, None, None, None);
        assert_eq!(neon.backend, "agy-acp");
        assert_eq!(neon.model.as_deref(), Some("gemini-helium-medium"));
        assert_eq!(neon.effort, None);

        let blank = DirectorTarget::resolve("agy", "", false, None, None, None);
        assert_eq!(blank.backend, "agy-acp");
        assert_eq!(blank.model.as_deref(), Some("gemini-helium-medium"));
        assert_eq!(blank.effort, None);

        let helium =
            DirectorTarget::resolve("agy-acp", "gemini-helium-low", false, None, None, None);
        assert_eq!(helium.model.as_deref(), Some("gemini-helium-low"));
        assert_eq!(helium.effort, None);
    }

    #[test]
    fn keeps_other_backends_on_agent_model_at_low_effort() {
        for (backend, model) in [
            ("grok", "grok-4"),
            ("opencode", "anthropic/claude-opus-5-6"),
            ("muse", "muse-1"),
            ("deepseek", "deepseek-reasoner"),
        ] {
            let target = DirectorTarget::resolve(backend, model, false, None, None, None);
            assert_eq!(target.backend, clarp_backend::canonical_id(backend));
            assert_eq!(target.model.as_deref(), Some(model));
            assert_eq!(target.effort.as_deref(), Some("low"));
        }
    }

    #[test]
    fn bound_own_provider_never_switches_backend_or_overrides_custom_model() {
        let bound_agy = DirectorTarget::resolve(
            "agy-acp",
            "custom-private-neon",
            true,
            Some("claude"),
            Some("claude-sonnet-5-6"),
            Some("low"),
        );
        assert_eq!(bound_agy.backend, "agy-acp");
        assert_eq!(bound_agy.model.as_deref(), Some("custom-private-neon"));
        assert_eq!(bound_agy.effort, None);

        let bound_codex = DirectorTarget::resolve(
            "codex",
            "corp-codex-v1",
            true,
            Some("agy-acp"),
            Some("gemini-helium-medium"),
            None,
        );
        assert_eq!(bound_codex.backend, "codex");
        assert_eq!(bound_codex.model.as_deref(), Some("corp-codex-v1"));
        assert_eq!(bound_codex.effort.as_deref(), Some("low"));
    }

    #[test]
    fn explicit_env_overrides_apply_for_unbound_agents() {
        let agy = DirectorTarget::resolve(
            "claude",
            "claude-opus-5-6",
            false,
            Some("agy"),
            Some("gemini-helium-low"),
            None,
        );
        assert_eq!(agy.backend, "agy-acp");
        assert_eq!(agy.model.as_deref(), Some("gemini-helium-low"));
        assert_eq!(agy.effort, None);

        let codex_no_model = DirectorTarget::resolve(
            "claude",
            "claude-opus-5-6",
            false,
            Some("codex"),
            None,
            None,
        );
        assert_eq!(codex_no_model.backend, "codex");
        assert_eq!(codex_no_model.model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(codex_no_model.effort.as_deref(), Some("low"));
    }
}
