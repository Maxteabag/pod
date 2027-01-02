//! A page of one's own that others can change too. Its computer shows what
//! they made of it as well, also once it is shared no more, and says of each
//! version whether they had a part in it. So whoever shows the page knows
//! whether somebody else's words may be in it. Computer and organization are
//! the fakes, and they talk to each other.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::Duration;

use clarp_core::own_sharing::OwnShare;
use clarp_engine::{Engine, Hydration};
use common::{Driver, Host};
use desk::org;
use serde_json::{Value, json};

const HISTORY: &str = "/__control/artifact-history";
const SHARING: &str = "/__control/artifact-sharing";
const OURS: &str = "<h1>Season</h1><p>Which lake?</p>";
const THEIRS: &str = "<h1>Season</h1><p>Which lake, and when?</p>";

/// A computer of alice with one page, and an engine that knows of the page
/// and has not read it.
fn computer(name: &str) -> (Host, Host, Driver) {
    let org = org(&format!("{name}-org"), &[]);
    let host = Host::start(name);
    host.control("/__control/orgs", json!({"rows": [{"org_id": "org_alpha", "name": "org-alpha", "url": org.base, "user_id": "usr_alice", "host_id": "hst_alice", "agents": []}]}));
    host.control(SHARING, json!({"on": true}));
    host.control(HISTORY, json!({"on": true}));
    host.control("/__control/artifact-summary", json!({"on": true}));
    host.control("/__control/artifacts", json!({"artifacts": [{"artifact_id": "page", "type": "html_form", "title": "Season", "summary": "", "version": "1",
        "session": "rachel", "agent_id": "a1", "created_at": 1000, "updated_at": 1000, "status": "ready", "content": OURS,
        "answer_schema": {"type": "object", "properties": {"lake": {"type": "string"}}}}]}));
    let d = window(&host);
    (org, host, d)
}

/// The app as it is after a start.
fn window(host: &Host) -> Driver {
    let mut d = Driver::new(&host.base);
    d.connect();
    d.engine.load_updates();
    d.until("the page", |engine| engine.artifact_row("page").is_some() && engine.host_mode_info().org_sharing);
    assert_eq!(d.engine.artifact_hydration("page"), Hydration::Omitted);
    d
}

/// Bob may change it from now on.
fn shared(host: &Host, d: &mut Driver) {
    host.control("/artifacts/page/share-to-org", json!({"org_id": "org_alpha", "scope": "private", "members": [{"user_id": "usr_bob", "role": "edit"}]}));
    d.until("it is shared", |engine| engine.artifact_row("page").is_some_and(|row| OwnShare::of(&row).is_some_and(|share| !share.artifact_id.is_empty())));
}

/// Bob changes it, and this computer hears of it.
fn by_bob(org: &Host, host: &Host) {
    org.control("/__control/change_artifact", json!({"titled": "Season", "by": "bob", "content": THEIRS}));
    host.control(SHARING, json!({"id": "page", "hears": true}));
}

fn by_its_agent(host: &Host, content: &str) {
    host.control(HISTORY, json!({"id": "page", "set": {"payload": {"content": content}}}));
}

fn text(engine: &Engine) -> String {
    engine.artifact_row("page").and_then(|row| row["content"].as_str().map(str::to_owned)).unwrap_or_default()
}

fn counts(engine: &Engine) -> Option<u64> {
    engine.artifact_row("page")?["history_revision"].as_u64()
}

/// What it says, read for a view that is closed again.
fn read(d: &mut Driver) -> String {
    d.engine.need_artifact("page");
    d.until("it was read", |engine| engine.artifact_hydration("page") == Hydration::Ready);
    d.engine.release_artifact("page");
    text(&d.engine)
}

fn may_be_by_others(engine: &Engine) -> bool {
    engine.may_be_by_others(&engine.artifact_row("page").unwrap())
}

/// The versions that were asked for, each by its number.
fn asked(host: &Host) -> Vec<Value> {
    host.requests("GET", "/artifacts/page/revisions").iter().map(|request| request["query"]["revision"].clone()).collect()
}

#[test]
fn what_others_made_of_a_page_is_known_with_what_it_says() {
    let (org, host, mut d) = computer("own-pages");
    assert_eq!(read(&mut d), OURS);
    shared(&host, &mut d);
    assert!(!may_be_by_others(&d.engine), "nobody has changed it yet");

    by_bob(&org, &host);
    d.until("bob's version", |engine| counts(engine) == Some(2));
    assert!(may_be_by_others(&d.engine), "nobody has said yet whose words it has");
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true));

    by_its_agent(&host, OURS);
    d.until("the agent's next one", |engine| counts(engine) == Some(3));
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (OURS, false), "bob has no part in that one");
    assert_eq!(asked(&host), ["2", "3"], "each is read once, and the first as it always was");
}

/// The end of a sharing takes nothing back of what others made before.
#[test]
fn what_others_made_of_a_page_stays_theirs_once_it_is_shared_no_more() {
    let (org, host, mut d) = computer("own-pages-over");
    shared(&host, &mut d);
    by_bob(&org, &host);
    host.control("/artifacts/page/org-sync", json!({"stop": true}));
    d.until("it is over", |engine| counts(engine) == Some(2) && engine.artifact_row("page").is_some_and(|row| OwnShare::of(&row).is_none()));
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true));

    let mut d = window(&host);
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true), "also after the next start");
}

/// A page that is open changes in one step: it never stands there without a
/// text, and never with one that nobody has said the writer of.
#[test]
fn an_open_page_changes_once_it_is_known_who_wrote_it() {
    let (org, host, mut d) = computer("own-pages-open");
    shared(&host, &mut d);
    d.engine.set_report_in_view(Some("page"), Some("rachel"));
    d.until("it is open", |engine| text(engine) == OURS);
    let whole = |engine: &Engine, now: &str| {
        let text = text(engine);
        assert!(!text.is_empty(), "the page is gone while it is read");
        text == now
    };
    by_bob(&org, &host);
    d.until("bob's version", |engine| whole(engine, THEIRS));
    assert!(may_be_by_others(&d.engine));
    by_its_agent(&host, OURS);
    d.until("the agent's next one", |engine| whole(engine, OURS));
    assert!(!may_be_by_others(&d.engine));
    assert_eq!(asked(&host), ["2", "3"]);
}

/// What its computer can't say counts as somebody else's for as long as
/// others can change it.
#[test]
fn a_page_whose_version_is_lost_is_read_as_it_is() {
    let (org, host, mut d) = computer("own-pages-lost");
    shared(&host, &mut d);
    by_bob(&org, &host);
    host.control(HISTORY, json!({"id": "page", "lost": [2]}));
    d.until("bob's version", |engine| counts(engine) == Some(2));
    // Its computer spoke of it twice, and both have come in.
    d.settle(Duration::from_millis(300));
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true));
    let asks = asked(&host);
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true));
    assert_eq!(asked(&host), asks, "what is lost is not asked for again");
}

/// A computer that keeps no versions takes nothing in that others write.
#[test]
fn a_page_without_versions_is_ones_own() {
    let (_org, host, mut d) = computer("own-pages-older");
    host.control(HISTORY, json!({"on": false}));
    shared(&host, &mut d);
    d.until("it counts nothing", |engine| counts(engine).is_none());
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (OURS, false));
    assert!(asked(&host).is_empty());
}
