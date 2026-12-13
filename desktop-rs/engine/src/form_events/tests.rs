use super::*;
use crate::Config;
use clarp_core::form_events::{EventLog, directory};
use clarp_core::settings::Settings;
use clarp_net::ApiReply;
use serde_json::json;
use std::time::{Duration, Instant};

const A: &str = "https://a.invalid";
const B: &str = "https://b.invalid";
const FORM: &str = "same";
const FIRST: &str = "0b4f3c9e-51a7-4d0a-9a8c-2f1e6d7c8b90";
const SECOND: &str = "0b4f3c9e-51a7-4d0a-9a8c-2f1e6d7c8b91";

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("clarp-journals-{}", uuid::Uuid::new_v4())))
    }

    fn primary(&self) -> Engine {
        let mut engine = disconnected(A, Some(self.0.clone()));
        engine.form_events_server_info(&info("a"));
        engine
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if self.0.exists() {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
}

// Never start the engine or set the API endpoint. The client returns
// an immediate local failure for each GET/POST, visible on the receiver.
// Inject the replies ourselves to control their order.
fn disconnected(url: &str, root: Option<PathBuf>) -> Engine {
    let engine = Engine::new(
        Config {
            base_url: url.into(),
            token: String::new(),
            settings: Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: root,
        },
        || {},
    )
    .unwrap();
    assert!(engine.api.resolve("/").is_none());
    engine
}

fn info(id: &str) -> Object {
    json!({"server_id":id,"capabilities":{"features":["html_form_events"]}})
        .as_object()
        .unwrap()
        .clone()
}

fn peer(url: &str, primary: &FormEventStore) -> Engine {
    let mut peer = disconnected(url, None);
    peer.peer = true;
    peer.form_events_server_info(&info("b"));
    peer.attach_peer_form_events(primary);
    peer
}

fn candidate(url: &str, expected: &str, answer: &Object) -> Engine {
    let mut engine = disconnected(url, None);
    engine.peer = true;
    engine.repair_identity = Some(expected.into());
    engine.form_events_server_info(answer);
    engine
}

fn policy_tag(store: &FormEventStore, key: &str) -> String {
    let request = lock(store).logs[key].delivery.config.unwrap();
    format!("form-events-config:{key}:{request}")
}

fn policy(engine: &mut Engine, tag: &str, field: &str) {
    let config = json!({"artifact_id":FORM, "version":3, "draft_key":field});
    assert!(engine.form_events_json(tag, config.as_object().unwrap()));
}

fn receipt(id: &str) -> Object {
    json!({"artifact_id":FORM, "version":3, "accepted":true, "events":[{"event_id":id, "seq":1}]})
        .as_object()
        .unwrap()
        .clone()
}

// Run only journal wakeups, never the full pump or a network timer.
fn wait_until(engine: &mut Engine, condition: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !condition() {
        let message = engine
            .receiver
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .expect("journal worker completion");
        if let Message::FormEventsDue { key, token } = message
            && token == engine.form_event_token
        {
            engine.form_events_due(&key, token);
        }
    }
}

fn disk(root: &Scratch, key: &str) -> EventLog {
    EventLog::reopen(&root.0.join(key)).unwrap().unwrap()
}

#[test]
fn switching_primary_before_the_first_event_cannot_export_a_previous_draft() {
    let root = Scratch::new();
    let mut app = root.primary();
    let a = app.form_event_store();
    let origin_a = app.form_event_origin();
    let key_a = app.open_form_events(FORM, &json!(3)).unwrap();
    let tag_a = policy_tag(&a, &key_a);
    let private = json!({"items":[{"answer":"only A"}]});
    assert_eq!(
        FormEvents::draft_to(&a, &key_a, &private, &origin_a).unwrap(),
        0
    );
    assert_eq!(
        EventLog::recorded_origin(&root.0.join(&key_a)).unwrap(),
        None
    );

    app.reset_form_events();
    app.base_url = B.into();
    app.form_events_server_info(&info("b"));
    let b = app.form_event_store();
    let origin_b = app.form_event_origin();
    let key_b = app.open_form_events(FORM, &json!(3)).unwrap();
    assert!(!Arc::ptr_eq(&a, &b));
    assert_ne!(key_a, key_b);
    assert!(lock(&b).draft(&key_b, &private, &origin_a).is_err());
    assert!(lock(&a).log(&key_a, &json!({}), FIRST, &origin_b).is_err());
    assert_eq!(lock(&a).draft(&key_a, &private, &origin_a).unwrap(), 0);
    policy(&mut app, &tag_a, "old");
    policy(&mut app, &policy_tag(&b, &key_b), "items");
    wait_until(&mut app, || {
        root.0.join(&key_b).join("events-config.json").exists()
    });
    assert_eq!(lock(&b).logs[&key_b].journal.pending(), 0);
    let public = json!({"items":[{"answer":"only B"}]});
    assert_eq!(
        FormEvents::draft_to(&b, &key_b, &public, &origin_b).unwrap(),
        1
    );

    app.reset_form_events();
    app.base_url = A.into();
    app.form_events_server_info(&info("a"));
    assert!(Arc::ptr_eq(&a, &app.form_event_store()));
    let refresh = policy_tag(&a, &key_a);
    assert_ne!(refresh, tag_a);
    policy(&mut app, &tag_a, "obsolete");
    assert_eq!(policy_tag(&a, &key_a), refresh);
    policy(&mut app, &refresh, "items");
    wait_until(&mut app, || lock(&a).logs[&key_a].journal.pending() == 1);
    for (key, origin, values) in [(&key_a, &origin_a, &private), (&key_b, &origin_b, &public)] {
        let log = disk(&root, key);
        assert_eq!(log.origin(), Some(origin.as_str()));
        assert_eq!(log.cached_draft_key(origin), Some(Some("items".into())));
        let batch = log.batch().unwrap();
        assert_eq!(batch.cursor, 1);
        assert_eq!(batch.body["events"][0]["event"], values["items"][0]);
        let cursor: Value = serde_json::from_slice(
            &std::fs::read(root.0.join(key).join("events-import.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(cursor["origin"], origin.as_str());
    }
}

#[test]
fn one_policy_request_per_open_burst_and_no_stale_success_or_failure() {
    let root = Scratch::new();
    let mut app = root.primary();
    let store = app.form_event_store();
    let key = app.open_form_events(FORM, &json!(3)).unwrap();
    let first = policy_tag(&store, &key);
    for _ in 0..10 {
        assert_eq!(app.open_form_events(FORM, &json!(3)).unwrap(), key);
    }
    let requests: Vec<_> = app
        .receiver
        .try_iter()
        .filter_map(|m| match m {
            Message::Reply(_, ApiReply::Failed { tag, .. }) => Some(tag),
            _ => None,
        })
        .collect();
    assert_eq!(requests.as_slice(), std::slice::from_ref(&first));
    assert!(app.form_events_failure(&first, "offline", 503));
    app.open_form_events(FORM, &json!(3)).unwrap();
    let second = policy_tag(&store, &key);
    assert_ne!(first, second);
    app.form_events_failure(&first, "late", 503);
    policy(&mut app, &first, "old");
    assert_eq!(policy_tag(&store, &key), second);
    policy(&mut app, &second, "new");
    wait_until(&mut app, || {
        root.0.join(&key).join("events-config.json").exists()
    });
    let origin = app.form_event_origin();
    policy(&mut app, &first, "old");
    let draft = json!({"old":[{"owner":"stale"}], "new":[{"owner":"current"}]});
    assert_eq!(lock(&store).draft(&key, &draft, &origin).unwrap(), 1);
    let log = disk(&root, &key);
    assert_eq!(log.cached_draft_key(&origin), Some(Some("new".into())));
    assert_eq!(
        log.batch().unwrap().body["events"][0]["event"]["owner"],
        "current"
    );
}

#[test]
fn same_address_repair_acknowledges_only_the_prefix_even_with_an_old_page() {
    let root = Scratch::new();
    let primary = store(Some(root.0.clone()));
    let mut old = peer(B, &primary);
    let page = old.form_event_store();
    let origin = old.form_event_origin();
    let key = old.open_form_events(FORM, &json!(3)).unwrap();
    let stale_config = policy_tag(&page, &key);
    FormEvents::log_to(&page, &key, &json!({"number":1}), FIRST, &origin).unwrap();
    old.scoped_form_events_changed(&page, &origin, &key);
    let abandoned = lock(&page).logs[&key].delivery.scheduled.unwrap();
    old.form_events_due(&key, abandoned);
    assert!(lock(&page).logs[&key].delivery.in_flight.is_some());

    let mut repaired = candidate(B, "b", &info("b"));
    repaired.accept_form_event_repair(&old, &primary).unwrap();
    repaired.repair_identity = None;
    repaired.attach_peer_form_events(&primary);
    assert!(Arc::ptr_eq(&page, &repaired.form_event_store()));
    assert!(!old.active_journals());
    assert!(lock(&page).logs[&key].delivery.in_flight.is_none());
    let refresh = policy_tag(&page, &key);
    policy(&mut old, &stale_config, "secret");
    assert_eq!(policy_tag(&page, &key), refresh);
    wait_until(&mut repaired, || {
        lock(&page).logs[&key].delivery.scheduled.is_some()
    });
    let live = lock(&page).logs[&key].delivery.scheduled.unwrap();
    assert_ne!(live, abandoned);
    repaired.form_events_due(&key, abandoned);
    assert_eq!(lock(&page).logs[&key].delivery.scheduled, Some(live));
    repaired.form_events_due(&key, live);
    let stale = format!("form-events:{key}:{abandoned}");
    repaired.form_events_json(&stale, &receipt(FIRST));
    assert_eq!(
        lock(&page).logs[&key]
            .delivery
            .in_flight
            .as_ref()
            .unwrap()
            .0,
        live
    );
    lock(&page)
        .log(&key, &json!({"number":2}), SECOND, &origin)
        .unwrap();
    repaired.form_events_json(&format!("form-events:{key}:{live}"), &receipt(FIRST));
    wait_until(&mut repaired, || {
        !lock(&page).logs[&key].delivery.confirming
    });
    let log = disk(&root, &key);
    assert_eq!(log.origin(), Some(origin.as_str()));
    assert_eq!(log.batch().unwrap().ids, [SECOND]);
    assert_eq!(log.batch().unwrap().cursor, 2);
}

#[test]
fn readded_peer_wakes_the_exact_empty_page_even_without_a_listed_row() {
    let root = Scratch::new();
    let primary = store(Some(root.0.clone()));
    let mut original = peer(B, &primary);
    let origin = original.form_event_origin();
    let key = original.open_form_events(FORM, &json!(3)).unwrap();
    let page = original.form_event_store();
    drop(original);
    let mut added = peer(B, &primary);
    assert!(Arc::ptr_eq(&added.form_event_store(), &page));
    FormEvents::log_to(&page, &key, &json!({"after":"re-add"}), FIRST, &origin).unwrap();
    added.scoped_form_events_changed(&primary, &origin, &key);
    added.scoped_form_events_changed(&page, "other", &key);
    assert!(lock(&page).logs[&key].delivery.scheduled.is_none());
    added.scoped_form_events_changed(&page, &origin, &key);
    let sent = lock(&page).logs[&key].delivery.scheduled.unwrap();
    added.form_events_due(&key, sent);
    added.form_events_failure(&format!("form-events:{key}:{sent}"), "denied", 403);
    assert!(lock(&page).logs[&key].delivery.stopped);
    drop(added);

    let mut promoted = disconnected(B, Some(root.0.clone()));
    promoted.form_events_server_info(&info("b"));
    assert!(Arc::ptr_eq(&promoted.form_event_store(), &page));
    wait_until(&mut promoted, || {
        lock(&page).logs[&key].delivery.scheduled.is_some()
    });
    let owner = lock(&page);
    let delivery = &owner.logs[&key].delivery;
    assert!(!delivery.stopped);
    assert_eq!(delivery.failures, 0);
    assert_ne!(delivery.scheduled, Some(sent));
}

#[test]
fn restart_drains_legacy_and_scoped_queues_only_for_the_recorded_authority() {
    let root = Scratch::new();
    let origin = format!("b|{B}");
    let form = journal::hash(FORM, &json!(3));
    let paths = journal::locations(&origin, &form);
    assert_eq!(root.0.join(&paths[2]), directory(&root.0, FORM, &json!(3)));
    let old_peer = directory(&root.0.join("peers"), &origin, &Value::Null);
    assert_eq!(
        root.0.join(&paths[1]),
        directory(&old_peer, FORM, &json!(3))
    );
    for (i, key) in paths.iter().enumerate() {
        let mut log = EventLog::open(&root.0.join(key), FORM, &json!(3)).unwrap();
        log.enqueue(&json!({"source":i}), FIRST, &origin, 1)
            .unwrap();
        log.save_draft_key(&origin, Some("only_b")).unwrap();
    }

    let mut a = root.primary();
    let key_a = a.open_form_events(FORM, &json!(3)).unwrap();
    assert!(!paths.contains(&key_a));
    assert!(
        journal::candidates(&root.0, &a.form_event_origin())
            .keys
            .is_empty()
    );
    assert_eq!(
        lock(&a.form_events)
            .draft(
                &key_a,
                &json!({"only_b":[{"private":1}]}),
                &a.form_event_origin()
            )
            .unwrap(),
        0
    );
    let mut b = peer(B, &a.form_event_store());
    let page = b.form_event_store();
    wait_until(&mut b, || {
        let owner = lock(&page);
        paths.iter().all(|key| {
            owner
                .logs
                .get(key)
                .is_some_and(|e| e.delivery.scheduled.is_some())
        })
    });
    assert_eq!(b.open_form_events(FORM, &json!(3)).unwrap(), paths[0]);
    for (i, key) in paths.iter().enumerate() {
        let log = disk(&root, key);
        assert_eq!(log.origin(), Some(origin.as_str()));
        assert_eq!(
            log.batch().unwrap().body["events"][0]["event"]["source"],
            json!(i)
        );
    }
}

#[test]
fn policy_only_legacy_directory_is_reused_by_its_recorded_host() {
    let root = Scratch::new();
    let dir = directory(&root.0, FORM, &json!(3));
    let origin = format!("b|{B}");
    EventLog::open(&dir, FORM, &json!(3))
        .unwrap()
        .save_draft_key(&origin, Some("items"))
        .unwrap();
    let primary = store(Some(root.0.clone()));
    let mut b = peer(B, &primary);
    let key = b.open_form_events(FORM, &json!(3)).unwrap();
    assert_eq!(root.0.join(&key), dir);
    assert_eq!(
        FormEvents::draft_to(
            &b.form_events,
            &key,
            &json!({"items":[{"number":1}]}),
            &origin
        )
        .unwrap(),
        1
    );
    assert_eq!(disk(&root, &key).origin(), Some(origin.as_str()));
    // Even an independent alias for the directory cannot obtain another writer.
    assert!(Journal::open(&root.0, &origin, &key, None).is_err());
}

#[test]
fn changed_url_needs_verified_repair_and_drains_without_reusing_policy() {
    let root = Scratch::new();
    let primary = store(Some(root.0.clone()));
    let mut old = peer(B, &primary);
    let origin = old.form_event_origin();
    let page = old.form_event_store();
    let key = old.open_form_events(FORM, &json!(3)).unwrap();
    FormEvents::log_to(&page, &key, &json!({"source":B}), FIRST, &origin).unwrap();
    policy(&mut old, &policy_tag(&page, &key), "secret");
    wait_until(&mut old, || {
        root.0.join(&key).join("events-config.json").exists()
    });

    let mut unrelated = peer(A, &primary);
    assert_eq!(unrelated.server_id, old.server_id);
    assert!(unrelated.sender_for(&key).is_none());
    unrelated.scoped_form_events_changed(&page, &origin, &key);
    assert!(old.active_journals());
    drop(unrelated);

    let replacement = info("b");
    assert!(clarp_net::probe::same_host(&replacement, "b"));
    let mut accepted = candidate(A, "b", &replacement);
    accepted.attach_peer_form_events(&primary);
    assert!(!accepted.active_journals());
    assert!(old.active_journals());
    accepted.accept_form_event_repair(&old, &primary).unwrap();
    accepted.repair_identity = None;
    accepted.attach_peer_form_events(&primary);
    assert!(Arc::ptr_eq(&accepted.sender_for(&key).unwrap(), &page));
    assert!(!old.active_journals());
    wait_until(&mut accepted, || {
        lock(&page).logs[&key].delivery.scheduled.is_some()
    });
    let new_key = accepted.open_form_events(FORM, &json!(3)).unwrap();
    assert_ne!(new_key, key);
    assert_eq!(
        FormEvents::draft_to(
            &accepted.form_events,
            &new_key,
            &json!({"secret":[{"private":1}]}),
            &accepted.form_event_origin()
        )
        .unwrap(),
        0
    );
    assert_eq!(disk(&root, &key).origin(), Some(origin.as_str()));
    drop(accepted);
    // Disabling all Hosts can discard the repaired engine before its
    // first timer fires. Re-adding the verified address still owes the old queue.
    let mut added = peer(A, &primary);
    assert!(Arc::ptr_eq(&added.sender_for(&key).unwrap(), &page));
    wait_until(&mut added, || {
        lock(&page).logs[&key].delivery.scheduled.is_some()
    });
}

#[test]
fn relaunch_revalidates_a_repaired_legacy_queue_before_the_first_retry() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let root = Scratch::new();
    let origin = format!("b|{B}");
    let key = journal::locations(&origin, &journal::hash(FORM, &json!(3)))[1].clone();
    let payload = json!({"source":B,"answer":"kept at the old address"});
    let mut replacement = info("renamed");
    replacement.insert("previous_server_ids".into(), json!(["b"]));
    let (writer, old_store) = {
        let dir = root.0.join(&key);
        EventLog::open(&dir, FORM, &json!(3))
            .unwrap()
            .save_draft_key(&origin, Some("old_only"))
            .unwrap();
        let primary = store(Some(root.0.clone()));
        let mut old = peer(B, &primary);
        let page = old.form_event_store();
        assert_eq!(old.open_form_events(FORM, &json!(3)).unwrap(), key);
        FormEvents::log_to(&page, &key, &payload, FIRST, &origin).unwrap();
        let writer = Arc::downgrade(&lock(&page).logs[&key].journal);
        let mut accepted = candidate(A, "b", &replacement);
        accepted.accept_form_event_repair(&old, &primary).unwrap();
        // Quit even before peer_identified can attach the replacement.
        (writer, Arc::downgrade(&page))
    };
    assert!(writer.upgrade().is_none());
    assert!(old_store.upgrade().is_none());
    let marker = root.0.join("pending-repairs.json");
    assert!(marker.is_file());
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&marker).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let expected = disk(&root, &key).batch().unwrap();
    assert_eq!(expected.ids, [FIRST]);
    assert_eq!(expected.body["events"][0]["event"], payload);

    // Neither matching address alone, matching id alone, nor a new id
    // that has stopped attesting to the original identity is sufficient.
    for (url, answer) in [
        (A, info("b")),
        ("https://unrelated.invalid", replacement.clone()),
        (A, info("renamed")),
    ] {
        let mut wrong = disconnected(url, Some(root.0.clone()));
        wrong.form_events_server_info(&answer);
        assert!(wrong.active_journals());
        assert!(lock(&wrong.form_events).predecessors.is_empty());
        assert!(wrong.sender_for(&key).is_none());
    }
    assert_eq!(disk(&root, &key).batch().unwrap(), expected);

    let mut live = disconnected(A, Some(root.0.clone()));
    assert!(live.sender_for(&key).is_none());
    live.form_events_server_info(&replacement);
    let source = lock(&live.form_events).predecessors[0].clone();
    assert_eq!(lock(&source).origin, origin);
    assert_eq!(live.form_event_origin(), format!("renamed|{A}"));
    assert!(!Arc::ptr_eq(&live.form_events, &source));
    wait_until(&mut live, || {
        lock(&source)
            .logs
            .get(&key)
            .is_some_and(|e| e.delivery.scheduled.is_some())
    });
    assert!(Arc::ptr_eq(&live.sender_for(&key).unwrap(), &source));
    assert!(lock(&source).logs[&key].delivery.config.is_none());
    let revoked = lock(&source).logs[&key].delivery.scheduled.unwrap();
    live.form_events_server_info(&info("renamed"));
    live.form_events_due(&key, revoked);
    assert!(live.sender_for(&key).is_none());
    assert!(lock(&source).logs[&key].delivery.in_flight.is_none());
    live.form_events_server_info(&replacement);
    wait_until(&mut live, || {
        lock(&source).logs[&key].delivery.scheduled.is_some()
    });
    let token = lock(&source).logs[&key].delivery.scheduled.unwrap();
    assert_ne!(token, revoked);
    live.form_events_due(&key, token);
    let tag = format!("form-events:{key}:{token}");
    assert!(live.receiver.try_iter().any(|message| matches!(
        message, Message::Reply(_, ApiReply::Failed { tag: sent, status: 0, .. }) if sent == tag
    )));
    assert_eq!(
        lock(&source).logs[&key]
            .delivery
            .in_flight
            .as_ref()
            .unwrap()
            .1,
        expected
    );
    assert!(live.form_events_json(&tag, &receipt(FIRST)));
    wait_until(&mut live, || !lock(&source).logs.contains_key(&key));
    let log = disk(&root, &key);
    assert_eq!(log.pending(), 0);
    assert_eq!(log.origin(), Some(origin.as_str()));
    assert_eq!(log.cached_draft_key(&origin), Some(Some("old_only".into())));
    assert!(Journal::open(&root.0, &origin, &key, None).is_ok());
}

#[test]
fn stale_or_unverified_candidates_and_failed_persistence_never_move_a_queue() {
    let root = Scratch::new();
    let primary = store(Some(root.0.clone()));
    let mut old = peer(B, &primary);
    let key = old.open_form_events(FORM, &json!(3)).unwrap();
    let origin = old.form_event_origin();
    FormEvents::log_to(&old.form_events, &key, &json!({"owner":B}), FIRST, &origin).unwrap();
    let marker = root.0.join("pending-repairs.json");
    let mut wrong = candidate(A, "b", &info("other"));
    assert!(wrong.accept_form_event_repair(&old, &primary).is_err());
    let mut late = candidate(A, "b", &info("b"));
    late.api.retire_media();
    assert!(late.accept_form_event_repair(&old, &primary).is_err());
    let mut changed = candidate(A, "b", &info("b"));
    changed.base_url = "https://other.invalid".into();
    assert!(changed.accept_form_event_repair(&old, &primary).is_err());
    let mut unrelated = peer(A, &primary);
    unrelated.repair_identity = Some("b".into());
    assert!(unrelated.accept_form_event_repair(&old, &primary).is_err());
    assert!(!marker.exists());

    std::fs::create_dir(&marker).unwrap();
    let mut blocked = candidate(A, "b", &info("b"));
    assert!(blocked.accept_form_event_repair(&old, &primary).is_err());
    blocked.repair_identity = None;
    blocked.attach_peer_form_events(&primary);
    assert!(blocked.sender_for(&key).is_none());
    assert!(Arc::ptr_eq(
        &old.sender_for(&key).unwrap(),
        &old.form_events
    ));
    let log = disk(&root, &key);
    assert_eq!(log.origin(), Some(origin.as_str()));
    assert_eq!(log.batch().unwrap().ids, [FIRST]);
}

#[test]
fn returning_to_the_original_address_cancels_repair_before_new_events() {
    let root = Scratch::new();
    let origin = format!("b|{B}");
    let key = {
        let primary = store(Some(root.0.clone()));
        let mut old = peer(B, &primary);
        let key = old.open_form_events(FORM, &json!(3)).unwrap();
        let page = old.form_event_store();
        FormEvents::log_to(&page, &key, &json!({"n":1}), FIRST, &origin).unwrap();
        let mut moved = candidate(A, "b", &info("b"));
        moved.accept_form_event_repair(&old, &primary).unwrap();
        moved.repair_identity = None;
        moved.attach_peer_form_events(&primary);
        wait_until(&mut moved, || {
            lock(&page).logs[&key].delivery.scheduled.is_some()
        });
        let stale = lock(&page).logs[&key].delivery.scheduled.unwrap();
        let returned = peer(B, &primary);
        assert!(Arc::ptr_eq(&returned.sender_for(&key).unwrap(), &page));
        assert!(moved.sender_for(&key).is_none());
        moved.form_events_due(&key, stale);
        assert!(lock(&page).logs[&key].delivery.in_flight.is_none());
        FormEvents::log_to(&page, &key, &json!({"n":2}), SECOND, &origin).unwrap();
        key
    };
    let primary = store(Some(root.0.clone()));
    let unrelated = peer(A, &primary);
    assert!(lock(&unrelated.form_events).predecessors.is_empty());
    let mut original = peer(B, &primary);
    let store = original.form_event_store();
    wait_until(&mut original, || {
        lock(&store)
            .logs
            .get(&key)
            .is_some_and(|e| e.delivery.scheduled.is_some())
    });
    assert!(Arc::ptr_eq(&original.sender_for(&key).unwrap(), &store));
    assert_eq!(disk(&root, &key).batch().unwrap().ids, [FIRST, SECOND]);
}

#[test]
fn off_stays_off_for_primary_and_peer() {
    let mut app = disconnected(A, None);
    app.form_events_server_info(&info("a"));
    let mut other = peer(B, &app.form_event_store());
    for engine in [&mut app, &mut other] {
        assert_eq!(
            engine.open_form_events(FORM, &json!(3)).unwrap_err(),
            "event logging is off"
        );
        assert!(engine.receiver.try_recv().is_err());
    }
}

#[test]
fn an_unidentified_queue_is_neither_adopted_nor_repaired_under_a_policy() {
    let root = Scratch::new();
    let dir = directory(&root.0, FORM, &json!(3));
    let origin = format!("a|{A}");
    let log = EventLog::open(&dir, FORM, &json!(3)).unwrap();
    log.save_draft_key(&origin, Some("items")).unwrap();
    drop(log);
    let outbox = dir.join("events-outbox.jsonl");
    let partial = br#"{"event_id":"unfinished""#;
    std::fs::write(&outbox, partial).unwrap();
    let mut app = root.primary();
    let key = app.open_form_events(FORM, &json!(3)).unwrap();
    assert_ne!(root.0.join(&key), dir);
    assert!(journal::candidates(&root.0, &origin).keys.is_empty());
    assert_eq!(
        std::fs::read(&outbox).unwrap().as_slice(),
        partial.as_slice()
    );
    assert_eq!(
        FormEvents::draft_to(
            &app.form_events,
            &key,
            &json!({"items":[{"private":1}]}),
            &origin
        )
        .unwrap(),
        0
    );
}

#[test]
fn a_policy_change_imports_the_previous_draft_even_if_a_new_save_beats_the_worker() {
    let root = Scratch::new();
    let mut app = root.primary();
    let key = app.open_form_events(FORM, &json!(3)).unwrap();
    let journal = lock(&app.form_events).logs[&key].journal.clone();
    let draft = json!({"old":[{"n":0}], "latest":[{"n":1}]});
    assert_eq!(journal.draft(&draft).unwrap(), 0);
    assert!(journal.set_policy(Some("old".into())));
    assert!(journal.set_policy(Some("latest".into())));
    assert_eq!(journal.draft(&json!({})).unwrap(), 1);
    journal.apply_policy().unwrap();
    assert!(!journal.set_policy(Some("latest".into())));
    let log = disk(&root, &key);
    assert_eq!(
        log.cached_draft_key(&app.form_event_origin()),
        Some(Some("latest".into()))
    );
    assert_eq!(log.pending(), 1);
    assert_eq!(log.batch().unwrap().body["events"][0]["event"]["n"], 1);
}

#[test]
fn last_page_releases_the_directory_lock_and_draft_while_the_host_stays_live() {
    let root = Scratch::new();
    let mut app = root.primary();
    let owner = app.form_event_store();
    let origin = app.form_event_origin();
    let key = app.open_form_events(FORM, &json!(3)).unwrap();
    assert_eq!(app.open_form_events(FORM, &json!(3)).unwrap(), key);
    let first = policy_tag(&owner, &key);
    assert!(app.form_events_failure(&first, "offline", 503));
    let draft = json!({"notes":[{"answer":"only this page"}]});
    assert_eq!(
        FormEvents::draft_to(&owner, &key, &draft, &origin).unwrap(),
        0
    );
    let writer = Arc::downgrade(&lock(&owner).logs[&key].journal);
    let directory = journal::writer_handle(&root.0.join(&key)).unwrap();
    FormEvents::release_page(&owner, &key);
    assert!(directory.try_lock().is_err());
    assert_eq!(lock(&owner).logs[&key].pages, 1);
    FormEvents::release_page(&owner, &key);
    assert!(app.active_journals());
    assert!(writer.upgrade().is_none());
    assert!(lock(&owner).logs.is_empty());
    assert!(lock(&owner).locations.is_empty());
    directory.try_lock().unwrap();
    drop(directory);

    // A later policy must not import a closed page's previous draft.
    assert_eq!(app.open_form_events(FORM, &json!(3)).unwrap(), key);
    let second = policy_tag(&owner, &key);
    assert_ne!(first, second);
    FormEvents::release_page(&owner, &key);
    policy(&mut app, &first, "ignored");
    assert_eq!(policy_tag(&owner, &key), second);
    policy(&mut app, &second, "notes");
    wait_until(&mut app, || !lock(&owner).logs.contains_key(&key));
    assert!(!EventLog::has_outbox(&root.0.join(&key)).unwrap());
    assert!(root.0.join(&key).join("events-config.json").is_file());
}

#[test]
fn closing_before_policy_and_receipt_keeps_the_draft_until_its_event_drains() {
    let root = Scratch::new();
    let mut app = root.primary();
    let owner = app.form_event_store();
    let origin = app.form_event_origin();
    let key = app.open_form_events(FORM, &json!(3)).unwrap();
    let writer = Arc::downgrade(&lock(&owner).logs[&key].journal);
    let tag = policy_tag(&owner, &key);
    let draft = json!({"items":[{"who":A,"number":1}]});
    assert_eq!(
        FormEvents::draft_to(&owner, &key, &draft, &origin).unwrap(),
        0
    );
    FormEvents::release_page(&owner, &key);
    policy(&mut app, &tag, "items");
    wait_until(&mut app, || {
        lock(&owner).logs[&key].delivery.scheduled.is_some()
    });
    let batch = disk(&root, &key).batch().unwrap();
    assert_eq!(batch.body["events"][0]["event"], draft["items"][0]);
    let timer = lock(&owner).logs[&key].delivery.scheduled.unwrap();
    app.form_events_due(&key, timer);
    assert!(Journal::open(&root.0, &origin, &key, None).is_err());
    assert!(app.form_events_json(
        &format!("form-events:{key}:{timer}"),
        &receipt(&batch.ids[0])
    ));
    wait_until(&mut app, || !lock(&owner).logs.contains_key(&key));
    assert!(writer.upgrade().is_none());
    let reopened = Journal::open(&root.0, &origin, &key, None).unwrap();
    assert_eq!(reopened.pending(), 0);
    reopened.log(&json!({"who":A,"number":2}), SECOND).unwrap();
    assert_eq!(reopened.batch().unwrap().unwrap().cursor, 2);
}

#[test]
fn disconnect_retires_unanswered_policy_without_releasing_another_page() {
    let root = Scratch::new();
    let mut app = root.primary();
    let owner = app.form_event_store();
    let closed = app.open_form_events(FORM, &json!(3)).unwrap();
    let kept = app.open_form_events("still-open", &json!(3)).unwrap();
    let first = policy_tag(&owner, &kept);
    FormEvents::release_page(&owner, &closed);
    app.reset_form_events();
    assert!(!lock(&owner).logs.contains_key(&closed));
    assert_eq!(lock(&owner).logs[&kept].pages, 1);
    app.form_events_server_info(&info("a"));
    assert!(Arc::ptr_eq(&app.form_event_store(), &owner));
    assert_ne!(policy_tag(&owner, &kept), first);
    assert_eq!(lock(&owner).logs.len(), 1);
}

#[test]
fn recovery_finishing_during_reopen_cannot_discard_or_duplicate_a_writer() {
    let root = Scratch::new();
    let origin = format!("a|{A}");
    let version = json!(3);
    let key = journal::locations(&origin, &journal::hash(FORM, &version))[0].clone();
    let owner = shared(root.0.clone(), &origin);
    let page = FormEvents::open(&owner, &key, Some((FORM, &version))).unwrap();
    let worker = FormEvents::open(&owner, &key, None).unwrap();
    assert!(Arc::ptr_eq(&page, &worker));
    drop(page);
    FormEvents::release_page(&owner, &key);
    assert!(Journal::open(&root.0, &origin, &key, Some((FORM, &version))).is_err());
    let both = std::sync::Barrier::new(2);
    let page = std::thread::scope(|threads| {
        threads.spawn(|| {
            both.wait();
            FormEvents::finish(&owner, &key, worker);
        });
        both.wait();
        FormEvents::open(&owner, &key, Some((FORM, &version))).unwrap()
    });
    assert!(Arc::ptr_eq(&page, &lock(&owner).logs[&key].journal));
    assert_eq!(lock(&owner).logs[&key].pages, 1);
    page.log(&json!({"source":"reopen"}), FIRST).unwrap();
    assert_eq!(disk(&root, &key).batch().unwrap().ids, [FIRST]);
}

#[test]
fn cold_open_and_recovery_join_one_writer() {
    for layout in 0..3 {
        check_shared_writer(layout);
    }
}

fn check_shared_writer(layout: usize) {
    let root = Scratch::new();
    let origin = format!("a|{A}");
    let version = json!(3);
    let form = journal::hash(FORM, &version);
    let key = journal::locations(&origin, &form)[layout].clone();
    EventLog::open(&root.0.join(&key), FORM, &version)
        .unwrap()
        .enqueue(&json!({"from":"previous run"}), FIRST, &origin, 1)
        .unwrap();
    let scan = journal::candidates(&root.0, &origin);
    assert!(scan.complete);
    assert_eq!(scan.keys.as_slice(), std::slice::from_ref(&key));
    let page_key = journal::location(&root.0, &origin, &form).unwrap();
    assert_eq!(page_key, key);
    let owner = shared(root.0.clone(), &origin);
    let both = std::sync::Barrier::new(2);
    let (recovery, page) = std::thread::scope(|threads| {
        let worker = threads.spawn(|| {
            both.wait();
            FormEvents::open(&owner, &scan.keys[0], None).unwrap()
        });
        both.wait();
        let page = FormEvents::open(&owner, &page_key, Some((FORM, &version))).unwrap();
        (worker.join().unwrap(), page)
    });
    assert!(Arc::ptr_eq(&recovery, &page));
    let batch = recovery.batch().unwrap().unwrap();
    page.log(&json!({"from":"new page"}), SECOND).unwrap();
    recovery
        .acknowledge(&batch, &Value::Object(receipt(FIRST)))
        .unwrap();
    let remaining = disk(&root, &key);
    assert_eq!(remaining.origin(), Some(origin.as_str()));
    assert_eq!(remaining.batch().unwrap().ids, [SECOND]);
}
