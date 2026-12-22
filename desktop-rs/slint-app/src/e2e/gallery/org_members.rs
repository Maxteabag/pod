//! Display-only directory examples. Do not issue invitations or change membership.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole};
use crate::org_view::check::{gallery_members, item};
use clarp_core::tr;
use clarp_core::org_client::console::{Invitation, Member, Person};
use i_slint_core::items::{Clip, Flickable};

const NAME: &str = "Alexandra Nystad Fernández — Regional Passenger Information and Accessibility";
const EMAIL: &str = "alexandra.nystad.fernandez@example.org";
const GROUPS: &str = "station-accessibility, passenger-information, regional-operations";
const ROOMS: &str = "winter-timetable, lift-maintenance, regional-dispatch";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization"
        && w.global::<OrgBridge>().get_active_tab() == "members"
        && w.global::<OrgConsole>().get_allowed()
}

fn example(w: &AppWindow, state: &str) {
    let mut members = Vec::new();
    let mut invites = Vec::new();
    let person = Person {
        id: "sample".into(),
        name: NAME.into(),
        email: EMAIL.into(),
        role: match state {
            "owner" => "org_owner",
            "active" | "disabled" => "org_admin",
            "unknown" => "other",
            _ => "external_guest",
        }.into(),
        groups: GROUPS.split(", ").map(str::to_owned).collect(),
    };
    match state {
        "active" | "disabled" | "owner" | "unknown" => members.push(Member {
            person,
            active: state != "disabled",
            created_at: 1_797_800_000_000,
            host_id: None,
            host_name: Some("Central station information desk".into()),
        }),
        "pending" | "accepted" | "expired" | "revoked" => invites.push(Invitation {
            person,
            status: state.into(),
            expires_at: 1_800_000_000_000,
        }),
        "empty" => {}
        _ => unreachable!(),
    }
    gallery_members(w, members, invites);
}

fn inspect(w: &AppWindow, scene: &str) {
    let c = w.global::<OrgConsole>();
    let rows = c.get_people();
    println!("directory state {scene} rows={} loading={}", rows.row_count(), c.get_loading());
    for id in ["invite-email", "invite-name", "invite-role", "invite-groups",
        "invite-rooms", "invite-create", "members-search", "members-refresh"]
    {
        let Some(node) = item(w, id) else {
            check(false, &format!("missing {id}"));
            continue;
        };
        let r = row_overlap_checks::rect(&node);
        let v = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("directory control {scene} {id} {r:?} viewport {v:?}");
        if id == "invite-role" {
            let role = usize::try_from(c.get_invite_index()).ok()
                .and_then(|index| c.get_invite_roles().row_data(index));
            let label = role.as_ref().and_then(|value| errorbar::label_bounds(&node, value.as_str()));
            println!("directory picker {scene} {id} {role:?} {label:?}");
        }
        if matches!(id, "invite-name" | "invite-email" | "invite-groups" | "invite-rooms" | "members-search") {
            let clip = chrome_layout_checks::ancestors(node)
                .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                .map(|it| row_overlap_checks::rect(&it));
            println!("directory field {scene} {id} {r:?} clip {clip:?}");
        }
    }
    if let Some(person) = rows.row_data(0) {
        let Some(card) = item(w, "directory-entry:sample") else {
            return check(false, "missing example card");
        };
        let area = row_overlap_checks::rect(&card);
        let viewport = chrome_layout_checks::ancestors(card.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("directory card {scene} {area:?} viewport {viewport:?}");
        for (part, text) in [("name", &person.name), ("email", &person.email),
            ("role", &person.role), ("status", &person.status), ("detail", &person.detail)]
        {
            let bounds = errorbar::label_bounds(&card, text.as_str());
            println!("directory label {scene} {part} {text:?} {bounds:?}");
        }
        for (part, expected) in [
            ("member-role", person.manageable),
            ("member-change", person.manageable),
            ("member-toggle", person.manageable),
            ("org-offboard", person.manageable && person.active),
            ("member-revoke", person.revocable),
        ] {
            let control = item(w, &format!("{part}:sample"));
            let r = control.as_ref().map(row_overlap_checks::rect);
            if let Some(node) = control {
                let words = match part {
                    "member-role" => person.role.to_string(),
                    // i18n: Members, review a proposed role change
                    "member-change" => tr!("Change role"),
                    // i18n: Members, disable an active account
                    "member-toggle" if person.active => tr!("Disable"),
                    // i18n: Members, enable a disabled account
                    "member-toggle" => tr!("Enable"),
                    // i18n: Members, start the offboarding review
                    "org-offboard" => tr!("Offboard"),
                    // i18n: Members, invalidate a pending invite
                    "member-revoke" => tr!("Revoke invite"),
                    _ => unreachable!(),
                };
                let label = errorbar::label_bounds(&node, words.as_str());
                println!("directory caption {scene} {part} {words:?} {label:?}");
            }
            println!("directory action {scene} {part} {r:?}");
            check(r.is_some() == expected, &format!("{scene} {part} availability"));
        }
    }
}

fn reveal(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if !ready(w) || elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(node) = item(w, id) else {
            check(false, &format!("missing {id}"));
            return true;
        };
        let (_, y, _, _) = row_overlap_checks::rect(&node);
        let viewport = chrome_layout_checks::ancestors(node)
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        if let Some((left, top, _, height)) = viewport {
            headless::wheel(left + 4., top + height * 0.6, top - y);
        } else {
            check(false, "missing member viewport");
        }
        true
    }))
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated directory", Box::new(|_, w, _| {
        feeds::organization(w);
        let org = w.global::<OrgBridge>();
        org.on_submit_create_invite(|| check(false, "unexpected invite submission"));
        org.set_invite_name("".into());
        org.set_invite_email("".into());
        org.set_invite_groups("".into());
        org.set_invite_rooms("".into());
        example(w, "empty");
        w.global::<OrgConsole>().set_loading(true);
        true
    })));
    stages.push(feeds::capture(out, "people-01-loading", ready, |w| {
        inspect(w, "loading");
        w.global::<OrgConsole>().set_loading(false);
    }));
    stages.push(feeds::capture(out, "people-02-empty", ready, |w| {
        inspect(w, "empty");
        let org = w.global::<OrgBridge>();
        org.set_invite_email(EMAIL.into());
        org.set_invite_name(NAME.into());
        org.set_invite_groups(GROUPS.into());
        org.set_invite_rooms(ROOMS.into());
        w.global::<OrgConsole>().set_invite_index(2);
    }));
    stages.push(feeds::capture(out, "people-03-draft", ready, |w| {
        inspect(w, "draft");
    }));
    stages.push(reveal("members-search"));
    stages.push(feeds::capture(out, "people-04-search", ready, |w| {
        inspect(w, "search");
        w.global::<OrgConsole>().set_query("station".into());
    }));
    stages.push(reveal("members-search"));
    stages.push(feeds::capture(out, "people-05-no-match", ready, |w| {
        inspect(w, "no-match");
        w.global::<OrgConsole>().set_query("".into());
        example(w, "active");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-06-active", ready, |w| {
        inspect(w, "active");
        example(w, "disabled");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-07-disabled", ready, |w| {
        inspect(w, "disabled");
        example(w, "owner");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-08-owner", ready, |w| {
        inspect(w, "owner");
        example(w, "unknown");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-09-unknown", ready, |w| {
        inspect(w, "unknown");
        example(w, "pending");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-10-pending", ready, |w| {
        inspect(w, "pending");
        example(w, "accepted");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-11-accepted", ready, |w| {
        inspect(w, "accepted");
        example(w, "expired");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-12-expired", ready, |w| {
        inspect(w, "expired");
        example(w, "revoked");
    }));
    stages.push(reveal("directory-entry:sample"));
    stages.push(feeds::capture(out, "people-13-revoked", ready, |w| {
        inspect(w, "revoked");
        example(w, "empty");
    }));
    stages.push(reveal("invite-form"));
    stages.push(feeds::capture(out, "people-14-return", ready, |w| {
        inspect(w, "return");
        check(w.global::<OrgBridge>().get_invite_name() == NAME, "unsent invite retained");
    }));
}
