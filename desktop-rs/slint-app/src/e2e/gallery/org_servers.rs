//! Exercise the Organization server inventory and local draft fields with
//! display-only examples. Do not submit the forms or contact a server.
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::{org_client::OrgMcpServer, tr};

fn scroll(distance: f32) {
    let (width, height, _) = headless::size_from_env();
    headless::wheel(width as f32 * 0.6, height as f32 * 0.75, distance);
}

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "mcp"
        && w.global::<OrgGovBridge>().get_is_governance_admin()
}

fn filter(w: &AppWindow, scope: &str, group: &str, query: &str) {
    let b = w.global::<OrgGovBridge>();
    b.set_mcp_scope_filter(scope.into());
    b.set_mcp_group_filter(group.into());
    b.set_mcp_search(query.into());
    b.invoke_filter_gov_mcp();
}

fn expect(w: &AppWindow, id: &str) {
    let rows = w.global::<OrgGovBridge>().get_gov_mcp_servers();
    check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|row| row.id == id),
        &format!("only {id} in inventory"));
}

fn action(w: &AppWindow, scene: &str, label: &str) {
    let bounds = labelled(label);
    println!("server action {scene} {label:?} {bounds:?} in window {}", in_window(w, bounds));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open sample server inventory", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_servers(w, vec![
            OrgMcpServer {
                id: "timetable".into(), name: "Timetable".into(),
                scope: "org".into(), policy: "required".into(), locked: true, enabled: true,
                transport: "streamable_http".into(), auth_mode: "obo_entra".into(),
                url: Some("https://rail.invalid/mcp".into()),
                allowed_tools: vec!["arrivals".into(), "departures".into()],
                ..Default::default()
            },
            OrgMcpServer {
                id: "access-guide".into(), name: "Step-free station access and transfer guide".into(),
                scope: "group:travel-planning".into(), policy: "approved".into(), enabled: true,
                transport: "stdio".into(), auth_mode: "none".into(),
                command: Some("station-guide".into()),
                description: "Platform maps and walking distances.".into(),
                allowed_tools: vec!["map".into(), "distances".into()],
                ..Default::default()
            },
            OrgMcpServer {
                id: "archive".into(), name: "Archive".into(),
                scope: "group:design".into(), policy: "denied".into(), enabled: false,
                transport: "streamable_http".into(), auth_mode: "bearer".into(),
                url: Some("https://archive.invalid/mcp".into()),
                ..Default::default()
            },
        ]);
        true
    })));
    stages.push(feeds::capture(out, "servers-01-top", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() == 3, "three sample servers");
        scroll(-160.);
    }));
    stages.push(feeds::capture(out, "servers-02-list", ready, |w| {
        filter(w, "org", "", "");
    }));
    stages.push(feeds::capture(out, "servers-03-org", ready, |w| {
        expect(w, "timetable");
        filter(w, "group", "", "");
    }));
    stages.push(feeds::capture(out, "servers-04-groups", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() == 2, "group inventory");
        filter(w, "group", "travel-planning", "station");
    }));
    stages.push(feeds::capture(out, "servers-05-match", ready, |w| {
        expect(w, "access-guide");
        filter(w, "group", "design", "");
    }));
    stages.push(feeds::capture(out, "servers-06-disabled", ready, |w| {
        expect(w, "archive");
        filter(w, "all", "", "absent");
    }));
    stages.push(feeds::capture(out, "servers-07-empty", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() == 0, "no matching servers");
        filter(w, "all", "", &tr!("skills.policy" => "Approved"));
    }));
    stages.push(feeds::capture(out, "servers-08-localized", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        println!("server search localized {} | {}", b.get_mcp_search(), b.get_gov_mcp_servers().row_count());
        filter(w, "all", "", "approved");
    }));
    stages.push(feeds::capture(out, "servers-09-english", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        println!("server search English {} | {}", b.get_mcp_search(), b.get_gov_mcp_servers().row_count());
        filter(w, "all", "", "");
    }));
    // Scroll after the list has been laid out again. An empty search result
    // has a shorter scroll range than the populated inventory.
    stages.push(("scroll to the registration form", Box::new(|_, w, elapsed| {
        if elapsed < Duration::from_millis(300)
            || w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() != 3
        {
            return false;
        }
        scroll(-2400.);
        true
    })));
    stages.push(feeds::capture(out, "servers-10-create", ready, |w| {
        action(w, "create", &tr!("Register Server"));
        w.global::<OrgGovBridge>().invoke_edit_gov_mcp("access-guide".into());
        scroll(-2400.);
    }));
    stages.push(feeds::capture(out, "servers-11-local", ready, |w| {
        action(w, "local", &tr!("Update Server"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_mcp_edit_id() == "access-guide" && b.get_mcp_transport() == "stdio"
            && b.get_mcp_command() == "station-guide" && b.get_mcp_scope() == "group:travel-planning"
            && b.get_mcp_enabled(), "local draft retains command and group");
        b.invoke_edit_gov_mcp("archive".into());
        scroll(-2400.);
    }));
    stages.push(feeds::capture(out, "servers-12-remote", ready, |w| {
        action(w, "remote", &tr!("Update Server"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_mcp_edit_id() == "archive" && b.get_mcp_transport() == "streamable_http"
            && b.get_mcp_policy() == "denied" && !b.get_mcp_enabled(), "remote draft retains disabled policy");
        b.invoke_clear_mcp_form();
        check(b.get_mcp_edit_id().is_empty() && b.get_mcp_name().is_empty(), "local draft cleared");
    }));
}
