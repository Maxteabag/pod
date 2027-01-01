//! Exercise the two list entry points with the primary chat still active.
//! Both fake Hosts issue the same IDs. Only the peer's book has its older row.
use clarp_core::chat_key::Session;
use super::{
    Stage,
    all_hosts_checks::{NOVA, peer_control, peer_requests, peer_url},
    check, control, labelled,
    native_ui_checks::button,
    posts, requests, run_stages, shot,
};
use crate::{
    AppWindow, ArtifactPanelBridge, NativeBridge, PublicationsBridge, UpdatesBridge, headless,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Model, platform::Key};

const DISCARD: &str = "/artifacts/native-health/discard";
const OLD_DISCARD: &str = "/artifacts/native-archive/discard";
const HOLD: &str = "/__control/native-hold";

fn card(id: &str, session: &str, agent: &str, revision: u64, updated: u64) -> Value {
    let payload = json!({
        "schema":"pod_ui_v1","revision":revision,"has_action_command":true,
        "spec":{"blocks":[{"type":"buttons","items":[
            {"label":"Probe","action":{"type":"action","id":"probe","payload":{"node":2}}},
            {"label":"Ask Nova","action":{"type":"send_agent","session":"nova","text":"Inspect the reading."}}
        ]}]}
    });
    let mut row = payload.clone();
    row["payload"] = payload;
    row["artifact_id"] = json!(id);
    row["type"] = json!("native_ui");
    row["session"] = json!(session);
    row["agent_id"] = json!(agent);
    row["title"] = json!(format!("{session} {id}"));
    row["created_at"] = json!(updated);
    row["updated_at"] = json!(updated);
    row
}

fn archive(window: &AppWindow) -> Option<i32> {
    window
        .global::<PublicationsBridge>()
        .get_rows()
        .iter()
        .position(|row| row.key == "artifact:native-archive")
        .map(|i| i as i32)
}

fn peer_action(path: &str, revision: u64) -> Stage {
    let path = path.to_owned();
    (
        "peer action",
        Box::new(move |_, window, _| {
            let ui = window.global::<NativeBridge>();
            if ui.get_message() != "Probe sent" || ui.get_loading() {
                return false;
            }
            let calls = peer_requests("POST", &path);
            check(
                posts(&path).is_empty()
                    && calls.len() == 1
                    && calls[0]["authorization"] == "Bearer cld_probe_paired_device"
                    && calls[0]["body"]
                        == json!({"action":"probe","payload":{"node":2},"expected_revision":revision}),
                "the control sends one action on its own Host at the displayed revision",
            );
            true
        }),
    )
}

pub(super) fn run(out: String) {
    let publications = out.clone();
    let stages: Vec<Stage> = vec![
        (
            "two publishers",
            Box::new(|app, _, _| {
                if app.engine.borrow().connection_state() != "live" || peer_url().is_empty() {
                    return false;
                }
                let home = card("native-health", "rachel", "a1", 11, 19);
                // A publication-only native card on the peer collides with
                // an ordinary primary document, including its recent row.
                let home_old = json!({
                    "artifact_id":"native-archive","type":"document","session":"rachel","agent_id":"a1",
                    "created_at":16,"updated_at":16,"title":"Primary notes","content":"Primary document."
                });
                let other = card("native-health", "nova", "p-nova", 7, 19);
                let other_old = card("native-archive", "nova", "p-nova", 4, 6);
                check(
                    control(
                        "/__control/stream",
                        &json!({"seed":[home, home_old],"attention":[]}),
                    )
                    .is_ok()
                        && peer_control("/__control/stream", &json!({"seed":[other]})).is_ok()
                        && control("/__control/gallery", &json!({"artifacts":[home, home_old]}))
                            .is_ok()
                        && peer_control(
                            "/__control/gallery",
                            &json!({"artifacts":[other, other_old]}),
                        )
                        .is_ok(),
                    "same timestamp on two Hosts and an older publication outside the feed",
                );
                let mut engine = app.engine.borrow_mut();
                engine.select(&Session::new("rachel"));
                clarp_core::hosts::remember(engine.settings_mut(), &peer_url(), "Peer Host");
                engine.set_all_hosts(true);
                true
            }),
        ),
        (
            "open Updates",
            Box::new(|app, window, _| {
                if app.engine.borrow().roster().find(NOVA).is_none() {
                    return false;
                }
                window.invoke_surface_chosen("updates".into());
                true
            }),
        ),
        (
            "peer keyboard selection",
            Box::new(|_, window, _| {
                let updates = window.global::<UpdatesBridge>();
                let rows = updates.get_artifacts();
                if !window.get_updates_focused()
                    || rows.row_count() != 3
                    || !rows
                        .row_data(2)
                        .is_some_and(|a| a.session == NOVA && a.readable)
                {
                    return false;
                }
                headless::press(Key::End);
                check(
                    updates.get_selected_artifact() == 2,
                    "End selects the peer card in Updates",
                );
                headless::press(Key::Return);
                true
            }),
        ),
        (
            "peer canvas",
            Box::new(move |app, window, _| {
                let ui = window.global::<NativeBridge>();
                if ui.get_loading() || ui.get_revision() != "Revision 7" {
                    return false;
                }
                let e = app.engine.borrow();
                check(
                    e.selected_session() == "rachel"
                        && e.native_canvas().is_some_and(|c| c.session == NOVA)
                        && window.global::<ArtifactPanelBridge>().get_total_count() == 1,
                    "the canvas and its switcher use Nova while Rachel stays active",
                );
                check(
                    requests("GET", "/artifacts/native-health").is_empty()
                        && !peer_requests("GET", "/artifacts/native-health").is_empty(),
                    "only the selected Host supplies the detail",
                );
                drop(e);
                shot(&out, "native-peer-updates");
                true
            }),
        ),
        button("Probe"),
        peer_action("/artifacts/native-health/action", 7),
        button("Ask Nova"),
        (
            "confirm peer chat",
            Box::new(|_, window, _| {
                let ui = window.global::<NativeBridge>();
                check(
                    ui.get_recipient().contains("Peer Host")
                        && ui.get_recipient().contains("nova")
                        && ui.get_prompt() == "Inspect the reading."
                        && peer_requests("POST", "/send").is_empty(),
                    "confirmation names the peer, chat and exact text before any send",
                );
                ui.invoke_answer_send(true);
                true
            }),
        ),
        (
            "peer send",
            Box::new(|_, window, _| {
                let sent = peer_requests("POST", "/send");
                if sent.is_empty() {
                    return false;
                }
                check(
                    posts("/send").is_empty()
                        && sent.len() == 1
                        && sent[0]["body"]["session"] == "nova"
                        && sent[0]["body"]["text"] == "Inspect the reading.",
                    "confirmed message reaches only Nova's Host",
                );
                window.global::<ArtifactPanelBridge>().invoke_close();
                true
            }),
        ),
        (
            "arm one copy",
            Box::new(|_, window, _| {
                if !window.get_updates_focused() {
                    return false;
                }
                let updates = window.global::<UpdatesBridge>();
                headless::press(Key::End);
                headless::press(Key::Delete);
                check(
                    updates
                        .get_artifacts()
                        .iter()
                        .all(|a| a.confirm_delete == (a.session == NOVA)),
                    "only the peer's copy is armed",
                );
                headless::press(Key::Home);
                headless::press(Key::Delete);
                check(
                    updates.get_artifacts().iter().all(|a| {
                        a.confirm_delete == (a.session == "rachel" && a.id == "native-health")
                    }) && posts(DISCARD).is_empty()
                        && peer_requests("POST", DISCARD).is_empty(),
                    "pressing Delete on the primary copy arms it separately",
                );
                check(
                    control(
                        "/__control/artifact-quiet-update",
                        &json!({"id":"native-health","set":{"title":"Updated watch"}}),
                    )
                    .is_ok()
                        && control(
                            "/__control/event",
                            &json!({"type":"artifact-updated","artifact_id":"native-health"}),
                        )
                        .is_ok(),
                    "the primary card changes before confirmation",
                );
                true
            }),
        ),
        (
            "new timestamp",
            Box::new(|_, window, _| {
                let updates = window.global::<UpdatesBridge>();
                if !updates
                    .get_artifacts()
                    .iter()
                    .any(|a| a.title == "Updated watch")
                {
                    return false;
                }
                check(
                    !updates.get_artifacts().iter().any(|a| a.confirm_delete),
                    "a later timestamp disarms the old confirmation",
                );
                headless::press(Key::Delete);
                check(
                    updates
                        .get_artifacts()
                        .iter()
                        .any(|a| a.title == "Updated watch" && a.confirm_delete),
                    "the changed card must be armed again",
                );
                check(
                    control(HOLD, &json!({"kind":"discard","hold":true})).is_ok(),
                    "hold the primary receipt",
                );
                headless::press(Key::Delete);
                check(
                    updates
                        .get_artifacts()
                        .iter()
                        .all(|a| a.deleting == (a.session == "rachel" && a.id == "native-health")),
                    "pending state belongs to the primary copy",
                );
                true
            }),
        ),
        (
            "primary discard",
            Box::new(|_, _, _| {
                if requests("HELD", DISCARD).is_empty() {
                    return false;
                }
                let sent = posts(DISCARD);
                check(
                    peer_requests("POST", DISCARD).is_empty()
                        && sent.len() == 1
                        && sent[0]["body"] == json!({"expected_updated_at":20}),
                    "Updates deletes only the selected copy",
                );
                check(
                    control(HOLD, &json!({"kind":"discard"})).is_ok(),
                    "release the primary receipt",
                );
                check(
                    peer_control(
                        "/__control/event",
                        &json!({
                            "type":"artifact_updated","artifact_type":"native_ui",
                            "artifact_id":"native-archive","revision":4,"session":"nova"
                        }),
                    )
                    .is_ok(),
                    "publish the colliding native row into the peer's recent feed",
                );
                true
            }),
        ),
        (
            "ordinary document in Updates",
            Box::new(|_, window, elapsed| {
                let rows = window.global::<UpdatesBridge>().get_artifacts();
                if rows.row_count() != 3
                    || elapsed.as_millis() < 200
                    || rows.iter().filter(|a| a.id == "native-archive").count() != 2
                {
                    return false;
                }
                let Some((x, y, width, height)) = labelled("Primary notes") else {
                    return false;
                };
                check(
                    rows.iter()
                        .any(|a| a.id == "native-health" && a.session == NOVA && !a.deleting),
                    "the peer card remains after the primary discard",
                );
                headless::click(x + width / 2., y + height / 2.);
                true
            }),
        ),
        (
            "primary book",
            Box::new(|app, window, _| {
                let viewer = window.global::<ArtifactPanelBridge>();
                if !viewer.get_open() {
                    return false;
                }
                check(
                    viewer.get_mode() == "report"
                        && viewer.get_title() == "Primary notes"
                        && crate::updates_view::current_report_row(app, "native-archive")
                            .is_some_and(|r| {
                                r["session"] == "rachel" && r["content"] == "Primary document."
                            })
                        && app.engine.borrow().native_canvas().is_none(),
                    "the ordinary document keeps its own body despite the peer's native row",
                );
                viewer.invoke_close();
                window.global::<UpdatesBridge>().invoke_refresh();
                window
                    .global::<PublicationsBridge>()
                    .invoke_open("rachel".into());
                true
            }),
        ),
        (
            "switch publishers",
            Box::new(|_, window, _| {
                let Some(i) = archive(window) else {
                    return false;
                };
                let panel = window.global::<PublicationsBridge>();
                panel.invoke_delete(i);
                check(
                    panel
                        .get_rows()
                        .row_data(i as usize)
                        .is_some_and(|r| r.confirm_delete),
                    "the primary publication is armed",
                );
                panel.invoke_open(NOVA.into());
                true
            }),
        ),
        (
            "open the older peer row",
            Box::new(move |app, window, _| {
                let Some(i) = archive(window) else {
                    return false;
                };
                let panel = window.global::<PublicationsBridge>();
                if !panel
                    .get_rows()
                    .row_data(i as usize)
                    .is_some_and(|r| r.title == "nova native-archive")
                {
                    return false;
                }
                if app
                    .engine
                    .borrow()
                    .library_artifact("native-archive", NOVA)
                    .is_some()
                {
                    return false;
                }
                check(
                    !panel.get_rows().iter().any(|r| r.confirm_delete),
                    "a new book inherits no confirmation and can open an unlisted row",
                );
                shot(&publications, "native-peer-publications");
                panel.invoke_activate(i);
                true
            }),
        ),
        (
            "peer archive",
            Box::new(|app, window, _| {
                let ui = window.global::<NativeBridge>();
                if ui.get_loading() || ui.get_revision() != "Revision 4" {
                    return false;
                }
                check(
                    app.engine
                        .borrow()
                        .native_canvas()
                        .is_some_and(|c| c.session == NOVA)
                        && requests("GET", "/artifacts/native-archive").is_empty()
                        && !peer_requests("GET", "/artifacts/native-archive").is_empty(),
                    "the publication detail came from the book's Host",
                );
                true
            }),
        ),
        button("Probe"),
        peer_action("/artifacts/native-archive/action", 4),
        (
            "update the open peer publication",
            Box::new(|_, _, _| {
                let newer = card("native-archive", "nova", "p-nova", 5, 21);
                check(
                    peer_control("/__control/gallery", &json!({"artifacts":[newer]})).is_ok()
                        && peer_control(
                            "/__control/event",
                            &json!({
                                "type":"artifact_updated","artifact_id":"native-archive",
                                "artifact_type":"native_ui","revision":5,"session":"nova"
                            }),
                        )
                        .is_ok(),
                    "the peer publishes a new reading while its canvas is open",
                );
                true
            }),
        ),
        (
            "return from the viewer",
            Box::new(|app, window, _| {
                let ui = window.global::<NativeBridge>();
                if ui.get_loading() || ui.get_revision() != "Revision 5" {
                    return false;
                }
                check(
                    app.engine
                        .borrow()
                        .publications(NOVA)
                        .iter()
                        .any(|item| item.artifact_id == "native-archive" && item.updated_at == 21),
                    "the cached publication carries the refreshed discard timestamp",
                );
                window.global::<ArtifactPanelBridge>().invoke_close();
                window.global::<UpdatesBridge>().invoke_refresh();
                true
            }),
        ),
        (
            "delete outside the feed",
            Box::new(|app, window, _| {
                let Some(i) = archive(window) else {
                    return false;
                };
                if window.get_overlay() != "publications"
                    || app
                        .engine
                        .borrow()
                        .library_artifact("native-archive", NOVA)
                        .is_some()
                {
                    return false;
                }
                let panel = window.global::<PublicationsBridge>();
                panel.invoke_delete(i);
                check(
                    panel
                        .get_rows()
                        .row_data(i as usize)
                        .is_some_and(|r| r.confirm_delete),
                    "the peer publication needs its own confirmation",
                );
                check(
                    peer_control(HOLD, &json!({"kind":"discard","hold":true})).is_ok(),
                    "hold the publication receipt",
                );
                panel.invoke_delete(i);
                check(
                    panel
                        .get_rows()
                        .row_data(i as usize)
                        .is_some_and(|r| !r.deletable && !r.confirm_delete && !r.status.is_empty()),
                    "a pending publication cannot be submitted twice",
                );
                true
            }),
        ),
        (
            "publication receipt",
            Box::new(|_, _, _| {
                if peer_requests("HELD", OLD_DISCARD).is_empty() {
                    return false;
                }
                let sent = peer_requests("POST", OLD_DISCARD);
                check(
                    posts(OLD_DISCARD).is_empty()
                        && sent.len() == 1
                        && sent[0]["body"] == json!({"expected_updated_at":21}),
                    "Publications uses the peer book's new timestamp after live refresh",
                );
                check(
                    peer_control(HOLD, &json!({"kind":"discard"})).is_ok(),
                    "release the peer receipt",
                );
                true
            }),
        ),
        (
            "peer publication removed",
            Box::new(|app, window, _| {
                if archive(window).is_some() {
                    return false;
                }
                let e = app.engine.borrow();
                check(
                    e.publication_artifact("native-archive", NOVA).is_none()
                        && e.library_artifact("native-archive", "rachel").is_some()
                        && e.publication_artifact("native-archive", "rachel").is_some(),
                    "both primary copies survive the peer's removal",
                );
                drop(e);
                window.invoke_surface_chosen("updates".into());
                let notes = |session: &str, title: &str, text: &str| {
                    json!({
                        "session":session, "artifacts":[{"artifact_id":"same-doc", "session":session,
                        "type":"document","title":title,"content":text,"created_at":30,"updated_at":30}]
                    })
                };
                check(
                    control(
                        "/__control/artifacts",
                        &notes("rachel", "Home", "Primary text"),
                    )
                    .is_ok()
                        && peer_control(
                            "/__control/artifacts",
                            &notes("nova", "Peer", "東京 notes"),
                        )
                        .is_ok(),
                    "both Hosts supply a document with the same ID",
                );
                true
            }),
        ),
        (
            "open primary history",
            Box::new(|app, window, _| {
                if ["rachel", NOVA].iter().any(|s| {
                    app.engine
                        .borrow()
                        .library_artifact("same-doc", s)
                        .is_none()
                }) {
                    return false;
                }
                window
                    .global::<UpdatesBridge>()
                    .invoke_open_report("same-doc".into(), "rachel".into());
                true
            }),
        ),
        (
            "open peer history",
            Box::new(|_, window, _| {
                let panel = window.global::<ArtifactPanelBridge>();
                if !panel.get_open() || !panel.get_copy_text().contains("Primary text") {
                    return false;
                }
                check(
                    !panel.get_has_history() && panel.get_version_label().is_empty(),
                    "nobody can say whose history an ID of two computers has",
                );
                panel.invoke_close();
                window
                    .global::<UpdatesBridge>()
                    .invoke_open_report("same-doc".into(), NOVA.into());
                true
            }),
        ),
        (
            "compare and return to the peer list",
            Box::new(|app, window, _| {
                let panel = window.global::<ArtifactPanelBridge>();
                if !panel.get_open() || !panel.get_copy_text().contains("東京 notes") {
                    return false;
                }
                panel.invoke_toggle_history();
                panel.invoke_show_version(1);
                check(
                    !panel.get_history_open()
                        && panel.get_version_number() == 0
                        && panel.get_copy_text().contains("東京 notes")
                        && !panel.get_copy_text().contains("Primary text"),
                    "the peer's document stays what it is",
                );
                panel.invoke_show_list();
                check(
                    app.engine.borrow().selected_session() == "rachel"
                        && panel.get_mode() == "list"
                        && panel
                            .get_items()
                            .iter()
                            .any(|r| r.id == "same-doc" && r.title == "Peer")
                        && !panel
                            .get_items()
                            .iter()
                            .any(|r| r.id == "same-doc" && r.title == "Home"),
                    "the switcher returns to the peer's publishing chat",
                );
                true
            }),
        ),
    ];
    run_stages(stages);
}
