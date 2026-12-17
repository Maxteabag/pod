//! Display and editing rules for the Host's module manifests.

use clarp_core::tr;
use clarp_engine::modules::{
    ExecutionMode, Hook, Janitor, JanitorPatch, Management, ModuleManifest, Tier,
};

pub fn name(module: &ModuleManifest) -> String {
    if let Some(name) = &module.name {
        return name.clone();
    }
    match module.id.as_str() {
        "intentions" => tr!("Intentions"),
        "goals" => tr!("Goals / Plans"),
        "voice" => tr!("Voice"),
        "oracle" => tr!("Oracle"),
        "flic" => tr!("Flic"),
        "car_mode" | "carmode" => tr!("Car mode"),
        id => id
            .replace(['-', '_'], " ")
            .split_whitespace()
            .map(|word| {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().to_string() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn status(module: &ModuleManifest) -> String {
    if module.restart_required {
        if module.desired_enabled {
            tr!("Restart required to install")
        } else {
            tr!("Restart required to uninstall")
        }
    } else if module.enabled {
        tr!("Installed")
    } else {
        tr!("Available")
    }
}

pub fn organization<'a>(module: &'a ModuleManifest, host_org: Option<&'a str>) -> Option<&'a str> {
    module
        .org_policy
        .org_name
        .as_deref()
        .or(host_org)
        .filter(|name| !name.is_empty())
}

pub fn policy_badge(module: &ModuleManifest, host_org: Option<&str>) -> String {
    let org = organization(module, host_org);
    if !module.policy_available {
        return tr!("Org policy unavailable");
    }
    match (module.org_policy.management, org) {
        (Management::OrgRequired, Some(org)) => tr!("Required by {}", org),
        (Management::OrgBlocked, Some(org)) => tr!("Blocked by {}", org),
        (Management::OrgRequired, None) => tr!("Required by organization"),
        (Management::OrgBlocked, None) => tr!("Blocked by organization"),
        (Management::OrgDefault, _) => tr!("Org default"),
        (Management::UserManaged, _) => String::new(),
    }
}

pub fn installation_locked(module: &ModuleManifest) -> bool {
    !module.policy_available
        || matches!(
            module.org_policy.management,
            Management::OrgRequired | Management::OrgBlocked
        )
}

pub fn janitors_locked(module: &ModuleManifest) -> bool {
    !module.policy_available || module.org_policy.management == Management::OrgBlocked
}

pub fn prompt_cost(module: &ModuleManifest) -> String {
    tr!("{} prompt tokens/turn", module.instructions.tokens_per_turn)
}

pub fn hooks(janitor: &Janitor) -> Vec<Hook> {
    if !janitor.edits("hook") {
        vec![janitor.current_config.hook]
    } else if janitor.execution_mode == ExecutionMode::Rust {
        vec![Hook::IdleCheck, Hook::Interval, Hook::Manual]
    } else {
        vec![
            Hook::OnUserMessage,
            Hook::OnTurnFinished,
            Hook::OnMessageOrTurnSettled,
            Hook::Manual,
        ]
    }
}

pub fn hook_label(hook: Hook) -> String {
    match hook {
        Hook::OnUserMessage => tr!("After a committed user message"),
        Hook::OnTurnFinished => tr!("After a settled assistant reply"),
        Hook::OnMessageOrTurnSettled => {
            tr!("After a burst of user messages or a settled assistant reply")
        }
        Hook::Interval => tr!("On a periodic interval"),
        Hook::IdleCheck => tr!("When the agent and its helpers have been idle"),
        Hook::Manual => tr!("On demand"),
    }
}

pub fn tiers(module: &ModuleManifest) -> Vec<Tier> {
    [Tier::Local, Tier::Eu, Tier::Global]
        .into_iter()
        .filter(|tier| {
            module
                .org_policy
                .allowed_tiers
                .as_ref()
                .is_none_or(|allowed| allowed.contains(tier))
        })
        .collect()
}

pub fn tier_label(tier: Tier) -> String {
    match tier {
        Tier::Local => tr!("Local"),
        Tier::Eu => tr!("EU"),
        Tier::Global => tr!("Global"),
    }
}

pub fn routing(janitor: &Janitor) -> String {
    let config = &janitor.current_config;
    if let Some(backend) = janitor.backend.as_deref() {
        return if config.model.is_empty() {
            tr!("Default model · {}", backend)
        } else {
            tr!("{} · {}", config.model, backend)
        };
    }
    match janitor.execution_mode {
        ExecutionMode::Rust => tr!("Runs locally without a model"),
        ExecutionMode::OrgGateway if config.model.is_empty() => {
            tr!("Automatic model · {} tier", tier_label(config.tier))
        }
        ExecutionMode::OrgGateway => tr!("{} · {} tier", config.model, tier_label(config.tier)),
        ExecutionMode::PersonalSubscriptionOrExplicitProvider if config.model.is_empty() => {
            tr!("Host model · Personal subscription or configured provider")
        }
        ExecutionMode::PersonalSubscriptionOrExplicitProvider => tr!(
            "{} · Personal subscription or configured provider",
            config.model
        ),
    }
}

pub fn tokens(tokens: Option<u64>) -> String {
    tokens.map_or_else(|| tr!("Unknown"), |count| count.to_string())
}

pub fn run_line(run: &clarp_engine::modules::JanitorRun) -> String {
    use chrono::{DateTime, Local, Utc};
    let at = DateTime::<Utc>::from_timestamp_millis(run.timestamp_ms).map_or_else(
        || tr!("Unknown time"),
        |time| {
            time.with_timezone(&Local)
                .format("%b %d %H:%M:%S")
                .to_string()
        },
    );
    let line = tr!(
        "{} · {} · {} tokens · {} ms",
        at,
        run.outcome,
        tokens(run.tokens_used),
        run.latency_ms
    );
    run.reason
        .as_ref()
        .map_or_else(|| line.clone(), |reason| format!("{line} · {reason}"))
}

pub struct JanitorEdit<'a> {
    pub hook: i32,
    pub tier: i32,
    pub debounce: &'a str,
    pub interval: &'a str,
    pub idle: &'a str,
    pub model: &'a str,
    pub prompt: &'a str,
    pub enabled: bool,
}

impl JanitorEdit<'_> {
    pub fn patch(
        &self,
        module: &ModuleManifest,
        janitor: &Janitor,
    ) -> Result<JanitorPatch, String> {
        let unlocked = |field: &str| janitor.edits(field) && !module.org_policy.locked_fields.contains(field);
        let current = &janitor.current_config;
        let mut patch = JanitorPatch::default();
        let at = |index: i32| usize::try_from(index).unwrap_or(usize::MAX);
        if unlocked("hook") {
            patch.hook = hooks(janitor)
                .get(at(self.hook))
                .copied()
                .filter(|hook| *hook != current.hook);
        }
        let hook = patch.hook.unwrap_or(current.hook);
        if unlocked("tier") && janitor.execution_mode == ExecutionMode::OrgGateway {
            patch.tier = tiers(module)
                .get(at(self.tier))
                .copied()
                .filter(|tier| *tier != current.tier);
        }
        let number = |input: &str, min, max, old| {
            input
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|value| (min..=max).contains(value))
                .map(|value| (value != old).then_some(value))
                .ok_or_else(|| tr!("Enter a whole number between {} and {} seconds.", min, max))
        };
        if unlocked("debounce_seconds") && janitor.execution_mode != ExecutionMode::Rust {
            patch.debounce_seconds = number(self.debounce, 0, 300, current.debounce_seconds)?;
        }
        if unlocked("interval_seconds") && matches!(hook, Hook::IdleCheck | Hook::Interval) {
            patch.interval_seconds = number(self.interval, 1, 86_400, current.interval_seconds)?;
        }
        if unlocked("idle_threshold_seconds") && hook == Hook::IdleCheck {
            patch.idle_threshold_seconds =
                number(self.idle, 0, 2_592_000, current.idle_threshold_seconds)?;
        }
        if janitor.execution_mode != ExecutionMode::Rust {
            if unlocked("model") && self.model != current.model {
                if self.model.len() > 160 {
                    return Err(tr!("The model name must fit within 160 bytes."));
                }
                patch.model = Some(self.model.to_owned());
            }
            if unlocked("prompt") && self.prompt != current.prompt {
                if self.prompt.trim().is_empty() || self.prompt.len() > 16_384 {
                    return Err(tr!("Enter a prompt between 1 and 16,384 bytes."));
                }
                patch.prompt = Some(self.prompt.to_owned());
            }
        }
        if unlocked("enabled") && self.enabled != current.enabled {
            patch.enabled = Some(self.enabled);
        }
        Ok(patch)
    }
}
