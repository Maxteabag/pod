use super::*;
use crate::AppWindow;
use slint::platform::Key;

const REPORT: &str = "Winter timetable · Oslo–Bergen connections";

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

fn capture(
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
        |_| headless::press(Key::Escape),
    ));
    stages.push((
        "open Teams",
        Box::new(|_, w, _| {
            if !w.get_overlay().is_empty() || !w.get_updates_focused() {
                return false;
            }
            w.invoke_run_command("teams".into());
            true
        }),
    ));
    stages.push(("populate Core discussion", Box::new(|_, w, _| {
        let t = w.global::<crate::TeamsBridge>();
        if w.get_surface() != "teams" || t.get_loading() || t.get_selected() != "t1"
            || t.get_messages().row_count() == 0 {
            return false;
        }
        // The standard Host has just one anonymous standup message.
        let message = |source: &str, text: &str| crate::TeamMessageView {
            source: source.into(), text: text.into(), session: "rachel".into(),
        };
        t.set_messages(model(vec![
            message("Rachel · 09:15", "The winter timetable is ready for review. I checked all weekday departures."),
            message("Rachel · 09:32", "Sunday is tighter. The 15:20 ferry departs before most passengers can reach the quay from the station, even if the train arrives on time."),
            message("Rachel · 09:41", "I added a step-free route and the later sailing to the report."),
        ]));
        true
    })));
    stages.push(capture(
        out,
        "feeds-teams",
        |w| {
            let t = w.global::<crate::TeamsBridge>();
            w.get_surface() == "teams"
                && t.get_messages().row_count() == 3
                && t.get_members().row_count() > 0
        },
        |w| {
            let (width, height, _) = headless::size_from_env();
            let bounds = (0., 0., width as f32, height as f32);
            check(
                labelled("Core").is_some_and(|r| r.3 > 0. && within(&r, &bounds)),
                "Core row in view",
            );
            let member = labelled("Remove member Rachel");
            let add = labelled("Add team member");
            check(
                member.zip(add).is_some_and(|(a, b)| {
                    a.0 + a.2 <= b.0 && (a.1 + a.3 / 2. - b.1 - b.3 / 2.).abs() <= 1.
                }),
                &format!("Member and Add share a centreline {member:?}, {add:?}"),
            );
            organization(w);
        },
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
fn organization(w: &AppWindow) {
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
    c.set_verified_url(org.get_server_url());
    c.set_role_label("Owner".into());
    let roles = model(vec!["Member".into(), "Administrator".into()]);
    c.set_invite_roles(roles.clone());
    c.set_roles(roles);
    c.set_people(model(vec![
        crate::MemberRow {
            id: "iris".into(),
            name: "Iris Lee".into(),
            email: "iris@example.org".into(),
            role: "Member".into(),
            status: "Active".into(),
            active: true,
            manageable: true,
            tone: "success".into(),
            detail: "Passenger research · Rail".into(),
            ..Default::default()
        },
        crate::MemberRow {
            id: "lars".into(),
            name: "Lars Henrik Kristiansen".into(),
            email: "lars@example.org".into(),
            role: "Administrator".into(),
            status: "Pending".into(),
            invitation: true,
            revocable: true,
            tone: "warn".into(),
            detail: "Invitation expires in 3 days".into(),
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
        spend: "$182.40 of $250.00".into(),
        hard: true,
        ..Default::default()
    }]));
    c.set_total("$182.40".into());
    c.set_usage(model(vec![crate::UsageRow {
        user: "Iris Lee".into(),
        group: group.into(),
        service: "Transcription".into(),
        units: "912 minutes".into(),
        cost: "$182.40".into(),
    }]));
    org.set_active_tab("members".into());
}
