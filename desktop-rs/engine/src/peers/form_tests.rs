use clarp_core::chat_key::Session;
use super::*;
use crate::{Hydration, updates::Feed};
use clarp_net::ApiReply;
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;

fn identify(engine: &mut Engine, id: &str) {
    let info = json!({
        "server_id":id,
        "capabilities":{"features":["html_form_events","artifact_summary_v1"]},
        "contract":{"features":{"artifact_summary_v1":1}}
    });
    engine.form_events_server_info(info.as_object().unwrap());
    engine.artifact_summary_server_info(info.as_object().unwrap());
}

fn primary(root: Option<std::path::PathBuf>) -> Engine {
    let mut engine = Engine::new(
        Config {
            base_url: "http://127.0.0.1:1".into(),
            token: "primary-token".into(),
            settings: Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: root,
        },
        || {},
    )
    .unwrap();
    identify(&mut engine, "primary");
    engine
}

fn add_peer(app: &mut Engine, id: &str, port: u16) {
    let url = format!("http://127.0.0.1:{port}");
    let mut engine = app.peer_engine(&url, "peer-token", id);
    identify(&mut engine, id);
    engine.attach_peer_form_events(&app.form_events);
    app.peers.enabled = true;
    app.peers.list.push(Peer {
        url,
        label: id.into(),
        server_id: id.into(),
        engine: Box::new(engine),
        handed_over: false,
        repair: None,
        settled: true,
    });
}

fn form(id: &str, name: &str) -> Value {
    json!({"type":"html_form", "artifact_id":id, "version":1, "session":"author",
        "content":format!("<h1>{name}</h1>"), "answer_schema":{"type":"object"},
        "updated_at":42, "connect_origins":[format!("https://{name}.example")]})
}

fn slim(id: &str) -> Value {
    let mut row = form(id, "second");
    row.as_object_mut().unwrap().remove("content");
    row["content_omitted"] = json!({"reason":"summary","version":1,"updated_at":42,"bytes":500000});
    row
}

// No API endpoint is installed. The real client synchronously returns each
// attempted request tag to its own engine, so tests can check the recipient
// and supply deterministic replies without a socket or a running Host.
fn requests(engine: &Engine) -> Vec<String> {
    engine
        .receiver
        .try_iter()
        .filter_map(|message| match message {
            Message::Reply(_, ApiReply::Failed { tag, status: 0, .. }) => Some(tag),
            _ => None,
        })
        .collect()
}

fn list(engine: &mut Engine, feed: Feed, response: Value) {
    engine.start_list(feed, Instant::now());
    let tag = requests(engine)
        .into_iter()
        .find(|t| t.starts_with("updates:"))
        .unwrap();
    assert!(engine.updates_json(&tag, response.as_object().unwrap()));
}

fn rows(engine: &mut Engine, rows: Vec<Value>) {
    list(engine, Feed::Artifacts, json!({"artifacts":rows}));
}

fn publication(engine: &mut Engine, row: Value) {
    engine.load_publications("author");
    let tag = requests(engine)
        .into_iter()
        .find(|t| t.starts_with("publications-artifacts:"))
        .unwrap();
    assert!(engine.publications_json(&tag, json!({"artifacts":[row]}).as_object().unwrap()));
}

fn assert_blocked(app: &mut Engine, id: &str) {
    assert!(app.artifact_row(id).is_none());
    assert!(app.artifact_by_id(id).is_none());
    assert!(app.report_for_artifact(id).is_none());
    assert!(app.held_publication_artifact(id).is_none());
    assert!(app.form_owner(id).is_none());
    assert!(app.form_owner_origin(id).is_none());
    assert!(app.form_owner_mut(id).is_none());
    assert!(app.open_owned_form_events(id, &json!(1)).is_err());
    assert_eq!(app.need_artifact(id), Hydration::Unknown);
    app.submit_html_form(id, json!(1), json!({"answer":"private"}));
    assert!(requests(app).is_empty());
    for peer in &app.peers.list {
        assert!(requests(&peer.engine).is_empty());
    }
}

#[test]
fn identical_ids_never_pair_one_hosts_html_with_anothers_policy() {
    for (a, b) in [("a", "b"), ("b", "a")] {
        let mut app = primary(None);
        add_peer(&mut app, b, 2);
        rows(&mut app, vec![form("same", a), form("unique", a)]);
        rows(&mut app.peers.list[0].engine, vec![form("same", b)]);
        app.rebuild_merged();
        assert_eq!(
            app.update_artifacts()[0]["content"],
            format!("<h1>{a}</h1>")
        );
        assert_eq!(app.update_artifacts()[2]["session"], format!("@{b}/author"));
        assert_blocked(&mut app, "same");
        assert!(std::ptr::eq(app.form_owner("unique").unwrap(), &app));
        app.set_all_hosts(false);
        assert_eq!(
            app.artifact_row("same").unwrap()["content"],
            format!("<h1>{a}</h1>")
        );
        assert_eq!(app.form_owner_origin("same"), Some(app.form_event_origin()));
    }
}

#[test]
fn two_peers_colliding_in_either_order_cannot_hydrate_or_submit() {
    for (a, b) in [("a", "b"), ("b", "a")] {
        let mut app = primary(None);
        add_peer(&mut app, a, 2);
        add_peer(&mut app, b, 3);
        rows(&mut app.peers.list[0].engine, vec![slim("same")]);
        rows(&mut app.peers.list[1].engine, vec![slim("same")]);
        app.rebuild_merged();
        assert_eq!(app.update_artifacts().len(), 2);
        assert_blocked(&mut app, "same");
    }
}

#[test]
fn card_answers_follow_artifacts_and_notification_answers_follow_decisions() {
    let mut app = primary(None);
    add_peer(&mut app, "second", 2);
    add_peer(&mut app, "third", 3);
    let question = |id: &str| json!({
        "type":"question", "artifact_id":id, "session":"author", "updated_at":42,
        "decision":{"decision_id":format!("q-{id}"), "status":"pending", "revision":7,
                    "response_type":"single_choice", "allow_custom_text":true,
                    "options":[{"id":"yes","label":"Yes"}]}
    });
    rows(&mut app, vec![question("home"), question("both")]);
    rows(&mut app.peers.list[0].engine, vec![question("away"), question("both")]);
    list(&mut app, Feed::Attention, json!({"items":[
        {"decision_id":"local-popup", "artifact_id":"away", "revision":3}
    ]}));
    list(&mut app.peers.list[1].engine, Feed::Attention, json!({"items":[
        {"decision_id":"popup", "id":"home", "artifact_id":"away", "revision":4},
        {"decision_id":"no-card", "revision":1}
    ]}));
    app.rebuild_merged();
    assert!(std::ptr::eq(app.form_owner("home").unwrap(), &app));
    assert_eq!(app.artifact_row("away").unwrap()["session"], "@second/author");
    assert!(app.form_owner("both").is_none());
    let custom = json!({"answer":{"text":"Friday, after lunch"}});
    app.send_decision("home", "q-home", "resolve", custom.clone(), 7);
    app.send_decision("away", "q-away", "resolve", custom.clone(), 7);
    app.send_decision("both", "q-both", "resolve", custom.clone(), 7);
    app.send_decision("missing", "q-missing", "resolve", custom, 7);
    assert_eq!(requests(&app), ["decision-answer:home|q-home"]);
    assert_eq!(requests(&app.peers.list[0].engine), ["decision-answer:away|q-away"]);
    assert!(requests(&app.peers.list[1].engine).is_empty());

    // A popup can name an unrelated card as its status line, or have none.
    assert!(app.answer_from_notification("local-popup", "single_choice", "yes"));
    assert!(app.answer_from_notification("popup", "single_choice", "yes"));
    assert!(app.answer_from_notification("no-card", "single_choice", "yes"));
    assert_eq!(requests(&app), ["decision-answer:away|local-popup"]);
    assert!(requests(&app.peers.list[0].engine).is_empty());
    assert_eq!(requests(&app.peers.list[1].engine), [
        "decision-answer:away|popup", "decision-answer:|no-card"
    ]);
}

#[test]
fn attention_aliases_cannot_redirect_the_page_journal_or_submit() {
    let root = std::env::temp_dir().join(format!("clarp-peer-forms-{}", uuid::Uuid::new_v4()));
    let mut app = primary(Some(root.clone()));
    add_peer(&mut app, "second", 2);
    add_peer(&mut app, "third", 3);
    rows(&mut app, vec![form("home", "primary")]);
    rows(&mut app.peers.list[0].engine, vec![form("away", "second")]);
    list(
        &mut app.peers.list[1].engine,
        Feed::Attention,
        json!({"items":[
            {"decision_id":"home","artifact_id":"away","id":"home","decision":{"decision_id":"away"}},
            {"id":"orphan"}
        ]}),
    );
    app.rebuild_merged();
    assert_eq!(app.attention_count(), 2);
    assert_blocked(&mut app, "orphan");
    assert_eq!(
        app.artifact_row("away").unwrap()["session"],
        "@second/author"
    );
    assert_eq!(
        app.artifact_row("home").unwrap()["content"],
        "<h1>primary</h1>"
    );
    assert_eq!(
        app.form_owner_origin("away"),
        Some(app.peers.list[0].engine.form_event_origin())
    );
    assert_eq!(app.form_owner_origin("home"), Some(app.form_event_origin()));
    let (home, home_key) = app
        .open_owned_form_events("home", &json!(1))
        .unwrap()
        .unwrap();
    let (away, _) = app
        .open_owned_form_events("away", &json!(1))
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&home, &app.form_event_store()));
    assert!(Arc::ptr_eq(
        &away,
        &app.peers.list[0].engine.form_event_store()
    ));
    assert!(!Arc::ptr_eq(&home, &away));
    app.submit_html_form("home", json!(1), json!({"answer":"A"}));
    app.submit_html_form("away", json!(1), json!({"answer":"B"}));
    let posts = |engine: &Engine| {
        requests(engine)
            .into_iter()
            .filter(|t| t.contains("form-submit:"))
            .collect::<Vec<_>>()
    };
    let (primary_posts, peer_posts) = (posts(&app), posts(&app.peers.list[0].engine));
    assert_eq!(primary_posts.len(), 1);
    assert!(primary_posts[0].contains("form-submit:home|"));
    assert_eq!(peer_posts.len(), 1);
    assert!(peer_posts[0].contains("form-submit:away|"));
    assert!(requests(&app.peers.list[1].engine).is_empty());
    // Reuse the original id and version on the other Host. Both
    // journals must accept the same event id under their own origin.
    let home_origin = app.form_event_origin();
    rows(&mut app, vec![]);
    rows(
        &mut app.peers.list[0].engine,
        vec![form("home", "second"), form("away", "second")],
    );
    app.rebuild_merged();
    let (second, second_key) = app
        .open_owned_form_events("home", &json!(1))
        .unwrap()
        .unwrap();
    assert!(Arc::ptr_eq(&second, &away));
    let second_origin = app.peers.list[0].engine.form_event_origin();
    assert_ne!(home_origin, second_origin);
    assert_ne!(home_key, second_key);
    let event = uuid::Uuid::new_v4().to_string();
    for (store, key, origin) in [
        (&home, &home_key, &home_origin),
        (&second, &second_key, &second_origin),
    ] {
        crate::FormEvents::log_to(store, key, &json!({"origin":origin}), &event, origin).unwrap();
        let log = clarp_core::form_events::EventLog::reopen(&root.join(key)).unwrap().unwrap();
        assert_eq!(log.origin(), Some(origin.as_str()));
        assert_eq!(log.pending(), 1);
    }
    app.set_all_hosts(false);
    assert!(app.peer_hosts().is_empty());
    assert_blocked(&mut app, "away");
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_publication_and_updates_must_agree_on_one_host() {
    let mut app = primary(None);
    add_peer(&mut app, "second", 2);
    publication(&mut app.peers.list[0].engine, form("held", "second"));
    app.rebuild_merged();
    assert_eq!(
        app.artifact_row("held").unwrap()["session"],
        "@second/author"
    );
    assert_eq!(
        app.form_owner_origin("held"),
        Some(app.peers.list[0].engine.form_event_origin())
    );
    rows(&mut app.peers.list[0].engine, vec![form("held", "fresh")]);
    app.rebuild_merged();
    assert_eq!(
        app.artifact_row("held").unwrap()["content"],
        "<h1>fresh</h1>"
    );
    publication(&mut app, form("held", "primary"));
    assert_blocked(&mut app, "held");
    rows(&mut app.peers.list[0].engine, vec![]);
    app.rebuild_merged();
    assert_blocked(&mut app, "held");
    app.remove_publication_artifact("held");
    rows(&mut app, vec![form("held", "primary")]);
    app.rebuild_merged();
    assert_blocked(&mut app, "held");
}

#[test]
fn delayed_release_only_unpins_the_engine_that_requested_the_body() {
    let mut app = primary(None);
    add_peer(&mut app, "second", 2);
    rows(&mut app.peers.list[0].engine, vec![slim("shared")]);
    app.rebuild_merged();
    let origin = app.form_owner_origin("shared").unwrap();
    let pairing = app
        .form_owner("shared")
        .unwrap()
        .media_pairing_for("")
        .unwrap();
    assert_eq!(app.need_artifact("shared"), Hydration::Loading);
    assert!(requests(&app).is_empty());
    let peer = &mut app.peers.list[0].engine;
    assert_eq!(requests(peer), ["artifact-hydrate:1"]);
    assert!(!peer.artifact_summary_defers("shared"));
    rows(&mut app, vec![slim("shared")]);
    app.rebuild_merged();
    assert_blocked(&mut app, "shared");
    app.release_artifact_for_owner("shared", &origin, Some(&pairing));
    assert!(app.peers.list[0].engine.artifact_summary_defers("shared"));

    rows(&mut app.peers.list[0].engine, vec![]);
    app.rebuild_merged();
    assert_eq!(app.need_artifact("shared"), Hydration::Loading);
    assert_eq!(requests(&app), ["artifact-hydrate:1"]);
    app.release_artifact_for_owner("shared", &origin, Some(&pairing));
    assert!(!app.artifact_summary_defers("shared"));
    app.release_artifact("shared");
    assert!(app.artifact_summary_defers("shared"));
}

#[test]
fn a_repaired_peer_with_identical_id_and_counter_replaces_merged_html() {
    let mut app = primary(None);
    add_peer(&mut app, "second", 2);
    rows(&mut app.peers.list[0].engine, vec![form("same", "old")]);
    app.rebuild_merged();
    let origin = app.form_owner_origin("same").unwrap();
    let pairing = app
        .form_owner("same")
        .unwrap()
        .media_pairing_for("")
        .unwrap();
    let mut replacement = app.peer_engine("http://127.0.0.1:2", "renewed", "second");
    identify(&mut replacement, "second");
    rows(&mut replacement, vec![form("same", "new")]);
    assert_eq!(
        replacement.updates.data_version(),
        app.peers.list[0].engine.updates.data_version()
    );
    replacement.set_connection_state("live");
    app.peers.list[0].repair = Some(Box::new(replacement));
    app.pump_peer_repairs();
    assert!(
        app.artifact_row("same").is_none(),
        "no old HTML between replacement and merge"
    );
    app.pump_peers();
    assert_eq!(app.form_owner_origin("same"), Some(origin.clone()));
    assert_eq!(app.artifact_row("same").unwrap()["content"], "<h1>new</h1>");
    assert!(
        app.form_owner("same")
            .unwrap()
            .media_pairing_for("")
            .as_ref()
            != Some(&pairing)
    );
    rows(&mut app.peers.list[0].engine, vec![slim("same")]);
    app.rebuild_merged();
    assert_eq!(app.need_artifact("same"), Hydration::Loading);
    app.release_artifact_for_owner("same", &origin, Some(&pairing));
    assert!(!app.peers.list[0].engine.artifact_summary_defers("same"));
}

#[test]
fn switching_primary_drops_full_rows_books_and_already_queued_replies() {
    let mut app = primary(None);
    rows(&mut app, vec![form("old", "primary"), slim("loading")]);
    publication(&mut app, form("older", "primary"));
    assert!(app.held_publication_artifact("older").is_some());
    assert_eq!(app.need_artifact("loading"), Hydration::Loading);
    app.start_list(Feed::Artifacts, Instant::now());
    assert!(app.save_answer_as_artifact(&Session::new("author"), "message", "content").is_some());
    let tags = requests(&app);
    assert_eq!(tags.len(), 3);
    app.set_base_url("http://127.0.0.1:4");
    assert!(app.update_artifacts().is_empty());
    app.load_updates();
    app.load_publications("author");
    assert!(
        requests(&app).is_empty(),
        "credential lookup must not reuse the previous API endpoint"
    );
    assert!(!app.publications_state("author").known);
    identify(&mut app, "replacement");
    rows(&mut app, vec![]); // Repeat the previous Host's list counter.
    app.start_list(Feed::Artifacts, Instant::now());
    let new_list = requests(&app).pop().unwrap();
    let stale = json!({"artifacts":[form("old","primary")],"artifact":form("loading","primary")});
    for tag in tags {
        app.handle_json(&tag, stale.as_object().unwrap());
    }
    assert!(app.update_artifacts().is_empty());
    assert_eq!(app.artifact_cache_size(), (0, 0));
    assert!(app.artifact_row("older").is_none());
    assert!(app.form_owner_origin("old").is_none());
    assert_eq!(app.artifact_hydration("loading"), Hydration::Unknown);
    assert!(app.updates_loading());
    app.handle_json(
        &new_list,
        json!({"artifacts":[form("old","new")]})
            .as_object()
            .unwrap(),
    );
    assert_eq!(app.artifact_row("old").unwrap()["content"], "<h1>new</h1>");
}

#[test]
fn same_address_reconnect_waits_for_identity_and_retires_another_hosts_rows() {
    let mut app = primary(None);
    rows(&mut app, vec![form("old", "primary")]);
    publication(&mut app, form("older", "primary"));
    app.reset_artifact_summary();
    assert_blocked(&mut app, "old");
    identify(&mut app, "primary");
    // The publication fixture supplied the artifacts page only. Its pending
    // media page must resume exactly once after this same Host is verified.
    let resumed = requests(&app);
    assert!(matches!(resumed.as_slice(), [tag] if tag.starts_with("publications-media:")), "{resumed:?}");
    assert_eq!(
        app.artifact_row("old").unwrap()["content"],
        "<h1>primary</h1>"
    );
    app.reset_artifact_summary();
    identify(&mut app, "replacement");
    assert!(app.update_artifacts().is_empty());
    assert_blocked(&mut app, "old");
    assert_blocked(&mut app, "older");
    rows(&mut app, vec![form("old", "replacement")]);
    assert_eq!(
        app.artifact_row("old").unwrap()["content"],
        "<h1>replacement</h1>"
    );
    assert_eq!(app.form_owner_origin("old"), Some(app.form_event_origin()));
}

#[test]
fn peer_report_stays_on_its_host_through_hydration_and_close() {
    let mut app = primary(None);
    add_peer(&mut app, "second", 2);
    rows(&mut app.peers.list[0].engine, vec![slim("report")]);
    app.rebuild_merged();
    app.set_artifact_in_view(Some("report"));
    let peer = &mut app.peers.list[0].engine;
    let request = requests(peer).pop().unwrap();
    assert!(request.starts_with("artifact-hydrate:"));
    peer.handle_json(
        &request,
        json!({"artifact":form("report","second")})
            .as_object()
            .unwrap(),
    );
    app.rebuild_merged();
    assert_eq!(app.artifact_hydration("report"), Hydration::Ready);
    let row = app.artifact_row("report").unwrap();
    assert_eq!(row["content"], "<h1>second</h1>");
    assert_eq!(row["connect_origins"], json!(["https://second.example"]));
    assert_eq!(row["session"], "@second/author");
    rows(&mut app, vec![slim("report")]);
    app.rebuild_merged();
    assert!(
        app.artifact_summary_defers("report"),
        "a peer report never pins the primary"
    );
    app.set_artifact_in_view(None);
    assert!(app.peers.list[0].engine.artifact_summary_defers("report"));
    assert_blocked(&mut app, "report");
}

#[test]
fn queued_identity_cannot_revive_a_forgotten_or_replaced_endpoint() {
    for forget in [true, false] {
        let mut app = primary(None);
        rows(&mut app, vec![form("old", "primary")]);
        app.api.set_endpoint(app.base_url.parse().unwrap(), &app.token);
        let generation = app.api.media_generation();
        let retry = app.outage.retry;
        let send = |reply| app.sender.send(Message::Reply(app.api.reply_scope(), reply)).unwrap();
        let info = json!({"server_id":"primary","capabilities":{"features":["html_form_events"]}});
        for tag in [format!("server-info:{generation}"), "server-info".into()] {
            send(ApiReply::Json { tag, object: Arc::new(info.as_object().unwrap().clone()) });
        }
        send(ApiReply::Failed { tag: format!("server-info:{generation}"), message: "old outage".into(), status: 502 });
        send(ApiReply::Json {
            tag: format!("pairing:{generation}"),
            object: Arc::new(json!({"device":{"token":"stale"}}).as_object().unwrap().clone()),
        });
        app.sender.send(Message::Credential {
            base: app.base_url.clone(), token: "stale".into(), generation,
        }).unwrap();

        if forget {
            app.forget_credential();
        } else {
            app.set_base_url("http://127.0.0.1:2");
        }
        assert!(app.endpoint().is_none());
        assert!(app.api.resolve("/server-info").is_none());
        app.server_info_retry_due(retry);
        let changes = app.pump();
        assert!(!app.server_info_loaded && !app.form_events_supported);
        assert!(app.server_id().is_empty());
        assert!(app.verified_artifact_scope().is_none());
        assert!(app.artifact_row("old").is_none());
        assert!(!app.sse.running() && !app.outage_active());
        assert!(app.token.is_empty() && app.saved_hosts().is_empty());
        assert!(changes.contains(&Change::Endpoint));
    }
}

#[test]
fn current_server_info_retry_identifies_only_its_own_connection() {
    let mut app = primary(None);
    app.set_base_url("http://127.0.0.1:2");
    app.token = "second-token".into();
    app.request_server_info();
    let tag = requests(&app).pop().unwrap();
    assert_eq!(tag, format!("server-info:{}", app.api.media_generation()));
    app.handle_failure(&tag, "gateway", 502);
    assert!(app.outage_active());
    assert_eq!(app.outage.server_info_attempt, 1);
    app.server_info_retry_due(app.outage.retry);
    let retry = requests(&app).pop().unwrap();
    assert_eq!(retry, tag);
    let info = json!({"server_id":"second","name":"Second","capabilities":{"features":["html_form_events"]}});
    app.handle_reply(ApiReply::Json { tag: retry, object: Arc::new(info.as_object().unwrap().clone()) });
    assert_eq!(app.server_id(), "second");
    assert!(app.server_info_loaded && app.form_events_supported);
    assert_eq!(app.outage.server_info_attempt, 0);
    assert!(app.verified_artifact_scope().unwrap().starts_with("second|"));
}

#[test]
fn verified_scope_survives_reinstallation_but_only_after_identification() {
    let mut app = primary(None);
    let scope = app.verified_artifact_scope().unwrap().to_owned();
    assert!(!scope.contains(app.token.as_str()));
    let endpoint = app.base_url.parse::<url::Url>().unwrap();
    app.api.set_endpoint(endpoint.clone(), &app.token);
    let pairing = app.media_pairing_for("").unwrap();
    app.reset_artifact_summary();
    app.api.set_endpoint(endpoint, &app.token);
    assert!(app.media_pairing_for("").as_ref() != Some(&pairing));
    assert!(app.verified_artifact_scope().is_none());
    identify(&mut app, "primary");
    assert_eq!(app.verified_artifact_scope(), Some(scope.as_str()));
    let revision = app.avatar_revision();
    app.changes.clear();
    app.reset_artifact_summary();
    identify(&mut app, "replacement");
    assert_ne!(app.verified_artifact_scope(), Some(scope.as_str()));
    assert_eq!(app.avatar_revision(), revision + 1);
    assert!(app.changes.contains(&Change::Avatars));
}

#[test]
fn same_owner_retries_pending_reads_once_and_rejects_old_replies() {
    let mut app = primary(None);
    let scope = app.verified_artifact_scope().unwrap().to_owned();
    rows(&mut app, vec![form("held", "primary")]);
    app.load_updates();
    app.load_updates();
    app.fetch_artifact("next");
    app.fetch_artifact("next");
    app.load_publications("author");
    let old = requests(&app);
    assert_eq!(old.len(), 6);
    app.reset_artifact_summary();
    app.reset_artifact_summary();
    assert!(!app.updates_loading() && !app.publications_state("author").loading);
    assert!(app.verified_artifact_scope().is_none() && app.form_owner("held").is_none());
    assert!(requests(&app).is_empty());
    identify(&mut app, "primary");
    assert_eq!(app.verified_artifact_scope(), Some(scope.as_str()));
    assert!(std::ptr::eq(app.form_owner("held").unwrap(), &app));
    let new = requests(&app);
    assert_eq!(new.len(), 6);
    let stale = json!({"artifacts":[form("old","stale")],"artifact":form("next","stale")});
    for tag in old {
        assert!(!new.contains(&tag));
        app.handle_json(&tag, stale.as_object().unwrap());
        app.handle_failure(&tag, "old", 404);
        app.handle_not_modified(&tag);
    }
    assert!(app.updates_loading() && app.publications_state("author").loading);
    assert!(app.artifact_row("old").is_none() && app.artifact_row("next").is_none());
    assert_eq!(app.artifacts_not_modified_count(), 0);
    for tag in new {
        let value = if tag.starts_with("updates:artifacts:") {
            json!({"artifacts":[form("held","primary")]})
        } else if tag.contains("artifact-item:") {
            json!({"artifact":form("next","fresh")})
        } else {
            json!({})
        };
        app.handle_json(&tag, value.as_object().unwrap());
    }
    assert!(!app.updates_loading() && !app.publications_state("author").loading);
    assert_eq!(app.artifact_row("next").unwrap()["content"], "<h1>fresh</h1>");
    assert!(requests(&app).is_empty());
    app.submit_html_form("unlisted", json!(1), json!({"answer":"standalone"}));
    assert!(requests(&app).iter().any(|tag| tag.contains("form-submit:unlisted|")));
    app.fetch_artifact("next");
    app.load_background_jobs();
    assert_eq!(requests(&app).len(), 2);
    app.reset_artifact_summary();
    app.token = "different-token".into();
    identify(&mut app, "primary");
    assert_ne!(app.verified_artifact_scope(), Some(scope.as_str()));
    assert!(app.update_artifacts().is_empty() && requests(&app).is_empty());
}

#[test]
fn deletion_fences_pending_pages_items_and_hydration_on_the_owning_host() {
    for cause in ["event", "item", "hydration"] {
        let mut app = primary(None);
        add_peer(&mut app, "second", 2);
        rows(&mut app, vec![form("same", "primary")]);
        let peer = &mut app.peers.list[0].engine;
        rows(peer, vec![slim("same")]);
        publication(peer, form("same", "second"));
        assert_eq!(peer.need_artifact("same"), Hydration::Loading);
        peer.fetch_artifact("same");
        peer.start_list(Feed::Artifacts, Instant::now());
        peer.load_publications("other");
        let mut tags = requests(peer);
        let find = |part: &str| tags.iter().find(|t| t.contains(part)).unwrap().as_str();
        let old_item = find("artifact-item:");
        let body = find("artifact-hydrate:");
        match cause {
            "event" => peer.handle_sse(clarp_net::SseSignal::Event(
                json!({"type":"artifact-deleted","artifact_id":"same"}).as_object().unwrap().clone(),
            )),
            "item" => peer.handle_failure(old_item, "gone", 404),
            _ => peer.handle_failure(body, "gone", 404),
        }
        assert!(peer.form_owner("same").is_none());
        assert!(peer.held_publication_artifact("same").is_none());
        assert_eq!(peer.artifact_hydration("same"), Hydration::Gone);
        peer.fetch_artifact("same");
        let fresh = requests(peer).pop().unwrap();
        assert_ne!(fresh, old_item);
        if cause == "event" {
            // A refresh may share the still outstanding publication GET.
            peer.load_publications("other");
            tags.extend(requests(peer));
        }
        let stale = json!({"artifact":form("same","old"),"artifacts":[form("same","old"),form("other","kept")]});
        for tag in &tags {
            peer.handle_json(tag, stale.as_object().unwrap());
        }
        assert!(peer.artifact_row("same").is_none());
        assert!(peer.held_publication_artifact("other").is_some());
        assert_eq!(peer.artifact_cache_size(), (0, 0));
        app.rebuild_merged();
        assert!(std::ptr::eq(app.form_owner("same").unwrap(), &app));
        assert_eq!(app.artifact_row("same").unwrap()["content"], "<h1>primary</h1>");
        let peer = &mut app.peers.list[0].engine;
        peer.handle_json(&fresh, json!({"artifact":form("same","new")}).as_object().unwrap());
        assert_eq!(peer.artifact_row("same").unwrap()["content"], "<h1>new</h1>");
        app.rebuild_merged();
        assert!(app.form_owner("same").is_none(), "both Hosts list the id again");
    }
}

// Use the same disconnected engines and request-tag capture as the owner
// tests above. The media watch must never change the Updates list.
fn recording() -> Value {
    json!({"artifact_id":"clip","type":"audio","session":"author","status":"completed",
        "url":"/media/clip","updated_at":42,"created_at":40,"version":1})
}

fn media_agent(engine: &mut Engine) {
    assert!(engine.roster.upsert_created_agent(
        json!({"session":"author","agent_id":"writer"}).as_object().unwrap()
    ));
}

#[test]
fn media_requires_a_verified_agent_recording_and_revision() {
    let mut app = primary(None);
    let mut row = recording();
    rows(&mut app, vec![row.clone()]);
    assert!(app.media_card_key(&row).is_none());
    media_agent(&mut app);
    let key = app.media_card_key(&row).unwrap();
    row["status"] = json!("ready");
    assert_eq!(app.media_card_key(&row).as_ref(), Some(&key));
    for (field, value) in [
        ("status", json!("active")), ("updated_at", Value::Null),
        ("agent_id", json!("someone-else")), ("deleted_at", json!(43)),
        ("url", json!("https://outside.invalid/media/clip")), ("url", json!("/media/../clip")),
    ] {
        let mut bad = row.clone();
        bad[field] = value;
        assert!(app.media_card_key(&bad).is_none(), "{field}");
    }
    let card = app.watch_media_card("author", "clip", &key).unwrap();
    row["version"] = json!(2);
    rows(&mut app, vec![row.clone()]);
    assert_ne!(app.media_card_key(&row).as_ref(), Some(&key));
    assert!(!app.media_card_current(&card));
    assert!(app.watch_media_card("author", "clip", &key).is_none());
}

#[test]
fn media_eviction_checks_only_the_issuer_and_deletion_retires_the_watch() {
    let mut app = primary(None);
    media_agent(&mut app);
    rows(&mut app, vec![recording()]);
    let key = app.media_card_key(&recording()).unwrap();
    let card = app.watch_media_card("author", "clip", &key).unwrap();
    let page = || (0..50).map(|n| json!({"artifact_id":format!("other-{n}"),"updated_at":100+n})).collect();
    rows(&mut app, page());
    let tag = requests(&app).into_iter().find(|t| t.contains("media-check:")).unwrap();
    assert!(app.media_card_current(&card));
    assert!(!app.media_card_may_retry(&card));
    app.handle_json(&tag, json!({"artifact":recording()}).as_object().unwrap());
    assert!(app.media_card_may_retry(&card));
    assert_eq!(app.update_artifacts().len(), 50);
    assert!(app.artifact_row("clip").is_none());
    rows(&mut app, page());
    assert!(requests(&app).is_empty());
    app.handle_sse(clarp_net::SseSignal::Event(
        json!({"type":"artifact-deleted","artifact_id":"clip"}).as_object().unwrap().clone(),
    ));
    assert!(!app.media_card_current(&card));
    app.handle_json(&tag, json!({"artifact":recording()}).as_object().unwrap());
    assert!(!app.media_card_current(&card));
}

#[test]
fn media_verification_is_scoped_to_one_playback_and_one_pairing() {
    let mut app = primary(None);
    media_agent(&mut app);
    rows(&mut app, vec![recording()]);
    let key = app.media_card_key(&recording()).unwrap();
    let first = app.watch_media_card("author", "clip", &key).unwrap();
    rows(&mut app, vec![]);
    let old = requests(&app).pop().unwrap();
    drop(first);
    rows(&mut app, vec![recording()]);
    let second = app.watch_media_card("author", "clip", &key).unwrap();
    rows(&mut app, vec![]);
    let current = requests(&app).pop().unwrap();
    app.handle_failure(&old, "gone", 404);
    assert!(app.media_card_current(&second));
    app.handle_failure(&current, "gone", 404);
    assert!(!app.media_card_current(&second));
    assert!(app.artifact_gone("clip"));

    rows(&mut app, vec![recording()]);
    let third = app.watch_media_card("author", "clip", &key).unwrap();
    app.reset_artifact_summary();
    identify(&mut app, "primary");
    assert!(!app.media_card_current(&third));
}

#[test]
fn an_evicted_peer_clip_never_falls_back_to_the_primary() {
    let mut app = primary(None);
    app.settings.set(all_hosts::SETTING, true);
    add_peer(&mut app, "second", 2);
    let peer = &mut app.peers.list[0].engine;
    peer.server_id = "second".into();
    peer.connection_state = "live".into();
    media_agent(peer);
    rows(peer, vec![recording()]);
    app.rebuild_merged();
    let key = app.media_card_key(&app.update_artifacts()[0]).unwrap();
    let card = app.watch_media_card("@second/author", "clip", &key).unwrap();
    rows(&mut app.peers.list[0].engine, vec![]);
    app.rebuild_merged();
    assert!(requests(&app).is_empty());
    let peer = &mut app.peers.list[0].engine;
    let tag = requests(peer).into_iter().find(|t| t.contains("media-check:")).unwrap();
    peer.handle_json(&tag, json!({"artifact":recording()}).as_object().unwrap());
    assert!(app.media_card_may_retry(&card));
    app.peers.list[0].engine.roster.mark_transport_unavailable();
    assert!(!app.media_card_current(&card));
    media_agent(&mut app.peers.list[0].engine);
    media_agent(&mut app);
    rows(&mut app, vec![recording()]);
    app.rebuild_merged();
    assert!(!app.media_card_current(&card));
    rows(&mut app.peers.list[0].engine, vec![recording()]);
    app.rebuild_merged();
    assert!(app.update_artifacts().iter().all(|r| app.media_card_key(r).is_none()));
}
