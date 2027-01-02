//! Synthetic shared agents and local drafts. Never submit or share anything.
use super::*;
use crate::{AppWindow, OrgBridge};
use clarp_core::{org_client::{OrgAgentTurnResult, OrgSharedAgent}, tr};
use i_slint_core::items::{Clip, Flickable};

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
            left_in: true,
            ..Default::default()
        },
    ];
    crate::org_view::check::gallery_agents(w, agents, selected, turns);
}

fn caption(w: &AppWindow, scene: &str, id: &str, value: &str) {
    let Some(card) = crate::org_view::check::item(w, id) else {
        return check(false, &format!("missing agent panel {id}"));
    };
    let label = errorbar::label_bounds(&card, value);
    let viewport = chrome_layout_checks::ancestors(card)
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    println!("agents label {scene} {id} {value:?} {label:?} panel {viewport:?}");
    check(in_window(w, label) && label.zip(viewport).is_some_and(|(r, v)| within(&r, &v)),
        &format!("{scene} {id} complete caption"));
}

fn placement(w: &AppWindow, scene: &str, ids: &[&str]) {
    let b = w.global::<OrgBridge>();
    println!("agents state {scene} rows={} selected={:?} history={:?} turns={} mode={:?} report={:?}",
        b.get_shared_agents().row_count(), b.get_selected_agent_id(), b.get_selected_agent_history(),
        b.get_agent_turns().row_count(), b.get_grad_mode(), b.get_dlp_report());
    if matches!(scene, "empty" | "filtered") {
        let message = if scene == "empty" {
            tr!("No shared agents visible for your groups yet.")
        } else {
            tr!("No agents are shared with this group.")
        };
        caption(w, scene, "shared-catalog", &message);
    }
    if scene == "list" {
        let row = b.get_shared_agents().row_data(0).unwrap();
        for value in [&row.name, &row.summary] {
            caption(w, scene, "shared-row:stations", value);
        }
        // Nobody is chosen: there is no one to write to.
        for id in ["shared-turn", "shared-send"] {
            check(crate::org_view::check::item(w, id).is_none(), &format!("{id} waits for an agent"));
        }
    }
    if matches!(scene, "history" | "clean" | "default") {
        let mode = if scene == "history" { tr!("With history") } else { tr!("Without history") };
        check(b.get_selected_agent_history() == mode.as_str()
            && (scene != "default" || b.get_selected_agent_group() == tr!("No group").as_str()),
            &format!("{scene} localized handoff"));
        let removed = b.get_selected_agent_removed();
        check(match scene {
            "history" => removed == tr!("{} item" | "{} items" % 4).as_str(),
            "clean" => removed == tr!("{} item" | "{} items" % 1).as_str(),
            _ => removed.is_empty(),
        }, &format!("{scene} private text taken out"));
        for value in [b.get_selected_agent_name(), b.get_selected_agent_group(), b.get_selected_agent_history(),
            b.get_selected_agent_skills(), removed]
        {
            if !value.is_empty() {
                caption(w, scene, "shared-conversation", &value);
            }
        }
    }
    if scene == "form" {
        for label in [
            tr!("Agent name"),
            tr!("Group"),
            tr!("Skills"),
            tr!("Summary"),
        ] {
            caption(w, scene, "shared-form", &label);
        }
    }
    if matches!(scene, "zero" | "one" | "many" | "left-in") {
        let report = b.get_dlp_report();
        check(b.get_dlp_redacted() == (scene != "zero") && match scene {
            "zero" => report.as_str() == tr!("No redactions reported."),
            "one" => report.contains(tr!("Redactions: {}", 1).as_str())
                && report.contains(tr!("Summary").as_str()),
            "left-in" => report.contains(tr!("Redactions: {}", 1).as_str())
                && report.contains(tr!("Something that looks private, such as a key, is still in it.").as_str()),
            _ => report.contains(tr!("Redactions: {}", 4).as_str())
                && report.contains(tr!("Message {}", 1).as_str()),
        }, &format!("{scene} redaction feedback"));
        caption(w, scene, "shared-report", &report);
    }
    for &id in ids {
        let item = crate::org_view::check::item(w, id);
        let bounds = item.as_ref().map(row_overlap_checks::rect);
        let panel = item.as_ref().and_then(|it| chrome_layout_checks::ancestors(it.clone())
            .find(|a| a.downcast::<Flickable>().is_some())
            .map(|a| row_overlap_checks::rect(&a)));
        let visible = in_window(w, bounds) && bounds.zip(panel).is_some_and(|(r, v)| within(&r, &v));
        println!("agents control {scene} {id} {bounds:?} panel {panel:?} fits {visible}");
        check(visible, &format!("{scene} {id} in viewport"));
        match id {
            "shared-send" => caption(w, scene, id, &tr!("Send")),
            "shared-publish" => caption(w, scene, id, &tr!("Share agent")),
            "shared-report" | "shared-refresh" | "shared-filter" | "shared-group" | "shared-skills" => (),
            _ => {
                let clip = item.and_then(|it| chrome_layout_checks::ancestors(it)
                    .find(|a| a.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                    .map(|a| row_overlap_checks::rect(&a)));
                check(bounds.zip(clip).is_some_and(|(r, v)| r.0 >= v.0 - 1.
                    && r.0 + r.2 <= v.0 + v.2 + 1.), &format!("{scene} {id} input width"));
            }
        }
    }
    if matches!(scene, "history" | "clean" | "default") {
        let area = |id| crate::org_view::check::item(w, id).as_ref().map(row_overlap_checks::rect);
        let send = area("shared-send");
        let card = area("shared-conversation");
        check(send.zip(card).is_some_and(|(r, v)| within(&r, &v)),
            &format!("{scene} send inside conversation"));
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
        placement(w, "empty", &["shared-filter", "shared-refresh"]);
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
        b.set_share_form(true);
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
        crate::org_view::check::gallery_redactions(w, 0, &[], false);
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-11-zero", ready, |w| {
        placement(w, "zero", &["shared-publish", "shared-report"]);
        crate::org_view::check::gallery_redactions(w, 1, &["summary".into()], false);
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-12-one", ready, |w| {
        placement(w, "one", &["shared-publish", "shared-report"]);
        crate::org_view::check::gallery_redactions(w, 4, &["summary".into(), "transcript[0].text".into()], false);
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-13-many", ready, |w| {
        placement(w, "many", &["shared-publish", "shared-report"]);
        check(!w.global::<OrgBridge>().get_dlp_report().is_empty(), "synthetic redaction report");
        // The organization held one thing back, and the member left the rest in.
        crate::org_view::check::gallery_redactions(w, 1, &["summary".into()], true);
    }));
    stages.push(reveal("shared-report"));
    stages.push(feeds::capture(out, "agents-14-left-in", ready, |w| {
        placement(w, "left-in", &["shared-report"]);
    }));
}
