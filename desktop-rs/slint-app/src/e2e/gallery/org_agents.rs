//! Synthetic shared agents and local drafts. Never submit or share anything.
use super::*;
use crate::{AppWindow, OrgBridge};
use clarp_core::{org_client::{self, OrgAgentTurnResult, OrgSharedAgent}, tr};
use i_slint_core::items::Flickable;

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "agents"
}

fn show(w: &AppWindow, selected: &str, turns: Vec<OrgAgentTurnResult>) {
    let agents = vec![
        OrgSharedAgent {
            agent_id: "stations".into(),
            name: "Regional station accessibility and passenger information".into(),
            group_slug: "regional-timetable-planning-and-connections".into(),
            mode: "scrubbed_history".into(),
            redactions_count: 4,
            summary: "Prepare accessible routes for passengers during the evening works.".into(),
            skills: vec!["route-planning".into(), "accessibility".into(), "passenger-information".into()],
            ..Default::default()
        },
        OrgSharedAgent {
            agent_id: "crew".into(),
            name: "Crew notes".into(),
            group_slug: "rail".into(),
            mode: "clean_handoff".into(),
            redactions_count: 1,
            ..Default::default()
        },
        OrgSharedAgent {
            agent_id: "desk".into(),
            name: "Help desk".into(),
            mode: "clean_handoff".into(),
            ..Default::default()
        },
    ];
    crate::org_view::check::gallery_agents(w, agents, selected, turns);
}

fn placement(w: &AppWindow, scene: &str, ids: &[&str]) {
    let b = w.global::<OrgBridge>();
    println!("agents state {scene} rows={} selected={:?} meta={:?} turns={} mode={:?} report={:?}",
        b.get_shared_agents().row_count(), b.get_selected_agent_id(), b.get_selected_agent_meta(),
        b.get_agent_turns().row_count(), b.get_grad_mode(), b.get_dlp_report());
    for id in ids {
        let item = crate::org_view::check::item(w, id);
        let bounds = item.as_ref().map(row_overlap_checks::rect);
        let panel = item.and_then(|it| chrome_layout_checks::ancestors(it)
            .find(|a| a.downcast::<Flickable>().is_some())
            .map(|a| row_overlap_checks::rect(&a)));
        let visible = in_window(w, bounds) && bounds.zip(panel).is_some_and(|(r, v)| within(&r, &v));
        println!("agents control {scene} {id} {bounds:?} panel {panel:?} fits {visible}");
    }
}

fn reveal(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if !ready(w) || elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(item) = crate::org_view::check::item(w, id) else {
            check(false, &format!("missing agent target {id}"));
            return true;
        };
        let (_, y, _, h) = row_overlap_checks::rect(&item);
        if let Some(container) = chrome_layout_checks::ancestors(item)
            .find(|a| a.downcast::<Flickable>().is_some())
        {
            let (left, top, _, height) = row_overlap_checks::rect(&container);
            headless::wheel(left + 4., top + height * 0.6, top + height - 16. - y - h);
        } else {
            check(false, "missing shared agents viewport");
        }
        true
    }))
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated shared agents", Box::new(|_, w, _| {
        feeds::organization(w);
        // i18n: Organization header, sample member role.
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_agents(w, vec![], "", vec![]);
        true
    })));
    stages.push(feeds::capture(out, "agents-01-empty", ready, |w| {
        placement(w, "empty", &["shared-filter", "shared-refresh", "shared-turn", "shared-send"]);
        w.global::<OrgBridge>().set_agents_group_filter("winter-timetables".into());
    }));
    stages.push(feeds::capture(out, "agents-02-filtered", ready, |w| {
        placement(w, "filtered", &["shared-filter", "shared-refresh"]);
        w.global::<OrgBridge>().set_agents_group_filter("".into());
        show(w, "", vec![]);
    }));
    stages.push(feeds::capture(out, "agents-03-list", ready, |w| {
        placement(w, "list", &["shared-filter", "shared-refresh"]);
        check(w.global::<OrgBridge>().get_shared_agents().row_count() == 3, "three shared agents");
        show(w, "stations", vec![]);
    }));
    stages.push(feeds::capture(out, "agents-04-history", ready, |w| {
        placement(w, "history", &["shared-filter", "shared-refresh"]);
        check(w.global::<OrgBridge>().get_selected_agent_id() == "stations", "history selection");
        show(w, "crew", vec![]);
    }));
    stages.push(feeds::capture(out, "agents-05-clean", ready, |w| {
        placement(w, "clean", &["shared-refresh"]);
        show(w, "desk", vec![]);
    }));
    stages.push(feeds::capture(out, "agents-06-default", ready, |w| {
        placement(w, "default", &["shared-refresh"]);
        show(w, "stations", vec![OrgAgentTurnResult {
            turn_id: "turn-1".into(), agent_id: "stations".into(),
            attributed_prompt: "Mina: Which entrance has step-free access after 21:00?".into(),
            ts_ms: 1_797_800_000_000, ..Default::default()
        }]);
        w.global::<OrgBridge>().set_agent_turn_body("Check the north entrance.".into());
    }));
    stages.push(reveal("shared-send"));
    stages.push(feeds::capture(out, "agents-07-turn", ready, |w| {
        placement(w, "turn", &["shared-turn", "shared-send"]);
        check(w.global::<OrgBridge>().get_agent_turns().row_count() == 1, "attributed history");
        let b = w.global::<OrgBridge>();
        b.set_grad_name("Station accessibility desk".into());
        b.set_grad_group("passenger-information".into());
        b.set_grad_skills("routes, access, timetables".into());
        b.set_grad_summary("Check the evening lift schedule.".into());
    }));
    stages.push(reveal("shared-summary"));
    stages.push(feeds::capture(out, "agents-08-form", ready, |w| {
        placement(w, "form", &["shared-name", "shared-group", "shared-skills", "shared-summary"]);
        let b = w.global::<OrgBridge>();
        b.set_grad_mode("scrubbed_history".into());
        b.set_grad_transcript("user: Is the lift open?\nassistant: Yes, until 21:30.".into());
    }));
    stages.push(feeds::capture(out, "agents-09-transcript", ready, |w| {
        placement(w, "transcript", &["shared-skills", "shared-summary"]);
        check(w.global::<OrgBridge>().get_grad_mode() == "scrubbed_history", "history draft");
    }));
    stages.push(reveal("shared-publish"));
    stages.push(feeds::capture(out, "agents-10-preview", ready, |w| {
        placement(w, "preview", &["shared-publish"]);
        let b = w.global::<OrgBridge>();
        b.set_grad_name("".into());
        b.set_grad_summary("".into());
        b.set_grad_transcript("".into());
        b.set_dlp_report(org_client::format_dlp_redaction_summary(0, &[]).into());
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-11-zero", ready, |w| {
        placement(w, "zero", &["shared-publish", "shared-report"]);
        w.global::<OrgBridge>().set_dlp_report(org_client::format_dlp_redaction_summary(1, &["summary".into()]).into());
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-12-one", ready, |w| {
        placement(w, "one", &["shared-publish", "shared-report"]);
        w.global::<OrgBridge>().set_dlp_report(org_client::format_dlp_redaction_summary(
            4, &["summary".into(), "transcript[0].text".into()]).into());
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-13-many", ready, |w| {
        placement(w, "many", &["shared-publish", "shared-report"]);
        check(!w.global::<OrgBridge>().get_dlp_report().is_empty(), "synthetic redaction report");
    }));
}
