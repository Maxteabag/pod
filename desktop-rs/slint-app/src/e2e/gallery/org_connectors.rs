//! Organization connector rows with synthetic data and no client or browser.
use super::*;
use crate::{AppWindow, OrgBridge};
use clarp_net::connectors::{Connector, Failure, List};
use clarp_core::tr;
use slint::{ModelRc, VecModel};

const NAME: &str = "Passenger information and accessible station announcements";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "connectors"
}

fn service(name: &str, connected: bool, required: bool) -> Connector {
    Connector {
        id: if name == NAME { "announcements" } else { "notes" }.into(),
        name: name.into(),
        url: if name == NAME {
            "https://transit.invalid/stations/accessibility/announcements/search"
        } else {
            "https://notes.invalid/mcp"
        }.into(),
        connected,
        require_approval_for_writes: required,
        scopes: if connected {
            vec!["stations.read".into(), "alerts.write".into(), "notes.read".into()]
        } else {
            vec![]
        },
        expires_at: connected.then_some(1_830_388_800),
    }
}

fn present(w: &AppWindow, scene: &str) {
    let mut list = List::default();
    let mut failure = None;
    match scene {
        "working" | "empty" | "waiting" => {}
        "request" => failure = Some(Failure::Request),
        "browser" => failure = Some(Failure::Browser),
        "declined" => failure = Some(Failure::Denied),
        "timeout" => failure = Some(Failure::Timeout),
        "off" => list.connectors.push(service("Notes", false, false)),
        "on" => list.connectors.push(service("Notes", true, true)),
        "long" => list.connectors.push(service(NAME, true, false)),
        "enabled" | "disabled" | "multiple" => {
            list.can_manage = true;
            list.connectors.push(service(NAME, true, scene != "disabled"));
            if scene == "multiple" {
                list.connectors.push(service("Notes", false, false));
            }
        }
        _ => unreachable!(),
    }
    let rows = crate::connectors::gallery_rows(
        list,
        failure,
        (scene == "waiting").then(|| NAME.to_owned()),
        scene == "working",
    );
    w.global::<OrgBridge>().set_connector_rows(ModelRc::new(VecModel::from(rows)));
}

fn measure(w: &AppWindow, scene: &str) {
    let rows = w.global::<OrgBridge>().get_connector_rows();
    let count = match scene {
        "multiple" => 5,
        "on" | "off" | "long" | "enabled" | "disabled" => 3,
        _ => 1,
    };
    check(rows.row_count() == count, &format!("{scene} connector count"));
    let Some(card) = crate::org_view::check::item(w, "org-connector-list") else {
        return check(false, "missing connector list");
    };
    let viewport = chrome_layout_checks::ancestors(card.clone())
        .find(|a| a.downcast::<i_slint_core::items::Flickable>().is_some())
        .map(|a| row_overlap_checks::rect(&a));
    let area = row_overlap_checks::rect(&card);
    println!("connector card {scene} {area:?} viewport {viewport:?}");
    let visible = |bounds: Option<Rect>| {
        in_window(w, bounds) && bounds.zip(viewport).is_some_and(|(r, v)| within(&r, &v))
    };
    let mut description_bottom = None;
    for (i, row) in rows.iter().enumerate() {
        println!("connector entry {scene} {i} {} {:?} {:?} {:?}", row.kind, row.label, row.detail, row.description);
        for (part, text) in [
            ("name", row.label.as_str()),
            ("description", row.description.as_str()),
            ("info", if row.kind == "info" { row.detail.as_str() } else { "" }),
        ] {
            if !text.is_empty() {
                // Every service has the same switch label, so place a switch by its control.
                let control = (part == "name" && row.kind == "toggle")
                    .then(|| crate::org_view::check::item(w, row.id.as_str()))
                    .flatten();
                let bounds = match control {
                    Some(control) => Some(row_overlap_checks::rect(&control)),
                    None => errorbar::label_bounds(&card, text),
                };
                println!("connector text {scene} {i} {part} {bounds:?}");
                check(visible(bounds), &format!("{scene} {i} {part} connector text fits"));
                if part == "description" && i > 0 {
                    description_bottom = bounds.map(|r| r.1 + r.3);
                    check(
                        text.lines().next_back().is_some_and(|line| line.starts_with("https://")),
                        &format!("{scene} {i} connector address on its own line"),
                    );
                }
                if part == "name" && i > 0 && row.kind != "action" {
                    check(
                        bounds.zip(description_bottom.take()).is_some_and(|(r, end)| {
                            (0.0..=r.3 + 16.0).contains(&(r.1 - end))
                        }),
                        &format!("{scene} {i} policy beside service"),
                    );
                }
                if part == "info" && i == 0 {
                    check(
                        bounds.is_some_and(|r| r.1 + r.3 - area.1 <= 96.0 && area.3 <= 128.0),
                        "compact connector progress",
                    );
                }
            }
        }
        if row.kind == "info" {
            continue;
        }
        let Some(button) = crate::org_view::check::item(w, row.id.as_str()) else {
            check(false, &format!("{scene} missing control {i}"));
            continue;
        };
        let caption = errorbar::label_bounds(&button, row.detail.as_str());
        let rect = row_overlap_checks::rect(&button);
        println!("connector control {scene} {i} {rect:?} caption {caption:?} viewport {viewport:?}");
        check(
            visible(Some(rect)) && (row.kind == "toggle" || caption.is_some_and(|r| within(&r, &rect))),
            &format!("{scene} {i} connector action fits"),
        );
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated connectors", Box::new(|_, w, _| {
        feeds::organization(w);
        // i18n: Organization header, role of the sample member
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        let b = w.global::<OrgBridge>();
        b.on_connector_action(|_| check(false, "unexpected connector action"));
        b.set_active_tab("connectors".into());
        present(w, "working");
        true
    })));
    stages.push(feeds::capture(out, "links-01-working", ready, |w| {
        measure(w, "working");
        present(w, "empty");
    }));
    stages.push(feeds::capture(out, "links-02-empty", ready, |w| {
        measure(w, "empty");
        present(w, "request");
    }));
    stages.push(feeds::capture(out, "links-03-request", ready, |w| {
        measure(w, "request");
        present(w, "browser");
    }));
    stages.push(feeds::capture(out, "links-04-browser", ready, |w| {
        measure(w, "browser");
        present(w, "declined");
    }));
    stages.push(feeds::capture(out, "links-05-declined", ready, |w| {
        measure(w, "declined");
        present(w, "timeout");
    }));
    stages.push(feeds::capture(out, "links-06-timeout", ready, |w| {
        measure(w, "timeout");
        present(w, "waiting");
    }));
    stages.push(feeds::capture(out, "links-07-waiting", ready, |w| {
        measure(w, "waiting");
        present(w, "off");
    }));
    stages.push(feeds::capture(out, "links-08-off", ready, |w| {
        measure(w, "off");
        present(w, "on");
    }));
    stages.push(feeds::capture(out, "links-09-on", ready, |w| {
        measure(w, "on");
        present(w, "long");
    }));
    stages.push(feeds::capture(out, "links-10-long", ready, |w| {
        measure(w, "long");
        present(w, "enabled");
    }));
    stages.push(feeds::capture(out, "links-11-enabled", ready, |w| {
        measure(w, "enabled");
        present(w, "disabled");
    }));
    stages.push(feeds::capture(out, "links-12-disabled", ready, |w| {
        measure(w, "disabled");
        present(w, "multiple");
    }));
    stages.push(feeds::capture(out, "links-13-multiple", ready, |w| {
        measure(w, "multiple");
    }));
}
