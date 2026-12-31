//! Exercise the same merged feed and session selection used by the desktop.
#[path = "../../engine/tests/common/mod.rs"]
mod common;

use chrono::Utc;
use clarp_core::chat_key::Session;
use clarp_core::features::DesktopFeatureRegistry;
use clarp_presenter::artifacts_library::{ArtifactFilter, project_artifacts_library};
use clarp_presenter::badges::project_nav_badges;
use common::{Driver, Host};
use serde_json::json;

#[test]
fn switching_chats_changes_the_header_but_not_the_library_badge() {
    let host = Host::start("artifact-badges");
    host.control("/__control/stream", json!({"seed": [
        {"session":"rachel", "artifact_id":"one", "type":"document"},
        {"session":"rachel", "artifact_id":"two", "type":"plan"},
        {"session":"other", "artifact_id":"three", "type":"report"},
        {"session":"other", "artifact_id":"ci", "type":"workflow_run"}
    ]}));
    let mut driver = Driver::new(&host.base);
    driver.connect();
    driver.until("artifact feed", |e| e.update_artifacts().len() == 4);
    let engine = &mut driver.engine;
    let mut registry = DesktopFeatureRegistry::from_catalog();
    registry.reconcile_for_settings(engine.settings(), None, &[]);
    let filtered = project_artifacts_library(engine, ArtifactFilter::Plans, "rachel", None, Utc::now());
    assert_eq!(filtered.items.len(), 1);
    assert_eq!(filtered.total_count, 3, "the library omits chat-only workflow runs");
    for (session, header) in [("rachel", 2), ("mike", 0), ("rachel", 2)] {
        engine.select(&Session::new(session));
        assert_eq!(engine.selected_session(), session);
        assert_eq!(engine.artifacts_for_session(engine.selected_session()).len(), header);
        assert_eq!(project_nav_badges(&registry, engine).artifacts, filtered.total_count);
    }
}
