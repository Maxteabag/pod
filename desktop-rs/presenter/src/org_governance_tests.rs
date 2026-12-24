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
    assert_eq!(row(&server).used_by, "Ops");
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
        "Delete Archive? The Design group loses access."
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
    assert_eq!(sales[0].used_by, "Sales");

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
    assert_eq!(projected[0].used_by, "Sales, required");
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
    assert_eq!(rows[0].title, "Fast");
    assert_eq!(rows[0].description, "Custom speed tier");
    assert_eq!(rows[1].title, "Pod standard");
    assert_eq!(rows[2].title, "Pod deep");
    assert_eq!(rows[3].title, "Station access");
    assert_eq!(rows[3].upstream_model, "local/transit");
    assert!(rows[3].local_only && rows[1].is_default);
}

#[test]
fn routing_presets_keep_their_editable_values() {
    let profiles = default_routing_profiles();
    let rows = project_routing_profiles(&profiles);
    assert_eq!(rows[0].label, tr!("routing.profile" => "Fast"));
    assert_eq!(rows[2].description, tr!("Thorough multi-step reasoning"));
    assert_eq!(rows[3].label, tr!("routing.profile" => "Private"));
    assert_eq!(rows[3].description, tr!("Runs on your own computers. Used for confidential messages."));
    assert_eq!(profiles[3].label, "Private");
    // Organizations that saved the earlier wording see the same text.
    let mut earlier = profiles.clone();
    earlier[3].label = "Private (Local)".into();
    earlier[3].description = "On-premise model for confidential or DLP-rerouted prompts".into();
    assert_eq!(project_routing_profiles(&earlier)[3], rows[3]);
    assert_eq!(
        profiles[0].description,
        "Low-latency replies for quick tasks"
    );
}

#[test]
fn an_identifier_follows_from_the_name_and_stays_unique() {
    let free = |_: &str| false;
    assert_eq!(id_from_name("Customer care", "group", free), "customer-care");
    assert_eq!(id_from_name("  Økonomi & lønn! ", "group", free), "okonomi-lonn");
    assert_eq!(id_from_name("案内", "group", free), "group");
    assert_eq!(id_from_name("Sales", "group", |id| id == "sales" || id == "sales-2"), "sales-3");
}

#[test]
fn managed_host_dates_distinguish_registration_updates_and_missing_values() {
    let mut host = OrgManagedHost::default();
    assert_eq!(host_date(&host, format::Clock::H24), Default::default());
    host.created_at_ms = 1_700_000_000_000;
    let registered = host_date(&host, format::Clock::H24);
    assert_ne!(registered, host_date(&host, format::Clock::H12));
    host.updated_at_ms = host.created_at_ms;
    let updated = host_date(&host, format::Clock::H24);
    assert_ne!(updated, registered);
    assert_eq!((registered.0.as_str(), updated.0.as_str()), ("Added", "Updated"));
    assert_eq!(registered.1, updated.1);
    host.updated_at_ms = i64::MAX;
    assert_eq!(host_date(&host, format::Clock::H24), Default::default());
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
    assert_eq!(vms[1].used_by, "Finance");
    assert_eq!(vms[2].used_by, "Everyone without their own computer");
}
