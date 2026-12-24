//! The network runtime stays parked so a reply can land at each boundary
//! between an edit, its delayed lookup and the next dialog.
use super::*;
use crate::connection::forget_order::idle_engine;

fn ask(engine: &mut Engine, path: &str) -> String {
    engine.request_directory_suggestions(path);
    format!(
        "directory-suggestions:{}",
        engine.launch.suggestion_generation
    )
}

fn folders(engine: &mut Engine, tag: &str, path: &str) {
    let response = json!({"matches": [format!("{path}/one"), format!("{path}/two")]});
    engine.handle_json(tag, response.as_object().unwrap());
}

#[test]
fn late_results_and_errors_cannot_replace_identically_named_children() {
    let mut engine = idle_engine("https://workspace.invalid");
    let old = ask(&mut engine, "/old");
    let broken = ask(&mut engine, "/broken");
    let current = ask(&mut engine, "/current");
    assert!(engine.directory_suggestions_loading());
    folders(&mut engine, &current, "/current");
    assert!(!engine.directory_suggestions_loading());
    assert_eq!(
        engine.directory_suggestions(),
        ["/current/one", "/current/two"]
    );

    engine.changes.clear();
    folders(&mut engine, &old, "/old");
    engine.handle_failure(&broken, "old error", 500);
    assert!(
        engine.changes.is_empty(),
        "no model replacement or stale banner"
    );
    assert_eq!(
        engine.directory_suggestions(),
        ["/current/one", "/current/two"]
    );
    assert_eq!(engine.error(), "");

    let latest = ask(&mut engine, "/elsewhere");
    assert!(engine.directory_suggestions().is_empty());
    folders(&mut engine, &old, "/old");
    assert!(engine.directory_suggestions_loading());
    engine.handle_failure(&latest, "This folder cannot be read.", 403);
    assert!(!engine.directory_suggestions_loading());
    assert_eq!(engine.error(), "This folder cannot be read.");
}

#[test]
fn clearing_or_editing_retires_work_in_flight_even_before_the_next_lookup() {
    let mut engine = idle_engine("https://workspace.invalid");
    let first = ask(&mut engine, "/first");
    engine.request_directory_suggestions("  ");
    folders(&mut engine, &first, "/first");
    assert!(engine.directory_suggestions().is_empty());

    let old = ask(&mut engine, "/second");
    engine.load_past_sessions("/second", "claude", false);
    let past = format!("past-sessions:{}", engine.launch.past_sessions_generation);
    engine.load_favorite_paths();
    let favorites = format!("favorite-paths:{}", engine.launch.favorite_generation);
    engine.clear_workspace_results();
    folders(&mut engine, &old, "/second");
    engine.handle_json(
        &past,
        json!({"sessions": [{"id": "old"}]}).as_object().unwrap(),
    );
    engine.handle_json(
        &favorites,
        json!({"paths": ["/favorite"]}).as_object().unwrap(),
    );
    assert!(engine.directory_suggestions().is_empty());
    assert!(!engine.past_sessions_loading());
    assert!(engine.past_sessions().is_empty());
    assert_eq!(engine.favorite_paths(), ["/favorite"]);
}

#[test]
fn a_closed_picker_cannot_populate_the_next_one() {
    let mut engine = idle_engine("https://workspace.invalid");
    let old = ask(&mut engine, "~");
    engine.load_favorite_paths();
    let favorites = format!("favorite-paths:{}", engine.launch.favorite_generation);
    engine.clear_start_choices();
    engine.changes.clear();
    folders(&mut engine, &old, "/stale");
    engine.handle_json(
        &favorites,
        json!({"paths": ["/stale"]}).as_object().unwrap(),
    );
    assert!(engine.directory_suggestions().is_empty());
    assert!(engine.favorite_paths().is_empty());
    assert!(engine.changes.is_empty());
}

#[test]
fn only_reuse_personal_providers_on_their_originating_host() {
    let mut engine = idle_engine("https://workspace.invalid");
    engine.server_info_loaded = true;
    engine.server_id = "one".into();
    let catalog = json!({"providers":{"private":{"label":"Private"}}});
    engine.handle_json("model-catalog", catalog.as_object().unwrap());
    engine.reset_launch_capabilities();
    assert!(engine.model_catalog_pending());
    assert!(engine.fresh_catalog_available());
    engine.server_id = "two".into();
    assert!(!engine.fresh_catalog_available());
    engine.launch_server_info(json!({"server_id":"two"}).as_object().unwrap());
    assert!(engine.launch.catalog.is_empty());
    assert!(!engine.fresh_catalog_available());
    engine.handle_json("model-catalog", catalog.as_object().unwrap());
    engine.reset_launch_capabilities();
    engine.base_url = "https://other.invalid".into();
    assert!(!engine.fresh_catalog_available());
}

fn identify(engine: &mut Engine, id: &str) {
    let tag = format!("server-info:{}", engine.api.media_generation());
    engine.handle_json(&tag, json!({"server_id":id}).as_object().unwrap());
}

fn roster(engine: &mut Engine, path: &str) {
    let tag = format!("snapshot:{}", engine.snapshot_generation);
    let snapshot = json!({"agents":[{"session":"x","agent_id":"same-id","cwd":path}]});
    engine.handle_json(&tag, snapshot.as_object().unwrap());
}

fn reconnect_after_forget() -> Engine {
    let base = "https://workspace.invalid";
    let mut engine = idle_engine(base);
    engine.waiting_for_session_choice = true;
    identify(&mut engine, "a");
    roster(&mut engine, "/old");
    assert_eq!(engine.relaunch_roster_id(), Some("a"));
    assert!(engine.relaunch_roster_ready());
    engine.forget_saved_host(base);
    assert!(engine.saved_hosts().iter().all(|h| h.url != base));
    engine.reconnect();
    assert_eq!(engine.relaunch_roster_id(), Some("a"));
    assert!(!engine.relaunch_roster_ready());
    engine
}

#[test]
fn replacement_retires_in_flight_roster_and_validator_even_after_forget() {
    for unchanged in [false, true] {
        let mut engine = reconnect_after_forget();
        let first = engine.snapshot_generation;
        identify(&mut engine, "b");
        assert!(engine.retiring_snapshot());
        assert_eq!(engine.relaunch_roster_id(), Some("a"));
        assert_eq!(
            engine.relaunch_agent("x").unwrap().working_directory,
            "/old"
        );
        assert!(!engine.relaunch_roster_ready());
        if unchanged {
            engine.handle_not_modified(&format!("snapshot:{first}"));
        } else {
            roster(&mut engine, "/before-confirmation");
        }
        assert!(engine.snapshot_in_flight && engine.snapshot_generation > first);
        assert!(!engine.snapshot_applied && !engine.relaunch_roster_ready());
        assert_eq!(
            engine.relaunch_agent("x").unwrap().working_directory,
            "/old"
        );
        roster(&mut engine, "/new");
        assert!(engine.relaunch_roster_ready());
        assert_eq!(engine.relaunch_roster_id(), Some("b"));
        assert_eq!(
            engine.relaunch_agent("x").unwrap().working_directory,
            "/new"
        );
    }
}

#[test]
fn replacement_cannot_adopt_a_snapshot_that_beat_identity_after_forget() {
    let mut engine = reconnect_after_forget();
    roster(&mut engine, "/previous-host");
    assert_eq!(engine.relaunch_roster_id(), Some("a"));
    assert!(!engine.relaunch_roster_ready());
    let first = engine.snapshot_generation;
    identify(&mut engine, "b");
    assert!(engine.snapshot_in_flight && engine.snapshot_generation > first);
    assert!(!engine.snapshot_applied && !engine.relaunch_roster_ready());
    assert_eq!(engine.relaunch_roster_id(), Some("a"));
    assert_eq!(
        engine.relaunch_agent("x").unwrap().working_directory,
        "/previous-host"
    );
    // Even a matching response to this fresh read needs a body after a change of owner.
    engine.snapshot_last = None;
    engine.handle_not_modified(&format!("snapshot:{}", engine.snapshot_generation));
    assert!(!engine.relaunch_roster_ready());
    roster(&mut engine, "/verified");
    assert!(engine.relaunch_roster_ready());
    assert_eq!(engine.relaunch_roster_id(), Some("b"));
    assert_eq!(
        engine.relaunch_agent("x").unwrap().working_directory,
        "/verified"
    );
}

#[test]
fn relaunch_waits_for_a_post_identity_read_and_accepts_a_validated_304() {
    let mut engine = idle_engine("https://workspace.invalid");
    engine.waiting_for_session_choice = true;
    roster(&mut engine, "/work");
    assert!(!engine.relaunch_roster_ready());
    identify(&mut engine, "a");
    assert!(!engine.relaunch_roster_ready());
    engine.handle_not_modified(&format!("snapshot:{}", engine.snapshot_generation));
    assert!(engine.relaunch_roster_ready());
    assert_eq!(engine.relaunch_roster_id(), Some("a"));
    let old = engine.snapshot_generation;
    engine.reconnect();
    identify(&mut engine, "a");
    engine.handle_not_modified(&format!("snapshot:{old}"));
    assert!(!engine.relaunch_roster_ready());
    let early = engine.snapshot_generation;
    engine.handle_not_modified(&format!("snapshot:{early}"));
    assert!(!engine.relaunch_roster_ready());
    // The parked runtime does not fire the queued snapshot timer.
    engine.snapshot_last = None;
    engine.force_snapshot();
    assert!(engine.snapshot_generation > early);
    engine.handle_not_modified(&format!("snapshot:{}", engine.snapshot_generation));
    assert!(engine.relaunch_roster_ready());
}
