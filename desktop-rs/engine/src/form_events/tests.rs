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
            Message::Reply(ApiReply::Failed { tag, .. }) => Some(tag),
            _ => None,
        })
        .collect();
    assert_eq!(requests, [first.clone()]);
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

    let mut repaired = peer(B, &primary);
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
    assert!(journal::candidates(&root.0, &a.form_event_origin()).is_empty());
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

    let mut accepted = disconnected(A, None);
    accepted.peer = true;
    accepted.repair_identity = Some("b".into());
    let replacement = info("b");
    assert!(clarp_net::probe::same_host(&replacement, "b"));
    accepted.form_events_server_info(&replacement);
    accepted.attach_peer_form_events(&primary);
    assert!(!accepted.active_journals());
    assert!(old.active_journals());
    accepted.accept_form_event_repair(&old, &primary);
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
    assert!(journal::candidates(&root.0, &origin).is_empty());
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
fn cold_open_and_recovery_join_one_writer() {
    let root = Scratch::new();
    let origin = format!("a|{A}");
    let version = json!(3);
    let key = journal::locations(&origin, &journal::hash(FORM, &version))[0].clone();
    EventLog::open(&root.0.join(&key), FORM, &version)
        .unwrap()
        .enqueue(&json!({"from":"previous run"}), FIRST, &origin, 1)
        .unwrap();
    let owner = shared(root.0.clone(), &origin);
    let both = std::sync::Barrier::new(2);
    let (recovery, page) = std::thread::scope(|threads| {
        let worker = threads.spawn(|| {
            both.wait();
            FormEvents::open(&owner, &key, None).unwrap()
        });
        both.wait();
        let page = FormEvents::open(&owner, &key, Some((FORM, &version))).unwrap();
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
