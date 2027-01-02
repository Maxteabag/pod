use crate::{get_meta_conn, ApiError};
pub use clarp_protocol::module_policy::{Management, ModulePolicy, Tier};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    OrgOwner,
    OrgAdmin,
    GroupAdmin,
    Member,
    ExternalGuest,
}

impl Role {
    pub fn as_str(&self) -> &'static str {
        match self {
            Role::OrgOwner => "org_owner",
            Role::OrgAdmin => "org_admin",
            Role::GroupAdmin => "group_admin",
            Role::Member => "member",
            Role::ExternalGuest => "external_guest",
        }
    }

    pub fn from_str_role(s: &str) -> Option<Self> {
        match s {
            "org_owner" => Some(Role::OrgOwner),
            "org_admin" => Some(Role::OrgAdmin),
            "group_admin" => Some(Role::GroupAdmin),
            "member" => Some(Role::Member),
            "external_guest" => Some(Role::ExternalGuest),
            _ => None,
        }
    }

    /// As somebody reads it who is asked about it.
    pub fn in_words(&self) -> &'static str {
        match self {
            Role::OrgOwner => "an owner",
            Role::OrgAdmin => "an administrator",
            Role::GroupAdmin => "a group administrator",
            Role::Member => "a member",
            Role::ExternalGuest => "a guest",
        }
    }

    /// Whether whoever has this role may do more in the organization than with the other one.
    pub fn is_above(&self, other: &Self) -> bool {
        let rank = |role: &Self| match role {
            Role::ExternalGuest => 0,
            Role::Member => 1,
            Role::GroupAdmin => 2,
            Role::OrgAdmin => 3,
            Role::OrgOwner => 4,
        };
        rank(self) > rank(other)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub role: Role,
    pub active: bool,
    #[serde(default)]
    pub groups: Vec<String>,
    #[serde(default)]
    pub admin_groups: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyRule {
    pub id: String,
    pub text: String,
    pub enforcement: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPolicyRule {
    pub group_slug: String,
    pub id: String,
    pub text: String,
    pub enforcement: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrgPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modules: Option<std::collections::BTreeMap<String, ModulePolicy>>,
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
    #[serde(default)]
    pub denied_tools: Vec<String>,
    #[serde(default)]
    pub denied_domains: Vec<String>,
    #[serde(default = "default_classification")]
    pub data_classification: String,
    #[serde(default)]
    pub require_local_stt: bool,
    /// `off`: no call is recorded. It is left out where nobody decided, so that a policy from
    /// before is signed as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_transcription: Option<String>,
    /// Whether a Host may leave contact details in what its owner shares.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_details: Option<String>,
    /// Whether a Host may let agents that work for its owner alone read what the organization has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_agent_read: Option<String>,
    /// Whether a member may let in their next device on one that they use, without an administrator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_codes: Option<String>,
}

/// That the owner of a Host has the choice. Anything else that is stored is no leave.
fn left_to_owner(said: Option<&str>, strict: &'static str) -> &'static str {
    match said {
        Some(OrgPolicy::OWNER_DECIDES) => OrgPolicy::OWNER_DECIDES,
        _ => strict,
    }
}

impl OrgPolicy {
    pub const CALL_TRANSCRIPTION: [&'static str; 2] = ["allowed", "off"];
    pub const OWNER_DECIDES: &'static str = "owner_decides";
    /// What holds of [`Self::contact_details`] until the owner of the organization says otherwise.
    pub const SCRUB: &'static str = "scrub";
    /// The same for [`Self::personal_agent_read`].
    pub const NEVER: &'static str = "never";

    /// The one that is stored. Where it cannot be read that is an error, never an empty policy: the
    /// reader would save the empty one over it.
    pub fn stored(conn: &Connection) -> Result<Self, ApiError> {
        let Some(raw) = get_meta_conn(conn, "org_policy")? else {
            return Ok(Self::default());
        };
        serde_json::from_str(&raw).map_err(|_| ApiError::internal("stored policy cannot be read"))
    }

    pub fn contact_details(&self) -> &'static str {
        left_to_owner(self.contact_details.as_deref(), Self::SCRUB)
    }

    pub fn personal_agent_read(&self) -> &'static str {
        left_to_owner(self.personal_agent_read.as_deref(), Self::NEVER)
    }

    /// Where an identity provider signs the members in, the organization counts on that one seeing
    /// each sign-in, and so its owner has to say that it need not.
    pub fn device_codes(&self, has_provider: bool) -> &'static str {
        match self.device_codes.as_deref() {
            None if !has_provider => Self::OWNER_DECIDES,
            said => left_to_owner(said, Self::NEVER),
        }
    }

    /// Whether the calls of members are recorded, if both want it. A word that this server does not
    /// know is a no.
    pub fn records_calls(&self) -> bool {
        matches!(self.call_transcription.as_deref(), None | Some("allowed"))
    }
}

impl Default for OrgPolicy {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            denied_tools: Vec::new(),
            denied_domains: Vec::new(),
            data_classification: default_classification(),
            modules: Default::default(),
            require_local_stt: false,
            call_transcription: None,
            contact_details: None,
            personal_agent_read: None,
            device_codes: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GroupPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modules: Option<std::collections::BTreeMap<String, ModulePolicy>>,
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub denied_tools: Vec<String>,
    #[serde(default)]
    pub denied_domains: Vec<String>,
    pub data_classification: Option<String>,
    pub require_local_stt: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSummary {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub version: String,
    pub scope: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_approved_policy")]
    pub policy: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    pub content: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpServerPublic {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub transport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub scope: String,
    pub policy: String,
    #[serde(default)]
    pub locked: bool,
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub allowed_tools: Vec<String>,
    #[serde(default)]
    pub requires_approval_tools: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProfile {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub local_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residency: Option<Tier>,
    // Keep older signed profiles byte-for-byte stable when effort is absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub supports_effort: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelProfilePublic {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub local_only: bool,
    #[serde(default)]
    pub supports_effort: bool,
}

impl From<&ModelProfile> for ModelProfilePublic {
    fn from(p: &ModelProfile) -> Self {
        Self {
            id: p.id.clone(),
            label: p.label.clone(),
            description: p.description.clone(),
            default: p.default,
            local_only: p.local_only,
            supports_effort: p.supports_effort,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingPolicy {
    #[serde(default)]
    pub managed_mode: bool,
    #[serde(default)]
    pub gateway_url: String,
    #[serde(default)]
    pub allow_raw_models: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dlp_fallback_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<ModelProfile>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRoutingPolicy {
    #[serde(default)]
    pub managed_mode: Option<bool>,
    #[serde(default)]
    pub gateway_url: Option<String>,
    #[serde(default)]
    pub allow_raw_models: Option<bool>,
    #[serde(default)]
    pub dlp_fallback_profile: Option<String>,
    #[serde(default)]
    pub profiles: Vec<ModelProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedHostPublic {
    pub id: String,
    pub org_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_slug: Option<String>,
    pub host_name: String,
    pub host_url: String,
    pub host_mode: String,
    pub has_token: bool,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

fn default_classification() -> String {
    "internal".to_string()
}

fn default_approved_policy() -> String {
    "approved".to_string()
}

fn default_auth_mode() -> String {
    "none".to_string()
}

fn default_true() -> bool {
    true
}

pub fn is_valid_governance_policy(policy: &str) -> bool {
    matches!(policy, "required" | "approved" | "denied")
}

pub fn is_valid_mcp_auth_mode(mode: &str) -> bool {
    matches!(mode, "obo_entra" | "bearer" | "none")
}

pub fn is_policy_locked(policy: &str) -> bool {
    matches!(policy, "required" | "denied")
}

pub fn governance_policy_rank(policy: &str) -> u8 {
    match policy {
        "denied" => 3,
        "required" => 2,
        "approved" => 1,
        _ => 0,
    }
}

/// Resolves effective routing applying strict Org > Group precedence.
/// Groups may tighten (`managed_mode = true`, `allow_raw_models = false`) or add
/// group-specific profiles, but can never weaken org-locked `managed_mode`,
/// `allow_raw_models`, or overwrite org profiles.
pub fn merge_routing_policies(org: &RoutingPolicy, groups: &[GroupRoutingPolicy]) -> RoutingPolicy {
    let mut managed_mode = org.managed_mode;
    let mut gateway_url = org.gateway_url.clone();
    let mut allow_raw_models = org.allow_raw_models;
    let mut dlp_fallback_profile = org.dlp_fallback_profile.clone();
    let mut profiles = org.profiles.clone();
    let mut has_default = profiles.iter().any(|p| p.default);

    for gp in groups {
        if gp.managed_mode == Some(true) {
            managed_mode = true;
        }
        if gp.allow_raw_models == Some(false) {
            allow_raw_models = false;
        }
        if gateway_url.trim().is_empty() {
            if let Some(ref g_url) = gp.gateway_url {
                if !g_url.trim().is_empty() {
                    gateway_url = g_url.trim().to_string();
                }
            }
        }
        if dlp_fallback_profile.is_none() {
            if let Some(ref fb) = gp.dlp_fallback_profile {
                if !fb.trim().is_empty() {
                    dlp_fallback_profile = Some(fb.trim().to_string());
                }
            }
        }
        for prof in &gp.profiles {
            if profiles.iter().any(|existing| existing.id == prof.id) {
                continue;
            }
            let mut next = prof.clone();
            if has_default && next.default {
                next.default = false;
            } else if next.default {
                has_default = true;
            }
            profiles.push(next);
        }
    }

    RoutingPolicy {
        managed_mode,
        gateway_url,
        allow_raw_models,
        dlp_fallback_profile,
        profiles,
    }
}

pub fn classification_rank(c: &str) -> Option<u8> {
    match c {
        "public" => Some(0),
        "internal" => Some(1),
        "confidential_local" => Some(2),
        _ => None,
    }
}

pub fn max_classification(a: &str, b: &str) -> String {
    let ra = classification_rank(a).unwrap_or(1);
    let rb = classification_rank(b).unwrap_or(1);
    if ra >= rb {
        a.to_string()
    } else {
        b.to_string()
    }
}
