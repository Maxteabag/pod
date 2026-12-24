//! Display-only organization conversations. No room or stream requests.
use super::*;
use crate::{AppWindow, OrgBridge};
use clarp_core::{org_client::{OrgRoomMessage, OrgRoomSummary}, tr};

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "rooms"
}

fn rooms() -> Vec<OrgRoomSummary> {
    [
        ("travel", "Regional passenger information and station accessibility", "group", true),
        ("works", "Track works", "group", false),
        ("direct", "Robin", "dm", false),
    ]
    .into_iter()
    .map(|(id, name, kind, stopped)| OrgRoomSummary {
        room_id: id.into(),
        name: name.into(),
        kind: kind.into(),
        group_slug: (id == "travel").then(|| "regional-timetable-planning-and-connections".into()),
        max_hops: 2,
        stopped,
        ..Default::default()
    })
    .collect()
}

fn message(seq: i64, name: &str, body: &str) -> OrgRoomMessage {
    OrgRoomMessage {
        id: format!("event-{seq}"),
        seq,
        room_id: "travel".into(),
        from_display_name: name.into(),
        body: body.into(),
        ts_ms: 1_797_800_000_000 + 60_000 * seq,
        ..Default::default()
    }
}

fn show(w: &AppWindow, selected: &str, stopped: bool, live: bool, messages: Vec<OrgRoomMessage>) {
    let mut list = rooms();
    if let Some(room) = list.iter_mut().find(|r| r.room_id == selected) {
        room.stopped = stopped;
    }
    crate::org_view::check::gallery_rooms(w, list, selected, messages);
    w.global::<OrgBridge>().set_room_stream_live(live);
}

fn measure(w: &AppWindow, scene: &str) {
    let b = w.global::<OrgBridge>();
    let has_room = !b.get_selected_room_id().is_empty();
    println!("room state {scene} selected={has_room} paused={} live={} messages={}",
        b.get_selected_room_stopped(), b.get_room_stream_live(), b.get_room_messages().row_count());
    for id in ["room-refresh", "room-create", "room-state", "room-compose", "room-send"] {
        if matches!(id, "room-state" | "room-compose" | "room-send") && !has_room {
            check(
                crate::org_view::check::item(w, id).is_none(),
                &format!("{scene} no {id} before a room is chosen"),
            );
            continue;
        }
        if id == "room-create" && !b.get_room_form() {
            check(
                crate::org_view::check::item(w, id).is_none(),
                &format!("{scene} no open form"),
            );
            continue;
        }
        let item = crate::org_view::check::item(w, id);
        let bounds = item.as_ref().map(row_overlap_checks::rect);
        println!("room control {scene} {id} {bounds:?} in window {}", in_window(w, bounds));
        check(in_window(w, bounds), &format!("{scene} {id} inside window"));
        let label = match id {
            "room-create" => tr!("Create room"),
            "room-state" if b.get_selected_room_stopped() => tr!("Resume room"),
            "room-state" => tr!("Pause room"),
            "room-send" => tr!("Send"),
            _ => continue,
        };
        let text = item.as_ref().and_then(|it| errorbar::label_bounds(it, &label));
        check(in_window(w, text), &format!("{scene} {id} full label"));
    }

    if b.get_rooms().row_data(0).is_some_and(|room| room.stopped) {
        let status = crate::org_view::check::item(w, "room-paused:travel");
        let viewport = status.as_ref().and_then(|it| {
            chrome_layout_checks::ancestors(it.clone())
                .find(|a| a.downcast::<i_slint_core::items::Flickable>().is_some())
                .map(|a| row_overlap_checks::rect(&a))
        });
        let badge = status.as_ref().map(row_overlap_checks::rect);
        let text = status.as_ref().and_then(|it| errorbar::label_bounds(it, &tr!("Paused")));
        println!("room list {scene} badge {badge:?} viewport {viewport:?}");
        check(in_window(w, badge) && text.is_some()
            && badge.zip(viewport).is_some_and(|(r, view)| within(&r, &view)),
            &format!("{scene} list status visible"));
    }
    let Some(detail) = crate::org_view::check::item(w, "room-detail") else {
        return check(false, "missing conversation panel");
    };
    let visible = |label: &str| {
        let bounds = errorbar::label_bounds(&detail, label);
        println!("room label {scene} {label:?} {bounds:?}");
        in_window(w, bounds)
    };
    if has_room {
        check(visible(&b.get_selected_room_name()), &format!("{scene} room title"));
        let meta = b.get_selected_room_meta();
        if !meta.is_empty() {
            check(visible(&meta), &format!("{scene} team group"));
        }
        let paused = b.get_selected_room_stopped();
        check(visible(&tr!("Paused")) == paused
            && visible(&tr!("Connecting")) == (!paused && !b.get_room_stream_live()),
            &format!("{scene} room status"));
    }
    match scene {
        "empty" => check(visible(&tr!("Create a room or ask a teammate to invite you.")), "room creation guidance"),
        "paused" => check(visible(&tr!("No messages yet."))
            && !visible(&tr!("Say hello and share what you’re working on.")), "paused empty guidance"),
        "external" | "draft" => {
            let msg = b.get_room_messages().row_data(0).unwrap();
            let trust = tr!("External");
            let author = format!("{}, {}", msg.from_display_name, msg.from_agent);
            let badge = errorbar::label_bounds(&detail, &trust);
            let name = errorbar::label_bounds(&detail, &author);
            check(badge.zip(name).is_some_and(|(b, n)| b.0 + b.2 <= n.0),
                &format!("{scene} external status precedes author"));
            check(visible(&trust) && visible(&author)
                && !msg.time_label.is_empty() && visible(&msg.time_label),
                &format!("{scene} external attribution"));
        }
        _ => (),
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated rooms", Box::new(|_, w, _| {
        feeds::organization(w);
        // i18n: Organization, role of the sample member.
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_rooms(w, vec![], "", vec![]);
        true
    })));
    stages.push(feeds::capture(out, "rooms-01-empty", ready, |w| {
        measure(w, "empty");
        check(w.global::<OrgBridge>().get_rooms().row_count() == 0, "empty rooms");
        show(w, "", false, false, vec![]);
    }));
    stages.push(feeds::capture(out, "rooms-02-list", ready, |w| {
        measure(w, "list");
        let b = w.global::<OrgBridge>();
        check(b.get_rooms().row_count() == 3 && b.get_selected_room_id().is_empty(), "rooms without selection");
        b.set_room_form(true);
        b.set_new_room_name("Winter service changes".into());
        b.set_new_room_group("regional-timetable-planning".into());
    }));
    stages.push(feeds::capture(out, "rooms-03-group", ready, |w| {
        measure(w, "group");
        let b = w.global::<OrgBridge>();
        check(b.get_new_room_kind() == "group" && !b.get_new_room_group().is_empty(), "local group draft");
        b.set_new_room_kind("dm".into());
        b.set_new_room_name("Robin".into());
        b.set_new_room_group("".into());
    }));
    stages.push(feeds::capture(out, "rooms-04-direct", ready, |w| {
        measure(w, "direct");
        let b = w.global::<OrgBridge>();
        check(b.get_new_room_kind() == "dm", "local direct draft");
        b.set_new_room_name("".into());
        b.set_new_room_kind("group".into());
        b.set_room_form(false);
        show(w, "works", false, false, vec![]);
        b.set_busy(true);
    }));
    stages.push(feeds::capture(out, "rooms-05-loading", ready, |w| {
        measure(w, "loading");
        w.global::<OrgBridge>().set_busy(false);
        show(w, "travel", false, false, vec![]);
    }));
    stages.push(feeds::capture(out, "rooms-06-connecting", ready, |w| {
        measure(w, "connecting");
        show(w, "travel", true, false, vec![]);
    }));
    stages.push(feeds::capture(out, "rooms-07-paused", ready, |w| {
        measure(w, "paused");
        check(w.global::<OrgBridge>().get_selected_room_stopped(), "paused room");
        show(w, "travel", false, true, vec![]);
    }));
    stages.push(feeds::capture(out, "rooms-08-live", ready, |w| {
        measure(w, "live");
        let mut visitor = message(1, "Alexandra Louise Morgan-Sørensen",
            "Is the lift at the north entrance available during the evening works?");
        visitor.from_agent = Some("Station accessibility coordinator".into());
        visitor.trust_tier = "external_peer".into();
        show(w, "travel", false, true, vec![visitor]);
    }));
    stages.push(feeds::capture(out, "rooms-09-external", ready, |w| {
        measure(w, "external");
        let b = w.global::<OrgBridge>();
        check(b.get_room_messages().row_data(0).is_some_and(|m| m.trust_tier == "external_peer"),
            "external speaker");
        b.set_room_composer_text("The north lift is available until 21:30.".into());
    }));
    stages.push(feeds::capture(out, "rooms-10-draft", ready, |w| {
        measure(w, "draft");
        let mut first = message(1, "Robin", "The north lift is open.");
        first.ts_ms = 0;
        show(w, "travel", true, true, vec![first, message(2, "Mina", "Thanks for checking.")]);
    }));
    stages.push(feeds::capture(out, "rooms-11-history", ready, |w| {
        measure(w, "history");
        let b = w.global::<OrgBridge>();
        check(b.get_room_messages().row_count() == 2 && b.get_selected_room_stopped()
            && !b.get_room_composer_text().is_empty(), "paused draft retained");
        b.set_room_composer_text("".into());
        show(w, "direct", false, true, vec![]);
    }));
    stages.push(feeds::capture(out, "rooms-12-selected", ready, |w| {
        measure(w, "selected");
        check(w.global::<OrgBridge>().get_selected_room_id() == "direct", "direct selection");
    }));
}
