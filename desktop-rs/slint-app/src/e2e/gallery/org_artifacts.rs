//! Isolated shared artifact list, detail and unsent publication drafts.
use super::*;
use crate::{AppWindow, OrgBridge};
use crate::org_view::check::{gallery_artifact_filter, item};
use i_slint_core::items::{Clip, Flickable};
use clarp_core::{org_client::{OrgArtifactDetail, OrgArtifactSummary}, tr};

const TEAM: &str = "group:passenger-information-and-accessibility";
const TITLE: &str = "Step-free station access during the winter timetable change";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "artifacts"
}

fn examples() -> Vec<OrgArtifactSummary> {
    [
        ("route", TITLE, TEAM, "text/markdown"),
        ("roster", "Staff roster", "private", "text/plain"),
        ("map", "Network map", "org", "image/svg+xml"),
        ("notes", "Meeting notes", "org", ""),
    ].into_iter().map(|(id, title, scope, kind)| OrgArtifactSummary {
        artifact_id: id.into(),
        title: title.into(),
        scope: scope.into(),
        content_type: kind.into(),
        summary: if id == "route" { "Accessible entrances and lift opening times.".into() } else { String::new() },
        created_at: if id == "notes" { 0 } else { 1_797_800_000_000 },
        sha256: if id == "notes" { String::new() } else { "ab12".repeat(16) },
        ..Default::default()
    }).collect()
}

fn present(w: &AppWindow, selected: &str, scope: &str) {
    let b = w.global::<OrgBridge>();
    b.set_artifacts_scope(scope.into());
    b.set_artifacts_group_scope(if scope == TEAM { TEAM.into() } else { "".into() });
    let mut rows = examples();
    rows.retain(|row| scope == "all" || row.scope == scope);
    let detail = rows.iter().find(|a| a.artifact_id == selected).map(|row| OrgArtifactDetail {
        summary: row.clone(),
        content: match selected {
            "route" => "# North entrance\n\nUse the lift near platform 4.\n\n- Opens at 06:00\n- Closes at 21:30",
            "roster" => "Early shift: Mina\nLate shift: Robin",
            "map" => "<svg><title>Local routes</title></svg>",
            _ => "",
        }.into(),
    });
    crate::org_view::check::gallery_publications(w, rows, detail);
}

fn caption(w: &AppWindow, scene: &str, id: &str, text: &str) {
    let Some(card) = item(w, id) else {
        return check(false, &format!("missing {id}"));
    };
    let label = errorbar::label_bounds(&card, text);
    let viewport = chrome_layout_checks::ancestors(card)
        .find(|a| a.downcast::<Flickable>().is_some())
        .map(|a| row_overlap_checks::rect(&a));
    println!("publication label {scene} {id} {text:?} {label:?} viewport {viewport:?}");
    check(in_window(w, label)
        && viewport.is_none_or(|v| label.is_some_and(|r| within(&r, &v))),
        &format!("{scene} {id} full caption"));
}

fn filter_transitions(w: &AppWindow) {
    let b = w.global::<OrgBridge>();
    // Capture the request scope locally. Never contact an organization.
    let scopes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let record = scopes.clone();
    let weak = w.as_weak();
    b.on_refresh_artifacts(move || {
        if let Some(w) = weak.upgrade() {
            record.borrow_mut().push(gallery_artifact_filter(&w));
        }
    });
    for preset in ["private", "org", "all"] {
        b.set_artifacts_scope(TEAM.into());
        b.set_artifacts_group_scope(TEAM.into());
        check(gallery_artifact_filter(w) == TEAM, "group overrides preset");
        crate::org_view::check::click(w, &format!("pub-{preset}"));
        check(b.get_artifacts_group_scope().is_empty()
            && b.get_artifacts_scope() == preset
            && scopes.borrow().last().is_some_and(|scope| scope == preset)
            && b.get_pub_art_scope() == "group", &format!("group to {preset} keeps draft audience"));
    }
    b.set_artifacts_scope(TEAM.into());
    b.set_artifacts_group_scope("".into());
    check(scopes.borrow().len() == 3 && gallery_artifact_filter(w) == "all", "cleared group has no stale scope");
    b.set_artifacts_scope("all".into());
}

fn measure(w: &AppWindow, scene: &str) {
    let b = w.global::<OrgBridge>();
    let selected = !b.get_selected_artifact_id().is_empty();
    let form = b.get_show_publish_artifact();
    println!("publication state {scene} rows={} scope={:?} selected={:?} form={form} meta={:?}",
        b.get_artifacts().row_count(), b.get_artifacts_scope(), b.get_selected_artifact_id(),
        b.get_selected_artifact_meta());
    let mut ids = vec!["pub-query", "pub-group", "pub-search", "pub-toggle"];
    if selected && !form {
        ids.push("pub-inspect");
    }
    if form {
        ids.extend(["pub-title", "pub-scope", "pub-type", "pub-summary", "pub-submit"]);
    }
    for (id, label) in [
        ("pub-all", tr!("artifacts.all" => "All")),
        ("pub-org", tr!("Organization")),
        ("pub-private", tr!("Private")),
    ] {
        caption(w, scene, id, &label);
    }
    if selected && !form {
        let row = b.get_artifacts().iter().find(|a| a.selected).unwrap();
        let row_id = format!("pub-row:{}", row.artifact_id);
        caption(w, scene, &row_id, &row.title);
        let meta = b.get_selected_artifact_meta();
        caption(w, scene, "pub-detail", &row.title);
        caption(w, scene, "pub-detail", &meta);
        if scene == "missing" {
            check(meta.as_str() == tr!("Everyone"), "no empty metadata fragments");
            caption(w, scene, "pub-detail", &tr!("No content to display."));
        } else {
            let audience = match row.artifact_id.as_str() {
                "route" => "Passenger information and accessibility".to_owned(),
                "roster" => tr!("Only you"),
                _ => tr!("Everyone"),
            };
            check(meta.starts_with(&audience) && !meta.contains("ab12") && !meta.contains('/'),
                "who can see it and when it was published");
            check((b.get_selected_artifact_blocks().row_count() > 0) == (row.artifact_id == "route"),
                "Markdown is drawn, other text stays as written");
        }
    }
    if form {
        for label in [tr!("Artifact title"), tr!("Type"), tr!("Visibility"), tr!("Summary"), tr!("Content")] {
            caption(w, scene, "pub-form", &label);
        }
    }
    for id in ids {
        let control = item(w, id);
        let bounds = control.as_ref().map(row_overlap_checks::rect);
        println!("publication control {scene} {id} {bounds:?} in window {}", in_window(w, bounds));
        check(in_window(w, bounds), &format!("{scene} {id} visible"));
        match id {
            "pub-search" => caption(w, scene, id, &tr!("Search")),
            "pub-toggle" if form => caption(w, scene, id, &tr!("Close form")),
            "pub-toggle" => caption(w, scene, id, &tr!("Publish artifact")),
            "pub-submit" => caption(w, scene, id, &tr!("Publish")),
            "pub-inspect" => caption(w, scene, id, &tr!("Open in side panel")),
            "pub-group" | "pub-scope" | "pub-type" => (),
            _ => {
                let clip = control.and_then(|input| chrome_layout_checks::ancestors(input)
                    .find(|a| a.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                    .map(|a| row_overlap_checks::rect(&a)));
                println!("publication field {scene} {id} {bounds:?} clip {clip:?}");
                check(bounds.zip(clip).is_some_and(|(r, v)| r.0 >= v.0 - 1.
                    && r.0 + r.2 <= v.0 + v.2 + 1.), &format!("{scene} {id} fits field"));
            }
        }
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated shared artifacts", Box::new(|_, w, _| {
        feeds::organization(w);
        // i18n: Organization header, role of the sample member
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_publications(w, vec![], None);
        true
    })));
    stages.push(feeds::capture(out, "pub-01-empty", ready, |w| {
        measure(w, "empty");
        w.global::<OrgBridge>().set_artifacts_query("winter timetable".into());
    }));
    stages.push(feeds::capture(out, "pub-02-filtered", ready, |w| {
        measure(w, "filtered");
        w.global::<OrgBridge>().set_artifacts_query("".into());
        present(w, "", "all");
    }));
    stages.push(feeds::capture(out, "pub-03-list", ready, |w| {
        measure(w, "list");
        check(w.global::<OrgBridge>().get_artifacts().row_count() == 4, "four sample publications");
        present(w, "route", "all");
    }));
    stages.push(feeds::capture(out, "pub-04-detail", ready, |w| {
        measure(w, "detail");
        check(w.global::<OrgBridge>().get_selected_artifact_title() == TITLE, "full artifact title");
        present(w, "route", TEAM);
    }));
    stages.push(feeds::capture(out, "pub-05-team", ready, |w| {
        measure(w, "team");
        check(w.global::<OrgBridge>().get_artifacts_group_scope() == TEAM, "group filter retained");
        present(w, "roster", "private");
    }));
    stages.push(feeds::capture(out, "pub-06-private", ready, |w| {
        measure(w, "private");
        present(w, "map", "org");
    }));
    stages.push(feeds::capture(out, "pub-07-organization", ready, |w| {
        measure(w, "organization");
        present(w, "notes", "org");
    }));
    stages.push(feeds::capture(out, "pub-08-missing", ready, |w| {
        measure(w, "missing");
        present(w, "route", "all");
        w.global::<OrgBridge>().set_show_publish_artifact(true);
    }));
    stages.push(feeds::capture(out, "pub-09-form", ready, |w| {
        measure(w, "form");
        let b = w.global::<OrgBridge>();
        b.set_pub_art_title("Evening platform changes".into());
        b.set_pub_art_summary("New lift opening hours.".into());
        b.set_pub_art_scope("private".into());
        b.set_pub_art_content("# North entrance\nUse platform 4.".into());
    }));
    stages.push(feeds::capture(out, "pub-10-draft", ready, |w| {
        measure(w, "draft");
        let b =
        w.global::<OrgBridge>();
        b.set_pub_art_scope("group".into());
        b.set_pub_art_group(TEAM.trim_start_matches("group:").into());
    }));
    stages.push(feeds::capture(out, "pub-11-group", ready, |w| {
        measure(w, "group");
        w.global::<OrgBridge>().set_show_publish_artifact(false);
    }));
    stages.push(feeds::capture(out, "pub-12-closed", ready, |w| {
        measure(w, "closed");
        let b = w.global::<OrgBridge>();
        check(b.get_pub_art_scope() == "group" && !b.get_pub_art_content().is_empty()
            && b.get_selected_artifact_id() == "route", "unsent publication retained");
        filter_transitions(w);
    }));
}
