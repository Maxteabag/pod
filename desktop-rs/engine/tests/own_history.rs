//! What an artifact was before, on the computer that keeps it: read, looked
//! at and brought back, against the fake Host.

mod common;
#[path = "common/history.rs"]
mod panel;

use std::time::Duration;

use clarp_core::org_client::ArtifactEdit;
use clarp_core::versions::Author;
use clarp_engine::history::Outcome;
use clarp_core::render_spec::Answer;
use clarp_engine::{Engine, FormState, NativeCommand, TranscriptImageReply, Unsaved};
use clarp_net::history::HistoryProblem;
use common::{Driver, Host};
use panel::Panel;
use serde_json::{Value, json};

const HISTORY: &str = "/__control/artifact-history";

fn counts(engine: &Engine, id: &str) -> Option<u64> {
    engine.artifact_row(id)?["history_revision"].as_u64()
}

/// `host` has this plan now, and nothing else.
fn has(host: &Host, id: &str) {
    host.control("/__control/artifacts", json!({"artifacts": [{"artifact_id": id, "type": "document", "title": "Lakes", "summary": "",
        "content": "One boat.", "session": "rachel", "agent_id": "a1", "created_at": 1000, "updated_at": 1000, "status": "ready"}]}));
}

/// A Host that keeps what its artifacts were, with a plan that was changed
/// once, and an engine that knows of it.
fn changed_once(name: &str) -> (Host, Driver) {
    let host = Host::start(name);
    host.control(HISTORY, json!({"on": true}));
    host.control("/__control/artifact-sharing", json!({"hears_agents": true}));
    has(&host, "lakes");
    host.control(HISTORY, json!({"id": "lakes", "set": {"payload": {"content": "Two boats."}, "version_label": "v2"}, "author": "agent:Rachel"}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("the plan", |engine| counts(engine, "lakes") == Some(2));
    (host, d)
}

fn opened(d: &Driver, id: &str) -> Panel {
    Panel::of(d.engine.history_of(id, false).expect("it has a history"))
}

#[test]
fn an_earlier_version_is_looked_at_and_brought_back() {
    let (host, d) = changed_once("own-history");
    let mut panel = opened(&d, "lakes");
    let rows: Vec<_> = panel.versions().page.versions.iter().map(|version| (version.number, version.label.as_str(), version.author.clone())).collect();
    let rachel = Author::Agent { name: "Rachel".into(), owner: None };
    assert_eq!(rows, [(2, "v2", rachel.clone()), (1, "", rachel)]);

    let row = panel.looks_at(1, "shared:7:1").row.clone().unwrap();
    assert_eq!((&row["artifact_id"], &row["content"], &row["title"], &row["type"]), (&json!("shared:7:1"), &json!("One boat."), &json!("Lakes"), &json!("document")));

    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Restored { number: 1, before: 2 });
    let newest = panel.versions().page.versions[0].clone();
    assert_eq!((newest.number, newest.restored_from, newest.author), (3, Some(1), Author::Me));
    panel.history.restore(2);
    assert_eq!(panel.told(), Outcome::Restored { number: 2, before: 3 });
    let asked: Vec<Value> = host.requests("POST", "/artifacts/lakes/restore").iter().map(|request| request["body"].clone()).collect();
    assert_eq!(asked, [json!({"revision": 1, "expected_revision": 2}), json!({"revision": 2, "expected_revision": 3})]);
}

/// It does what the person would, and its computer hears that an agent asks.
#[test]
fn an_agent_brings_a_version_back_as_itself() {
    let (host, d) = changed_once("own-agent");
    let mut panel = opened(&d, "lakes");
    for (number, agent) in [(1, true), (2, false)] {
        panel.history.through(d.engine.history_of("lakes", agent).unwrap());
        panel.history.restore(number);
        assert_eq!(panel.told(), Outcome::Restored { number, before: number + 1 });
    }
    let marks: Vec<Value> = host.requests("POST", "/artifacts/lakes/restore").iter().map(|request| request["agent_action"].clone()).collect();
    assert_eq!(marks, [json!("1"), json!(null)]);
}

/// The list of artifacts hears of a new version by itself, so that whoever
/// shows one can offer it.
#[test]
fn a_change_makes_a_new_version_and_says_who_was_first() {
    let (host, mut d) = changed_once("own-change");
    let mut panel = opened(&d, "lakes");
    panel.history.save(ArtifactEdit { content: Some("Three boats.".into()), ..ArtifactEdit::on(2) });
    assert_eq!(panel.told(), Outcome::Saved { current: 3, with: None });
    d.until("the row counts it", |engine| counts(engine, "lakes") == Some(3));

    host.control(HISTORY, json!({"id": "lakes", "set": {"payload": {"content": "No boats."}}, "author": "agent:Rachel"}));
    panel.history.save(ArtifactEdit { content: Some("Four boats.".into()), ..ArtifactEdit::on(3) });
    assert_eq!(panel.told(), Outcome::Clash { current: 4, places: Vec::new() });
    let first = panel.versions().page.version(4).map(|version| version.author.clone());
    assert_eq!(first, Some(Author::Agent { name: "Rachel".into(), owner: None }));
}

/// What somebody wrote in it waits under the computer that keeps it and its
/// ID, whoever asks and however often the app was started.
#[test]
fn what_is_written_in_an_artifact_waits_under_its_own_name() {
    let (host, mut d) = changed_once("own-text");
    let lakes = d.engine.own_text("lakes").unwrap();
    assert_eq!((d.engine.own_text("nothing"), d.engine.own_text("shared:7")), (None, None));
    let written = Unsaved { text: "Three boats.".into(), base: 2, clash: false };
    d.engine.keep_unsaved_text(&lakes, Some(written.clone()));
    assert_eq!(d.engine.unsaved_text(&lakes), Some(written));
    drop(d);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("the plan", |engine| counts(engine, "lakes") == Some(2));
    assert_eq!(d.engine.own_text("lakes"), Some(lakes));
}

#[test]
fn a_version_the_host_has_lost_says_so() {
    let (host, d) = changed_once("own-lost");
    host.control(HISTORY, json!({"id": "lakes", "lost": [1]}));
    let mut panel = opened(&d, "lakes");
    assert_eq!(panel.looks_at(1, "shared:7:1").problem, Some(HistoryProblem::Lost));
    panel.history.restore(1);
    assert_eq!(panel.told(), Outcome::Failed(HistoryProblem::Lost));
}

/// Asks for a file of what is shown as `name`, as a viewer does.
fn file(d: &mut Driver, name: &str, path: &str) -> Option<Result<Vec<u8>, String>> {
    let (pairing, _) = d.engine.artifact_preview_source(name)?;
    let request = d.engine.fetch_artifact_preview(name, &pairing, path)?;
    for _ in 0..500 {
        match d.engine.take_artifact_preview(name, &request) {
            TranscriptImageReply::Received(file) => return Some(file),
            TranscriptImageReply::Abandoned => return None,
            TranscriptImageReply::Pending => d.settle(Duration::from_millis(20)),
        }
    }
    panic!("{path} never came");
}

/// Its cards, viewers and players ask for its files by the name that the
/// window gave it, and the computer hears the paths alone.
#[test]
fn an_earlier_version_is_shown_with_the_files_it_had() {
    let host = Host::start("own-files");
    host.control(HISTORY, json!({"on": true}));
    host.control("/__control/artifacts", json!({"artifacts": [{"artifact_id": "talk", "type": "audio", "title": "Lake talk", "url": "/media/aud1",
        "thumbnail_url": "/media/img-a", "session": "rachel", "agent_id": "a1", "created_at": 1000, "updated_at": 1000, "status": "ready"}]}));
    host.control(HISTORY, json!({"id": "talk", "set": {"payload": {"url": "/media/vid1", "thumbnail_url": "/media/img-b"}}}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("the recording", |engine| counts(engine, "talk") == Some(2));
    let mut panel = opened(&d, "talk");
    let row = panel.looks_at(1, "shared:7").row.clone().unwrap();
    let elsewhere = row.clone();
    assert!(d.engine.show_earlier("shared:7", "talk", row));

    let shown = d.engine.artifact_by_id("shared:7").unwrap();
    assert_eq!((&shown["url"], &shown["thumbnail_url"], &shown["history_revision"]), (&json!("/media/aud1"), &json!("/media/img-a"), &json!(1)));
    assert!(d.engine.shared_keeper("shared:7").unwrap().org().is_none(), "no organization keeps it");
    let key = d.engine.media_card_key(&shown).expect("it can be played");
    assert_ne!(Some(key), d.engine.media_card_key(&d.engine.artifact_by_id("talk").unwrap()), "and is another recording than the one of now");
    let cover = file(&mut d, "shared:7", "/media/img-a").unwrap().unwrap();
    assert!(cover.starts_with(b"\x89PNG"));
    assert_eq!(d.engine.transcript_image_host("shared:7"), Some(d.engine.base_url()));
    assert!(host.requests("GET", "/media/img-a").len() == 1 && host.requests("GET", "/media/img-b").is_empty());
    assert!(host.log().iter().all(|line| !line.to_string().contains("shared:") && !line.to_string().contains("shared%3A")));

    // Another version of it is read with the same reader.
    let pairing = d.engine.media_pairing_for("shared:7");
    assert!(d.engine.show_earlier("shared:8", "talk", elsewhere.clone()));
    assert!(pairing.is_some() && d.engine.media_pairing_for("shared:8") == pairing);
    assert!(!d.engine.show_earlier("shared:9", "nothing-like-it", elsewhere.clone()) && !d.engine.show_earlier("talk", "talk", elsewhere));

    // It goes with the computer that keeps it.
    let other = Host::start("own-files-other");
    d.engine.connect_to_server(&other.base, "probe-token");
    assert!(d.engine.media_pairing_for("shared:7").is_none());
    assert!(file(&mut d, "shared:7", "/media/img-a").is_none());
    d.settle(Duration::from_millis(200));
    assert!(other.requests("GET", "/media/img-a").is_empty());
}

/// What a form asked, and what a layout can do, belongs to what they are now.
/// In what they were nothing is answered or run, and no computer hears of it.
#[test]
fn nothing_is_answered_or_run_in_what_was_before() {
    let host = Host::start("own-asks");
    host.control(HISTORY, json!({"on": true}));
    let made = host.control_json("/__control/artifact-chat", json!({"session": "rachel", "types": ["render_spec", "native_ui"]}));
    let made = made["artifacts"].as_array().unwrap().clone();
    let id = |kind: &str| made.iter().find(|made| made["type"] == kind).unwrap()["artifact_id"].as_str().unwrap().to_owned();
    let (form, layout) = (id("render_spec"), id("native_ui"));
    for id in [&form, &layout] {
        host.control(HISTORY, json!({"id": id, "set": {"title": "Another one"}}));
    }
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("both", |engine| counts(engine, &form) == Some(2) && counts(engine, &layout) == Some(2));
    for (id, name) in [(&form, "shared:1"), (&layout, "shared:2")] {
        let row = opened(&d, id).looks_at(1, name).row.clone().unwrap();
        assert!(d.engine.show_earlier(name, id, row));
    }
    d.settle(Duration::from_millis(200));
    let about_them = |line: &Value| line["method"] != "GET" || line["path"].as_str().is_some_and(|path| path.contains("artifact"));
    let asked = || host.log().into_iter().filter(about_them).collect::<Vec<_>>();
    let before = asked();

    d.engine.want_render_spec("shared:1", 11);
    let seen = d.engine.render_spec("shared:1").expect("it is drawn");
    let FormState::Form(drawn) = &seen.state else { panic!("{:?}", seen.state) };
    assert!(seen.earlier && drawn.bound.contains("reason"));
    d.engine.set_render_spec_value("shared:1", "reason", Answer::Str("It is ready to go out.".into()));
    d.engine.set_render_spec_value("shared:1", "decision", Answer::Str("ship".into()));
    d.engine.send_render_spec("shared:1");
    assert_eq!(d.engine.render_spec("shared:1"), Some(seen));

    let row = d.engine.artifact_by_id("shared:2").unwrap();
    d.engine.open_native_canvas(&row);
    let canvas = d.engine.native_canvas().expect("it is drawn");
    assert_eq!((canvas.id.as_str(), canvas.session.as_str(), Some(canvas.scope.clone())), ("shared:2", "shared:2", d.engine.artifact_host_scope("shared:2")));
    assert!(canvas.artifact.is_some() && canvas.earlier && canvas.busy() && !canvas.loading());
    d.engine.native_command(NativeCommand::Refresh);
    d.engine.native_command(NativeCommand::Action { id: "restart".into(), payload: json!({}) });
    d.engine.native_command(NativeCommand::Promote { type_id: "watch".into(), name: "Watch".into() });
    d.settle(Duration::from_millis(300));
    assert_eq!(asked(), before);

    // It stays while its computer is away, and is let go of like any other.
    let base = d.engine.base_url().to_owned();
    d.engine.connect_to_server(&base, "probe-token");
    d.connect();
    d.settle(Duration::from_millis(300));
    assert!(host.log().iter().all(|line| !line.to_string().contains("shared:") && !line.to_string().contains("shared%3A")));
    d.engine.close_native_canvas();
    assert!(d.engine.native_canvas().is_none());
}

/// A Host from before keeps none, and some kinds never have one. What only
/// this window knows is asked of no Host.
#[test]
fn only_what_a_host_says_has_a_history() {
    let (_host, d) = changed_once("own-none");
    assert!(d.engine.history_of("lakes", false).is_some());
    for without in ["", "nothing-like-it", "shared:1", "teammate:0"] {
        assert!(d.engine.history_of(without, false).is_none(), "{without}");
    }
    let old = Host::start("own-old");
    has(&old, "lakes");
    let mut d = Driver::new(&old.base);
    d.connect();
    d.engine.load_updates();
    d.until("its artifacts", |engine| engine.artifact_row("lakes").is_some());
    assert!(counts(&d.engine, "lakes").is_none() && d.engine.history_of("lakes", false).is_none());
}
