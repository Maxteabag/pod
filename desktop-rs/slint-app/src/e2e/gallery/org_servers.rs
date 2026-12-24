//! Exercise the Organization server list and its form with display-only
//! examples. Do not submit the form or contact a server.
use super::org_parts::{action, field, label, press, reveal, shows};
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::{org_client::OrgMcpServer, tr};

fn ready(w: &AppWindow) -> bool {
    shows(
    w, "mcp")
        && w.global::<OrgGovBridge>().get_is_governance_admin()
}

fn filter(w: &AppWindow, scope: &str, query: &str) {
    let b = w.global::<OrgGovBridge>();
    b.set_mcp_scope_filter(scope.into());
    b.set_mcp_search(query.into());
    b.invoke_filter_gov_mcp();
}

fn only(w: &AppWindow, id: &str, what: &str) {
    let rows = w.global::<OrgGovBridge>().get_gov_mcp_servers();
    check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|row| row.id == id),
        &format!("{what} finds only {id}"));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open sample server list", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
            org_parts::sample_groups(w);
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
    stages.push(feeds::capture(out, "servers-01-list", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() == 3, "three sample servers");
        action(w, "org-server-add", &tr!("Add MCP server…"));
    for text in [ "Timetable", "https://rail.invalid/mcp", "arrivals, departures"] {
            label(w, "org-server-row:timetable", text);
    }
        label(
            w,
            "org-server-row:timetable",
            &tr!("{0}, required", tr!("Everyone")),
        );
    label(w, "org-server-row:timetable",
            &tr!("Entra, on behalf of the user"));
        filter(w, "group", "station");
    }));
    stages.push(feeds::capture(out, "servers-02-local", ready, |w| {
        only(w, "access-guide", "a word from the name");
        for text in [
            "Step-free station access and transfer guide",
            "Travel planning",
            "station-guide",
            "Platform maps and walking distances.",
        ] {
            label(w, "org-server-row:access-guide", text);
        }
        filter(w, "group", "archive");
    }));
    stages.push(feeds::capture(out, "servers-03-denied", ready, |w| {
        only(w, "archive", "its address");
        label(w, "org-server-row:archive", &tr!("Denied and disabled"));
        label(w, "org-server-row:archive", "Design");
        // A delete nobody was asked about does nothing.
        w.global::<OrgGovBridge>()
            .invoke_delete_gov_mcp("archive".into());
        check(
            !w.global::<OrgBridge>().get_busy(),
            "no server deleted without the question",
        );
    }));
    stages.push(open_row_menu("open the server's menu"));
    stages.push(feeds::capture(out, "servers-04-menu", ready, |w| {
        check(
            w.global::<OrgGovBridge>().get_confirming().is_empty(),
            "the menu alone asks nothing",
        );
    }));
    stages.push(pick_row_action("choose Delete", 0));
    stages.push(feeds::capture(out, "servers-05-question", ready, |w| {
        check(
            w.global::<OrgGovBridge>().get_confirming() == "mcp:archive"
                && !w.global::<OrgBridge>().get_busy(),
            "Delete asks in the row before it calls the server",
        );
        let question = tr!(
            "Delete {0}? The {1} group loses access.", "Archive",
            "Design"
        );
        check(
            in_window(w, labelled(&question)),
            "the question names the server and its group",
        );
        check(
            in_window(w, labelled(&tr!("Delete MCP server"))),
            "the button repeats the action",
        );
        // Another row's question does not answer this one.
        w.global::<OrgGovBridge>()
            .set_confirming("mcp:timetable".into());
        w.global::<OrgGovBridge>()
            .invoke_delete_gov_mcp("archive".into());
        check(
            !w.global::<OrgBridge>().get_busy()
                && w.global::<OrgGovBridge>().get_confirming().is_empty(),
            "an answer for another row deletes nothing");
        filter(w, "all", "absent");
    }));
    stages.push(feeds::capture(out, "servers-06-empty", ready, |w| {
        check(in_window(w, labelled(&tr!("No MCP servers match these filters."))),
            "no results distinguished from no servers");
        for query in [tr!("skills.policy" => "Approved"), "approved".into(),
            "stdio".into(),
        ] {
            filter(w, "all", &query);
            only(w, "access-guide", &query);
        }
        filter(w, "all", "");
    }));
    stages.push(press("org-server-add"));
    stages.push(feeds::capture(out, "servers-07-add", ready, |w| {
        check(w.global::<OrgGovBridge>().get_mcp_form()&& crate::org_view::check::item(w, "org-server-row:timetable").is_none(),
            "the form takes the list's place",
        );
        check(
            in_window(w, labelled(&tr!("Name"))),
            "labels stay above their fields",
        );
        w.global::<OrgGovBridge>().invoke_edit_gov_mcp("access-guide".into());
    }));
    stages.push(feeds::capture(out, "servers-08-edit", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(b.get_mcp_edit_id() == "access-guide" && b.get_mcp_transport() == "stdio"
            && b.get_mcp_scope() == "group:travel-planning"
            && b.get_mcp_enabled(), "the form holds the server");
        field(w,
            "org-server-name",
            "Step-free station access and transfer guide",);
        field(w, "org-server-id", "access-guide");
        label(w, "org-server-scope", "Travel planning");
    }));
    stages.push(reveal("org-server-command"));
    stages.push(feeds::capture(out, "servers-09-command", ready, |w| {
        field(w, "org-server-command", "station-guide");
        check(
            crate::org_view::check::item(w, "org-server-url").is_none(),
            "a local command has no address",
        );
        w.global::<OrgGovBridge>()
            .invoke_edit_gov_mcp("archive".into());
    }));
    stages.push(reveal("org-server-none"));
    stages.push(feeds::capture(out, "servers-10-choices", ready, |w| {
        for (id, text) in [
            ("required", tr!("skills.policy" => "Required")),
            ("approved", tr!("skills.policy" => "Approved")),
            ("denied", tr!("skills.policy" => "Denied")),
            ("obo-entra", tr!("Entra, on behalf of the user")),
            ("bearer", tr!("Bearer token")),
            ("none", tr!("mcp.auth" => "None")),
        ] {
            labels::chip(w, &format!("org-server-{id}"), &text);
        }
    }));
    stages.push(reveal("org-server-save"));
    stages.push(feeds::capture(out, "servers-11-save", ready, |w| {
        action(w, "org-server-save", &tr!("Save MCP server"));
        action(w, "org-server-cancel", &tr!("Cancel"));
        check(
            !w.global::<OrgGovBridge>().get_mcp_enabled(),
            "the disabled server stays disabled",
        );
    }));
    stages.push(press("org-server-cancel"));
    stages.push(feeds::capture(out, "servers-12-list", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(
            !b.get_mcp_form() && b.get_mcp_edit_id().is_empty()
            && b.get_mcp_name().is_empty(),
            "Cancel clears the form");
        action(w, "org-server-add", &tr!("Add MCP server…"));
    }));
}
