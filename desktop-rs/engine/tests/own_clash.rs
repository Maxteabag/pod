//! Two people changed the same words of an artifact at once: the person's own
//! agent on their computer, and somebody else where it is shared. The person
//! reads both and says which one stands. Computer and organization are the
//! fakes, and they talk to each other.

mod common;
#[path = "common/people.rs"]
mod desk;
#[path = "common/history.rs"]
mod panel;

use std::sync::Arc;

use clarp_core::chat_key::UserId;
use clarp_core::own_sharing::{OwnShare, ShareState};
use clarp_core::versions::Author;
use clarp_engine::Engine;
use clarp_engine::history::{HistoryProblem, Outcome};
use clarp_net::history::SharedHistory;
use clarp_net::org::OrgHttpClient;
use common::{Driver, Host};
use desk::org;
use panel::Panel;
use serde_json::{Value, json};

fn share(engine: &Engine) -> Option<OwnShare> {
    let row = engine.artifact_row("plan")?;
    OwnShare::of(&row)
}

fn text(engine: &Engine) -> String {
    engine.artifact_row("plan").and_then(|row| row["content"].as_str().map(str::to_owned)).unwrap_or_default()
}

/// What the organization has of the plan.
fn there(org: &Host) -> Value {
    org.control_json("/__control/state", json!({}))["artifacts"][0].clone()
}

/// The agent's plan, which bob may edit. Both changed its first line.
fn clash(name: &str) -> (Host, Host, Driver) {
    let (org, host, mut d) = shared(name);
    both_write(&org, &host, "Three boats.\n\nThe end.");
    d.until("both changed it", |engine| share(engine).is_some_and(|share| matches!(share.state, ShareState::Conflict { .. })));
    (org, host, d)
}

/// Bob was there first, and nobody here has heard of it yet.
fn both_write(org: &Host, host: &Host, bob: &str) {
    org.control("/__control/change_artifact", json!({"titled": "Plan", "by": "bob", "content": bob}));
    host.control("/__control/artifact-history", json!({"id": "plan", "set": {"payload": {"content": "Two boats.\n\nThe end."}}}));
}

fn shared(name: &str) -> (Host, Host, Driver) {
    let org = org(&format!("{name}-org"), &[]);
    let host = Host::start(name);
    host.control("/__control/orgs", json!({"rows": [{"org_id": "org_alpha", "name": "org-alpha", "url": org.base, "user_id": "usr_alice", "host_id": "hst_alice", "agents": []}]}));
    host.control("/__control/artifact-sharing", json!({"on": true, "hears_agents": true}));
    host.control("/__control/artifact-history", json!({"on": true}));
    host.control("/__control/artifacts", json!({"artifacts": [{"artifact_id": "plan", "type": "document", "title": "Plan", "session": "rachel", "agent_id": "a1",
        "created_at": 1000, "updated_at": 1000, "status": "ready", "summary": "For Friday", "content": "One boat.\n\nThe end."}]}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("the plan", |engine| engine.artifact_row("plan").is_some() && engine.host_mode_info().org_sharing);
    let shared = json!({"org_id": "org_alpha", "scope": "private", "members": [{"user_id": "usr_bob", "role": "edit"}]});
    host.control("/artifacts/plan/share-to-org", shared);
    d.until("it is shared", |engine| share(engine).is_some_and(|share| share.state == ShareState::Live));
    (org, host, d)
}

fn opened(d: &Driver) -> Panel {
    Panel::of(d.engine.history_of("plan", false).unwrap())
}

#[test]
fn both_texts_are_there_until_the_person_chooses() {
    let (org, _host, d) = clash("own-clash-both");
    let share = share(&d.engine).unwrap();
    assert_eq!((share.state, share.base), (ShareState::Conflict { revision: 2 }, 1), "both began with the first one there");
    assert_eq!(text(&d.engine), "Two boats.\n\nThe end.");
    assert_eq!(there(&org)["content"], "Three boats.\n\nThe end.", "nothing was written over what others read");

    let theirs = Arc::new(SharedHistory::new(OrgHttpClient::new(org.base.clone(), "access-alpha-1"), UserId::new("usr_alice").unwrap(), &share.artifact_id));
    let mut theirs = Panel::of(theirs);
    assert_eq!(theirs.versions().page.version(2).unwrap().author, Author::Member("bob".into()));
    assert_eq!(theirs.looks_at(2, "theirs").row.as_ref().unwrap()["content"], "Three boats.\n\nThe end.");
}

/// Nobody is asked where both fit: it is one text for everybody then.
#[test]
fn what_goes_together_is_put_together() {
    let (org, host, mut d) = shared("own-clash-fits");
    both_write(&org, &host, "One boat.\n\nThe end of May.");
    d.until("it is one text", |engine| text(engine) == "Two boats.\n\nThe end of May.");
    d.until("nothing is open", |engine| share(engine).is_some_and(|share| share.state == ShareState::Live));
    assert_eq!(there(&org)["content"], "Two boats.\n\nThe end of May.");
    assert_eq!(opened(&d).numbers(), [3, 2, 1], "and a version of its own here");
}

#[test]
fn the_others_version_can_be_taken() {
    let (org, _host, mut d) = clash("own-clash-theirs");
    let mut panel = opened(&d);
    assert_eq!(panel.numbers(), [2, 1]);
    panel.history.decide(false);
    assert!(panel.versions().busy);
    assert_eq!(panel.told(), Outcome::Decided { mine: false, waits: false, before: 2 });
    assert_eq!(panel.numbers(), [3, 2, 1], "what was written here stays in its history");
    assert_eq!(panel.versions().page.versions[0].author, Author::Member("bob".into()));
    d.until("it is here", |engine| text(engine) == "Three boats.\n\nThe end." && share(engine).is_some_and(|share| share.state == ShareState::Live));
    assert_eq!(there(&org)["revision"], 2, "others read what they read before");
}

#[test]
fn the_persons_own_version_can_stand() {
    let (org, _host, mut d) = clash("own-clash-mine");
    let mut panel = opened(&d);
    panel.history.decide(true);
    assert_eq!(panel.told(), Outcome::Decided { mine: true, waits: false, before: 2 });
    d.until("others read it", |engine| share(engine).is_some_and(|share| share.state == ShareState::Live));
    assert_eq!((text(&d.engine).as_str(), &there(&org)["content"]), ("Two boats.\n\nThe end.", &json!("Two boats.\n\nThe end.")));
    let authors: Vec<_> = panel.versions().page.versions.iter().map(|version| version.author.clone()).collect();
    assert!(authors.contains(&Author::Member("bob".into())), "what bob wrote stays in its history: {authors:?}");
}

/// Others read what comes of it, so their computer asks the person first.
#[test]
fn an_agent_leaves_the_choice_to_the_person() {
    let (org, _host, d) = clash("own-clash-agent");
    let mut panel = Panel::of(d.engine.history_of("plan", true).unwrap());
    panel.history.decide(true);
    let waits = "This waits for your answer in your agent’s chat.".to_owned();
    assert_eq!(panel.told(), Outcome::Failed(HistoryProblem::Said(waits)));
    assert!(matches!(share(&d.engine).unwrap().state, ShareState::Conflict { .. }));
    assert_eq!(there(&org)["content"], "Three boats.\n\nThe end.");
}

/// Nothing says that it is decided before it is.
#[test]
fn nothing_is_decided_while_the_organization_is_away() {
    let (org, _host, mut d) = clash("own-clash-away");
    let mut panel = opened(&d);
    org.control("/__control/offline", json!({}));
    for mine in [true, false] {
        panel.history.decide(mine);
        assert!(matches!(panel.told(), Outcome::Failed(HistoryProblem::Said(_))), "{mine}");
        assert!(!panel.versions().busy && panel.numbers() == [2, 1]);
    }
    org.control("/__control/online", json!({}));
    panel.history.decide(false);
    assert!(matches!(panel.told(), Outcome::Decided { mine: false, .. }));
    d.until("it is here", |engine| text(engine) == "Three boats.\n\nThe end.");
}
