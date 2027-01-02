//! A teammate's chat in a pane. It stays there through everything the engine
//! does for agents, and no Host hears who it is with or what is written in it.

mod common;

use std::time::Duration;

use clarp_core::chat_key::{ChatKey, Session, UserId};
use clarp_core::org_client::OrgKey;
use clarp_core::settings::Settings;
use clarp_engine::{Change, Config};
use common::{Driver, Host};
use serde_json::json;

const WORDS: &str = "only for bob";

fn bob() -> ChatKey {
    ChatKey::Teammate {
        org: OrgKey::new("org-alpha", "https://org-alpha.example.test"),
        user: UserId::new("usr_bob").unwrap(),
    }
}

fn saving_in(host: &Host) -> Driver {
    Driver::with_config(Config {
        base_url: host.base.clone(),
        token: "probe-token".into(),
        settings: Settings::at(host.dir.join("settings.json")),
        workspace_store: Some(host.dir.join("workspaces.json")),
        keyring: false,
        transcript_cache: Some(host.dir.join("cache")),
        form_events: None,
    })
}

fn heard_by(host: &Host) -> String {
    host.log().iter().map(ToString::to_string).collect::<Vec<_>>().join("\n")
}

#[test]
fn a_teammates_chat_stays_open_through_rosters_and_a_restart_and_no_host_hears_of_it() {
    let host = Host::start("teammate-pane");
    {
        let mut d = saving_in(&host);
        d.connect();
        d.until("rachel open", |e| e.selected_session() == "rachel" && e.conversation("rachel").is_some_and(|c| !c.rows().is_empty()));
        d.until("her Host knows it", |_| !host.requests("POST", "/select").is_empty());
        d.engine.with_panes(|panes| panes.split_active("vertical", &bob()));
        assert!(d.engine.selected_session().is_empty(), "no agent is selected beside it");
        d.engine.set_draft(&bob(), WORDS);

        // What acts on the selected agent has none to act on.
        let sent = |host: &Host| ["/send", "/stop", "/select", "/chat-read"].map(|path| host.requests("POST", path).len());
        let before = sent(&host);
        d.engine.send(WORDS);
        d.engine.stop();
        host.control("/__control/add-agent", json!({"session": "newcomer", "persona": "Newcomer"}));
        d.until("a new roster", |e| e.roster().find("newcomer").is_some());
        d.settle(Duration::from_millis(300));
        assert_eq!(sent(&host), before);
        assert_eq!(d.engine.panes().active_chat(), Some(&bob()));

        // The neighbour is an ordinary agent's chat still.
        d.engine.with_panes(|panes| panes.navigate("left"));
        assert_eq!(d.engine.selected_session(), "rachel");
        assert!(d.engine.draft(&ChatKey::Agent(Session::new("rachel"))).is_empty());
        d.engine.with_panes(|panes| panes.navigate("right"));
        d.engine.shutdown();
    }

    let mut d = saving_in(&host);
    assert_eq!(d.engine.panes().active_chat(), Some(&bob()), "restored before any Host answers");
    d.connect();
    d.settle(Duration::from_millis(400));
    assert_eq!(d.engine.panes().active_chat(), Some(&bob()), "the first roster opened nothing over it");
    assert!(d.engine.selected_session().is_empty());
    assert_eq!(d.engine.draft(&bob()), WORDS);

    let heard = heard_by(&host);
    assert!(heard.contains("rachel"), "the log is the Host's own");
    for private in ["usr_bob", "org-alpha", WORDS, "teammate"] {
        assert!(!heard.contains(private), "a Host was told {private:?}");
    }
}

/// The list marks the chat that is open, and the composer takes the keyboard.
/// Both follow the selection, so every other chat is one.
#[test]
fn going_from_one_teammate_to_another_is_a_selection_of_its_own() {
    let mut engine = Driver::new("http://127.0.0.1:9").engine;
    let carol = ChatKey::Teammate { org: OrgKey::new("org-alpha", "https://org-alpha.example.test"), user: UserId::new("usr_carol").unwrap() };
    let mut opened = |chat: &ChatKey| {
        engine.with_panes(|panes| panes.set_active_chat(chat));
        engine.pump().iter().filter(|change| **change == Change::Selection).count()
    };
    assert_eq!(opened(&bob()), 1);
    assert_eq!(opened(&carol), 1);
    assert_eq!(opened(&carol), 0, "it is open already");
    engine.with_panes(|panes| panes.split_active("vertical", &carol));
    assert!(!engine.pump().contains(&Change::Selection), "the same chat beside itself");
}

/// Shortcuts, the list and the window's title mean the chat that is open. An
/// agent's stays that one while something opened from it is read.
#[test]
fn a_teammate_stays_the_active_one_while_something_opened_from_their_chat_is_in_front() {
    let mut engine = Driver::new("http://127.0.0.1:9").engine;
    let rachel = ChatKey::Agent(Session::new("rachel"));
    assert_eq!(engine.active_teammate(), None);
    engine.with_panes(|panes| panes.set_active_chat(&bob()));
    engine.with_panes(|panes| panes.open_artifact_pane(""));
    assert!(engine.panes().active_is_artifact());
    assert_eq!(engine.active_teammate(), Some(&bob()));
    engine.with_panes(|panes| panes.zoom_compact_reader());
    assert!(engine.panes().visible_chats().is_empty(), "it is alone on a small screen");
    assert_eq!(engine.active_teammate(), Some(&bob()));
    engine.with_panes(|panes| panes.close_artifact_panes());
    assert_eq!(engine.active_teammate(), Some(&bob()));

    engine.with_panes(|panes| panes.set_active_chat(&rachel));
    assert_eq!(engine.active_teammate(), None);
    engine.with_panes(|panes| panes.open_artifact_pane(""));
    assert_eq!((engine.active_teammate(), engine.selected_session().as_str()), (None, "rachel"));
}

#[test]
fn words_for_a_teammate_are_never_an_agents_and_an_agents_never_theirs() {
    let mut engine = Driver::new("http://127.0.0.1:9").engine;
    let rachel = ChatKey::Agent(Session::new("rachel"));
    engine.set_draft(&bob(), WORDS);
    engine.set_draft(&rachel, "for rachel");
    assert_eq!((engine.draft(&bob()).as_str(), engine.draft(&rachel).as_str()), (WORDS, "for rachel"));
    engine.set_draft(&bob(), "");
    assert_eq!((engine.draft(&bob()).as_str(), engine.draft(&rachel).as_str()), ("", "for rachel"));
}

#[test]
fn drafts_and_files_saved_before_teammates_open_in_the_same_chats() {
    let saved = concat!(env!("CARGO_MANIFEST_DIR"), "/../core/tests/fixtures/saved_state/settings.json");
    let dir = std::env::temp_dir().join(format!("pod-saved-drafts-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::copy(saved, dir.join("settings.json")).unwrap();
    let engine = Driver::with_settings("http://127.0.0.1:9", Settings::at(dir.join("settings.json"))).engine;
    let draft = |chat: &str| engine.draft(&ChatKey::Agent(Session::new(chat)));
    assert_eq!(draft("agent-alice"), "Half a thought\nand a second line");
    assert_eq!(draft("pair:agent-alice:agent-carol"), "To both");
    assert_eq!(draft("@host-beta/agent-bob"), "For the other computer: æøå");
    let files = engine.attachments(&Session::new("agent-alice"));
    assert_eq!(files.iter().map(|file| file["name"].clone()).collect::<Vec<_>>(), [json!("note.txt")]);
    drop(engine);
    std::fs::remove_dir_all(dir).unwrap();
}
