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

fn inspect(w: &AppWindow, scene: &str, count: usize) {
    let rows = w.global::<OrgBridge>().get_audit_rows();
    check(rows.row_count() == count, &format!("{scene} sample count"));
    for id in ["activity-limit", "activity-refresh", "activity-verify"] {
        let bounds = crate::org_view::check::item(w, id).as_ref().map(row_overlap_checks::rect);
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
        check(w.global::<OrgBridge>().get_audit_verify_ok(), "positive sample");
        show(w, examples());
        crate::org_view::check::gallery_activity_result(w, false, 123_456);
    }));
    stages.push(feeds::capture(out, "activity-12-mismatch", ready, |w| {
        inspect(w, "mismatch", 8);
        check(!w.global::<OrgBridge>().get_audit_verify_ok(), "negative sample");
    }));
}
