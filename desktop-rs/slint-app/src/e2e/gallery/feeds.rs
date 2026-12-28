use super::*;
use crate::AppWindow;
use slint::platform::Key;

const REPORT: &str = "Winter timetable, Oslo–Bergen connections";

fn seed_updates() -> Result<(), String> {
    let now = chrono::Utc::now().timestamp_millis();
    // Seed once, without starting an event stream. Opening Updates fetches all three lists.
    control(
        "/__control/stream",
        &serde_json::json!({
            "attention": [{
                "id": "winter", "decision_id": "winter", "revision": 2, "kind": "decision",
                "session": "mike", "agent_name": "Mike", "title": "Publish the winter timetable?",
                "question": "Should we include the later ferry as a fallback for delayed trains?",
                "context": "The new schedule leaves only eight minutes to change at Bergen.",
                "yes_label": "Include fallback", "no_label": "Keep original"
            }],
            "jobs": [{
                "job_id": "routes", "agent_id": "a1", "session": "rachel", "status": "running",
                "kind": "watch", "title": "Check overnight rail and ferry connections",
                "detail": "18 of 24 departures verified", "metadata": {"completed": 18, "total": 24},
                "started_at": now - 92000, "heartbeat_at": now - 3000, "updated_at": now
            }],
            "seed": [{
                "artifact_id": "timetable", "session": "rachel", "agent_id": "a1",
                "type": "document", "status": "success", "title": REPORT, "summary": "Two transfers need more time on Sundays.",
                "content": "## Sunday departures\n\nThe **08:25** from Oslo arrives at 15:12. The walk to the quay takes about fifteen minutes.\n\n- Keep the 15:20 sailing for weekdays.\n- Offer the 16:05 on Sundays.\n\n## Accessibility\n\nThe step-free route adds five minutes. Allow half an hour with luggage."
            }]
        }),
    )
}

pub(super) fn capture(
    out: &str,
    name: &'static str,
    ready: fn(&AppWindow) -> bool,
    next: fn(&AppWindow),
) -> Stage {
    let out = out.to_owned();
    let mut since = None;
    (
        name,
        Box::new(move |_, w, elapsed| {
            if !ready(w) {
                since = None;
                return false;
            }
            if elapsed - *since.get_or_insert(elapsed) < Duration::from_millis(300) {
                return false;
            }
            shot(&out, name);
            next(w);
            true
        }),
    )
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> slint::ModelRc<T> {
    slint::ModelRc::new(slint::VecModel::from(rows))
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "seed feeds",
        Box::new(|_, _, _| {
            let seeded = seed_updates();
            check(seeded.is_ok(), &format!("seed Updates: {seeded:?}"));
            headless::press_with(&[Key::Control], "2");
            true
        }),
    ));
    stages.push(capture(
        out,
        "feeds-updates",
        |w| {
            let u = w.global::<crate::UpdatesBridge>();
            w.get_surface() == "updates"
                && !u.get_loading()
                && u.get_attention().iter().any(|d| d.id == "winter")
                && u.get_jobs().iter().any(|j| j.active && j.progress > 0.0)
                && u.get_artifacts()
                    .iter()
                    .any(|a| a.title == REPORT && a.readable)
        },
        |w| {
            check(w.get_updates_focused(), "Updates has keyboard focus");
            w.global::<crate::UpdatesBridge>()
                .invoke_open_report("timetable".into(), "rachel".into());
        },
    ));
    stages.push(capture(
        out,
        "feeds-report",
        |w| {
            let report = w.global::<crate::ReportBridge>();
            w.get_overlay() == "report"
                && report.get_title() == REPORT
                && report.get_blocks().row_count() >= 2
        },
        |w| {
            let pane = native_ui_checks::element("reader-viewport").as_ref().map(rect);
            let no = labelled("Keep original");
            let yes = labelled("Include fallback");
            check(
                in_window(w, pane) && in_window(w, no) && in_window(w, yes)
                    && no.zip(yes).zip(pane).is_some_and(|((left, right), reader)| {
                        left.0 + left.2 <= right.0 && right.0 + right.2 <= reader.0
                    }),
                &format!("both decisions {no:?}, {yes:?} fit beside the report {pane:?}"),
            );
            headless::press(Key::Escape);
        },
    ));
    stages.push((
        "open Organization",
        Box::new(|_, w, _| {
            if !w.get_overlay().is_empty() || !w.get_updates_focused() {
                return false;
            }
            organization(w);
            true
        }),
    ));
    stages.push(capture(
        out,
        "feeds-members",
        |w| {
            console_visible(w, "members")
                && w.global::<crate::OrgConsole>().get_people().row_count() == 2
        },
        |w| {
            check_control(w, "invite-create");
            w.global::<crate::OrgBridge>()
                .set_active_tab("budgets".into());
        },
    ));
    stages.push(capture(
        out,
        "feeds-budgets",
        |w| {
            console_visible(w, "budgets")
                && w.global::<crate::OrgConsole>().get_caps().row_count() == 1
        },
        |w| {
            check_control(w, "budget-save");
        },
    ));
}

// Keep the rest of the walk running even if a control falls outside the viewport.
fn check_control(w: &AppWindow, id: &str) {
    let (width, height, _) = headless::size_from_env();
    let bounds = (0., 0., width as f32, height as f32);
    let control = crate::org_view::check::item(w, id).map(|item| {
        let r = item.geometry();
        let p = item.map_to_window(r.origin);
        (p.x, p.y, r.size.width, r.size.height)
    });
    check(
        control.is_some_and(|r| r.2 > 0. && r.3 > 0. && within(&r, &bounds)),
        &format!("{id} in view: {control:?}"),
    );
}

fn console_visible(w: &AppWindow, tab: &str) -> bool {
    w.get_surface() == "organization"
        && w.global::<crate::OrgBridge>().get_active_tab() == tab
        && w.global::<crate::OrgConsole>().get_allowed()
}

// Only the rendered console is exercised. No credentials, invitation or budget changes.
pub(super) fn organization(w: &AppWindow) {
    crate::org_view::open(&app_now(), w);
    let org = w.global::<crate::OrgBridge>();
    org.set_server_url("https://transit.invalid".into());
    org.set_signed_in(true);
    org.set_user_role("org_owner".into());
    org.set_user_display_name("Alex Morgan".into());
    org.set_user_email("alex@example.org".into());
    org.set_invite_name("Astrid Sørensen".into());
    org.set_invite_email("astrid.sorensen@example.org".into());
    org.set_invite_groups("rail, passenger-research".into());
    org.set_invite_rooms("winter-timetable".into());
    let c = w.global::<crate::OrgConsole>();
    c.set_invite_open(true);
    c.set_budget_open(true);
    c.set_verified_url(org.get_server_url());
    c.set_role_label(clarp_core::tr!("Owner").into());
    let roles = model(vec![
        clarp_core::tr!("Member").into(),
        clarp_core::tr!("Administrator").into(),
    ]);
    c.set_invite_roles(roles.clone());
    c.set_roles(roles);
    c.set_people(model(vec![
        crate::MemberRow {
            id: "iris".into(),
            name: "Iris Lee".into(),
            email: "iris@example.org".into(),
            role: clarp_core::tr!("Member").into(),
            status: clarp_core::tr!("Active").into(),
            active: true,
            manageable: true,
            tone: "good".into(),
            detail: "Passenger research, Rail".into(),
            ..Default::default()
        },
        crate::MemberRow {
            id: "lars".into(),
            name: "Lars Henrik Kristiansen".into(),
            email: "lars@example.org".into(),
            role: clarp_core::tr!("Administrator").into(),
            status: clarp_core::tr!("Pending").into(),
            invitation: true,
            revocable: true,
            tone: "warn".into(),
            detail: clarp_core::tr!("Expires {}", "12.2.").into(),
            ..Default::default()
        },
    ]));
    let group = "Passenger research";
    c.set_targets(model(vec![group.into()]));
    c.set_target_index(0);
    c.set_budget_writable(true);
    c.set_amount("250.00".into());
    c.set_hard(true);
    c.set_caps(model(vec![crate::CapRow {
        target: group.into(),
        spend: clarp_core::tr!("Spent {0} of {1} USD", "182", "250").into(),
        hard: true,
        ..Default::default()
    }]));
    c.set_total("182 USD".into());
    c.set_usage(model(vec![crate::UsageRow {
        user: "Iris Lee".into(),
        service: clarp_core::tr!("Speech to text").into(),
        units: "912".into(),
        cost: "182 USD".into(),
    }]));
    org.set_active_tab("members".into());
}

/// The goal as the Host lists it, once it does.
fn goal_row() -> Option<serde_json::Value> {
    let app = app_now();
    let engine = app.engine.borrow();
    engine.library_artifact("rail-guide", "rachel").cloned()
}

/// Open a plan whose goal has an outcome and a dated history.
pub(super) fn goal(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "seed goal history",
        Box::new(|app, _, _| {
            let seed = serde_json::json!({"session": "rachel", "types": ["plan_goal"]});
            check(
                control("/__control/artifact-chat", &seed).is_ok(),
                "seed the plan with goal events",
            );
            app.engine.borrow_mut().load_artifacts_library();
            true
        }),
    ));
    stages.push(capture(
        out,
        "goal-01-chat",
        |_| goal_row().is_some(),
        |w| {
            let card = crate::artifacts_view::artifact_item(&goal_row().unwrap_or_default());
            check(
                card.progress_count == "1/3"
                    && (card.progress_value - 1.0 / 3.0).abs() < 0.001
                    && card.current == "Verify the step-free walk to the quay with luggage"
                    && !card.current_blocked,
                "the full plan is one third done and names the active step",
            );
            check(
                rows(w).iter().all(|row| row.artifacts.iter().all(|card| card.id != "rail-guide")),
                "the goal puts no card in the chat",
            );
            w.global::<crate::ArtifactBridge>()
                .invoke_open("rail-guide".into())
        },
    ));
    stages.push(capture(
        out,
        "goal-02-history",
        |w| {
            let report = w.global::<crate::ReportBridge>();
            w.get_overlay() == "report"
                && report.get_summary().contains("step-free route")
                && report
                    .get_blocks()
                    .iter()
                    .any(|b| b.kind == "heading" && b.text == "Goal history")
        },
        |w| {
            let summary = w.global::<crate::ReportBridge>().get_summary();
            check(
                summary.ends_with(", 1/3 done"),
                &format!("the viewer agrees with the plan's count {summary:?}"),
            );
            let outcome = native_ui_checks::element("reader-plan-outcome");
            check(
                in_window(w, outcome.as_ref().map(rect))
                    && outcome.and_then(|e| e.accessible_label()).as_deref()
                        == Some("Publish a step-free route from Oslo to the ferry at Bergen"),
                "the plan outcome appears above the steps",
            );
            let body = w
                .global::<crate::ReportBridge>()
                .get_blocks()
                .iter()
                .map(|block| block.text.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            let order = body
                .find("evidence added")
                .zip(body.find("checkpoint recorded"))
                .zip(body.find("created"));
            check(
                order.is_some_and(|((a, b), c)| a < b && b < c),
                "goal events appear newest first",
            );
            headless::press(Key::Escape);
        },
    ));
}
