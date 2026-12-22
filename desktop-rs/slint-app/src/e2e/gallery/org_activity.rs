//! Activity log display only. Synthetic rows and result banners, no requests.
use super::*;
use crate::{AppWindow, OrgBridge};
use clarp_core::{org_client::OrgAuditEntry, tr};

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "audit"
}

fn examples() -> Vec<OrgAuditEntry> {
    [
        ("", "boot", "", "ok"),
        ("alex", "document.read", "timetable", "denied"),
        ("station-accessibility-coordinator", "passenger-information.publish",
            "regional-timetable-planning-and-international-connections/revised-departures", "approval_required"),
        ("maria", "route.update", "north", "rejected"),
        ("robin", "schedule.export", "connections", "failed"),
        ("sam", "station.sync", "platforms", "pending"),
        ("maria", "trip.reconcile", "north", "awaiting_review"),
        ("", "feed.update", "", ""),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (actor, action, resource, outcome))| OrgAuditEntry {
        seq: [1, 52, 123_456, 123_457, 2_147_483_647, 2_147_483_648, 2_147_483_649, 2_147_483_650][index],
        ts_ms: if index == 0 { 0 } else { 1_797_800_000_000 + index as i64 * 60_000 },
        actor_user_id: actor.into(),
        action: action.into(),
        resource: resource.into(),
        outcome: outcome.into(),
        ..Default::default()
    })
    .collect()
}

fn show(w: &AppWindow, rows: Vec<OrgAuditEntry>) {
    crate::org_view::check::gallery_activity(w, rows);
}

fn inspect_event(w: &AppWindow, event: &OrgAuditEntry, scene: &str) {
    let Some(card) = crate::org_view::check::item(w, &format!("activity-row:{}", event.seq)) else {
        return check(false, "event number changed or row missing");
    };
    let row = w.global::<OrgBridge>().get_audit_rows().row_data(0).unwrap();
    let panel = chrome_layout_checks::ancestors(card.clone())
        .find(|it| it.downcast::<i_slint_core::items::Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    let expected_tone = match event.outcome.as_str() {
        "ok" => "good",
        "denied" | "rejected" | "failed" => "danger",
        "approval_required" | "pending" => "warn",
        _ => "muted",
    };
    check(row.outcome_tone == expected_tone && !row.outcome.is_empty(),
        &format!("{scene} outcome tone"));
    check(row.member.contains(event.actor_user_id.as_str()) && !row.member.is_empty()
        && row.resource.contains(event.resource.as_str())
        && row.time_label == clarp_presenter::org::format_ts_ms(event.ts_ms).as_str(),
        &format!("{scene} event metadata"));
    let seq = format!("#{}", event.seq);
    for label in [seq.as_str(), row.time_label.as_str(), row.member.as_str(), row.action.as_str(),
        row.resource.as_str(), row.outcome.as_str()] {
        if label.is_empty() {
            continue;
        }
        let bounds = errorbar::label_bounds(&card, label);
        println!("activity label {scene} {label:?} {bounds:?} panel {panel:?}");
        check(in_window(w, bounds) && bounds.zip(panel).is_some_and(|(r, v)| within(&r, &v)),
            &format!("{scene} full event label"));
    }
}

fn inspect(w: &AppWindow, scene: &str, count: usize) {
    let rows = w.global::<OrgBridge>().get_audit_rows();
    check(rows.row_count() == count, &format!("{scene} sample count"));
    for id in ["activity-limit", "activity-refresh", "activity-verify"] {
        let item = crate::org_view::check::item(w, id);
        let bounds = item.as_ref().map(row_overlap_checks::rect);
        check(in_window(w, bounds), &format!("{scene} {id} visible"));
        let label = match id {
            // i18n: Activity toolbar, reload the log.
            "activity-refresh" => tr!("Refresh"),
            // i18n: Activity toolbar, verify log integrity.
            "activity-verify" => tr!("Verify Integrity"),
            _ => String::new(),
        };
        if !label.is_empty() {
            let text = item.as_ref().and_then(|it| errorbar::label_bounds(it, &label));
            check(in_window(w, text), &format!("{scene} {id} full label"));
        }
        println!("activity control {scene} {id} {bounds:?} in window {}", in_window(w, bounds));
    }
    if let Some(row) = rows.row_data(0) {
        println!("activity row {scene} {} {:?} {:?} {:?} {:?} {:?}", row.seq,
            row.time_label, row.member, row.action, row.resource, row.outcome);
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated activity log", Box::new(|_, w, _| {
        feeds::organization(w);
        // i18n: Organization, role displayed in the header.
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        show(w, vec![]);
        true
    })));
    stages.push(feeds::capture(out, "activity-01-empty", ready, |w| {
        inspect(w, "empty", 0);
        show(w, examples());
    }));
    stages.push(feeds::capture(out, "activity-02-list", ready, |w| {
        inspect(w, "list", 8);
        check(w.global::<OrgBridge>().get_audit_rows().row_data(0).is_some_and(|r| r.action == "feed.update"),
            "newest event first");
        show(w, vec![examples().remove(0)]);
    }));
    for (index, scene) in [
        "activity-03-system", "activity-04-denied", "activity-05-approval",
        "activity-06-rejected", "activity-07-failed", "activity-08-pending",
        "activity-09-unknown", "activity-10-missing",
    ].into_iter().enumerate() {
        let out = out.to_owned();
        stages.push((scene, Box::new(move |_, w, elapsed| {
            if !ready(w) || elapsed < Duration::from_millis(400) {
                return false;
            }
            shot(&out, scene);
            inspect(w, scene, 1);
            let mut samples = examples();
            let rows = w.global::<OrgBridge>().get_audit_rows();
            inspect_event(w, &samples[index], scene);
            println!("activity source {scene} {}", samples[index].seq);
            check(rows.row_data(0).is_some_and(|r| r.action == samples[index].action.as_str()),
                &format!("{scene} event"));
            if index + 1 < samples.len() {
                show(w, vec![samples.remove(index + 1)]);
            } else {
                show(w, vec![samples.remove(0)]);
                crate::org_view::check::gallery_activity_result(w, true, 1);
            }
            true
        })));
    }
    stages.push(feeds::capture(out, "activity-11-valid", ready, |w| {
        inspect(w, "valid", 1);
        let org = w.global::<OrgBridge>();
        // i18n: Activity, successful verification of one event.
        let expected = tr!("Log verified · {n} record checked" | "Log verified · {n} records checked" % 1);
        check(org.get_status_message() == expected.as_str() && org.get_error_message().is_empty(), "positive sample");
        show(w, examples());
        crate::org_view::check::gallery_activity_result(w, false, 123_456);
    }));
    stages.push(feeds::capture(out, "activity-12-mismatch", ready, |w| {
        inspect(w, "mismatch", 8);
        let org = w.global::<OrgBridge>();
        // i18n: Activity, integrity mismatch across multiple events.
        let expected = tr!("Log mismatch · {n} record checked" | "Log mismatch · {n} records checked" % 123_456);
        check(org.get_error_message() == expected.as_str() && org.get_status_message().is_empty(), "negative sample");
        org.invoke_dismiss_banner();
        check(org.get_error_message().is_empty() && org.get_status_message().is_empty(), "dismiss activity result");
    }));
}
