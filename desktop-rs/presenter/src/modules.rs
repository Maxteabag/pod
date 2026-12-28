//! Display and editing rules for the Host's module manifests.

use clarp_core::protocol::backend_name;
use clarp_core::tr;
use clarp_engine::modules::{
    DefaultTier, ExecutionMode, Hook, Janitor, JanitorPatch, Management, ModuleManifest, Tier,
};

pub fn name(module: &ModuleManifest) -> String {
    if let Some(name) = &module.name {
        return crate::module_words::known(name);
    }
    match module.id.as_str() {
        "intentions" => tr!("Intentions"),
        // i18n: Modules, name of the feature where agents work towards goals (noun, plural)
        "goals" => tr!("Goals"),
        "calls" => tr!("Calls"),
        "dashboards" => tr!("Dashboards"),
        "janitors" => tr!("Janitors"),
        "meetings" => tr!("Meetings"),
        "stories" => tr!("Stories"),
        "recordings" => tr!("Recordings"),
        "updates" => tr!("Updates"),
        "notifications" => tr!("Notifications"),
        // i18n: Modules, name of the Pod app on a watch you wear (noun)
        "watch" => tr!("device" => "Watch"),
        // i18n: Modules, small live views on a phone's Home Screen (noun, plural)
        "widgets" => tr!("Widgets"),
        // i18n: Modules, spoken programmes agents make (noun, plural)
        "podcasts" => tr!("Podcasts"),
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
        (Management::OrgDefault | Management::UserManaged, _) => String::new(),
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
        // i18n: Module settings, when a janitor runs
        Hook::OnUserMessage => tr!("After you send a message"),
        // i18n: Module settings, when a janitor runs
        Hook::OnTurnFinished => tr!("After the agent replies"),
        // i18n: Module settings, when a janitor runs: on either event
        Hook::OnMessageOrTurnSettled =>
            // i18n: Janitor page, when it runs
            tr!("After you send messages or the agent replies"),
        // i18n: Module settings, when a janitor runs: again and again at a set interval
        Hook::Interval => tr!("On a schedule"),
        // i18n: Module settings, when a janitor runs
        Hook::IdleCheck => tr!("When the agent and its helpers are idle"),
        // i18n: Module settings, when a janitor runs: only when someone starts it
        Hook::Manual => tr!("Only when started"),
    }
}

/// The computer's defaults this janitor can use, none where it has no choice.
pub fn default_tiers(janitor: &Janitor) -> &'static [DefaultTier] {
    if janitor.current_config.default_tier.is_some() && janitor.edits("default_tier") {
        &[DefaultTier::Deep, DefaultTier::Fast]
    } else {
        &[]
    }
}

pub fn default_tier_label(tier: DefaultTier) -> String {
    match tier {
        DefaultTier::Fast => tr!("Fast janitors"),
        DefaultTier::Deep => tr!("Deep janitors"),
    }
}

/// Only a computer that says which settings a janitor has knows of an effort.
pub fn has_effort(janitor: &Janitor) -> bool {
    janitor.editable_fields.is_some() && janitor.edits("effort")
}

/// What a list row says beside the switch: only what the switch cannot.
pub fn note(module: &ModuleManifest, host_org: Option<&str>) -> String {
    let policy = policy_badge(module, host_org);
    if policy.is_empty() && module.restart_required {
        status(module)
    } else {
        policy
    }
}

/// When the janitor runs, with its interval where it has one.
pub fn runs_when(janitor: &Janitor) -> String {
    let every = clarp_core::time_format::long_duration(
        janitor.hook.interval_seconds.saturating_mul(1000) as i64,
    );
    match janitor.hook.kind {
        // i18n: Module details, when a janitor runs; {0} is the interval ("30 seconds"), {1} how long the agent must have been quiet ("30 minutes")
        Hook::IdleCheck => tr!(
            "Every {0}, after {1} without activity",
            every,
            clarp_core::time_format::long_duration(
                janitor
                    .current_config
                    .idle_threshold_seconds
                    .saturating_mul(1000) as i64
            )
        ),
        // i18n: Module details, when a janitor runs; {} is the interval ("5 minutes")
        Hook::Interval => tr!("Every {}", every),
        hook => hook_label(hook),
    }
}

/// A count with the language's thousands separators.
pub fn whole(count: u64) -> String {
    clarp_core::i18n::format::number(
        clarp_core::i18n::current(),
        i64::try_from(count).unwrap_or(i64::MAX),
    )
}

/// One figure for what the janitor costs: measured where it has run in the
/// last day, else the Host's estimate for one active agent.
pub fn usage(janitor: &Janitor) -> String {
    let budget = &janitor.token_budget;
    let tokens = if budget.observed_tokens_24h > 0 {
        budget.observed_tokens_24h
    } else {
        budget.estimated_tokens_per_active_agent_day
    };
    if tokens == 0 {
        // i18n: Module details, usage of a janitor that calls no model
        return tr!("Uses no tokens");
    }
    // i18n: Module details, usage of a janitor; {} is a rounded number ("4,000")
    tr!("About {} tokens a day", whole(rounded(tokens)))
}

/// Two leading digits: an estimate carries no more.
fn rounded(count: u64) -> u64 {
    let mut unit = 1;
    while count / unit >= 100 {
        unit *= 10;
    }
    (count + unit / 2) / unit * unit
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
    let model = &janitor.current_config.model;
    if let Some(backend) = janitor.backend.as_deref().map(backend_name) {
        return if model.is_empty() {
            // i18n: Module details, the model a janitor uses: the default one of a provider; {} is the provider's name
            tr!("Default of {}", backend)
        } else {
            format!("{model} ({backend})")
        };
    }
    match janitor.execution_mode {
        ExecutionMode::Rust => tr!("Runs locally without a model"),
        _ if !model.is_empty() => model.clone(),
        // i18n: Module details, the organization picks the model of a janitor
        ExecutionMode::OrgGateway => tr!("Chosen by your organization"),
        ExecutionMode::PersonalSubscriptionOrExplicitProvider => tr!("Computer's default"),
    }
}

/// Where the organization's gateway may process the janitor's data.
pub fn region(janitor: &Janitor) -> String {
    match janitor.execution_mode {
        ExecutionMode::OrgGateway => tier_label(janitor.current_config.tier),
        _ => String::new(),
    }
}

/// How long an instruction file is.
pub fn tokens(tokens: Option<u64>) -> String {
    match tokens {
        // i18n: Module details, size of an instruction file; {} is the number of tokens
        Some(count) => tr!("{} tokens", whole(count)),
        // i18n: Module details, the size of an instruction file is not known
        None => tr!("Unknown tokens"),
    }
}

pub fn run_line(run: &clarp_engine::modules::JanitorRun) -> String {
    let mut at = clarp_core::time_format::day_and_time(run.timestamp_ms, &chrono::Local::now());
    if at.is_empty() {
        at = tr!("Unknown time");
    }
    let outcome = crate::hubs::outcome(&run.outcome);
    let line = match run.tokens_used {
        // i18n: Module details, one run of a janitor; {0} is when, {1} how it went, {2} the number of tokens it used
        Some(used) => tr!("{0}, {1}, {2} tokens", at, outcome, whole(used)),
        // i18n: Module details, one run of a janitor whose token use is not known; {0} is when, {1} how it went
        None => tr!("{0}, {1}, unknown tokens", at, outcome),
    };
    run.reason
        .as_ref()
        .map_or_else(|| line.clone(), |reason| format!("{line}, {reason}"))
}

pub struct JanitorEdit<'a> {
    pub hook: i32,
    pub tier: i32,
    pub debounce: &'a str,
    pub interval: &'a str,
    pub idle: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub default_tier: i32,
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
                .ok_or_else(|| {
                    let span = |seconds: u64| {
                        clarp_core::time_format::compact_duration(seconds as i64 * 1000)
                    };
                    // i18n: Janitor settings, error under a time field; {0} and {1} are the shortest and longest time allowed ("1s", "24h 00m")
                    tr!("Enter a time between {0} and {1}.", span(min), span(max))
                })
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
            if has_effort(janitor) && unlocked("effort") && self.effort != current.effort {
                patch.effort = Some(self.effort.to_owned());
            }
            if unlocked("default_tier") {
                patch.default_tier = default_tiers(janitor)
                    .get(at(self.default_tier))
                    .copied()
                    .filter(|tier| Some(*tier) != current.default_tier);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// A module with one janitor that has these settings and says that these can be edited.
    fn module(more: &Value, editable: &Value) -> ModuleManifest {
        let mut config = json!({
            "hook": "manual", "debounce_seconds": 0, "interval_seconds": 60,
            "idle_threshold_seconds": 0, "model": "", "tier": "global", "prompt": "Read.",
            "enabled": true,
        });
        for (key, value) in more.as_object().unwrap() {
            config[key] = value.clone();
        }
        serde_json::from_value(json!({
            "id": "recordings", "enabled": true, "desired_enabled": true, "default_enabled": true,
            "restart_required": false, "policy_available": true, "ui_surfaces": [],
            "org_policy": {"management": "user_managed", "locked_fields": []},
            "instructions": {"tokenizer": "", "files": [], "tokens_per_turn": 0, "delivery": ""},
            "janitors": [{
                "id": "live_agent", "name": "Stream of Thought", "description": "",
                "hook": {"kind": "manual", "description": "", "scope": "recording",
                    "debounce_seconds": 0, "interval_seconds": 60},
                "execution_mode": "personal_subscription_or_explicit_provider",
                "editable_fields": editable, "customized": false,
                "default_config": config, "current_config": config,
                "token_budget": {"estimated_tokens_per_call": 0,
                    "estimated_tokens_per_active_agent_day": 0, "observed_runs": 0,
                    "observed_skipped_zero_token": 0, "observed_tokens_24h": 0},
                "run_log": [],
            }],
        }))
        .unwrap()
    }

    fn patched(module: &ModuleManifest, effort: &str, default_tier: i32) -> Value {
        let edit = JanitorEdit {
            hook: 0,
            tier: 0,
            debounce: "9",
            interval: "9",
            idle: "9",
            model: "",
            effort,
            default_tier,
            prompt: "Read.",
            enabled: true,
        };
        json!(edit.patch(module, &module.janitors[0]).unwrap())
    }

    #[test]
    fn effort_and_default_are_written_only_where_the_janitor_has_them_and_they_changed() {
        let fields = json!(["enabled", "default_tier", "model", "effort", "prompt"]);
        let live = module(&json!({"default_tier": "deep", "effort": "low"}), &fields);
        assert_eq!(patched(&live, "low", 0), json!({}));
        assert_eq!(
            patched(&live, "high", 1),
            json!({"effort": "high", "default_tier": "fast"})
        );
        let without = module(&json!({}), &json!(["model"]));
        assert_eq!(patched(&without, "high", 1), json!({}));
        assert!(default_tiers(&without.janitors[0]).is_empty());
    }
}
