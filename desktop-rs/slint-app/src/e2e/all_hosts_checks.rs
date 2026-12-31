//! `--check all-hosts`: "Chats from all paired Hosts" (Maxteabag/clarp#651)
//! against two fake Hosts. The desktop stays connected to the first; with
//! the setting on it also reads the second (`--peer`, server id
//! `fake-host-2`, "Peer Host") with its own token, and the chat list holds
//! both Hosts' agents, newest first, ties to the primary, each row naming
//! its Host. A row that moved to the primary (by server id) is left out, one
//! that moved to a Host never paired stays. Opening a peer's chat reads it
//! from the peer; sending, stopping, live updates and a decision go to the
//! peer and never to the primary. A peer that offers `roster_fields` mutes
//! its Nova by event alone: the merged row changes, the peer's agent list
//! is not read (issue 841). A peer that cannot be reached keeps its
//! rows with a quiet "Peer Host isn't answering · since …" row, and turning the setting
//! off leaves only the primary's chats.

use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use std::time::Duration;

use serde_json::{Value, json};
use slint::Model;
use slint::platform::Key;

use super::{Stage, app_now, check, posts, run_stages, shot, view};
use crate::headless;

pub(super) const NOVA: &str = "@fake-host-2/nova";
const PRIMARY_FIRST: &str = "/media/all-hosts-primary-first";
const PEER_FIRST: &str = "/media/all-hosts-peer-first";

pub(super) fn peer_url() -> String {
    std::env::var("CLARP_TEST_PEER_URL").unwrap_or_default()
}

/// The peer fake Host's requests (`CLARP_TEST_PEER_LOG`) for `method` and `path`.
pub(super) fn peer_requests(method: &str, path: &str) -> Vec<Value> {
    let Some(log) = std::env::var_os("CLARP_TEST_PEER_LOG") else { return Vec::new() };
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| entry["method"] == method && entry["path"] == path)
        .collect()
}

/// A test control posted to the peer fake Host.
pub(super) fn peer_control(path: &str, body: &Value) -> Result<(), String> {
    use std::io::{Read, Write};
    let base = peer_url();
    let host = base.strip_prefix("http://").ok_or_else(|| format!("not a loopback Host: {base}"))?.trim_end_matches('/').to_owned();
    let body = body.to_string();
    let mut stream = std::net::TcpStream::connect(&host).map_err(|e| e.to_string())?;
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply).map_err(|e| e.to_string())?;
    if reply.starts_with("HTTP/1.1 200") { Ok(()) } else { Err(reply.lines().next().unwrap_or_default().to_owned()) }
}

fn sessions(app: &crate::App) -> Vec<String> {
    app.engine.borrow().roster().agents().iter().map(|a| a.session.clone()).collect()
}

/// The explorer's rows as drawn: (session, Host badge).
fn drawn(window: &crate::AppWindow) -> Vec<(String, String)> {
    window.get_chats().iter().map(|c| (c.session.to_string(), c.host.to_string())).collect()
}

/// A drawn row's "Moved to …" line.
fn moved_of(window: &crate::AppWindow, session: &str) -> String {
    window.get_chats().iter().find(|c| c.session == session).map(|c| c.moved.to_string()).unwrap_or_default()
}

fn texts(app: &crate::App, session: &str) -> Vec<String> {
    app.engine.borrow().conversation(session).map(|c| c.rows().iter().map(|r| r.text.clone()).collect()).unwrap_or_default()
}

fn images(window: &crate::AppWindow, id: &str) -> Vec<crate::MessageImage> {
    super::rows(window).into_iter().find(|row| row.id == id)
        .map(|row| row.blocks.iter().flat_map(|block| block.images.iter().collect::<Vec<_>>()).collect())
        .unwrap_or_default()
}

/// The two fixture Hosts serve different solid colours under the same
/// paths. Check the displayed pixels as well as the requested tile size.
fn host_pixels(image: &crate::MessageImage, expected: (u32, u32), rgba: [u8; 4]) -> bool {
    let size = image.image.size();
    (size.width, size.height) == expected && image.image.to_rgba8().is_some_and(|pixels| {
        let (samples, remainder) = pixels.as_bytes().as_chunks::<4>();
        !samples.is_empty() && remainder.is_empty() && samples.iter().all(|&pixel| pixel == rgba)
    })
}

// The merged roster can show the same action on either Host. An agent
// from the second one must never seed the primary's Start dialog.
fn peer_relaunch(out: String) -> Stage {
    use slint::ComponentHandle;

    let mut opened = None;
    (
        "Relaunch from a peer profile",
        Box::new(move |app, w, t| {
            let lookups = || {
                [
                    ("GET", "/dirs"),
                    ("GET", "/favorite-paths"),
                    ("POST", "/agents"),
                ]
                .map(|(method, path)| {
                    (
                        super::requests(method, path).len(),
                        peer_requests(method, path).len(),
                    )
                })
            };
            if let Some((when, counts)) = opened {
                if t - when < Duration::from_millis(400) {
                    return false;
                }
                let notice = clarp_core::tr!("Switch to this agent’s computer to relaunch it.");
                check(
                    w.get_overlay().is_empty()
                        && app.engine.borrow().selected_session() == NOVA
                        && w.get_error() == notice.as_str(),
                    "the peer chat shows how to relaunch on its own Host",
                );
                check(
                    lookups() == counts,
                    "neither Host gets a folder lookup or a launch",
                );
                shot(&out, "all-hosts-relaunch");
                headless::press(Key::Escape);
                return true;
            }
            if !texts(app, NOVA)
                .iter()
                .any(|t| t == "Nova here, on the peer Host")
            {
                return false;
            }
            crate::profile_view::open(&app_now(), w, NOVA);
            check(
                w.get_overlay() == "profile" && crate::profile_view::session() == NOVA,
                "the peer profile is open",
            );
            opened = Some((t, lookups()));
            w.global::<crate::ProfileBridge>().invoke_relaunch();
            false
        }),
    )
}

pub fn all_hosts_check(out: String) {
    let peer_action = peer_relaunch(out.clone());
    let (out_open, out_gone, out_gallery, out_back) = (out.clone(), out.clone(), out.clone(), out.clone());
    let peer_back = std::rc::Rc::new(std::cell::Cell::new(false));
    let primary_posts_before = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let posts_before = primary_posts_before.clone();
    let peer_snapshots = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let peer_snapshots2 = peer_snapshots.clone();
    let stages: Vec<Stage> = vec![
        ("ready", Box::new(|app, window, _| {
            let loaded = app.engine.borrow().conversation("rachel").is_some_and(|c| !c.rows().is_empty());
            if !loaded || peer_url().is_empty() {
                return false;
            }
            check(!app.engine.borrow().all_hosts(), "the setting is off by default");
            check(sessions(app) == ["rachel", "mike"], &format!("off, the list is the primary's alone: {:?}", sessions(app)));
            check(drawn(window).iter().all(|(_, host)| host.is_empty()), "paired with one Host, no row names its Host");
            // The peer patches its rows from its events (issue 841).
            check(peer_control("/__control/roster-rows", &json!({"fields": true, "row": true})).is_ok(), "the peer offers roster_fields and agent_row");
            check(app.engine.borrow().host_badges_setting(), "\"Show the Host on each chat\" is on by default");
            let primary = app.engine.borrow().base_url().to_owned();
            app.engine
                .borrow_mut()
                .settings_mut()
                .set(clarp_core::hosts::KEY, json!([{"url": primary, "name": "Fake Host"}, {"url": peer_url(), "name": "Peer Host"}]));
            // Settings → "Chats from all paired Hosts", as Enter on its row does.
            check(crate::look::step_setting(&app_now(), window, "all-hosts", 1), "the setting is on the settings page");
            check(app.engine.borrow().all_hosts(), "and is on now");
            check(
                app.engine.borrow().settings().boolean(clarp_core::all_hosts::SETTING, false),
                &format!("kept on this device under {}", clarp_core::all_hosts::SETTING),
            );
            true
        })),
        ("merged", Box::new(move |app, window, _| {
            if !sessions(app).iter().any(|s| s == NOVA) || drawn(window).len() < 5 {
                return false;
            }
            let order = sessions(app);
            check(
                order == ["@fake-host-2/wanderer", "rachel", NOVA, "mike", "@fake-host-2/tia"],
                &format!("both Hosts' chats, newest first, a tie to the primary: {order:?}"),
            );
            check(!order.iter().any(|s| s == "@fake-host-2/rachel"), "the peer's Rachel moved to the primary (by server id): left out");
            let rows = drawn(window);
            let host_of = |session: &str| rows.iter().find(|(s, _)| s == session).map(|(_, h)| h.clone()).unwrap_or_default();
            check(host_of("rachel") == "Fake Host", &format!("a primary row's badge names its Host: {:?}", host_of("rachel")));
            check(host_of(NOVA) == "Peer Host", &format!("a peer row's badge names its Host: {:?}", host_of(NOVA)));
            check(
                host_of("@fake-host-2/wanderer") == "Gone Host",
                &format!("a row moved to a Host not listed badges where it lives: {:?}", host_of("@fake-host-2/wanderer")),
            );
            let moved = moved_of(window, "@fake-host-2/wanderer");
            check(moved == "Moved to Gone Host", &format!("and says so on its own line: {moved:?}"));
            check(moved_of(window, NOVA).is_empty(), "a chat that did not move has no such line");
            let saved = clarp_core::hosts::list(app.engine.borrow().settings());
            check(
                saved.iter().any(|h| h.url == peer_url() && h.server_id == "fake-host-2"),
                &format!("the peer's server id is saved with it: {saved:?}"),
            );
            check(peer_requests("GET", "/agents/snapshot").iter().all(|r| r["authorization"] == "Bearer cld_probe_paired_device"), "the peer is read with its own token");
            check(posts("/select").iter().all(|p| !p["body"]["session"].as_str().unwrap_or("").starts_with('@')), "the primary is never asked about a peer's chat");
            shot(&out, "all-hosts-01-merged");
            peer_snapshots.set(peer_requests("GET", "/agents/snapshot").len());
            check(peer_control("/__control/roster-event", &json!({"session": "nova", "kind": "mute-changed", "set": {"muted": true}})).is_ok(), "the peer mutes Nova");
            posts_before.set(posts("/send").len());
            app.engine.borrow_mut().select(&Session::new(NOVA));
            crate::pump_now(&app_now());
            true
        })),
        ("peer row", Box::new(move |app, _, _| {
            if !app.engine.borrow().roster().find(NOVA).is_some_and(|a| a.muted) {
                return false;
            }
            let read = peer_requests("GET", "/agents/snapshot").len() - peer_snapshots2.get();
            check(read == 0, &format!("the peer's Nova is muted in the merged list from its event alone: {read} snapshot reads"));
            true
        })),
        peer_action,
        ("open", Box::new(move |app, _, _| {
            if !texts(app, NOVA).iter().any(|t| t == "Nova here, on the peer Host") {
                return false;
            }
            check(app.engine.borrow().selected_session() == NOVA, "the peer's chat is open");
            check(peer_requests("POST", "/select").iter().any(|p| p["body"]["session"] == "nova"), "the peer is told which chat is open, by its own session");
            check(peer_requests("GET", "/log").iter().any(|p| p["query"]["session"] == "nova" || p["url"].as_str().unwrap_or("").contains("session=nova")), "and its log is read from the peer");
            check(view().name == "Nova", &format!("the header names the chat: {:?}", view().name));
            check(view().host == "Peer Host", &format!("and its status line starts with the Host: {:?}", view().host));
            shot(&out_open, "all-hosts-02-peer-chat");
            app_now().focus_composer();
            headless::type_text("hello peer");
            headless::press(Key::Return);
            true
        })),
        ("send", Box::new(move |app, _, _| {
            if !texts(app, NOVA).iter().any(|t| t == "Echo: hello peer") {
                return false;
            }
            let sent = peer_requests("POST", "/send");
            check(sent.iter().any(|p| p["body"]["session"] == "nova" && p["body"]["text"] == "hello peer"), &format!("the send went to the peer, as nova: {sent:?}"));
            check(posts("/send").len() == primary_posts_before.get(), "and not to the primary");
            // Drafts are kept per Host: the peer's Nova and a primary chat of
            // the same name never share one.
            let mut engine = app.engine.borrow_mut();
            engine.set_draft(&ChatKey::Agent(Session::new(NOVA)), "peer draft");
            check(engine.draft(&ChatKey::Agent(Session::new(NOVA))) == "peer draft" && engine.draft(&ChatKey::Agent(Session::new("nova"))).is_empty(), "a peer chat's draft is its own");
            engine.set_draft(&ChatKey::Agent(Session::new(NOVA)), "");
            engine.stop_session(&Session::new(NOVA));
            true
        })),
        ("stop", Box::new(|_, _, _| {
            let stops = peer_requests("POST", "/stop");
            if stops.is_empty() {
                return false;
            }
            check(stops.iter().any(|p| p["body"]["session"] == "nova"), "Stop goes to the peer, as nova");
            check(posts("/stop").is_empty(), "and never to the primary");
            let pushed = peer_control("/__control/upsert", &json!({"session": "nova", "turns": [{"id": "n9", "role": "assistant", "text": "Pushed from the peer"}]}));
            check(pushed.is_ok(), &format!("the peer pushes a new reply: {pushed:?}"));
            true
        })),
        ("live", Box::new(|app, _, _| {
            if !texts(app, NOVA).iter().any(|t| t == "Pushed from the peer") {
                return false;
            }
            check(true, "the peer's events update its chat live");
            let items = json!({"items": [{"id": "pd1", "decision_id": "pd1", "session": "nova", "kind": "decision", "title": "Peer decision",
                "question": "Ship it?", "agent_name": "Nova", "revision": 1}]});
            let set = peer_control("/__control/attention", &items);
            check(set.is_ok(), &format!("the peer has a decision: {set:?}"));
            app.engine.borrow_mut().load_updates();
            true
        })),
        ("attention", Box::new(|app, _, _| {
            let item = app.engine.borrow().attention_items().iter().find(|i| i["decision_id"] == "pd1").cloned();
            let Some(item) = item else { return false };
            check(item["host"] == "Peer Host", &format!("the peer's decision names its Host: {item}"));
            check(item["session"] == NOVA, "and its chat by server id and session");
            app.engine.borrow_mut().select(&Session::new("rachel"));
            crate::pump_now(&app_now());
            let queue = app.engine.borrow().attention_queue();
            check(queue.iter().any(|s| s == NOVA), &format!("Ctrl+J visits the peer's chat: {queue:?}"));
            app.engine.borrow_mut().resolve_decision("pd1", "yes", 1);
            true
        })),
        ("resolved", Box::new(|_, _, _| {
            let resolved = peer_requests("POST", "/decisions/pd1/resolve");
            if resolved.is_empty() {
                return false;
            }
            check(posts("/decisions/pd1/resolve").is_empty(), "the decision is answered on the peer, not the primary");
            let note = json!({"session": "rachel", "turns": [{"id": "primary-warms-image", "role": "assistant",
                "kind": "note", "origin": "note", "text": "![Primary photo](clarp-media://asset/all-hosts-primary-first)"}]});
            check(super::control("/__control/upsert", &note).is_ok(), "the displayed primary chat publishes the first image");
            true
        })),
        ("primary image", Box::new(|app, window, _| {
            let loaded = images(window, "primary-warms-image");
            if !loaded.first().is_some_and(|image| image.loaded) {
                return false;
            }
            check(host_pixels(&loaded[0], (280, 240), [200, 80, 40, 255]), "the primary chat receives the primary's pixels");
            check(peer_requests("GET", PRIMARY_FIRST).is_empty(), "the peer is not asked for the primary's image");
            let primary = app.engine.borrow().base_url().to_owned();
            let body = format!("```clarp-gallery\n![Peer photo](clarp-media://asset/all-hosts-primary-first)\n![Peer absolute]({}{PEER_FIRST})\n```\n\n![Foreign]({primary}/media/all-hosts-cross-origin)", peer_url());
            let note = json!({"session": "nova", "turns": [{"id": "peer-warms-image", "role": "assistant",
                "kind": "note", "origin": "note", "text": body}]});
            check(peer_control("/__control/upsert", &note).is_ok(), "the peer publishes its own image under the same path");
            app.engine.borrow_mut().select(&Session::new(NOVA));
            crate::pump_now(&app_now());
            true
        })),
        ("peer images", Box::new(move |app, window, _| {
            let loaded = images(window, "peer-warms-image");
            if loaded.len() < 3 || !loaded.iter().take(2).all(|image| image.loaded) {
                return false;
            }
            // The 420 px source is decoded at the gallery's 400 px cap.
            check(loaded.len() == 3 && loaded[..2].iter().all(|image| host_pixels(image, (400, 229), [40, 120, 200, 255])),
                &format!("the peer's native and same-origin tiles have its own pixels at the gallery cap: {:?}",
                    loaded[..2].iter().map(|i| (i.image.size().width, i.image.size().height)).collect::<Vec<_>>()));
            let blocks = super::rows(window).into_iter().find(|row| row.id == "peer-warms-image").map(|row| row.blocks);
            let gallery = blocks.as_ref().into_iter().flat_map(|blocks| blocks.iter())
                .filter(|block| block.gallery && block.kind == "images").collect::<Vec<_>>();
            check(gallery.len() == 1 && gallery[0].images.row_count() == 2, "the canonical gallery has exactly two image tiles");
            shot(&out_gallery, "all-hosts-04-peer-gallery");
            check(loaded[2].foreign && !loaded[2].loaded, "a different Host's absolute media URL stays foreign to this chat");
            check(super::requests("GET", PEER_FIRST).is_empty(), "the primary is not asked for the peer's image");
            let note = json!({"session": "rachel", "turns": [{"id": "primary-reads-peer-path", "role": "assistant",
                "kind": "note", "origin": "note", "text": "![Another primary photo](clarp-media://asset/all-hosts-peer-first)"}]});
            check(super::control("/__control/upsert", &note).is_ok(), "the primary publishes a path already seen on the peer");
            app.engine.borrow_mut().select(&Session::new("rachel"));
            crate::pump_now(&app_now());
            true
        })),
        ("primary after peer", Box::new(|_, window, _| {
            let loaded = images(window, "primary-reads-peer-path");
            if !loaded.first().is_some_and(|image| image.loaded) {
                return false;
            }
            check(host_pixels(&loaded[0], (280, 240), [200, 80, 40, 255]), "the peer's cached image cannot satisfy the primary's request");
            for path in [PRIMARY_FIRST, PEER_FIRST] {
                let primary = super::requests("GET", path);
                let peer = peer_requests("GET", path);
                check(primary.len() == 1 && primary[0]["authorization"] == "Bearer probe-token"
                    && peer.len() == 1 && peer[0]["authorization"] == "Bearer cld_probe_paired_device",
                    &format!("{path} was fetched once per Host with its own token"));
            }
            let foreign = "/media/all-hosts-cross-origin";
            check(super::requests("GET", foreign).is_empty() && peer_requests("GET", foreign).is_empty(),
                "neither Host is asked for the foreign reference");
            let down = peer_control("/__control/outage", &json!({"seconds": 600}));
            check(down.is_ok(), &format!("the peer goes away: {down:?}"));
            true
        })),
        ("unreachable", Box::new(move |app, window, elapsed| {
            use slint::{ComponentHandle, Model};
            let rows = window.global::<crate::HostDownBridge>().get_rows();
            let row = rows.iter().find(|row| row.host == "Peer Host" && !row.when.is_empty());
            if row.is_none() || elapsed < Duration::from_millis(300) {
                return false;
            }
            check(rows.row_count() == 1, &format!("one row, for the peer alone: {:?}", rows.iter().map(|r| r.host.to_string()).collect::<Vec<_>>()));
            check(!window.get_roster_note().contains("unreachable"), "the row replaces the bare note");
            let engine = app.engine.borrow();
            let panel = engine.host_down_for_session(NOVA);
            check(panel.as_ref().is_some_and(|p| p.label == "Peer Host" && !p.back_online), &format!("the peer's chat has its panel: {panel:?}"));
            check(engine.host_down_for_session("rachel").is_none(), "the primary's chats have none");
            check(!engine.host_answers_for_session(NOVA), "the peer's chat is read-only");
            check(engine.host_answers_for_session("rachel"), "the primary's chats still send");
            let diagnostics = engine.host_diagnostics(&peer_url(), "desktop-linux", "0", "check");
            check(diagnostics.starts_with("Pod diagnostics\n") && !diagnostics.contains("127.0.0.1") && !diagnostics.contains("Peer Host"),
                &format!("the diagnostics name nothing private: {diagnostics}"));
            let nova = engine.roster().find(NOVA).cloned();
            check(nova.as_ref().is_some_and(|a| a.latest_state == "offline"), &format!("the peer's rows stay, offline: {:?}", nova.map(|a| a.latest_state)));
            check(engine.connection_state() == "live", &format!("the primary is not slowed: {}", engine.connection_state()));
            check(engine.roster().find("rachel").is_some_and(|a| a.latest_state != "offline"), "and its rows are as they were");
            drop(engine);
            shot(&out_gone, "all-hosts-03-unreachable");
            // "Show the computer on each chat" off: no row and no header names
            // a Host, also with several Hosts listed; the moved line stays.
            check(crate::look::step_setting(&app_now(), window, "host-badges", 1), "the badge setting is on the settings page");
            true
        })),
        ("back online", Box::new(move |app, _window, _| {
            // The peer answers again; Try again asks it at once, and its
            // panel says Back online before it goes.
            if !peer_back.replace(true) {
                check(peer_control("/__control/outage", &json!({"seconds": 0})).is_ok(), "the peer comes back");
                app.engine.borrow_mut().host_try_again(&peer_url());
                return false;
            }
            let back = app.engine.borrow().host_down_for_session(NOVA);
            if !back.as_ref().is_some_and(|view| view.back_online && view.status == clarp_engine::host_down::HostDownStatus::BackOnline) {
                return false;
            }
            check(app.engine.borrow().host_answers_for_session(NOVA), "the peer's chat sends again");
            shot(&out_back, "all-hosts-04-back-online");
            true
        })),
        ("badges off", Box::new(|app, window, _| {
            if drawn(window).iter().any(|(_, host)| !host.is_empty()) {
                return false;
            }
            check(!app.engine.borrow().host_badges(), "badges are off");
            check(view().host.is_empty(), &format!("the header names no Host: {:?}", view().host));
            check(moved_of(window, "@fake-host-2/wanderer") == "Moved to Gone Host", "a moved row still says where it lives");
            check(crate::look::step_setting(&app_now(), window, "host-badges", 1), "badges on again");
            check(crate::look::step_setting(&app_now(), window, "all-hosts", 1), "the all-Hosts setting turns off");
            true
        })),
        ("off", Box::new(|app, window, _| {
            if sessions(app).iter().any(|s| s.starts_with('@')) {
                return false;
            }
            check(sessions(app) == ["rachel", "mike"], &format!("off, only the primary's chats: {:?}", sessions(app)));
            let rows = drawn(window);
            check(
                rows.iter().all(|(_, host)| host == "Fake Host"),
                &format!("still paired with two Hosts, each row names its own: {rows:?}"),
            );
            check(view().host == "Fake Host", &format!("and so does the header: {:?}", view().host));
            check(!window.get_roster_note().contains("unreachable"), "and the quiet line is gone");
            // The one-time default (as on iOS): with two Hosts saved, a launch
            // that has not decided yet switches the option on, once.
            let mut engine = app.engine.borrow_mut();
            engine.settings_mut().remove(clarp_core::all_hosts::DEFAULTED_SETTING);
            engine.default_all_hosts_once();
            check(engine.all_hosts(), "the first launch with two Hosts saved switches all Hosts on");
            check(engine.settings().boolean(clarp_core::all_hosts::DEFAULTED_SETTING, false), "and remembers it decided");
            engine.set_all_hosts(false);
            engine.default_all_hosts_once();
            check(!engine.all_hosts(), "a later launch leaves it off when it was turned off");
            true
        })),
    ];
    run_stages(stages);
}

/// A real shortcut must carry the qualified Host, even when both lists
/// contain a chat with exactly the same session and display name.
pub fn unread_peers(out: String) {
    const MIKE: &str = "@fake-host-2/mike";
    fn open_mike(host: &'static str) -> Stage {
        let mut typed = false;
        (
            host,
            Box::new(move |_, window, elapsed| {
                if !window.get_switcher_open() || elapsed < Duration::from_millis(200) {
                    return false;
                }
                if !typed {
                    headless::type_text("mike");
                    typed = true;
                    return false;
                }
                if window.get_switcher_query() != "mike" {
                    return false;
                }
                let copies: Vec<_> = window
                    .get_switcher_rows()
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.kind == "agent" && row.label == "Mike")
                    .collect();
                if copies.len() != 2 {
                    return false;
                }
                let Some((index, _)) = copies.iter().find(|(_, row)| row.detail.contains(host))
                else {
                    check(false, &format!("the switcher names {host}"));
                    return true;
                };
                match (window.get_switcher_current() as usize).cmp(index) {
                    std::cmp::Ordering::Less => headless::press(Key::DownArrow),
                    std::cmp::Ordering::Greater => headless::press(Key::UpArrow),
                    std::cmp::Ordering::Equal => {
                        check(true, &format!("Ctrl+Shift+F distinguishes Mike on {host}"));
                        headless::press(Key::Return);
                        return true;
                    }
                }
                false
            }),
        )
    }
    fn pending(owner: &str, label: &str) {
        check(
            peer_control(
                "/__control/attention",
                &json!({"items":[{
                    "id":label, "decision_id":label, "session":"mike","agent_id":owner,
                    "kind":"decision","title":"Review","revision":1
                }]}),
            )
            .is_ok(),
            "load the peer's question",
        );
    }
    let stages: Vec<Stage> = vec![
        (
            "two paired Hosts",
            Box::new(|app, window, _| {
                if peer_url().is_empty()
                    || app.engine.borrow().selected_session() != "rachel"
                    || !app.engine.borrow().connected()
                {
                    return false;
                }
                check(
                    super::control("/__control/attention", &json!({"items":[]})).is_ok(),
                    "clear unrelated primary questions",
                );
                check(
                    peer_control("/__control/roster-rows", &json!({"active_only":true})).is_ok(),
                    "the peer keeps archived chats out of active snapshots",
                );
                check(
                    peer_control(
                        "/__control/add-agent",
                        &json!({"session":"mike","persona":"Mike"}),
                    )
                    .is_ok(),
                    "the peer also has a Mike",
                );
                // The primary's id must not be interpreted as the peer's.
                pending("a2", "old-peer-card");
                let primary = app.engine.borrow().base_url().to_owned();
                app.engine.borrow_mut().settings_mut().set(clarp_core::hosts::KEY,
                json!([{"url":primary,"name":"Fake Host"},{"url":peer_url(),"name":"Peer Host"}]));
                check(
                    crate::look::step_setting(&app_now(), window, "all-hosts", 1),
                    "show both Hosts",
                );
                app.engine.borrow_mut().load_updates();
                true
            }),
        ),
        (
            "stale peer question",
            Box::new(|app, _, _| {
                let engine = app.engine.borrow();
                if engine.roster().find(MIKE).is_none()
                    || engine.attention_items().len() != 1
                    || engine.attention_items()[0]["id"] != "old-peer-card"
                {
                    return false;
                }
                check(
                    engine.pending_attention_sessions().next().is_none(),
                    "a different Host owns that id",
                );
                drop(engine);
                headless::press_with(&[Key::Control], "j");
                true
            }),
        ),
        (
            "old peer skipped",
            Box::new(|app, _, _| {
                check(
                    app.engine.borrow().selected_session() == "rachel",
                    "Ctrl+J skips the stale peer question",
                );
                headless::press_with(&[Key::Control, Key::Shift], "f");
                true
            }),
        ),
        open_mike("Peer Host"),
        (
            "local filter on the peer",
            Box::new(|app, window, _| {
                if window.get_switcher_open() || app.engine.borrow().selected_session() != MIKE {
                    return false;
                }
                crate::triage::set(app, MIKE, "hour");
                {
                    let engine = app.engine.borrow();
                    check(
                        crate::triage::is_snoozed(&engine, MIKE)
                            && !crate::triage::is_snoozed(&engine, "mike"),
                        "the same name on the primary stays awake",
                    );
                }
                app.engine.borrow_mut().select(&Session::new("rachel"));
                crate::pump_now(&app_now());
                check(
                    peer_control(
                        "/__control/agent",
                        &json!({"session":"mike","set":{
                            "agent_id":"replacement","conversation_id":"replacement-log",
                            "chat_cursor":{"latest":0,"read_through":0}
                        }}),
                    )
                    .is_ok(),
                    "replace just the peer's Mike",
                );
                pending("replacement", "replacement-card");
                true
            }),
        ),
        (
            "new peer question",
            Box::new(|app, _, _| {
                let engine = app.engine.borrow();
                if !engine
                    .roster()
                    .find(MIKE)
                    .is_some_and(|agent| agent.agent_id == "@fake-host-2/replacement")
                    || !engine
                        .attention_items()
                        .iter()
                        .any(|item| item["id"] == "replacement-card")
                {
                    return false;
                }
                check(
                    !crate::triage::is_snoozed(&engine, MIKE),
                    "the old owner's snooze stays with it",
                );
                check(
                    crate::triage::attention_queue(&engine) == [MIKE],
                    "only the peer's new chat needs attention",
                );
                drop(engine);
                headless::press_with(&[Key::Control], "j");
                true
            }),
        ),
        (
            "peer keyboard navigation",
            Box::new(move |app, _, _| {
                if app.engine.borrow().selected_session() != MIKE
                    || peer_requests("POST", "/select")
                        .iter()
                        .filter(|r| r["body"] == json!({"session":"mike","read":false}))
                        .count()
                        < 2
                {
                    return false;
                }
                check(
                    posts("/select")
                        .iter()
                        .all(|r| r["body"]["session"] != "mike"),
                    "keyboard navigation addressed the peer alone",
                );
                shot(&out, "peer-keyboard");
                headless::press_with(&[Key::Control, Key::Shift], "f");
                true
            }),
        ),
        open_mike("Fake Host"),
        (
            "primary keyboard navigation",
            Box::new(|app, window, _| {
                if window.get_switcher_open()
                    || app.engine.borrow().selected_session() != "mike"
                    || !posts("/select")
                        .iter()
                        .any(|r| r["body"] == json!({"session":"mike","read":false}))
                {
                    return false;
                }
                check(
                    posts("/chat-read").is_empty()
                        && peer_requests("POST", "/chat-read").is_empty(),
                    "switching across equal names posts no blanket read",
                );
                for (path, payload) in [
                    ("/__control/older-delay", json!({"seconds":0.6})),
                    ("/__control/rich", json!({"session":"nova","count":132})),
                    (
                        "/__control/agent",
                        json!({"session":"nova","set":{
                            "chat_cursor":{"latest":1,"read_through":0},"chat_cursor_message_id":"nova-131"
                        }}),
                    ),
                ] {
                    check(
                        peer_control(path, &payload).is_ok(),
                        &format!("peer accepts {path}"),
                    );
                }
                true
            }),
        ),
        (
            "peer reply pending",
            Box::new(|app, _, _| {
                if app.engine.borrow().latest_chat_position(NOVA) != Some(1) {
                    return false;
                }
                check(
                    app.engine
                        .borrow()
                        .roster()
                        .find(NOVA)
                        .is_some_and(|a| a.unread),
                    "the unselected peer starts unread",
                );
                crate::search_view::open_message(&app_now(), NOVA, "nova-1");
                true
            }),
        ),
        (
            "older peer result",
            Box::new(|app, _, elapsed| {
                if app.active_session() != NOVA
                    || crate::search_view::seeking_message(NOVA)
                    || app.active_report().at_end
                    || elapsed < Duration::from_millis(1300)
                {
                    return false;
                }
                check(
                    app.engine.borrow().selected_chat_unread()
                        && peer_requests("POST", "/chat-read").is_empty(),
                    "loading the peer tail on the way to a search result kept its new answer unread",
                );
                check(
                    app.engine.borrow().conversation(NOVA).is_some_and(|c| {
                        c.index_of("nova-1").is_some() && c.index_of("nova-131").is_some()
                    }),
                    "both the early search hit and newest answer are loaded",
                );
                check(
                    peer_control(
                        "/__control/chat-read-receipt",
                        &json!({
                            "order_epoch":"peer","read_through_ms":42,"read_through_seq":3,
                            "chat_cursor":{"latest":1,"read_through":1}
                        }),
                    )
                    .is_ok(),
                    "prepare the peer receipt",
                );
                app.focus_transcript();
                true
            }),
        ),
        (
            "keyboard end on peer",
            Box::new(|app, _, _| {
                if !app.active_report().transcript_focused {
                    return false;
                }
                headless::press(Key::End);
                true
            }),
        ),
        (
            "only the peer was read",
            Box::new(|app, _, _| {
                let receipts = peer_requests("POST", "/chat-read");
                if receipts.is_empty() || app.engine.borrow().selected_chat_unread() {
                    return false;
                }
                check(
                    receipts.len() == 1
                        && receipts[0]["body"]
                            == json!({"session":"nova","agent_id":"p-nova","if_latest":1})
                        && posts("/chat-read").is_empty(),
                    "End acknowledged just the peer's displayed reply",
                );
                check(peer_control("/__control/turns", &json!({"session":"mike","turns":[
                    {"id":"archived-peer-reply","role":"assistant","text":"Review this change"}
                ]})).is_ok(),"the archived chat has its own reply");
                check(
                    peer_control(
                        "/__control/artifacts",
                        &json!({"session":"mike","artifacts":[{
                            "artifact_id":"archived-peer-card","type":"decision","status":"ready",
                            "session":"mike","agent_id":"replacement","title":"Review",
                            "created_at":999,"updated_at":1000,"decision":{
                                "decision_id":"archived-request","revision":1,"status":"pending",
                                "response_type":"approval","question":"Archive lookup"
                            }
                        }]}),
                    )
                    .is_ok(),
                    "the peer attaches the question to that conversation",
                );
                app.engine.borrow_mut().load_updates();
                check(peer_control("/__control/event",&json!({
                "type":"user-notification","event":"needs_you","session":"mike",
                "agent_id":"replacement","notification_id":"archived-request","decision_id":"archived-request",
                "artifact_id":"archived-peer-card",
                "alert":true,"unread":false,"response_type":"approval","revision":1,
                "preview":"Archive lookup","order_epoch":"peer","event_at_ms":43,"event_seq":4
            })).is_ok(), "the peer posts a decision before archiving");
                true
            }),
        ),
        (
            "archive from another device",
            Box::new(|_, _, _| {
                let Some(log) = std::env::var_os("CLARP_TEST_NOTIFY_LOG") else {
                    return false;
                };
                if !std::fs::read_to_string(log)
                    .unwrap_or_default()
                    .lines()
                    .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                    .any(|row| row["session"] == MIKE && row["body"] == "Archive lookup")
                {
                    return false;
                }
                check(
                    peer_control(
                        "/__control/agent",
                        &json!({"session":"mike","set":{"archived_at":1700000000}}),
                    )
                    .is_ok(),
                    "another device archives Mike while his question is visible",
                );
                true
            }),
        ),
        (
            "peer archive click",
            Box::new(|app, _, _| {
                if app.engine.borrow().roster().find(MIKE).is_some() {
                    return false;
                }
                check(
                    peer_requests("GET", "/agents/archived").is_empty(),
                    "the archive page has never opened",
                );
                crate::platform::desktop::act_on(
                    MIKE,
                    "",
                    "archived-request",
                    "approval",
                    "default",
                );
                true
            }),
        ),
        (
            "verified archived route",
            Box::new(|app, window, _| {
                if app.engine.borrow().selected_session() != MIKE
                    || peer_requests("GET", "/agents/mike").is_empty()
                    || !super::rows(window).iter().any(|row| {
                        row.id == "archived-peer-reply"
                            && row
                                .artifacts
                                .iter()
                                .any(|card| card.id == "archived-peer-card")
                    })
                {
                    return false;
                }
                check(
                    app.engine.borrow().transcript_identity(MIKE)
                        == Some(("fake-host-2", "replacement", "replacement-log")),
                    "the archived peer displays its own question under its own reply",
                );
                check(
                    app.engine.borrow().notification_target_matches(
                        MIKE,
                        "fake-host-2",
                        "replacement",
                    ) && app.engine.borrow().roster().find(MIKE).is_none(),
                    "Open verified the actual archived peer without restoring its active row",
                );
                check(
                    peer_requests("POST", "/chat-read").len() == 1
                        && posts("/chat-read").is_empty(),
                    "opening the archived question left both read positions alone",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}
