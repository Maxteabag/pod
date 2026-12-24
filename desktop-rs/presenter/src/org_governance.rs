//! Pure headless presenter for the Organization & Group Governance Console:
//! role-based tab gating, Org vs Group Skills/MCP filtering, Model Routing
//! profile editing, and Managed Hosts inventory projection.

use std::collections::BTreeMap;

use clarp_core::host_mode::RoutingProfile;
use clarp_core::i18n::format;
use clarp_core::org_client::{OrgManagedHost, OrgMcpServer, OrgSkill};
use clarp_core::tr;

use crate::loaded_skills::policy_label;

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

/// The names behind group slugs and member IDs. Whatever is missing from it
/// is shown as the server wrote it.
#[derive(Debug, Clone, Default)]
pub struct Directory {
    pub groups: BTreeMap<String, String>,
    pub people: BTreeMap<String, String>,
}

impl Directory {
    pub fn group<'a>(&'a self, slug: &'a str) -> &'a str {
        self.groups
            .get(slug.trim())
            .map_or(slug.trim(), String::as_str)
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
    pub updated_label: String,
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
        Some(slug) => directory.group(slug).to_owned(),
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
fn sign_in(mode: &str) -> String {
    match mode {
        // i18n: Organization MCP server, requests sign in with Microsoft Entra as the member who makes them
        "obo_entra" => tr!("Entra, on behalf of the user"),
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
            label: "Deep Analysis".into(),
            description: "Thorough multi-step reasoning".into(),
            default: false,
            local_only: false,
            upstream_model: None,
        },
        RoutingProfile {
            id: "pod-private".into(),
            label: "Private (Local)".into(),
            description: "On-premise model for confidential or DLP-rerouted prompts".into(),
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
        ("pod-deep", "Deep Analysis", "Thorough multi-step reasoning") => (
            tr!("routing.profile" => "Deep analysis"),
            tr!("Thorough multi-step reasoning"),
        ),
        (
            "pod-private",
            "Private (Local)",
            "On-premise model for confidential or DLP-rerouted prompts",
        ) => (
            tr!("routing.profile" => "Private (local)"),
            tr!("On-premise model for confidential or DLP-rerouted prompts"),
        ),
        _ => (p.label.clone(), p.description.clone()),
    }
}

pub fn project_routing_profiles(profiles: &[RoutingProfile]) -> Vec<OrgRoutingProfileVm> {
    profiles
        .iter()
        .map(|p| {
            let (label, description) = routing_display_text(p);
            let title = if label.trim().is_empty() {
                p.id.clone()
            } else if p.id.is_empty() || label == p.id {
                label.clone()
            } else {
                format!("{label} ({})", p.id)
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

fn host_date(host: &OrgManagedHost, clock: format::Clock) -> String {
    let updated = host.updated_at_ms > 0;
    let ms = if updated {
        host.updated_at_ms
    } else {
        host.created_at_ms
    };
    if ms <= 0 {
        return String::new();
    }
    let Some(utc) = chrono::DateTime::from_timestamp_millis(ms) else {
        return String::new();
    };
    let at = utc.with_timezone(&chrono::Local);
    let tag = clarp_core::i18n::current();
    let day = format::date(tag, at.date_naive());
    let time = format::time(tag, at.time(), clock);
    let stamp = format!("{day} {time}");
    if updated {
        tr!("Updated {}", stamp)
    } else {
        tr!("Registered {}", stamp)
    }
}

pub fn project_managed_hosts(
    hosts: &[OrgManagedHost],
    clock: format::Clock,
    directory: &Directory,
) -> Vec<OrgManagedHostVm> {
    hosts
        .iter()
        .map(|h| {
            let user = h.user_id.as_deref().map(|id| directory.person(id));
            let group = h.group_slug.as_deref().map(|slug| directory.group(slug));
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
                updated_label: host_date(h, clock),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::host_mode::HostMode;

    #[test]
    fn rbac_gates_org_admin_and_group_admin_correctly() {
        let groups = vec!["sales".to_owned()];
        assert!(is_org_admin("org_owner"));
        assert!(is_org_admin("org_admin"));
        assert!(!is_org_admin("group_admin"));
        assert!(!is_org_admin("member"));

        assert!(is_governance_admin("group_admin", &groups));
        assert!(is_governance_admin("member", &groups));
        assert!(!is_governance_admin("member", &[]));

        assert!(can_manage_scope("org_admin", &[], "org"));
        assert!(can_manage_scope("org_admin", &[], "group:eng"));
        assert!(!can_manage_scope("group_admin", &groups, "org"));
        assert!(can_manage_scope("group_admin", &groups, "group:sales"));
        assert!(!can_manage_scope("group_admin", &groups, "group:eng"));
    }

    fn names() -> Directory {
        Directory {
            groups: BTreeMap::from([("travel".into(), "Travel planning".into())]),
            people: BTreeMap::from([("u_alice".into(), "Alice Morgan".into())]),
        }
    }

    #[test]
    fn skill_search_finds_what_the_row_says_and_the_original_codes() {
        let skills = [OrgSkill {
            id: "map".into(),
            name: "Trip map".into(),
            version: "v3".into(),
            scope: "group:travel".into(),
            ..OrgSkill::default()
        }];
        for query in [
            "group:travel",
            "travel planning",
            "APPROVED",
            "trip map",
            "v3",
            "disabled",
        ] {
            let rows = project_governance_skills(&skills, "group", query, &names());
            assert_eq!(rows.len(), 1, "{query}");
            assert_eq!(rows[0].title, "Trip map");
            assert_eq!(rows[0].used_by, "Travel planning");
            assert_eq!(rows[0].exception, "Disabled");
            assert_eq!(rows[0].version, "v3");
        }
        assert!(project_governance_skills(&skills, "org", "approved", &names()).is_empty());
    }

    #[test]
    fn server_search_matches_visible_facts_and_wire_codes_within_scope() {
        let servers = [OrgMcpServer {
            id: "access-guide".into(),
            name: "Station access".into(),
            policy: "approved".into(),
            transport: "streamable_http".into(),
            scope: "group:travel".into(),
            auth_mode: "bearer".into(),
            enabled: false,
            ..Default::default()
        }];
        for query in [
            " APPROVED ".to_owned(),
            tr!("skills.policy" => "Approved"),
            "access-guide".to_owned(),
            "streamable_http".to_owned(),
            tr!("Disabled"),
            "Travel planning".to_owned(),
            tr!("Bearer token"),
            "bearer".to_owned(),
        ] {
            let rows = project_governance_mcp_servers(&servers, "group:travel", &query, &names());
            assert_eq!(rows.len(), 1, "{query}");
            assert_eq!(rows[0].title, "Station access");
            assert_eq!(rows[0].used_by, "Travel planning");
            assert!(project_governance_mcp_servers(&servers, "org", &query, &names()).is_empty());
        }
    }

    #[test]
    fn rows_mark_only_exceptions_and_fall_back_to_the_servers_words() {
        let mut server = OrgMcpServer {
            id: "archive".into(),
            name: "Archive".into(),
            auth_mode: "custom".into(),
            policy: "approved".into(),
            scope: "org".into(),
            enabled: true,
            ..Default::default()
        };
        let row = |server: &OrgMcpServer| {
            project_governance_mcp_servers(
                std::slice::from_ref(server),
                "all",
                "",
                &Directory::default(),
            )
            .remove(0)
        };
        assert_eq!(row(&server).exception, "");
        assert_eq!(row(&server).used_by, "Everyone");
        assert_eq!(row(&server).sign_in, "custom");
        server.auth_mode = "none".into();
        assert_eq!(row(&server).sign_in, "");
        server.policy = "required".into();
        assert_eq!(row(&server).used_by, "Everyone, required");
        server.policy = "denied".into();
        assert_eq!(row(&server).exception, "Denied");
        server.enabled = false;
        assert_eq!(row(&server).exception, "Denied and disabled");
        server.scope = "group:ops".into();
        assert_eq!(row(&server).used_by, "ops");
        server.name.clear();
        assert_eq!(row(&server).title, "archive");
    }

    #[test]
    fn delete_questions_name_the_item_and_who_loses_it() {
        assert_eq!(
            delete_question("Timetable", "org", &names()),
            "Delete Timetable? Everyone in the organization loses access."
        );
        assert_eq!(
            delete_question("Archive", " group:travel ", &names()),
            "Delete Archive? The Travel planning group loses access."
        );
        assert_eq!(
            delete_question("Archive", "group:design", &names()),
            "Delete Archive? The design group loses access."
        );
        assert_eq!(
            delete_question("Notes", "private", &names()),
            "Delete Notes?"
        );
        assert_eq!(
            remove_host_question("Oslo", Some("Alice"), Some("ops")),
            "Remove Oslo? Alice loses access."
        );
        assert_eq!(
            remove_host_question("Oslo", None, Some("ops")),
            "Remove Oslo? The ops group loses access."
        );
        assert_eq!(
            remove_host_question("Oslo", None, None),
            "Remove Oslo? Everyone using the organization default loses access."
        );
        // A server without a name is asked about by its ID.
        let server = OrgMcpServer {
            id: "crm".into(),
            scope: "org".into(),
            ..Default::default()
        };
        let rows = project_governance_mcp_servers(&[server], "all", "", &names());
        assert!(rows[0].delete_question.starts_with("Delete crm?"));
    }

    #[test]
    fn filters_org_and_group_skills_and_mcp_servers() {
        let skills = vec![
            OrgSkill {
                id: "sk_1".into(),
                name: "security-baseline".into(),
                description: "Org security".into(),
                version: "1.0.0".into(),
                scope: "org".into(),
                policy: "required".into(),
                locked: true,
                enabled: true,
                ..OrgSkill::default()
            },
            OrgSkill {
                id: "sk_2".into(),
                name: "sales-pitch".into(),
                description: "Sales deck".into(),
                version: "2.0.0".into(),
                scope: "group:sales".into(),
                policy: "approved".into(),
                locked: false,
                enabled: true,
                ..OrgSkill::default()
            },
        ];
        assert_eq!(
            project_governance_skills(&skills, "all", "", &names()).len(),
            2
        );
        let org = project_governance_skills(&skills, "org", "", &names());
        assert_eq!(org.len(), 1);
        assert_eq!(org[0].used_by, "Everyone, required");

        let sales = project_governance_skills(&skills, "group:sales", "", &names());
        assert_eq!(sales.len(), 1);
        assert_eq!(sales[0].title, "sales-pitch");
        assert_eq!(sales[0].used_by, "sales");

        let servers = vec![OrgMcpServer {
            id: "crm".into(),
            name: "CRM".into(),
            description: "Sales CRM".into(),
            transport: "streamable_http".into(),
            url: Some("https://mcp.acme.com/crm".into()),
            scope: "group:sales".into(),
            policy: "required".into(),
            locked: true,
            enabled: true,
            auth_mode: "obo_entra".into(),
            allowed_tools: vec!["search_deals".into(), "list_accounts".into()],
            ..OrgMcpServer::default()
        }];
        let projected = project_governance_mcp_servers(&servers, "sales", "entra", &names());
        assert_eq!(projected.len(), 1);
        assert_eq!(projected[0].allowed_tools, "search_deals, list_accounts");
        assert_eq!(projected[0].used_by, "sales, required");
    }

    #[test]
    fn routing_list_preserves_custom_text_and_shows_a_fallback_id_once() {
        let mut profiles = default_routing_profiles();
        profiles[0].description = "Custom speed tier".into();
        profiles[1].label.clear();
        profiles[2].label = profiles[2].id.clone();
        profiles[3].label = "Station access".into();
        profiles[3].upstream_model = Some("local/transit".into());
        let rows = project_routing_profiles(&profiles);
        assert_eq!(rows[0].title, "Fast (pod-fast)");
        assert_eq!(rows[0].description, "Custom speed tier");
        assert_eq!(rows[1].title, "pod-standard");
        assert_eq!(rows[2].title, "pod-deep");
        assert_eq!(rows[3].title, "Station access (pod-private)");
        assert_eq!(rows[3].upstream_model, "local/transit");
        assert!(rows[3].local_only && rows[1].is_default);
    }

    #[test]
    fn routing_presets_keep_their_editable_values() {
        let profiles = default_routing_profiles();
        let rows = project_routing_profiles(&profiles);
        assert_eq!(rows[0].label, tr!("routing.profile" => "Fast"));
        assert_eq!(rows[2].description, tr!("Thorough multi-step reasoning"));
        assert_eq!(rows[3].label, tr!("routing.profile" => "Private (local)"));
        assert_eq!(profiles[3].label, "Private (Local)");
        assert_eq!(
            profiles[0].description,
            "Low-latency replies for quick tasks"
        );
    }

    #[test]
    fn managed_host_dates_distinguish_registration_updates_and_missing_values() {
        let mut host = OrgManagedHost::default();
        assert!(host_date(&host, format::Clock::H24).is_empty());
        host.created_at_ms = 1_700_000_000_000;
        let registered = host_date(&host, format::Clock::H24);
        assert_ne!(registered, host_date(&host, format::Clock::H12));
        host.updated_at_ms = host.created_at_ms;
        let updated = host_date(&host, format::Clock::H24);
        assert_ne!(updated, registered);
        assert!(!updated.is_empty());
        host.updated_at_ms = i64::MAX;
        assert!(host_date(&host, format::Clock::H24).is_empty());
    }

    #[test]
    fn unnamed_host_uses_its_identifier_without_changing_mode_or_target() {
        let host = OrgManagedHost {
            id: "west".into(),
            host_name: "  ".into(),
            user_id: Some("dispatch".into()),
            host_mode: HostMode::SelfHosted,
            ..Default::default()
        };
        let rows = project_managed_hosts(&[host], format::Clock::Locale, &names());
        assert_eq!(rows[0].host_name, "west");
        assert_eq!(rows[0].host_mode, "self_hosted");
        assert_eq!(rows[0].used_by, "dispatch");
    }

    #[test]
    fn projects_managed_hosts_targets() {
        let hosts = vec![
            OrgManagedHost {
                id: "mh_1".into(),
                org_id: "org_1".into(),
                user_id: Some("u_alice".into()),
                group_slug: None,
                host_name: "Alice Pod".into(),
                host_url: "https://alice.acme.com".into(),
                host_mode: HostMode::Managed,
                created_at_ms: 1_700_000_000_000,
                updated_at_ms: 0,
            },
            OrgManagedHost {
                id: "mh_2".into(),
                org_id: "org_1".into(),
                user_id: None,
                group_slug: Some("finance".into()),
                host_name: "Finance EU".into(),
                host_url: "https://fin.acme.com".into(),
                host_mode: HostMode::Managed,
                created_at_ms: 1_700_000_000_000,
                updated_at_ms: 1_700_000_100_000,
            },
            OrgManagedHost {
                id: "mh_3".into(),
                org_id: "org_1".into(),
                user_id: None,
                group_slug: None,
                host_name: "Default Pool".into(),
                host_url: "https://default.acme.com".into(),
                host_mode: HostMode::Managed,
                created_at_ms: 0,
                updated_at_ms: 0,
            },
        ];
        let vms = project_managed_hosts(&hosts, format::Clock::Locale, &names());
        assert_eq!(vms[0].used_by, "Alice Morgan");
        assert!(vms[0].delete_question.contains("Alice Morgan"));
        assert_eq!(vms[1].used_by, "finance");
        assert_eq!(vms[2].used_by, "Everyone without their own computer");
    }
}
