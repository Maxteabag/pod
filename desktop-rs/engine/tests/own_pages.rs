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

/// The list of what is new leaves the text of a form out, and holds that of a
/// document. In HTML both are pages.
const KINDS: [&str; 2] = ["html_form", "document"];

/// A computer of alice with one page of this kind, and an engine that knows of
/// the page and has not opened it.
fn computer(name: &str, kind: &str) -> (Host, Host, Driver) {
    let org = org(&format!("{name}-{kind}-org"), &[]);
    let host = Host::start(&format!("{name}-{kind}"));
    host.control("/__control/orgs", json!({"rows": [{"org_id": "org_alpha", "name": "org-alpha", "url": org.base, "user_id": "usr_alice", "host_id": "hst_alice", "agents": []}]}));
    host.control(SHARING, json!({"on": true}));
    host.control(HISTORY, json!({"on": true}));
    host.control("/__control/artifact-summary", json!({"on": true}));
    let mut page = json!({"artifact_id": "page", "type": kind, "title": "Season", "summary": "", "version": "1",
        "session": "rachel", "agent_id": "a1", "created_at": 1000, "updated_at": 1000, "status": "ready", "content": OURS});
    if kind == "html_form" {
        page["answer_schema"] = json!({"type": "object", "properties": {"lake": {"type": "string"}}});
    }
    host.control("/__control/artifacts", json!({"artifacts": [page]}));
    let d = window(&host);
    (org, host, d)
}

/// The app as it is after a start, with no list yet.
fn started(host: &Host) -> Driver {
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("it knows its computer", |engine| engine.host_mode_info().org_sharing);
    d
}

/// The same with the list of what is new.
fn window(host: &Host) -> Driver {
    let mut d = started(host);
    d.engine.load_updates();
    d.until("the page", |engine| engine.artifact_row("page").is_some());
    let whole = !text(&d.engine).is_empty();
    assert_eq!(d.engine.artifact_hydration("page"), if whole { Hydration::Ready } else { Hydration::Omitted });
    d
}

/// Bob may change it from now on.
fn shared(host: &Host, d: &mut Driver) {
    host.control("/artifacts/page/share-to-org", json!({"org_id": "org_alpha", "scope": "private", "members": [{"user_id": "usr_bob", "role": "edit"}]}));
    d.until("it is shared", |engine| engine.artifact_row("page").is_some_and(|row| OwnShare::of(&row).is_some_and(|share| !share.artifact_id.is_empty())));
}

/// Nobody else reads it from now on. What they made of it is still there.
fn shared_no_more(host: &Host, d: &mut Driver) {
    host.control("/artifacts/page/org-sync", json!({"stop": true}));
    d.until("it is over", |engine| counts(engine) == Some(2) && engine.artifact_row("page").is_some_and(|row| OwnShare::of(&row).is_none()));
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

/// Its text is here, and nobody was asked yet who wrote it.
fn waits(engine: &Engine) -> bool {
    engine.waits_for_writer(&engine.artifact_row("page").unwrap())
}

/// The versions that were asked for, each by its number.
fn asked(host: &Host) -> Vec<Value> {
    host.requests("GET", "/artifacts/page/revisions").iter().map(|request| request["query"]["revision"].clone()).collect()
}

#[test]
fn what_others_made_of_a_page_is_known_with_what_it_says() {
    let (org, host, mut d) = computer("own-pages", "html_form");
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
    let (org, host, mut d) = computer("own-pages-over", "html_form");
    shared(&host, &mut d);
    by_bob(&org, &host);
    shared_no_more(&host, &mut d);
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true));

    let mut d = window(&host);
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true), "also after the next start");
}

/// The text of a document is there before anybody has said who wrote it. So
/// its computer is asked before the page opens.
#[test]
fn who_wrote_a_page_is_asked_where_its_text_is_there_already() {
    let (org, host, mut d) = computer("own-pages-whole", "document");
    assert!(!waits(&d.engine) && !may_be_by_others(&d.engine), "nobody else has a part in a first version");
    shared(&host, &mut d);
    by_bob(&org, &host);
    shared_no_more(&host, &mut d);

    let mut d = window(&host);
    assert_eq!(text(&d.engine), THEIRS);
    assert!(waits(&d.engine) && may_be_by_others(&d.engine), "nobody has said yet whose words it has");
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true));
    assert!(!waits(&d.engine), "it can open now");

    by_its_agent(&host, OURS);
    d.until("the agent's next one", |engine| counts(engine) == Some(3));
    assert!(waits(&d.engine));
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (OURS, false), "bob has no part in that one");
    assert_eq!(read(&mut d), OURS);
    assert_eq!(asked(&host), ["2", "3"], "each is asked about once");
}

/// What one agent published, and a library, are lists of their own. They hold
/// forms whole as well.
#[test]
fn who_wrote_a_page_is_asked_in_each_list_that_holds_it_whole() {
    type Read = fn(&mut Driver);
    let lists: [(&str, Read); 2] = [
        ("what one agent published", |d| d.engine.load_publications("rachel")),
        ("a library", |d| {
            d.until("there are libraries", Engine::can_create_artifact_library);
            let here = d.engine.server_id().to_owned();
            d.engine.select_artifact_library(Some((&here, "books")));
        }),
    ];
    let (org, host, mut d) = computer("own-pages-lists", "html_form");
    host.control("/__control/artifact-libraries", json!({"on": true}));
    shared(&host, &mut d);
    by_bob(&org, &host);
    shared_no_more(&host, &mut d);
    for (list, read_list) in lists {
        let mut d = started(&host);
        read_list(&mut d);
        d.until(list, |engine| engine.artifact_row("page").is_some());
        assert_eq!(text(&d.engine), THEIRS, "{list}: all of it is there");
        assert!(waits(&d.engine) && may_be_by_others(&d.engine), "{list}");
        assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true), "{list}");
        assert!(!waits(&d.engine), "{list}: it can open now");
    }
    assert_eq!(asked(&host), ["2", "2"], "once in each window");
}

/// Where the question does not get through the page opens all the same, as one
/// that others may have written. It is asked about again the next time.
#[test]
fn a_page_that_nobody_speaks_for_is_taken_for_somebody_elses() {
    let (_org, host, mut d) = computer("own-pages-unheard", "document");
    let next = "<h1>Season</h1><p>Which lake on Friday?</p>";
    by_its_agent(&host, next);
    d.until("its agent's next one", |engine| counts(engine) == Some(2));
    host.control("/__control/fail", json!({"path": "/artifacts/page/revisions", "status": 500, "count": 1}));
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (next, true));
    assert!(!waits(&d.engine), "it can open all the same");
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (next, false));
    assert_eq!(asked(&host), ["2", "2"]);
}

/// A page that is open changes in one step: it never stands there without a
/// text, and never with one that nobody has said the writer of.
#[test]
fn an_open_page_changes_once_it_is_known_who_wrote_it() {
    for kind in KINDS {
        let (org, host, mut d) = computer("own-pages-open", kind);
        shared(&host, &mut d);
        d.engine.set_report_in_view(Some("page"), Some("rachel"));
        d.until("it is open", |engine| text(engine) == OURS);
        let whole = |engine: &Engine, now: &str| {
            let text = text(engine);
            assert!(!text.is_empty(), "{kind}: the page is gone while it is read");
            assert!(!waits(engine), "{kind}: nobody has said who wrote {text}");
            text == now
        };
        by_bob(&org, &host);
        d.until("bob's version", |engine| whole(engine, THEIRS));
        assert!(may_be_by_others(&d.engine), "{kind}");
        by_its_agent(&host, OURS);
        d.until("the agent's next one", |engine| whole(engine, OURS));
        assert!(!may_be_by_others(&d.engine), "{kind}");
        assert_eq!(asked(&host), ["2", "3"], "{kind}");
    }
}

/// What its computer can't say counts as somebody else's, also once it is
/// shared no more.
#[test]
fn a_page_whose_version_is_lost_is_read_as_it_is() {
    for kind in KINDS {
        let (org, host, mut d) = computer("own-pages-lost", kind);
        shared(&host, &mut d);
        by_bob(&org, &host);
        host.control(HISTORY, json!({"id": "page", "lost": [2]}));
        d.until("bob's version", |engine| counts(engine) == Some(2));
        // Its computer spoke of it twice, and both have come in.
        d.settle(Duration::from_millis(300));
        assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true), "{kind}");
        let asks = asked(&host);
        assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true), "{kind}");
        assert_eq!(asked(&host), asks, "{kind}: what is lost is not asked for again");

        shared_no_more(&host, &mut d);
        let mut d = window(&host);
        assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (THEIRS, true), "{kind}: also after the next start");
    }
}

/// A computer that keeps no versions takes nothing in that others write.
#[test]
fn a_page_without_versions_is_ones_own() {
    let (_org, host, mut d) = computer("own-pages-older", "html_form");
    host.control(HISTORY, json!({"on": false}));
    shared(&host, &mut d);
    d.until("it counts nothing", |engine| counts(engine).is_none());
    assert_eq!((read(&mut d).as_str(), may_be_by_others(&d.engine)), (OURS, false));
    assert!(asked(&host).is_empty());
}
