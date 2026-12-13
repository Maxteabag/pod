//! Reorder replies explicitly. The engine's network queue is never pumped.
use super::*;
use crate::Config;
use clarp_core::settings::Settings;
use clarp_net::SseSignal;

fn engine() -> Engine {
    let mut settings = Settings::in_memory();
    clarp_core::prefs::set_text(&mut settings, "modulespreset", "full").unwrap();
    Engine::new(
        Config {
            base_url: "http://127.0.0.1:1".into(),
            token: String::new(),
            settings,
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        },
        || {},
    )
    .unwrap()
}

fn row(revision: u64) -> Value {
    json!({"artifact_id":"watch","type":"native_ui","session":"lab",
        "updated_at":revision,"schema":"pod_ui_v1","revision":revision,
        "spec":{"blocks":[{"body":"Status"}]}})
}

fn event(e: &mut Engine, kind: &str) {
    let event = json!({"type":kind, "artifact_id":"watch"});
    e.handle_sse(SseSignal::Event(event.as_object().unwrap().clone()));
}

fn identify(e: &mut Engine, host: &str) {
    let info = json!({"server_id":host,"name":"Test Host"});
    let tag = format!("server-info:{}", e.api.media_generation());
    e.handle_json(&tag, info.as_object().unwrap());
}

fn list_tag(e: &Engine) -> String {
    let feed = &e.updates.feeds[Feed::Artifacts as usize];
    assert!(feed.pending);
    format!("updates:artifacts:{}:{}", feed.generation, e.updates.host_epoch)
}

#[test]
fn removed_card_rejects_older_item_and_list_even_when_the_id_is_reused() {
    let mut e = engine();
    e.patch_artifact("watch", Some(row(9)));
    e.request_list(Feed::Artifacts, true);
    event(&mut e, "artifact-updated");
    event(&mut e, "artifact-updated");
    let old = e.updates.items_pending["watch"].tag.clone();
    assert!(e.updates.items_pending["watch"].again);
    e.open_native_canvas(&row(9));
    event(&mut e, "artifact-deleted");
    assert!(e.native_canvas().is_none());
    assert!(e.updates.items_pending.is_empty());

    let stale = json!({"artifact": row(10)});
    assert!(e.panels_json(&old, stale.as_object().unwrap()));
    let list = json!({"artifacts":[row(9)]});
    assert!(e.panels_json(&list_tag(&e), list.as_object().unwrap()));
    assert!(e.artifact_by_id("watch").is_none());

    event(&mut e, "artifact-created");
    let new = e.updates.items_pending["watch"].tag.clone();
    assert_ne!(old, new);
    assert!(e.panels_failure(&old, "gone", 404));
    assert!(e.panels_json(&old, stale.as_object().unwrap()));
    assert!(e.artifact_by_id("watch").is_none());
    assert_eq!(e.updates.items_pending["watch"].tag, new);
    let fresh = json!({"artifact":row(1)});
    assert!(e.panels_json(&new, fresh.as_object().unwrap()));
    assert_eq!(e.artifact_by_id("watch").unwrap()["revision"], 1);
    assert!(e.updates.items_pending.is_empty());
}

#[test]
fn reconnect_releases_abandoned_work_and_checks_a_lost_discard_receipt_by_reading() {
    let mut e = engine();
    identify(&mut e, "one");
    e.load_updates();
    e.load_updates();
    let old_list = list_tag(&e);
    e.patch_artifact("watch", Some(row(2)));
    event(&mut e, "artifact-updated");
    event(&mut e, "artifact-updated");
    let old_item = e.updates.items_pending["watch"].tag.clone();
    e.discard_library_artifact("lab", "watch", 2);
    let old_write = e.updates.discards["watch"].tag.clone().unwrap();
    assert!(e.library_discard_pending("lab", "watch"));
    assert!(!e.updates.item_overrides.is_empty());

    e.reconnect();
    assert!(
        e.updates
            .feeds
            .iter()
            .all(|s| !s.pending && s.owed == Owed::User && s.throttle.is_none())
    );
    assert!(e.updates.items_pending.is_empty() && e.updates.item_overrides.is_empty());
    assert!(!e.library_discard_pending("lab", "watch"));
    assert!(e.artifact_host_scope("lab").is_none());
    identify(&mut e, "one");
    let new_list = list_tag(&e);
    let check = e.updates.items_pending["watch"].tag.clone();
    assert_ne!(new_list, old_list);
    assert_ne!(check, old_item);
    assert!(e.updates.discards["watch"].tag.is_none());
    assert!(e.panels_failure(&old_list, "late", 500));
    assert!(e.panels_failure(&old_item, "gone", 404));
    assert!(e.panels_json(&old_write, &Object::new()));
    assert!(e.library_artifact("watch", "lab").is_some());
    assert_eq!(list_tag(&e), new_list);
    assert_eq!(e.updates.items_pending["watch"].tag, check);

    assert!(e.panels_failure(&check, "gone", 404));
    let stale = json!({"artifacts":[row(2)]});
    assert!(e.panels_json(&new_list, stale.as_object().unwrap()));
    assert!(e.artifact_by_id("watch").is_none());
    assert!(e.updates.discards.is_empty() && e.updates.items_pending.is_empty());
    // Both other feeds were requested manually before the disconnect.
    // The reconnected Host must satisfy those reads too.
    for feed in [Feed::Attention, Feed::Jobs] {
        let state = &e.updates.feeds[feed as usize];
        assert!(state.pending);
        let tag = format!("updates:{}:{}:{}", feed.name(), state.generation, e.updates.host_epoch);
        assert!(e.panels_json(&tag, &Object::new()));
    }
    assert!(!e.updates_loading());
    e.load_artifacts_library();
    assert_ne!(list_tag(&e), new_list);
    event(&mut e, "artifact-created");
    assert!(e.updates.items_pending.contains_key("watch"));
}

#[test]
fn reconnect_keeps_controls_inert_until_identity_returns_and_drops_a_replacement_host() {
    let mut e = engine();
    identify(&mut e, "one");
    e.patch_artifact("watch", Some(row(5)));
    e.open_native_canvas(&row(5));
    let scope = e.native_canvas().unwrap().scope.clone();
    e.reconnect();
    assert!(e.native_canvas().unwrap().busy());
    assert!(e.native_session("lab").is_none());
    identify(&mut e, "one");
    let canvas = e.native_canvas().unwrap();
    assert_eq!(canvas.scope, scope);
    assert!(canvas.loading() && !canvas.busy());
    assert_eq!(e.native_session("lab").as_deref(), Some("lab"));

    e.discard_library_artifact("lab", "watch", 5);
    let lost = e.updates.discards["watch"].tag.clone().unwrap();
    e.reconnect();
    identify(&mut e, "two");
    assert!(e.native_canvas().is_none());
    assert!(e.updates.discards.is_empty() && e.updates.items_pending.is_empty());
    assert!(e.artifact_by_id("watch").is_none());
    e.patch_artifact("watch", Some(row(1)));
    e.discard_library_artifact("lab", "watch", 1);
    assert!(e.panels_json(&lost, &Object::new()));
    assert!(e.panels_failure(&lost, "late", 409));
    assert_eq!(e.artifact_by_id("watch").unwrap()["revision"], 1);
    assert!(e.library_discard_pending("lab", "watch"));
}

#[test]
fn closing_the_canvas_does_not_abandon_an_interrupted_discard_check() {
    let mut e = engine();
    identify(&mut e, "one");
    e.patch_artifact("watch", Some(row(5)));
    e.open_native_canvas(&row(5));
    e.discard_library_artifact("lab", "watch", 5);
    e.reconnect();
    identify(&mut e, "one");
    assert!(e.native_canvas().unwrap().loading());
    assert!(e.updates.items_pending.is_empty());
    e.close_native_canvas();
    let check = e.updates.items_pending["watch"].tag.clone();
    assert!(e.panels_failure(&check, "gone", 404));
    assert!(e.updates.discards.is_empty() && e.artifact_by_id("watch").is_none());
}

#[test]
fn reconnect_restarts_a_manual_library_even_with_the_updates_feed_off() {
    let mut e = engine();
    clarp_core::prefs::set_text(e.settings_mut(), "modulespreset", "minimal").unwrap();
    e.reconcile_features();
    identify(&mut e, "one");
    assert!(!e.needs_artifacts_and_attention_feed());
    e.load_artifacts_library();
    e.load_artifacts_library();
    let old = list_tag(&e);
    e.reconnect();
    identify(&mut e, "one");
    let new = list_tag(&e);
    assert_ne!(old, new);
    e.load_artifacts_library();
    assert!(e.panels_json(&new, &Object::new()));
    let manual = list_tag(&e);
    assert_ne!(new, manual);
    let list = json!({"artifacts":[row(1)]});
    assert!(e.panels_json(&manual, list.as_object().unwrap()));
    assert!(!e.updates_loading());
    assert_eq!(e.artifact_by_id("watch").unwrap()["revision"], 1);
    e.open_native_canvas(&row(1));
    event(&mut e, "artifact-deleted");
    assert!(e.native_canvas().is_none() && e.artifact_by_id("watch").is_none());
    assert!(!e.updates_loading());
    assert_eq!(e.updates.feed(Feed::Attention).generation, 0);
}
