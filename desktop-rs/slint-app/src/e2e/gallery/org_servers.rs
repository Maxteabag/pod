//! Exercise the Organization server inventory and local draft fields with
//! display-only examples. Do not submit the forms or contact a server.
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::{org_client::OrgMcpServer, tr};
use i_slint_core::items::{Clip, Flickable};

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

fn expect(w: &AppWindow, id: &str, title: &str, policy: &str, scope: &str) {
    let rows = w.global::<OrgGovBridge>().get_gov_mcp_servers();
    check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|row| row.id == id),
        &format!("only {id} in inventory"));
    let card = crate::org_view::check::item(w, &format!("org-server-row:{id}"));
    let fits = |text: &str| {
        let bounds = card.as_ref().and_then(|item| errorbar::label_bounds(item, text));
        println!("server label {id} {text:?} {bounds:?}");
        in_window(w, bounds)
    };
    check(fits(title) && fits(policy) && fits(scope), &format!("{id} labels in view"));
    if id == "archive" {
        check(fits(&tr!("Disabled")), "disabled server marked independently of policy");
    }
}

fn action(w: &AppWindow, scene: &str, label: &str) {
    let enabled = scene != "remote";
    check(w.global::<OrgGovBridge>().get_mcp_enabled() == enabled,
        &format!("{scene} draft has expected enabled state"));
    let state = if enabled { tr!("Enabled") } else { tr!("Disabled") };
    labels::chip(w, "org-server-enabled", &state);
    let bounds = labelled(label);
    println!("server action {scene} {label:?} {bounds:?} in window {}", in_window(w, bounds));
    // The scroll area can clip a button even when it fits the outer window.
    let viewport = crate::org_view::check::item(w, "org-server-save")
        .and_then(|button| chrome_layout_checks::ancestors(button)
            .find(|item| item.downcast::<Flickable>().is_some()))
        .map(|item| row_overlap_checks::rect(&item));
    check(in_window(w, bounds) && bounds.zip(viewport).is_some_and(|(r, v)| within(&r, &v)),
        &format!("{scene} action inside server viewport {viewport:?}"));
}

// A field can contain the full value but paint only the first few words.
// With follow-caret, the input is at least as wide as its preferred text.
fn check_server_field(w: &AppWindow, key: &str) {
    let Some(input) = crate::org_view::check::item(w, &format!("org-server-{key}")) else {
        return check(false, &format!("missing server {key} field"));
    };
    let field = row_overlap_checks::rect(&input);
    let clip = chrome_layout_checks::ancestors(input.clone())
        .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
        .map(|it| row_overlap_checks::rect(&it));
    let viewport = chrome_layout_checks::ancestors(input)
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    println!("server {key} {field:?} clip {clip:?} viewport {viewport:?}");
    check(in_window(w, Some(field))
        // The optical baseline shift affects y, but clipping here is horizontal.
        && clip.is_some_and(|r| field.0 >= r.0 - 1. && field.0 + field.2 <= r.0 + r.2 + 1.)
        && viewport.is_some_and(|r| within(&field, &r)),
        &format!("server {key} visible without panning"));
}

fn policy_match(w: &AppWindow, mode: &str) {
    let b = w.global::<OrgGovBridge>();
    let rows = b.get_gov_mcp_servers();
    println!("server search {mode} {} | {}", b.get_mcp_search(), rows.row_count());
    check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|row| row.id == "access-guide"),
        &format!("{mode} policy finds access-guide"));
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
        expect(w, "timetable", "Timetable", &tr!("skills.policy" => "Required"), &tr!("Organization"));
        filter(w, "group", "", "");
    }));
    stages.push(feeds::capture(out, "servers-04-groups", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() == 2, "group inventory");
        filter(w, "group", "travel-planning", "station");
    }));
    stages.push(feeds::capture(out, "servers-05-match", ready, |w| {
        expect(w, "access-guide", "Step-free station access and transfer guide (access-guide)",
            &tr!("skills.policy" => "Approved"), &tr!("Group · {}", "travel-planning"));
        filter(w, "group", "design", "");
    }));
    stages.push(feeds::capture(out, "servers-06-disabled", ready, |w| {
        expect(w, "archive", "Archive", &tr!("skills.policy" => "Denied"), &tr!("Group · {}", "design"));
        // A delete nobody was asked about does nothing.
        w.global::<OrgGovBridge>().invoke_delete_gov_mcp("archive".into());
        check(!w.global::<OrgBridge>().get_busy(), "no server deleted without the question");
        crate::org_view::check::click(w, "org-server-delete:archive");
    }));
    stages.push(feeds::capture(out, "servers-06-question", ready, |w| {
        check(w.global::<OrgGovBridge>().get_confirming() == "mcp:archive" && !w.global::<OrgBridge>().get_busy(),
            "Delete asks in the row before it calls the server");
        let question = tr!("Delete {0}? The {1} group loses access.", "Archive", "design");
        check(in_window(w, labelled(&question)), "the question names the server and its group");
        check(in_window(w, labelled(&tr!("Delete server"))), "the button repeats the action");
        // Another row's question does not answer this one.
        w.global::<OrgGovBridge>().set_confirming("mcp:timetable".into());
        w.global::<OrgGovBridge>().invoke_delete_gov_mcp("archive".into());
        check(!w.global::<OrgBridge>().get_busy() && w.global::<OrgGovBridge>().get_confirming().is_empty(),
            "an answer for another row deletes nothing");
        filter(w, "all", "", "absent");
    }));
    stages.push(feeds::capture(out, "servers-07-empty", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_mcp_servers().row_count() == 0, "no matching servers");
        check(in_window(w, labelled(&tr!("No MCP servers match these filters."))),
            "no results distinguished from no configured servers");
        filter(w, "all", "", &tr!("skills.policy" => "Approved"));
    }));
    stages.push(feeds::capture(out, "servers-08-localized", ready, |w| {
        policy_match(w, "localized");
        filter(w, "all", "", "approved");
    }));
    stages.push(feeds::capture(out, "servers-09-english", ready, |w| {
        policy_match(w, "English");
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
        // Bring all three choice rows into the short window together.
        scroll(110.);
    }));
    stages.push(feeds::capture(out, "servers-13-choices", ready, |w| {
        for (id, label) in [
            ("streamable-http", tr!("Streamable HTTP")),
            ("stdio", tr!("Standard I/O")),
            ("required", tr!("skills.policy" => "Required")),
            ("approved", tr!("skills.policy" => "Approved")),
            ("denied", tr!("skills.policy" => "Denied")),
            ("obo-entra", "Entra (OBO)".to_owned()),
            ("bearer", tr!("Bearer token")),
            ("none", tr!("mcp.auth" => "None")),
        ] {
            labels::chip(w, &format!("org-server-{id}"), &label);
        }
        w.global::<OrgGovBridge>().invoke_edit_gov_mcp("access-guide".into());
        scroll(130.);
    }));
    stages.push(feeds::capture(out, "servers-14-name", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(b.get_mcp_id() == "access-guide"
            && b.get_mcp_name() == "Step-free station access and transfer guide"
            && b.get_mcp_scope() == "group:travel-planning",
            "reopened server retains its name, ID and scope");
        for key in ["name", "id", "scope"] {
            check_server_field(w, key);
        }
        b.invoke_clear_mcp_form();
    }));
}
