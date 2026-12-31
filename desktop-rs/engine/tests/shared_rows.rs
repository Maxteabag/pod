//! An artifact an organization keeps has a row here like any other, and no
//! Host is ever asked about it, nor about a teammate's chat.

mod common;

use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::org_client::OrgKey;
use clarp_core::proactive::{Choice, Kind};
use clarp_engine::{Engine, Hydration, KeptBy, Keeper};
use common::{Driver, Host};
use serde_json::{Value, json};

const SHARED: &str = "shared:1";
const TEAMMATE: &str = "teammate:0";
/// No Host has a file under this name, so that asking one for it shows.
const FILE: &str = "/media/med_shared";

/// An organization that nobody is signed in to, so that no file is read.
fn keeper(name: &str) -> Keeper {
    let org = OrgKey::new(&format!("org_{name}"), &format!("https://{name}.example.test"));
    Keeper { by: KeptBy::Organization(org), scope: format!("{name} art_1"), files: None }
}

fn alpha() -> Keeper {
    keeper("alpha")
}

fn podcast(revision: i64) -> Value {
    json!({
        "artifact_id": SHARED, "session": SHARED, "type": "audio", "status": "ready", "title": "Lake podcast",
        "url": "/v1/media/med_shared", "revision": revision, "created_at": 10, "updated_at": 10 + revision,
    })
}

/// Everything that could tell a Host about `name`, taken for an artifact's
/// and for a chat's.
fn ask_everything(engine: &mut Engine, name: &str) {
    // What an artifact's name can be given to.
    engine.fetch_artifact(name);
    engine.request_playback_artifact(name);
    engine.fetch_artifact_bytes(name, "poster", FILE);
    engine.need_artifact(name);
    engine.need_selected_artifact(name, name);
    engine.preview_html_body(name, name);
    engine.set_artifact_in_view(Some(name));
    engine.set_report_in_view(Some(name), Some(name));
    engine.set_report_in_view(None, None);
    engine.release_artifact(name);
    engine.discard_artifact(name, 11);
    engine.discard_library_artifact(name, name, 11);
    engine.submit_html_form(name, json!("1"), json!({"answer": "yes"}));
    engine.send_decision(name, "dec_1", "resolve", json!({"choice": "yes"}), 1);
    engine.end_handoff(name, true);
    engine.want_render_spec(name, 11);
    engine.retry_render_spec(name);
    engine.send_render_spec(name);
    engine.press_render_spec_button(name, "go");
    engine.fetch_story_media(name, name, "slide", FILE);
    engine.open_native_canvas(&json!({"artifact_id": name, "session": name, "type": "native_ui", "revision": 1}));
    engine.close_native_canvas();
    let host = engine.base_url().to_owned();
    engine.fetch_transcript_image(name, &host, FILE);
    engine.fetch_inline_picture(name, &host, FILE);

    // And what a chat's can be.
    engine.load_publications(name);
    engine.ensure_publications(name);
    engine.load_older_publications(name);
    engine.load_agent_profile(name);
    engine.load_prompt_history(name, false);
    engine.agent_details(name);
    engine.load_voices(name);
    engine.choose_voice(name, "voice_1");
    engine.preview_voice(name, "bob", "voice_1");
    engine.load_media(name);
    engine.set_agent_proactive(name, Kind::Lingering, Choice::On);
    engine.prefetch_chat(name);
    engine.set_chat_view(name, "conversation");
    engine.toggle_chat_view(name);
    engine.start_backend_sign_in(name, "codex");
    engine.read_saved_chats(name);
    engine.switch_chat(name, "older");
    engine.avatar_source(name);
    engine.agent_skills(name, true);
    engine.load_skills_and_mcp(name);
    engine.branch_from(name, None);
    engine.set_chat_coordination(name, "all");
    engine.show_coordination(name);
    engine.load_turn_queue(name);
    engine.open_transit(name);
    engine.release_agent(name);
    engine.set_agent_heartbeat(name, true);
    engine.set_agent_push_muted(name, true);
    engine.rename_agent(name, "bob");
    engine.set_agent_llm(name, "model", "high");
    engine.compact_session(name);
    engine.set_agent_mcp(name, &["notes".to_owned()]);
    engine.retry_failed_message(name, "m1");
    engine.load_assignment_contacts(name);
    engine.request_contact_assignment(name, true);
    engine.assign_contact(name, "create", "bob");
    engine.open_agent_terminal(name);
    engine.load_tool_details(name, "m1");
    engine.record_interaction(name);
    engine.read_visible_chat(name);
    engine.set_agent_archived(name, true);
    let session = Session::new(name);
    engine.select(&session);
    engine.send_to(&session, "for a person", false);
    engine.stop_session(&session);
}

/// What a Host was told that names `name`, or asks for the file.
fn told(host: &Host, name: &str) -> Vec<String> {
    let encoded = name.replace(':', "%3A");
    let lines = host.log().into_iter().map(|line| line.to_string());
    lines.filter(|line| [name, &encoded, FILE, "for a person"].iter().any(|words| line.contains(words))).collect()
}

#[test]
fn no_host_is_asked_about_what_only_an_organization_has() {
    let host = Host::start("shared-rows");
    let mut driver = Driver::new(&host.base);
    driver.connect();

    // The same calls do reach a Host when they name what it has.
    ask_everything(&mut driver.engine, "mike");
    driver.settle(Duration::from_millis(600));
    let paths: std::collections::BTreeSet<_> = host.log().iter()
        .filter(|line| line.to_string().contains("mike"))
        .map(|line| format!("{} {}", line["method"], line["path"])).collect();
    assert!(paths.len() > 20, "only {paths:?}");
    assert!(!told(&host, "mike").iter().all(|line| !line.contains(FILE)), "a file is asked for");

    let before = host.log().iter().filter(|line| line.to_string().contains(FILE)).count();
    driver.engine.show_shared(SHARED, &alpha(), podcast(1), None);
    for name in [SHARED, TEAMMATE] {
        ask_everything(&mut driver.engine, name);
    }
    driver.settle(Duration::from_millis(600));
    for name in ["shared:", "teammate:"] {
        let said: Vec<_> = told(&host, name).into_iter().filter(|line| line.contains(name) || line.contains(&name.replace(':', "%3A"))).collect();
        assert!(said.is_empty(), "{name} was told to a Host: {said:#?}");
    }
    assert_eq!(host.log().iter().filter(|line| line.to_string().contains(FILE)).count(), before, "no Host is asked for its file");
}

#[test]
fn a_shared_artifact_is_looked_up_like_any_other() {
    let host = Host::start("shared-row");
    let mut driver = Driver::new(&host.base);
    driver.connect();
    let engine = &mut driver.engine;
    assert!(engine.artifact_by_id(SHARED).is_none());
    assert_eq!(engine.artifact_hydration(SHARED), Hydration::Unknown);

    engine.show_shared(SHARED, &alpha(), podcast(1), None);
    assert!(engine.shared_keeper(SHARED) == Some(&alpha()));
    assert_eq!(engine.artifact_host_scope(SHARED).as_deref(), Some("alpha art_1"));
    assert_eq!(engine.artifact_by_id(SHARED).unwrap()["title"], "Lake podcast");
    let (row, hydration, origin) = engine.selected_report_row(SHARED, SHARED).unwrap();
    assert_eq!((row["revision"].as_i64(), hydration, origin), (Some(1), Hydration::Ready, ""));
    assert!(engine.selected_report_row("rachel", SHARED).is_none(), "it is no agent's");
    assert!(engine.form_owner(SHARED).is_none(), "and no Host's");
    assert!(engine.media_pairing_for(SHARED).is_none(), "whose files nobody can read while nobody is signed in");
    assert!(engine.endpoint_for(SHARED).is_none());
    assert!(engine.artifact_preview_source(SHARED).is_none());
    assert!(engine.playback_place_endpoint(SHARED).is_none());

    // What was left out of a list is read by the organization's own part.
    let mut told_of = podcast(2);
    told_of["type"] = json!("document");
    told_of["content_omitted"] = json!({"reason": "summary"});
    engine.show_shared(SHARED, &alpha(), told_of.clone(), None);
    assert_eq!(engine.artifact_hydration(SHARED), Hydration::Loading);
    assert_eq!(engine.need_artifact(SHARED), Hydration::Loading);
    assert!(!engine.pin_shared(SHARED, "shared:2"), "nobody reads half of it");
    engine.show_shared(SHARED, &alpha(), told_of, Some("org-alpha could not be reached".into()));
    assert_eq!(engine.artifact_hydration(SHARED), Hydration::Failed("org-alpha could not be reached".into()));

    engine.show_shared(SHARED, &alpha(), podcast(3), None);
    assert_eq!(engine.artifact_hydration(SHARED), Hydration::Ready);
    // How something went with it stands on its card, as with one's own.
    engine.set_artifact_status(SHARED, "Saved");
    assert_eq!(engine.artifact_status(SHARED), "Saved");

    engine.forget_shared(SHARED);
    assert!(engine.artifact_by_id(SHARED).is_none());
    assert!(engine.shared_keeper(SHARED).is_none());
    assert_eq!(engine.artifact_status(SHARED), "", "nothing of it is left");
}

#[test]
fn whoever_reads_a_version_keeps_it_when_a_newer_one_arrives() {
    let host = Host::start("shared-pin");
    let mut driver = Driver::new(&host.base);
    let engine = &mut driver.engine;
    engine.show_shared(SHARED, &alpha(), podcast(1), None);
    assert!(engine.pin_shared(SHARED, "shared:2"));
    engine.show_shared(SHARED, &alpha(), podcast(2), None);
    let (now, read) = (engine.artifact_by_id(SHARED).unwrap(), engine.artifact_by_id("shared:2").unwrap());
    assert_eq!((now["revision"].as_i64(), read["revision"].as_i64()), (Some(2), Some(1)));
    assert_eq!((read["artifact_id"].as_str(), read["session"].as_str()), (Some("shared:2"), Some("shared:2")), "it is asked for by its own name");
    assert_eq!(engine.artifact_host_scope("shared:2"), engine.artifact_host_scope(SHARED), "and is the same artifact");

    let mut names: Vec<_> = engine.shared_names().collect();
    names.sort_unstable();
    assert_eq!(names, [SHARED, "shared:2"]);
    assert!(!engine.pin_shared("shared:7", "shared:8") && !engine.pin_shared(SHARED, "report-1"));
    engine.forget_shared("shared:2");
    assert!(engine.artifact_by_id(SHARED).is_some(), "the one on its card stays");
}

#[test]
fn what_an_organization_keeps_goes_with_it() {
    let host = Host::start("shared-left");
    let mut driver = Driver::new(&host.base);
    let beta = keeper("beta");
    driver.engine.show_shared("shared:1", &alpha(), podcast(1), None);
    driver.engine.show_shared("shared:2", &beta, json!({"artifact_id": "shared:2", "session": "shared:2", "type": "document"}), None);
    driver.engine.forget_shared_of(alpha().org().unwrap());
    assert!(driver.engine.artifact_by_id("shared:1").is_none());
    assert!(driver.engine.artifact_by_id("shared:2").is_some());
    // A name of a Host's artifact is never taken over.
    driver.engine.show_shared("report-1", &beta, json!({"artifact_id": "report-1", "session": "report-1", "type": "document"}), None);
    assert!(driver.engine.artifact_by_id("report-1").is_none());
}
