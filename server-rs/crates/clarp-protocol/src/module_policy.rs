//! Signed organization policy for installable Host modules.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Management {
    #[default]
    UserManaged,
    OrgDefault,
    OrgRequired,
    OrgBlocked,
}

/// Ordered from strictest residency to least restrictive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Local,
    Eu,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hook {
    OnUserMessage,
    OnTurnFinished,
    OnMessageOrTurnSettled,
    Interval,
    IdleCheck,
    Manual,
}

/// Which of the Host's two Janitor Defaults a janitor runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultTier {
    Fast,
    Deep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JanitorConfig {
    pub hook: Hook,
    pub debounce_seconds: u64,
    pub interval_seconds: u64,
    pub idle_threshold_seconds: u64,
    pub model: String,
    pub tier: Tier,
    pub prompt: String,
    pub enabled: bool,
    /// Left out where it is empty, as `default_tier` is: a Host from before them refuses a policy
    /// that names a field it does not know.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort: String,
    /// The Janitor Default an empty model and effort are taken from, for a janitor that can choose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<DefaultTier>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModulePolicy {
    pub management: Management,
    pub org_name: Option<String>,
    pub group_name: Option<String>,
    pub reason: Option<String>,
    pub locked_fields: BTreeSet<String>,
    /// None means unrestricted. An explicitly empty set denies every tier.
    pub allowed_tiers: Option<BTreeSet<Tier>>,
    pub janitor_defaults: BTreeMap<String, JanitorConfig>,
}

impl ModulePolicy {
    pub fn enabled(&self, preference: Option<bool>, factory: bool) -> bool {
        match self.management {
            Management::OrgRequired => true,
            Management::OrgBlocked => false,
            Management::OrgDefault => preference.unwrap_or(true),
            Management::UserManaged => preference.unwrap_or(factory),
        }
    }

    pub fn permits_tier(&self, tier: Tier) -> bool {
        self.allowed_tiers
            .as_ref()
            .is_none_or(|allowed| allowed.contains(&tier))
    }
}
