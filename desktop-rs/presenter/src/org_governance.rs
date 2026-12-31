//! Pure headless presenter for the Organization & Group Governance Console:
//! role-based tab gating, Org vs Group Skills/MCP filtering, Model Routing
//! profile editing, and Managed Hosts inventory projection.

use std::collections::BTreeMap;

use clarp_core::host_mode::RoutingProfile;
use clarp_core::i18n::format;
use clarp_core::org_client::{OrgManagedHost, OrgMcpServer, OrgSkill};
use clarp_core::tr;

use crate::loaded_skills::policy_label;

/// A member's role in words.
pub fn role_name(role: &str) -> String {
    match role {
        // i18n: Organization, role for a regular member
        "member" => tr!("Member"),
        // i18n: Organization, role with administration rights in assigned groups
        "group_admin" => tr!("Group admin"),
        // i18n: Organization, administrator for the entire organization
        "org_admin" => tr!("Administrator"),
        // i18n: Organization, highest privilege role
        "org_owner" => tr!("Owner"),
        // i18n: Organization, invited outsider with limited access
        "external_guest" => tr!("External guest"),
        "" => String::new(),
        // i18n: Organization, server returned a role this app cannot assign
        _ => tr!("Unknown role"),
    }
}

/// True when the caller is an organization-level administrator.
pub fn is_org_admin(role: &str) -> bool {
    matches!(role.trim(), "org_owner" | "org_admin")
}

/// True when the caller may access governance consoles (org owner/admin or any group admin).
pub fn is_governance_admin(role: &str, admin_groups: &[String]) -> bool {
    is_org_admin(role)
        || role.trim() == "group_admin"
        || admin_groups.iter().any(|g| !g.trim().is_empty())
}

/// True when the caller may mutate resources in `scope` (`"org"` or `"group:<slug>"`).
pub fn can_manage_scope(role: &str, admin_groups: &[String], scope: &str) -> bool {
    if is_org_admin(role) {
        return true;
    }
    let scope = scope.trim();
    if let Some(slug) = scope.strip_prefix("group:") {
        let slug = slug.trim();
        !slug.is_empty() && admin_groups.iter().any(|g| g.trim() == slug)
    } else {
        false
    }
}

/// An ID people chose, such as "platform-team", written as words:
/// "Platform team". Used until the real name is known.
pub fn readable_slug(slug: &str) -> String {
    let words = slug
        .split(['-', '_'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut letters = words.chars();
    letters.next().map_or_else(
        || slug.trim().to_owned(),
        |first| first.to_uppercase().chain(letters).collect(),
    )
}

/// The permanent identifier behind a name someone typed: lowercase words
/// joined with hyphens, and a number when `taken` holds it already.
/// `fallback` stands in for a name without a usable letter.
pub fn id_from_name(name: &str, fallback: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut id = String::new();
    for letter in name.to_lowercase().chars() {
        match letter {
            'a'..='z' | '0'..='9' => id.push(letter),
            'æ' | 'ä' => id.push_str("ae"),
            'ø' | 'ö' => id.push('o'),
            'å' => id.push('a'),
            // Other alphabets leave no trace; everything else parts words.
            _ if letter.is_alphanumeric() => {}
            _ if !id.is_empty() && !id.ends_with('-') => id.push('-'),
            _ => {}
        }
        if id.len() >= 48 {
            break;
        }
    }
    let id = id.trim_end_matches('-');
    let id = if id.is_empty() { fallback } else { id };
    if !taken(id) {
        return id.to_owned();
    }
    (2..).map(|n| format!("{id}-{n}")).find(|next| !taken(next)).unwrap_or_default()
}

/// The names behind group slugs and member IDs. A group missing from it is
/// named after its slug; a member is shown as the server wrote it.
#[derive(Debug, Clone, Default)]
pub struct Directory {
    pub groups: BTreeMap<String, String>,
    pub people: BTreeMap<String, String>,
}

impl Directory {
    pub fn group(&self, slug: &str) -> String {
        self.groups
            .get(slug.trim())
            .cloned()
            .unwrap_or_else(|| readable_slug(slug.trim()))
    }

    pub fn person<'a>(&'a self, id: &'a str) -> &'a str {
        self.people.get(id.trim()).map_or(id.trim(), String::as_str)
    }
}

/// Projected row for an Organization or Group skill in the Skills Governance tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgGovSkillVm {
    pub id: String,
    pub title: String,
    pub used_by: String,
    pub exception: String,
    pub version: String,
    pub description: String,
    pub delete_question: String,
}

/// Projected row for an Organization or Group MCP server in the MCP Governance tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgGovMcpVm {
    pub id: String,
    pub title: String,
    pub used_by: String,
    pub exception: String,
    pub description: String,
    pub url: String,
    pub command: String,
    pub sign_in: String,
    pub allowed_tools: String,
    pub approval_tools: String,
    pub delete_question: String,
}

/// Projected row for a Model Routing abstract profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgRoutingProfileVm {
    pub title: String,
    pub id: String,
    pub label: String,
    pub description: String,
    pub upstream_model: String,
    pub is_default: bool,
    pub local_only: bool,
}

/// Projected row for a registered Managed Host in the Managed Hosts tab.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgManagedHostVm {
    pub id: String,
    pub host_name: String,
    pub host_url: String,
    pub used_by: String,
    pub host_mode: String,
    /// "Added" or "Updated", and that day and time. Empty when unknown.
    pub date_label: String,
    pub date: String,
    pub delete_question: String,
}

/// What the row asks before a shared skill or server is deleted: the item's
/// name and who can no longer use it.
fn delete_question(name: &str, scope: &str, directory: &Directory) -> String {
    let scope = scope.trim();
    if scope == "org" {
        // i18n: Organization > Skills and MCP servers, question in the row before deleting; {} is the item's name
        return tr!(
            "Delete {}? Everyone in the organization loses access.",
            name
        );
    }
    if let Some(group) = scope.strip_prefix("group:") {
        // i18n: Organization > Skills and MCP servers, question in the row before deleting; {0} is the item's name, {1} the group's
        return tr!(
            "Delete {0}? The {1} group loses access.",
            name,
            directory.group(group)
        );
    }
    // i18n: question in a row before deleting; {} is the item's name
    tr!("Delete {}?", name)
}

/// The same question for a managed Host, by who is assigned to it.
fn remove_host_question(name: &str, user: Option<&str>, group: Option<&str>) -> String {
    match (user, group) {
        // i18n: Organization > Managed computers, question in the row before removing; {0} is the computer's name, {1} the member's
        (Some(user), _) => tr!("Remove {0}? {1} loses access.", name, user),
        // i18n: Organization > Managed computers, question in the row before removing; {0} is the computer's name, {1} the group's
        (None, Some(group)) => tr!("Remove {0}? The {1} group loses access.", name, group),
        // i18n: Organization > Managed computers, question in the row before removing the computer used by everyone without their own; {} is its name
        (None, None) => tr!(
            "Remove {}? Everyone using the organization default loses access.",
            name
        ),
    }
}

fn matches_scope_filter(scope: &str, scope_filter: &str) -> bool {
    let filter = scope_filter.trim().to_ascii_lowercase();
    if filter.is_empty() || filter == "all" {
        return true;
    }
    let scope_lc = scope.trim().to_ascii_lowercase();
    if filter == "org" {
        return scope_lc == "org";
    }
    if filter == "group" {
        return scope_lc.starts_with("group:");
    }
    if let Some(slug) = filter.strip_prefix("group:") {
        return scope_lc == format!("group:{}", slug.trim());
    }
    scope_lc == filter || scope_lc == format!("group:{filter}")
}

/// Who can use a shared skill or server, and whether they must.
fn used_by(scope: &str, required: bool, directory: &Directory) -> String {
    let scope = scope.trim();
    let who = match scope.strip_prefix("group:") {
        Some(slug) => directory.group(slug),
        // i18n: Organization lists, an item every member can use
        None if scope == "org" => tr!("Everyone"),
        None => scope.to_owned(),
    };
    if required {
        // i18n: Organization lists, who uses an item they cannot turn off; {0} is a group or "Everyone"
        tr!("{0}, required", who)
    } else {
        who
    }
}

/// What the row marks. An approved, enabled item is ordinary and has no mark.
fn exception(policy: &str, enabled: bool) -> String {
    match (policy == "denied", enabled) {
        // i18n: Organization lists, mark on an item that is blocked by policy and also turned off
        (true, false) => tr!("Denied and disabled"),
        (true, true) => tr!("skills.policy" => "Denied"),
        (false, false) => tr!("Disabled"),
        (false, true) => String::new(),
    }
}

/// How requests sign in to a server. A server without sign-in has no line.
pub(crate) fn sign_in(mode: &str) -> String {
    match mode {
        // i18n: how requests sign in to an organization's server: with the Microsoft account of the member who asks
        "obo_entra" => tr!("The user’s Microsoft account"),
        "bearer" => tr!("Bearer token"),
        "" | "none" => String::new(),
        other => other.to_owned(),
    }
}

fn found(needle: &str, fields: &[&str]) -> bool {
    needle.is_empty()
        || fields
            .iter()
            .any(|field| field.to_lowercase().contains(needle))
}

/// Projects and filters org/group skills for the Skills Governance tab.
pub fn project_governance_skills(
    skills: &[OrgSkill],
    scope_filter: &str,
    query: &str,
    directory: &Directory,
) -> Vec<OrgGovSkillVm> {
    let needle = query.trim().to_lowercase();
    skills
        .iter()
        .filter(|sk| matches_scope_filter(&sk.scope, scope_filter))
        .filter_map(|sk| {
            let policy = if sk.policy.is_empty() {
                "approved"
            } else {
                sk.policy.as_str()
            };
            let used_by = used_by(&sk.scope, sk.locked || policy == "required", directory);
            let exception = exception(policy, sk.enabled);
            // Both what the row says and the server's own terms are searchable.
            let policy_label = policy_label(policy, sk.locked);
            let fields = [
                sk.name.as_str(),
                &sk.version,
                &sk.description,
                &sk.scope,
                policy,
                &used_by,
                &exception,
                &policy_label,
            ];
            found(&needle, &fields).then(|| OrgGovSkillVm {
                id: if sk.id.is_empty() {
                    sk.name.clone()
                } else {
                    sk.id.clone()
                },
                title: sk.name.clone(),
                version: sk.version.trim().to_owned(),
                description: sk.description.clone(),
                delete_question: delete_question(&sk.name, &sk.scope, directory),
                used_by,
                exception,
            })
        })
        .collect()
}

/// Projects and filters org/group MCP servers for the MCP Governance tab.
pub fn project_governance_mcp_servers(
    servers: &[OrgMcpServer],
    scope_filter: &str,
    query: &str,
    directory: &Directory,
) -> Vec<OrgGovMcpVm> {
    let needle = query.trim().to_lowercase();
    servers
        .iter()
        .filter(|s| matches_scope_filter(&s.scope, scope_filter))
        .filter_map(|s| {
            let name = s.name.trim();
            let title = if name.is_empty() {
                s.id.clone()
            } else {
                name.to_owned()
            };
            let used_by = used_by(&s.scope, s.locked || s.policy == "required", directory);
            let exception = exception(&s.policy, s.enabled);
            let sign_in = sign_in(&s.auth_mode);
            // Both what the row says and the server's own terms are searchable.
            let policy_label = policy_label(&s.policy, s.locked);
            let url = s.url.clone().unwrap_or_default();
            let command = s.command.clone().unwrap_or_default();
            let fields = [
                title.as_str(),
                &s.id,
                &s.description,
                &s.scope,
                &s.policy,
                &s.auth_mode,
                &s.transport,
                &url,
                &command,
                &used_by,
                &exception,
                &sign_in,
                &policy_label,
            ];
            found(&needle, &fields).then(|| OrgGovMcpVm {
                id: s.id.clone(),
                description: s.description.clone(),
                allowed_tools: s.allowed_tools.join(", "),
                approval_tools: s.requires_approval_tools.join(", "),
                delete_question: delete_question(&title, &s.scope, directory),
                title,
                used_by,
                exception,
                url,
                command,
                sign_in,
            })
        })
        .collect()
}

/// Default abstract routing profiles offered when an org has not configured any yet.
pub fn default_routing_profiles() -> Vec<RoutingProfile> {
    vec![
        RoutingProfile {
            id: "pod-fast".into(),
            label: "Fast".into(),
            description: "Low-latency replies for quick tasks".into(),
            default: false,
            local_only: false,
            upstream_model: None,
        },
        RoutingProfile {
            id: "pod-standard".into(),
            label: "Standard".into(),
            description: "Balanced reasoning for everyday work".into(),
            default: true,
            local_only: false,
            upstream_model: None,
        },
        RoutingProfile {
            id: "pod-deep".into(),
            label: "Deep analysis".into(),
            description: "Thorough multi-step reasoning".into(),
            default: false,
            local_only: false,
            upstream_model: None,
        },
        RoutingProfile {
            id: "pod-private".into(),
            label: "Private".into(),
            description: "Runs on your own computers. Used for confidential messages.".into(),
            default: false,
            local_only: true,
            upstream_model: None,
        },
    ]
}

// Only translate the built-in copy for the inventory. The editable draft
// keeps its original values, including any names supplied by the organization.
fn routing_display_text(p: &RoutingProfile) -> (String, String) {
    match (p.id.as_str(), p.label.as_str(), p.description.as_str()) {
        ("pod-fast", "Fast", "Low-latency replies for quick tasks") => (
            tr!("routing.profile" => "Fast"),
            tr!("Low-latency replies for quick tasks"),
        ),
        ("pod-standard", "Standard", "Balanced reasoning for everyday work") => {
            (tr!("Standard"), tr!("Balanced reasoning for everyday work"))
        }
        ("pod-deep", "Deep analysis" | "Deep Analysis", "Thorough multi-step reasoning") => (
            tr!("routing.profile" => "Deep analysis"),
            tr!("Thorough multi-step reasoning"),
        ),
        (
            "pod-private",
            "Private" | "Private (Local)",
            "Runs on your own computers. Used for confidential messages."
            | "On-premise model for confidential or DLP-rerouted prompts",
        ) => (
            // i18n: Organization > Model routing, name of the standard profile whose model runs on the organization's own computers (adjective)
            tr!("routing.profile" => "Private"),
            // i18n: Organization > Model routing, description of the standard private profile
            tr!("Runs on your own computers. Used for confidential messages."),
        ),
        _ => (p.label.clone(), p.description.clone()),
    }
}

pub fn project_routing_profiles(profiles: &[RoutingProfile]) -> Vec<OrgRoutingProfileVm> {
    profiles
        .iter()
        .map(|p| {
            let (label, description) = routing_display_text(p);
            // The ID is only of use in the edit form.
            let title = if label.trim().is_empty() || label == p.id {
                readable_slug(&p.id)
            } else {
                label.clone()
            };
            OrgRoutingProfileVm {
                id: p.id.clone(),
                title,
                label,
                description,
                upstream_model: p.upstream_model.clone().unwrap_or_default(),
                is_default: p.default,
                local_only: p.local_only,
            }
        })
        .collect()
}

fn host_date(host: &OrgManagedHost, clock: format::Clock) -> (String, String) {
    let updated = host.updated_at_ms > 0;
    let ms = if updated {
        host.updated_at_ms
    } else {
        host.created_at_ms
    };
    if ms <= 0 {
        return Default::default();
    }
    let Some(utc) = chrono::DateTime::from_timestamp_millis(ms) else {
        return Default::default();
    };
    let at = utc.with_timezone(&chrono::Local);
    let tag = clarp_core::i18n::current();
    let day = format::date(tag, at.date_naive());
    let time = format::time(tag, at.time(), clock);
    let label = if updated {
        // i18n: Organization > Managed computers, label of the day the computer's details last changed (past participle)
        tr!("Updated")
    } else {
        // i18n: Organization > Managed computers, label of the day the computer was added (past participle)
        tr!("Added")
    };
    (label, format!("{day} {time}"))
}

pub fn project_managed_hosts(
    hosts: &[OrgManagedHost],
    clock: format::Clock,
    directory: &Directory,
) -> Vec<OrgManagedHostVm> {
    hosts
        .iter()
        .map(|h| {
            let (date_label, date) = host_date(h, clock);
            let user = h.user_id.as_deref().map(|id| directory.person(id));
            let group = h.group_slug.as_deref().map(|slug| directory.group(slug));
            let group = group.as_deref();
            let used_by = match (user, group) {
                (Some(name), _) | (None, Some(name)) => name.to_owned(),
                // i18n: Organization > Managed hosts, the computer serves members who have no other computer
                (None, None) => tr!("Everyone without their own computer"),
            };
            let host_name = if h.host_name.trim().is_empty() {
                h.id.clone()
            } else {
                h.host_name.clone()
            };
            OrgManagedHostVm {
                id: h.id.clone(),
                delete_question: remove_host_question(&host_name, user, group),
                host_name,
                host_url: h.host_url.clone(),
                used_by,
                host_mode: h.host_mode.as_str().to_owned(),
                date_label,
                date,
            }
        })
        .collect()
}

#[cfg(test)]
#[path = "org_governance_tests.rs"]
mod tests;
