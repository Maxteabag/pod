//! An agent's chat and a teammate's are different things: a pane, a saved
//! layout and a draft tell them apart, and what an older version saved keeps
//! loading as it was.

use clarp_core::chat_key::{ChatKey, Handles, Session, UserId, names_teammate};
use clarp_core::org_client::OrgKey;
use clarp_core::panes::{Content, FileWorkspaceStore, PaneTree, WorkspaceStore};
use clarp_core::settings::Settings;
use serde_json::Value;

#[test]
fn text_that_names_a_teammate_is_told_from_an_agents() {
    let mut handles = Handles::default();
    assert!(names_teammate(&handles.text(&teammate("org-alpha", "usr_bob"))));
    for other in ["", "agent-alice", "@peer/agent-alice", "pair:agent-alice:agent-bob", "artifact:panel", "teammate"] {
        assert!(!names_teammate(other), "{other}");
    }
}

const HOST: &str = "http://127.0.0.1:9";

fn agent(session: &str) -> ChatKey {
    ChatKey::Agent(Session::new(session))
}

fn teammate(org: &str, user: &str) -> ChatKey {
    let origin = format!("https://{org}.example.test");
    ChatKey::Teammate { org: OrgKey::new(org, &origin), user: UserId::new(user).unwrap() }
}

fn saved(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/saved_state").join(name)
}

struct Dir(std::path::PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("pod-chat-key-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn store(&self) -> FileWorkspaceStore {
        FileWorkspaceStore::new(self.0.join("workspaces.json"))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn collection(store: &FileWorkspaceStore) -> Value {
    serde_json::from_str(&store.read_collection()).unwrap()
}

#[test]
fn a_layout_saved_before_teammates_loads_unchanged() {
    let dir = Dir::new("layout");
    std::fs::copy(saved("workspaces.json"), dir.0.join("workspaces.json")).unwrap();
    let store = dir.store();
    let before = collection(&store);

    let mut panes = PaneTree::persisted(&store, true);
    let shown: Vec<_> = panes.view_layout().into_iter().map(|pane| (pane.id, pane.content, pane.shown)).collect();
    let pane = |id: &str, content: Content, shown| (id.to_owned(), content, shown);
    assert_eq!(shown[..3], [
        pane("pane-1", Content::Chat(agent("agent-alice")), true),
        pane("pane-2", Content::Chat(agent("@host-beta/agent-bob")), false),
        pane("pane-4", Content::Chat(agent("pair:agent-alice:agent-carol")), false),
    ]);
    let mut hidden: Vec<_> = shown[3..].to_vec();
    hidden.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(hidden, [
        pane("pane-6", Content::Chat(agent("agent-carol")), false),
        pane("pane-9", Content::Empty, false),
    ]);
    assert_eq!(panes.active_session(), "agent-alice");
    assert_eq!(panes.zoomed_pane_id(), "pane-1");
    panes.toggle_zoom();
    let ratios: Vec<_> = panes.split_layout().iter().map(|split| split["ratio"].as_f64().unwrap()).collect();
    assert_eq!(ratios, [0.5, 0.6]);

    // Written again, it is the same document.
    panes.toggle_zoom();
    panes.flush_writes(&store);
    assert_eq!(collection(&store), before);
}

#[test]
fn drafts_saved_before_teammates_are_found_under_the_same_chats() {
    let settings = Settings::at(saved("settings.json"));
    let text = |host: &str, chat: &str| settings.string(&format!("{}/text", agent(chat).draft_scope(host, None)), "");
    assert_eq!(text(HOST, "agent-alice"), "Half a thought\nand a second line");
    assert_eq!(text(HOST, "pair:agent-alice:agent-carol"), "To both");
    assert_eq!(text("clarp-server:host-beta", "agent-bob"), "For the other computer: æøå");
    let files = settings.get(&format!("{}/attachments", agent("agent-alice").draft_scope(HOST, None))).unwrap();
    assert_eq!(files[0]["name"], "note.txt");
}

#[test]
fn a_teammates_pane_is_saved_and_an_older_version_reads_it_as_empty() {
    let dir = Dir::new("teammate");
    let store = dir.store();
    let mut panes = PaneTree::persisted(&store, true);
    panes.set_active_chat(&agent("agent-alice"));
    panes.split_active("vertical", &teammate("org-alpha", "usr_bob"));
    let chat = panes.active_pane_id().to_owned();
    panes.create_workspace("Second");
    panes.set_active_chat(&teammate("org-beta", "usr_bob"));
    let second = panes.active_workspace().to_owned();
    panes.flush_writes(&store);

    // An older version reads only `session` of a pane.
    let document = collection(&store);
    let main = document["states"].as_object().unwrap().iter().find(|(id, _)| **id != second).unwrap().1;
    assert_eq!(main["root"]["first"]["session"], "agent-alice");
    assert_eq!(main["root"]["second"]["session"], "");
    assert_eq!(document["states"][&second]["root"]["session"], "");

    let mut restored = PaneTree::persisted(&store, true);
    assert_eq!(restored.active_chat(), Some(&teammate("org-beta", "usr_bob")));
    let first = restored.workspaces().iter().find(|w| w["name"] == "Main").unwrap()["id"].as_str().unwrap().to_owned();
    restored.switch_workspace(&first);
    assert_eq!(restored.content_in_pane(&chat), Some(&Content::Chat(teammate("org-alpha", "usr_bob"))));
}

#[test]
fn a_teammate_in_a_pane_is_no_chat_on_a_host() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&agent("agent-alice"));
    panes.split_active("vertical", &teammate("org-alpha", "usr_bob"));
    assert_eq!(panes.active_session(), "");
    assert_eq!(panes.active_chat(), Some(&teammate("org-alpha", "usr_bob")));
    assert_eq!(panes.visible_sessions(), ["agent-alice"]);
    assert_eq!(panes.visible_chats(), [&agent("agent-alice"), &teammate("org-alpha", "usr_bob")]);
    // A paired Host's new ID is about its agents only.
    panes.remap_peer_sessions("org-alpha", "host-beta");
    assert_eq!(panes.active_chat(), Some(&teammate("org-alpha", "usr_bob")));
    // The chat is found again by who it is with.
    panes.navigate("left");
    panes.show_related(&teammate("org-alpha", "usr_bob"), true);
    assert_eq!(panes.pane_count(), 2);
    assert_eq!(panes.active_chat(), Some(&teammate("org-alpha", "usr_bob")));
}

#[test]
fn an_organization_that_was_left_leaves_no_pane_behind() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&teammate("org-alpha", "usr_bob"));
    panes.split_active("vertical", &teammate("org-beta", "usr_bob"));
    panes.split_active("vertical", &agent("agent-alice"));
    let first = panes.active_workspace().to_owned();
    panes.create_workspace("Second");
    panes.set_active_chat(&teammate("org-alpha", "usr_carol"));
    let beta = OrgKey::new("org-beta", "https://org-beta.example.test");
    panes.take_signals();
    panes.leave_organizations(|_| true);
    assert!(panes.take_signals().is_empty(), "nothing was left");
    panes.leave_organizations(|org| *org == beta);
    assert_eq!(panes.active_content(), &Content::Empty);
    assert!(!panes.take_signals().is_empty());
    panes.switch_workspace(&first);
    let shown: Vec<_> = panes.view_layout().into_iter().filter(|pane| pane.shown).map(|pane| pane.content).collect();
    assert_eq!(shown, [Content::Empty, Content::Chat(teammate("org-beta", "usr_bob")), Content::Chat(agent("agent-alice"))]);
}

#[test]
fn a_late_roster_never_takes_a_pane_from_a_teammate() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&teammate("org-alpha", "usr_bob"));
    let chat = panes.active_pane_id().to_owned();
    panes.open_artifact_pane(&chat);
    panes.fill_reader_companion(&Session::default(), &Session::new("agent-alice"));
    assert_eq!(panes.content_in_pane(&chat), Some(&Content::Chat(teammate("org-alpha", "usr_bob"))));
}

#[test]
fn the_artifact_panel_is_a_kind_of_pane_and_not_a_name() {
    let mut panes = PaneTree::new();
    panes.set_active_chat(&agent("artifact:notes"));
    assert!(!panes.active_is_artifact(), "a chat is a chat whatever it is called");
    let chat = panes.active_pane_id().to_owned();
    let reader = panes.open_artifact_pane(&chat);
    assert_eq!(panes.content_in_pane(&reader), Some(&Content::Artifact));
    assert_eq!(panes.active_session(), "");
    assert_eq!(panes.visible_sessions(), ["artifact:notes"]);
    assert_eq!(panes.chat_beside_artifact(), Some(chat));
}

#[test]
fn two_organizations_with_the_same_member_never_share_a_draft() {
    let keys = [
        teammate("org-alpha", "usr_bob"),
        teammate("org-beta", "usr_bob"),
        teammate("org-alpha", "usr_carol"),
        agent("usr_bob"),
    ];
    let alice = UserId::new("usr_alice").unwrap();
    let scope = |key: &ChatKey| key.draft_scope(HOST, Some(&alice));
    let scopes: std::collections::BTreeSet<_> = keys.iter().map(scope).collect();
    assert_eq!(scopes.len(), keys.len());
    // An organization ID claimed by a server at another address is another one.
    let elsewhere = ChatKey::Teammate {
        org: OrgKey::new("org-alpha", "https://elsewhere.example.test"),
        user: UserId::new("usr_bob").unwrap(),
    };
    assert!(!scopes.contains(&scope(&elsewhere)));
    // The Host the app happens to use has no part in a teammate's draft.
    assert_eq!(scope(&keys[0]), keys[0].draft_scope("http://127.0.0.1:10", Some(&alice)));
    for scope in scopes {
        assert!(!scope.contains("bob") && !scope.contains("alpha"), "{scope}");
    }
}

/// Another member may sign in on the same computer, and write to the same
/// person.
#[test]
fn a_draft_to_a_teammate_belongs_to_whoever_is_signed_in() {
    let bob = teammate("org-alpha", "usr_bob");
    let [alice, carol] = ["usr_alice", "usr_carol"].map(|member| bob.draft_scope(HOST, UserId::new(member).as_ref()));
    assert_ne!(alice, carol);
    assert_eq!(alice, bob.draft_scope(HOST, UserId::new("usr_alice").as_ref()), "the same after a restart");
    let nobody = bob.draft_scope(HOST, None);
    assert!(nobody != alice && nobody != carol, "nobody is signed in there");
    let ChatKey::Teammate { org, .. } = &bob else { unreachable!() };
    for scope in [&alice, &carol, &nobody] {
        assert!(clarp_core::settings::message_drafts_of(org)(&format!("{scope}/text")), "all of them go with the organization");
        assert!(!scope.contains("alice") && !scope.contains("carol") && !scope.contains("bob"), "{scope}");
    }
    assert_eq!(agent("rachel").draft_scope(HOST, UserId::new("usr_alice").as_ref()), agent("rachel").draft_scope(HOST, None), "an agent's is its Host's");
}

/// Pins and snoozes of a teammate's chat are filed under one name that tells
/// whoever reads the settings neither the person nor the organization.
#[test]
fn a_teammates_things_are_filed_under_a_name_that_says_nothing() {
    let alice = teammate("org-alpha", "usr_alice");
    let name = alice.local_name().unwrap();
    assert_eq!(name, teammate("org-alpha", "usr_alice").local_name().unwrap(), "the same after a restart");
    assert_eq!(name.len(), 64);
    assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));

    for other in [teammate("org-beta", "usr_alice"), teammate("org-alpha", "usr_bob")] {
        assert_ne!(other.local_name().unwrap(), name);
    }
    let elsewhere = ChatKey::Teammate { org: OrgKey::new("org-alpha", "https://other.example.test"), user: UserId::new("usr_alice").unwrap() };
    assert_ne!(elsewhere.local_name().unwrap(), name, "an organization of the same name at another address");
    assert_eq!(agent("rachel").local_name(), None, "an agent's are filed under its Host");
}

#[test]
fn what_is_filed_for_an_organization_goes_with_it() {
    let mut settings = Settings::in_memory();
    let (bob, namesake) = (teammate("org-alpha", "usr_bob"), teammate("org-beta", "usr_bob"));
    let draft = |chat: &ChatKey| format!("{}/text", chat.draft_scope(HOST, UserId::new("usr_alice").as_ref()));
    for chat in [&bob, &teammate("org-alpha", "usr_carol"), &namesake, &agent("rachel")] {
        settings.set(&draft(chat), "not sent yet");
    }
    let ChatKey::Teammate { org, .. } = &bob else { unreachable!() };
    assert!(bob.local_name().unwrap().starts_with(&org.local_name()));
    assert!(!namesake.local_name().unwrap().starts_with(&org.local_name()));
    settings.forget(clarp_core::settings::drafts_of(org));
    assert_eq!(settings.string(&draft(&bob), ""), "");
    assert_eq!(settings.string(&draft(&teammate("org-alpha", "usr_carol")), ""), "");
    assert_eq!(settings.string(&draft(&namesake), ""), "not sent yet");
    assert_eq!(settings.string(&draft(&agent("rachel")), ""), "not sent yet");
}

#[test]
fn the_window_knows_a_teammate_by_a_number_that_names_nobody() {
    let mut handles = Handles::default();
    let (bob, namesake) = (teammate("org-alpha", "usr_bob"), teammate("org-beta", "usr_bob"));
    let (first, second) = (handles.text(&bob), handles.text(&namesake));
    assert_ne!(first, second);
    assert_eq!(handles.text(&bob), first, "the same chat keeps its name");
    assert!(!first.contains("bob") && !first.contains("alpha"), "{first}");
    assert_eq!(handles.read(&first), Some(bob));
    assert_eq!(handles.read(&second), Some(namesake));
    // Handed to something that talks to a Host by mistake, it is no chat.
    assert!(Session::new(&first).is_empty());
}

#[test]
fn text_that_names_no_chat_opens_nothing() {
    let mut handles = Handles::default();
    handles.text(&teammate("org-alpha", "usr_bob"));
    let artifact = handles.content(&Content::Artifact);
    for text in ["", "teammate:", "teammate:1", "teammate:-1", "teammate:bob", artifact.as_str()] {
        assert_eq!(handles.read(text), None, "{text}");
    }
    for session in ["agent-alice", "@host-beta/agent-bob", "pair:agent-alice:agent-bob"] {
        assert_eq!(handles.read(session), Some(agent(session)));
        assert_eq!(handles.content(&Content::Chat(agent(session))), session);
    }
}

#[test]
fn a_member_id_is_not_written_into_messages() {
    let user = UserId::new("usr_bob").unwrap();
    assert!(!format!("{user:?}").contains("bob"));
    assert_ne!(format!("{user:?}"), format!("{:?}", UserId::new("usr_carol").unwrap()));
    for text in ["", "  ", "not an ID", "usr_bob\n/v1/rooms", "usr_\u{e5}se"] {
        assert_eq!(UserId::new(text), None, "{text:?}");
    }
}
