//! Organization rooms list, message timeline, SSE streaming, stop/resume, and peer cards.

use crate::control::bindings::*;
use clarp_core::org_client::{
    OrgCreateRoom, OrgRoomMessage, OrgRoomNotice, OrgRoomStreamEvent, OrgSendRoomMessage,
};
use clarp_core::tr;
use clarp_net::org::{OrgHttpClient, OrgRoomStreamSignal};
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, OrgBridge, OrgRoomItem, OrgRoomMessageItem, model_sync};

use super::{
    OrgState, STATE, ask_sign_in, cards, current_client, day_and_time, set_busy, set_error, set_status,
    short_hash, workspace,
};

/// The most the server gives in one answer.
const PAGE: i64 = 500;

pub(super) fn stop_room_stream() {
    let was_reading = STATE.with_borrow_mut(OrgState::leave_room);
    if let Some(window) = crate::window() {
        window.global::<OrgBridge>().set_room_stream_live(false);
        if was_reading {
            set_busy(&window, false);
        }
    }
}

pub(super) fn sync_rooms_model(window: &AppWindow) {
    super::picks::sync_rooms(window);
    let names = super::groups::directory(window);
    let (items, selected) = STATE.with(|s| {
        let st = s.borrow();
        let sel = st
            .rooms
            .iter()
            .find(|r| r.room_id == st.selected_room_id)
            .cloned();
        let rows: Vec<OrgRoomItem> = st
            .rooms
            .iter()
            .map(|r| OrgRoomItem {
                room_id: r.room_id.clone().into(),
                name: r.name.clone().into(),
                kind: r.kind.clone().into(),
                group_slug: names
                    .group(r.group_slug.as_deref().unwrap_or_default())
                    .into(),
                max_hops: r.max_hops as i32,
                stopped: r.stopped,
                selected: r.room_id == st.selected_room_id,
            })
            .collect();
        (rows, sel)
    });
    let bridge = window.global::<OrgBridge>();
    model_sync::sync_model_rc(&bridge.get_rooms(), items, |m| bridge.set_rooms(m));
    if let Some(room) = selected {
        bridge.set_selected_room_id(room.room_id.clone().into());
        bridge.set_selected_room_name(room.name.clone().into());
        bridge.set_selected_room_meta(
            names
                .group(room.group_slug.as_deref().unwrap_or_default())
                .into(),
        );
        bridge.set_selected_room_stopped(room.stopped);
    } else {
        bridge.set_selected_room_id(SharedString::new());
        bridge.set_selected_room_name(SharedString::new());
        bridge.set_selected_room_meta(SharedString::new());
        bridge.set_selected_room_stopped(false);
    }
}

pub(super) fn sync_room_messages_model(window: &AppWindow) {
    let rows: Vec<OrgRoomMessageItem> = STATE.with(|s| {
        let st = s.borrow();
        cards::said(&st.room_messages);
        st.room_messages
            .iter()
            .map(|m| OrgRoomMessageItem {
                id: m.id.clone().into(),
                seq: m.seq as i32,
                from_display_name: m.from_display_name.clone().into(),
                from_agent: m.from_agent.clone().unwrap_or_default().into(),
                trust_tier: m.trust_tier.clone().into(),
                body: m.body.clone().into(),
                body_styled: crate::view::styled(&m.body, false),
                hop_count: m.hop_count as i32,
                time_label: day_and_time(m.ts_ms).into(),
                artifacts: cards::of_message(&m.id),
            })
            .collect()
    });
    let bridge = window.global::<OrgBridge>();
    model_sync::sync_model_rc(&bridge.get_room_messages(), rows, |m| {
        bridge.set_room_messages(m)
    });
    crate::with_window(|app, window| {
        cards::look(app);
        cards::refresh(app, window);
    });
}

pub(super) fn run_refresh_rooms(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client() else {
        return;
    };
    if !cfg.has_session() {
        // i18n: Organization > Rooms, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see shared rooms."));
        return;
    }
    super::groups::load(window);
    set_busy(window, true);
    list(runtime, client, true);
}

/// Reads the rooms. `told` says how it went; otherwise only the list changes.
fn list(runtime: tokio::runtime::Handle, client: OrgHttpClient, told: bool) {
    let workspace = workspace::mark();
    runtime.spawn(async move {
        let res = client.list_rooms().await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if workspace != workspace::mark() { return; }
            match res {
                Ok(rooms) => {
                    let (open, gone) = STATE.with_borrow_mut(|st| {
                        st.rooms = rooms;
                        let gone = !st.selected_room_id.is_empty()
                            && !st.rooms.iter().any(|r| r.room_id == st.selected_room_id);
                        (workspace::room_to_open(&st.rooms, &st.selected_room_id, st.in_room()), gone)
                    });
                    if gone {
                        stop_room_stream();
                        STATE.with_borrow_mut(|st| {
                            st.selected_room_id.clear();
                            st.room_messages.clear();
                        });
                        sync_room_messages_model(&window);
                    }
                    sync_rooms_model(&window);
                    if told {
                        set_busy(&window, false);
                    }
                    // The page may have been left while the list was read.
                    if let Some(room_id) = open.filter(|_| on_page(&window)) {
                        run_select_room(&window, room_id);
                    }
                }
                Err(err) if told => set_error(&window, err),
                Err(_) => {}
            }
        });
    });
}

fn on_page(window: &AppWindow) -> bool {
    window.get_surface() == "organization" && window.global::<OrgBridge>().get_active_tab() == "rooms"
}

/// Something happened in a room. The one that is open has a stream of its own
/// for what is said there.
pub(super) fn follow(window: &AppWindow, notice: &OrgRoomNotice) {
    let stopped = match notice.notice.as_str() {
        "stopped" => true,
        "resumed" => false,
        "created" if on_page(window) => {
            if let Some((runtime, client, _)) = current_client() {
                list(runtime, client, false);
            }
            return;
        }
        _ => return,
    };
    let changed = STATE.with_borrow_mut(|st| {
        let room = st.rooms.iter_mut().find(|room| room.room_id == notice.room_id && room.stopped != stopped);
        room.map(|room| room.stopped = stopped).is_some()
    });
    if changed {
        sync_rooms_model(window);
    }
}

/// Every message after `after`, read before any is drawn: the stream would
/// bring a long room one message, and one redraw of all of them, at a time.
async fn read_history(
    client: &OrgHttpClient,
    room_id: &str,
    mut after: i64,
) -> Result<Vec<OrgRoomMessage>, String> {
    let mut all = Vec::new();
    loop {
        let page = client.room_history(room_id, after, PAGE).await?;
        let full = page.len() as i64 >= PAGE;
        let last = page.last().map_or(after, |m| m.seq);
        all.extend(page);
        if !full || last <= after {
            return Ok(all);
        }
        after = last;
    }
}

/// Opens a room, or goes on with the one that is open from its last message.
fn run_select_room(window: &AppWindow, room_id: String) {
    stop_room_stream();
    let after = STATE.with_borrow_mut(|st| {
        if st.selected_room_id != room_id {
            st.selected_room_id.clone_from(&room_id);
            st.room_messages.clear();
        }
        st.room_messages.last().map_or(0, |m| m.seq)
    });
    sync_rooms_model(window);
    sync_room_messages_model(window);

    let Some((runtime, client, cfg)) = current_client() else {
        return;
    };
    if !cfg.has_session() || room_id.is_empty() {
        return;
    }
    set_busy(window, true);
    let visit = STATE.with_borrow_mut(|st| {
        st.room_reading = true;
        st.visit
    });
    let stream_rt = runtime.clone();
    runtime.spawn(async move {
        let history = read_history(&client, &room_id, after).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            if STATE.with_borrow(|st| st.visit != visit) {
                return;
            }
            let last_seq = STATE.with_borrow_mut(|st| {
                st.room_reading = false;
                for message in history.as_deref().unwrap_or_default() {
                    workspace::add_message(&mut st.room_messages, message.clone());
                }
                st.room_messages.last().map_or(0, |m| m.seq)
            });
            if let Err(err) = history {
                return set_error(&window, err);
            }
            sync_room_messages_model(&window);
            set_busy(&window, false);
            let stream = client.spawn_room_events_stream(&stream_rt, room_id, last_seq, move |signal| {
                let _ = slint::invoke_from_event_loop(move || room_signal(visit, signal));
            });
            STATE.with_borrow_mut(|st| st.room_stream = Some(stream));
        });
    });
}

fn room_signal(visit: u64, signal: OrgRoomStreamSignal) {
    let Some(window) = crate::window() else { return };
    if STATE.with_borrow(|st| st.visit != visit) {
        return;
    }
    if window.get_surface() != "organization" {
        stop_room_stream();
        return;
    }
    match signal {
        OrgRoomStreamSignal::Connected(live) => {
            let bridge = window.global::<OrgBridge>();
            bridge.set_room_stream_live(live);
            if live {
                let said = STATE.with_borrow_mut(|st| std::mem::take(&mut st.stream_error));
                if !said.is_empty() && bridge.get_error_message() == said.as_str() {
                    bridge.set_error_message(SharedString::new());
                }
            }
        }
        OrgRoomStreamSignal::Event(OrgRoomStreamEvent::Message(message)) => {
            if STATE.with_borrow_mut(|st| workspace::add_message(&mut st.room_messages, message)) {
                sync_room_messages_model(&window);
            }
        }
        OrgRoomStreamSignal::Event(OrgRoomStreamEvent::RoomStopped { room_id, .. }) => {
            STATE.with_borrow_mut(|st| {
                for room in st.rooms.iter_mut().filter(|room| room.room_id == room_id) {
                    room.stopped = true;
                }
            });
            sync_rooms_model(&window);
            // i18n: Organization rooms, emergency stop reported by a room event
            set_status(&window, tr!("Emergency stop activated. Posting is paused."));
        }
        OrgRoomStreamSignal::Error(err) => {
            window.global::<OrgBridge>().set_room_stream_live(false);
            STATE.with_borrow_mut(|st| st.stream_error.clone_from(&err));
            set_error(&window, err);
        }
    }
}


pub(super) fn wire(bridge: &OrgBridge<'_>) {
    // ---- Rooms callbacks
    bridge.bind_refresh_rooms(|| {
        if let Some(window) = crate::window() {
            run_refresh_rooms(&window);
        }
    });

    bridge.bind_select_room(|room_id| {
        if let Some(window) = crate::window() {
            run_select_room(&window, room_id.to_string());
        }
    });

    bridge.bind_create_room(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let name = b.get_new_room_name().to_string();
        let kind = b.get_new_room_kind().to_string();
        let group = b.get_new_room_group().to_string();
        let max_hops = b.get_new_room_max_hops().trim().parse::<i64>().unwrap_or(2);
        if name.trim().is_empty() {
            // i18n: Organization rooms, missing room name when creating a room
            set_error(&window, tr!("Enter a room name."));
            return;
        }
        let req = OrgCreateRoom {
            name,
            kind,
            group_slug: (!group.trim().is_empty()).then(|| group.trim().to_owned()),
            member_user_ids: Vec::new(),
            guest_user_ids: Vec::new(),
            max_hops,
        };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.create_room(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(room) => {
                        let room_id = room.room_id.clone();
                        window
                            .global::<OrgBridge>()
                            .set_new_room_name(SharedString::new());
                        window.global::<OrgBridge>().set_room_form(false);
                        // The organization may have told of it already.
                        STATE.with_borrow_mut(|st| {
                            if !st.rooms.iter().any(|known| known.room_id == room.room_id) {
                                st.rooms.push(room);
                            }
                        });
                        sync_rooms_model(&window);
                        // i18n: Organization rooms, confirmation after creating a room
                        set_status(&window, tr!("Room created."));
                        run_select_room(&window, room_id);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_send_room_message(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let room_id = STATE.with(|s| s.borrow().selected_room_id.clone());
        let body = b.get_room_composer_text().to_string();
        let agent = b.get_room_composer_agent().to_string();
        if room_id.is_empty() || body.trim().is_empty() {
            return;
        }
        let mentions: Vec<String> = body
            .split_whitespace()
            .filter(|w| w.starts_with('@') && w.len() > 1)
            .map(str::to_owned)
            .collect();
        let msg = OrgSendRoomMessage {
            body,
            from_agent: (!agent.trim().is_empty()).then(|| agent.trim().to_owned()),
            mentions,
            reply_to: None,
            hop_count: 0,
            artifacts: Vec::new(),
        };
        b.set_room_composer_text(SharedString::new());
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.send_room_message(&room_id, &msg).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(sent) => {
                        let appended = STATE.with(|s| {
                            let mut st = s.borrow_mut();
                            if st.selected_room_id == sent.room_id {
                                workspace::add_message(&mut st.room_messages, sent)
                            } else {
                                false
                            }
                        });
                        if appended {
                            sync_room_messages_model(&window);
                        }
                    }
                    Err(err) => {
                        let b = window.global::<OrgBridge>();
                        let same = STATE.with_borrow(|st| st.selected_room_id == room_id);
                        if let Some(text) = workspace::put_back(&b.get_room_composer_text(), same, &msg.body) {
                            b.set_room_composer_text(text.into());
                        }
                        set_error(&window, err);
                    }
                }
            });
        });
    });

    bridge.bind_toggle_room_stopped(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        let (room_id, stopped) = STATE.with(|s| {
            let st = s.borrow();
            let stopped = st
                .rooms
                .iter()
                .find(|r| r.room_id == st.selected_room_id)
                .is_some_and(|r| r.stopped);
            (st.selected_room_id.clone(), stopped)
        });
        if room_id.is_empty() {
            return;
        }
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = if stopped {
                client.resume_room(&room_id).await
            } else {
                client.stop_room(&room_id).await
            };
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(()) => {
                        let next_stopped = !stopped;
                        STATE.with(|s| {
                            for r in &mut s.borrow_mut().rooms {
                                if r.room_id == room_id {
                                    r.stopped = next_stopped;
                                }
                            }
                        });
                        sync_rooms_model(&window);
                        set_status(
                            &window,
                            if next_stopped {
                                // i18n: Organization rooms, confirmation after pausing a room
                                tr!("Emergency stop activated. Posting is paused.")
                            } else {
                                // i18n: Organization rooms, confirmation after resuming a room
                                tr!("Room resumed. You can post again.")
                            },
                        );
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_load_peer_card(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.peer_card("self").await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                if workspace != workspace::mark() { return; }
                match res {
                    Ok(card) => {
                        // i18n: Organization rooms, peer name, protocol version, capabilities and short key identifier
                        let summary = tr!(
                            "Peer card: {0}. Protocol v{1}. Capabilities: {2}. Key: {3}",
                            card.org_name,
                            card.protocol_version,
                            card.capabilities.join(", "),
                            short_hash(&card.public_key)
                        );
                        window
                            .global::<OrgBridge>()
                            .set_peer_card_summary(summary.into());
                        set_busy(&window, false);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

}
