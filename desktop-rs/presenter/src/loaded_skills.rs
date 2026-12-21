//! Pure headless presenter for the Loaded Skills & MCP Tools inspector.
//!
//! Filters and projects `LoadedSkill` and `LoadedMcpServer` rows returned by
//! `GET /skills/loaded` and `GET /mcp/loaded` with color-coded provenance
//! badges (`Organization`, `Group`, `Managed`, `Workspace`, `Personal`),
//! lock/required indicators, and instant search.

use clarp_core::loaded_skills::{LoadedMcpServer, LoadedSkill};
use clarp_core::tr;

/// Active filter tab in the Loaded Skills & Tools inspector.
pub const FILTER_ALL: &str = "all";
pub const FILTER_ORG: &str = "org";
pub const FILTER_GROUP: &str = "group";
pub const FILTER_MANAGED: &str = "managed";
pub const FILTER_PERSONAL: &str = "personal";
pub const FILTER_MCP: &str = "mcp";

/// Projected display row for either a loaded skill or an active MCP server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InspectorRowVm {
    pub id: String,
    /// `"skill"` or `"mcp"`
    pub kind: String,
    pub name: String,
    pub description: String,
    pub version: String,
    /// Normalized source: `"org"`, `"group"`, `"managed"`, `"workspace"`, `"personal"`
    pub source: String,
    /// Display scope. Preserve custom labels supplied by the Host.
    pub scope_label: String,
    /// Human-readable provenance badge label (`Organization`, `Group · sales`, `Managed`, `Workspace`, `Personal`).
    pub badge_label: String,
    /// Color tone token: `"accent"` (Org), `"indigo"` (Group), `"emerald"` (Managed), `"amber"` (Workspace), `"muted"` (Personal).
    pub badge_tone: String,
    pub locked: bool,
    /// Display name of the policy, separate from the lock state.
    pub policy: String,
    /// Extra compact metadata for MCP servers (e.g. `"streamable_http · obo_entra"`).
    pub meta: String,
}

/// Complete projected view-model for the Loaded Skills & Tools inspector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadedSkillsInspectorVm {
    pub rows: Vec<InspectorRowVm>,
    pub all_count: usize,
    pub org_count: usize,
    pub group_count: usize,
    pub managed_count: usize,
    pub personal_count: usize,
    pub mcp_count: usize,
    pub total_count: usize,
}

/// Maps a skill/MCP provenance source to its canonical `(badge_label, badge_tone)`.
pub fn provenance_badge(source: &str, scope_label: &str, group_slug: Option<&str>) -> (String, &'static str) {
    match source.trim().to_ascii_lowercase().as_str() {
        "org" | "organization" => ("Organization".to_owned(), "accent"),
        "group" => {
            let label = match group_slug.map(str::trim).filter(|s| !s.is_empty()) {
                Some(slug) => format!("Group · {slug}"),
                None if !scope_label.trim().is_empty() => scope_label.trim().to_owned(),
                None => "Group".to_owned(),
            };
            (label, "indigo")
        }
        "managed" => ("Managed".to_owned(), "emerald"),
        "workspace" => ("Workspace".to_owned(), "amber"),
        _ => ("Personal".to_owned(), "muted"),
    }
}

fn source_rank(source: &str) -> u8 {
    match source.trim().to_ascii_lowercase().as_str() {
        "org" | "organization" => 0,
        "group" => 1,
        "managed" => 2,
        "workspace" => 3,
        _ => 4,
    }
}

fn project_skill(sk: &LoadedSkill) -> InspectorRowVm {
    let (badge_label, badge_tone) =
        provenance_badge(&sk.source, &sk.scope_label, sk.group_slug.as_deref());
    InspectorRowVm {
        id: sk.id.clone(),
        kind: "skill".to_owned(),
        name: sk.name.clone(),
        description: sk.description.clone(),
        version: sk.version.clone(),
        source: if sk.source == "organization" { FILTER_ORG.to_owned() } else { sk.source.clone() },
        scope_label: if sk.scope_label.trim().is_empty() {
            badge_label.clone()
        } else {
            sk.scope_label.trim().to_owned()
        },
        badge_label,
        badge_tone: badge_tone.to_owned(),
        locked: sk.locked || sk.policy == "required",
        policy: sk.policy.clone(),
        meta: String::new(),
    }
}

fn project_mcp(srv: &LoadedMcpServer) -> InspectorRowVm {
    let (badge_label, badge_tone) =
        provenance_badge(&srv.source, &srv.scope_label, srv.group_slug.as_deref());
    let transport = match srv.transport.as_str() {
        "http" => "HTTP",
        "https" => "HTTPS",
        other => other,
    };
    let meta = match (transport.is_empty(), srv.auth_mode.is_empty()) {
        (false, false) => format!("{transport} · {}", srv.auth_mode),
        (false, true) => transport.to_owned(),
        (true, false) => srv.auth_mode.clone(),
        (true, true) => String::new(),
    };
    InspectorRowVm {
        id: srv.id.clone(),
        kind: "mcp".to_owned(),
        name: srv.name.clone(),
        description: srv.description.clone(),
        version: String::new(),
        source: srv.source.clone(),
        scope_label: if srv.scope_label.trim().is_empty() {
            badge_label.clone()
        } else {
            srv.scope_label.trim().to_owned()
        },
        badge_label,
        badge_tone: badge_tone.to_owned(),
        locked: srv.locked || srv.policy == "required",
        policy: srv.policy.clone(),
        meta,
    }
}

/// Only translate standard scope text. Names, identifiers and group slugs
/// come from the Host and must keep their original spelling.
fn source_label(source: &str, label: &str) -> String {
    match (source, label) {
        ("org" | "organization", "Organization") => tr!("Organization"),
        ("group", "Group") => tr!("Group"),
        ("group", text) => match text.strip_prefix("Group · ").or_else(|| text.strip_prefix("Group: ")) {
            // i18n: Source badge. {} is the group name.
            Some(group) => tr!("Group · {}", group),
            None => text.to_owned(),
        },
        ("managed", "Managed") => tr!("Managed"),
        ("managed", "Pod Managed") => tr!("Managed by Pod"),
        ("workspace", "Workspace") => tr!("Workspace"),
        ("personal" | "", "Personal") => tr!("Personal"),
        _ => label.to_owned(),
    }
}

pub(crate) fn policy_label(policy: &str, locked: bool) -> String {
    match policy {
        // i18n: Mandatory skill or tool, not a required form field.
        "required" => tr!("skills.policy" => "Required"),
        "" if locked => tr!("skills.policy" => "Required"),
        "approved" => tr!("skills.policy" => "Approved"),
        "denied" => tr!("skills.policy" => "Denied"),
        _ => policy.to_owned(),
    }
}

fn searchable_row(mut row: InspectorRowVm, needle: &str) -> Option<InspectorRowVm> {
    // Match both the original metadata and the labels visible in the inspector.
    let badge = source_label(&row.source, &row.badge_label);
    let scope = source_label(&row.source, &row.scope_label);
    let policy = policy_label(&row.policy, row.locked);
    if !needle.is_empty() {
        let fields = [
            &row.name, &row.description, &row.version, &row.meta,
            &row.badge_label, &row.scope_label, &row.policy, &badge, &scope, &policy,
        ];
        if !fields.iter().any(|s| s.to_lowercase().contains(needle)) {
            return None;
        }
    }
    row.badge_label = badge;
    row.scope_label = scope;
    row.policy = policy;
    Some(row)
}

/// Projects loaded skills and MCP servers with filter chip (`all`, `org`,
/// `group`, `managed`, `personal`, `mcp`) and instant case-insensitive search.
pub fn project_loaded_inspector(
    skills: &[LoadedSkill],
    mcp_servers: &[LoadedMcpServer],
    filter: &str,
    query: &str,
) -> LoadedSkillsInspectorVm {
    let mut skill_rows: Vec<InspectorRowVm> = skills
        .iter()
        .filter(|s| s.enabled)
        .map(project_skill)
        .collect();
    skill_rows.sort_by(|a, b| {
        source_rank(&a.source)
            .cmp(&source_rank(&b.source))
            .then(b.locked.cmp(&a.locked))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let mut mcp_rows: Vec<InspectorRowVm> = mcp_servers
        .iter()
        .filter(|m| m.enabled)
        .map(project_mcp)
        .collect();
    mcp_rows.sort_by(|a, b| {
        source_rank(&a.source)
            .cmp(&source_rank(&b.source))
            .then(b.locked.cmp(&a.locked))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let org_count = skill_rows.iter().filter(|r| r.source == "org").count();
    let group_count = skill_rows.iter().filter(|r| r.source == "group").count();
    let managed_count = skill_rows.iter().filter(|r| r.source == "managed").count();
    let personal_count = skill_rows
        .iter()
        .filter(|r| matches!(r.source.as_str(), "personal" | "workspace"))
        .count();
    let mcp_count = mcp_rows.len();
    let total_count = skill_rows.len() + mcp_count;

    let needle = query.trim().to_lowercase();
    let filter = filter.trim().to_ascii_lowercase();
    let rows = skill_rows
        .into_iter()
        .chain(mcp_rows)
        .filter(|row| match filter.as_str() {
            FILTER_ORG | FILTER_GROUP | FILTER_MANAGED => row.kind == "skill" && row.source == filter,
            FILTER_PERSONAL => row.kind == "skill" && matches!(row.source.as_str(), "personal" | "workspace"),
            FILTER_MCP => row.kind == "mcp",
            _ => true,
        })
        .filter_map(|row| searchable_row(row, &needle))
        .collect();

    LoadedSkillsInspectorVm {
        rows,
        all_count: total_count,
        org_count,
        group_count,
        managed_count,
        personal_count,
        mcp_count,
        total_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_skills() -> Vec<LoadedSkill> {
        vec![
            LoadedSkill {
                id: "sk_pers".into(),
                name: "git-helper".into(),
                description: "Personal git aliases".into(),
                source: "personal".into(),
                scope_label: "Personal".into(),
                group_slug: None,
                policy: String::new(),
                locked: false,
                enabled: true,
                version: "0.1.0".into(),
            },
            LoadedSkill {
                id: "sk_org".into(),
                name: "gdpr-guard".into(),
                description: "EU privacy checklist".into(),
                source: "org".into(),
                scope_label: "Organization".into(),
                group_slug: None,
                policy: "required".into(),
                locked: true,
                enabled: true,
                version: "2.0.0".into(),
            },
            LoadedSkill {
                id: "sk_grp".into(),
                name: "sales-rfp".into(),
                description: "RFP drafting playbook".into(),
                source: "group".into(),
                scope_label: "Group: sales".into(),
                group_slug: Some("sales".into()),
                policy: "approved".into(),
                locked: false,
                enabled: true,
                version: "1.4.0".into(),
            },
            LoadedSkill {
                id: "sk_ws".into(),
                name: "repo-style".into(),
                description: "Workspace code conventions".into(),
                source: "workspace".into(),
                scope_label: "Workspace".into(),
                group_slug: None,
                policy: String::new(),
                locked: false,
                enabled: true,
                version: String::new(),
            },
            LoadedSkill {
                id: "sk_mng".into(),
                name: "pod-documents".into(),
                description: "Publish HTML reports".into(),
                source: "managed".into(),
                scope_label: "Pod Managed".into(),
                group_slug: None,
                policy: String::new(),
                locked: false,
                enabled: true,
                version: "1.0.0".into(),
            },
        ]
    }

    fn sample_mcp() -> Vec<LoadedMcpServer> {
        vec![LoadedMcpServer {
            id: "hubspot".into(),
            name: "HubSpot CRM".into(),
            description: "Deal pipeline tools".into(),
            source: "org".into(),
            scope_label: "Organization".into(),
            group_slug: None,
            policy: "required".into(),
            locked: true,
            enabled: true,
            transport: "streamable_http".into(),
            auth_mode: "obo_entra".into(),
        }]
    }

    #[test]
    fn groups_orders_and_badges_provenance_correctly() {
        let vm = project_loaded_inspector(&sample_skills(), &sample_mcp(), FILTER_ALL, "");
        assert_eq!(vm.total_count, 6);
        assert_eq!(vm.org_count, 1);
        assert_eq!(vm.group_count, 1);
        assert_eq!(vm.managed_count, 1);
        assert_eq!(vm.personal_count, 2);
        assert_eq!(vm.mcp_count, 1);
        // Ordering: Org -> Group -> Managed -> Workspace -> Personal -> MCP
        let names: Vec<&str> = vm.rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["gdpr-guard", "sales-rfp", "pod-documents", "repo-style", "git-helper", "HubSpot CRM"]
        );
        assert_eq!(vm.rows[0].badge_tone, "accent");
        assert!(vm.rows[0].locked);
        assert_eq!(vm.rows[1].badge_tone, "indigo");
        assert_eq!(vm.rows[1].badge_label, "Group · sales");
        assert_eq!(vm.rows[2].badge_tone, "emerald");
        assert_eq!(vm.rows[3].badge_tone, "amber");
        assert_eq!(vm.rows[4].badge_tone, "muted");
        assert_eq!(vm.rows[5].kind, "mcp");
        assert_eq!(vm.rows[5].meta, "streamable_http · obo_entra");
    }

    #[test]
    fn source_search_preserves_group_names_and_custom_host_labels() {
        let mut skills = sample_skills();
        let group = skills.iter_mut().find(|s| s.source == "group").unwrap();
        group.scope_label = "North · Équipe".into();
        group.group_slug = Some("East-Team".into());
        for query in [" ÉQUIPE ", "group · east-team", "approved"] {
            let vm = project_loaded_inspector(&skills, &[], FILTER_GROUP, query);
            assert_eq!(vm.rows.len(), 1);
            let row = &vm.rows[0];
            assert_eq!(row.id, "sk_grp");
            assert_eq!(row.badge_label, "Group · East-Team");
            assert_eq!(row.scope_label, "North · Équipe");
            assert_eq!(row.policy, "Approved");
            assert!(!row.locked);
        }
    }

    #[test]
    fn organization_alias_and_tools_keep_distinct_filter_counts() {
        let mut skills = sample_skills();
        let org = skills.iter_mut().find(|s| s.source == "org").unwrap();
        org.source = "organization".into();
        org.policy.clear();
        let mut tools = sample_mcp();
        tools[0].transport = "http".into();
        let vm = project_loaded_inspector(&skills, &tools, FILTER_ORG, "required");
        assert_eq!((vm.org_count, vm.mcp_count, vm.rows.len()), (1, 1, 1));
        assert_eq!(vm.rows[0].id, "sk_org");
        assert_eq!(vm.rows[0].policy, "Required");
        let tool = project_loaded_inspector(&skills, &tools, FILTER_MCP, "http");
        assert_eq!(tool.rows.len(), 1);
        assert_eq!(tool.rows[0].meta, "HTTP · obo_entra");
        assert_eq!(tool.rows[0].id, "hubspot");
        assert_eq!(policy_label("denied", false), "Denied");
        assert_eq!(policy_label("other", false), "other");
    }

    #[test]
    fn filters_by_chip_and_instant_search() {
        let skills = sample_skills();
        let mcp = sample_mcp();
        let org_only = project_loaded_inspector(&skills, &mcp, FILTER_ORG, "");
        assert_eq!(org_only.rows.len(), 1);
        assert_eq!(org_only.rows[0].name, "gdpr-guard");

        let grp_only = project_loaded_inspector(&skills, &mcp, FILTER_GROUP, "");
        assert_eq!(grp_only.rows.len(), 1);
        assert_eq!(grp_only.rows[0].name, "sales-rfp");

        let mng_only = project_loaded_inspector(&skills, &mcp, FILTER_MANAGED, "");
        assert_eq!(mng_only.rows.len(), 1);
        assert_eq!(mng_only.rows[0].name, "pod-documents");

        let personal_only = project_loaded_inspector(&skills, &mcp, FILTER_PERSONAL, "");
        assert_eq!(personal_only.rows.len(), 2);
        assert!(personal_only.rows.iter().all(|r| r.source != "managed"));

        let mcp_only = project_loaded_inspector(&skills, &mcp, FILTER_MCP, "entra");
        assert_eq!(mcp_only.rows.len(), 1);
        assert_eq!(mcp_only.rows[0].name, "HubSpot CRM");

        let search_all = project_loaded_inspector(&skills, &mcp, FILTER_ALL, "playbook");
        assert_eq!(search_all.rows.len(), 1);
        assert_eq!(search_all.rows[0].name, "sales-rfp");
    }
}
