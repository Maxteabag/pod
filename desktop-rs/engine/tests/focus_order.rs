//! Local reading and incoming focus events continue while a previous
//! selection waits for an acknowledgement from the Host.

mod common;

use clarp_core::chat_key::Session;
use clarp_core::panes::Content;
use clarp_core::transcript_cache::TranscriptCache;
use common::{Driver, Host};
use serde_json::json;
use std::time::Duration;

const HOLD: &str = "/__control/hold-notification-response";

fn writes(host: &Host, method: &str) -> Vec<String> {
    host.requests(method, "/select")
        .iter()
        .map(|r| r["body"]["session"].as_str().unwrap().to_owned())
        .collect()
}

fn held_start(host: &Host, cached: bool) -> Driver {
    host.control(HOLD, json!({"path":"/select","once":true}));
    let mut d = if cached {
        let dir = host.dir.join("cache");
        let roster = json!({"agents":[{"session":"rachel","agent_id":"a1","persona":"Rachel"}]});
        TranscriptCache::new(&dir)
            .save_roster(&host.base, roster.as_object().unwrap())
            .unwrap();
        let mut d = Driver::with_transcript_cache(&host.base, &dir);
        d.engine.start();
        assert_eq!(
            d.engine.selected_session(),
            "rachel",
            "restored before the first pump"
        );
        d
    } else {
        let mut d = Driver::new(&host.base);
        d.connect();
        d
    };
    // Wait only for arrival. Rachel cannot finish until the test releases her.
    d.until("first selection held", |e| {
        e.connected()
            && e.roster().find("mike").is_some()
            && !host.requests("HELD", "/select").is_empty()
    });
    assert_eq!(writes(host, "POST"), ["rachel"]);
    d.engine.select(&Session::new("mike"));
    assert_eq!(d.engine.selected_session(), "mike");
    d.until("Mike's rows load independently of focus", |e| {
        e.conversation("mike").is_some_and(|c| !c.rows().is_empty())
    });
    assert!(writes(host, "APPLIED").is_empty());
    d
}

fn release(host: &Host, d: &mut Driver, expected: &[&str]) {
    let before = writes(host, "POST");
    host.control(HOLD, json!({}));
    let mut last = None;
    d.until_within(
        "the final focus reached the Host",
        Duration::from_secs(5),
        |_, _| {
            let trace = (writes(host, "POST"), writes(host, "APPLIED"));
            let complete = trace.1.len() >= expected.len();
            if last.as_ref() != Some(&trace) {
                eprintln!("focus POST and APPLIED {trace:?}");
                last = Some(trace);
            }
            complete
        },
    );
    d.settle(Duration::from_millis(100));
    let received = writes(host, "POST");
    let applied = writes(host, "APPLIED");
    assert_eq!(
        before,
        ["rachel"],
        "before release {before:?}, received {received:?}, applied {applied:?}"
    );
    assert_eq!(received, expected, "applied {applied:?}");
    assert_eq!(applied, expected);
}

#[test]
fn restoring_then_selecting_keeps_local_rows_and_other_clients_independent() {
    for cached in [false, true] {
        let host = Host::start_fixture(
            if cached { "focus-cache" } else { "focus-fresh" },
            "focus_host.py",
            &[],
        );
        let mut d = held_start(&host, cached);
        for name in ["mike", "rachel"] {
            host.control(
                "/__control/event",
                json!({"type":"agent-focus", "session":name}),
            );
            d.until("the roster follows another client", |e| {
                e.roster().find(name).is_some_and(|agent| agent.focused)
            });
            assert_eq!(d.engine.selected_session(), "mike");
        }
        release(&host, &mut d, &["rachel", "mike"]);
        assert_eq!(d.engine.selected_session(), "mike");
        assert!(d.engine.roster().find("rachel").unwrap().focused);
        assert!(!d.engine.roster().find("mike").unwrap().focused);
    }
}

#[test]
fn a_blank_workspace_discards_the_unsent_focus_but_keeps_the_in_flight_barrier() {
    let host = Host::start_fixture("focus-clear", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    d.engine.with_panes(|p| p.set_active_chat(Content::Empty));
    assert!(d.engine.selected_session().is_empty());
    d.engine.select(&Session::new("rachel"));
    release(&host, &mut d, &["rachel", "rachel"]);
}

#[test]
fn a_pair_room_discards_pending_agent_focus() {
    let host = Host::start_fixture("focus-room", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    d.engine.select(&Session::new("pair:a1:a2"));
    d.until("pair room opens", |e| {
        e.conversation("pair:a1:a2")
            .is_some_and(|c| !c.rows().is_empty())
    });
    d.engine.select(&Session::new("rachel"));
    release(&host, &mut d, &["rachel", "rachel"]);
}

#[test]
fn an_artifact_keeps_the_underlying_chat_focus() {
    let host = Host::start_fixture("focus-artifact", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    d.engine.with_panes(|p| p.open_artifact_pane(""));
    assert_eq!(d.engine.selected_session(), "mike");
    release(&host, &mut d, &["rachel", "mike"]);
}

#[test]
fn selecting_a_janitor_retires_waiting_agent_focus() {
    let host = Host::start_fixture("focus-quiet", "focus_host.py", &[]);
    host.control("/__control/add-agent", json!({"session":"quiet"}));
    host.control(
        "/__control/agent",
        json!({"session":"quiet","set":{"is_janitor":true}}),
    );
    let mut d = held_start(&host, false);
    assert!(d.engine.roster().find("quiet").unwrap().janitor);
    d.engine.select(&Session::new("quiet"));
    assert_eq!(d.engine.selected_session(), "quiet");
    d.engine.select(&Session::new("rachel"));
    release(&host, &mut d, &["rachel", "rachel"]);
}

#[test]
fn a_truncated_previous_acknowledgement_does_not_fail_the_open_chat() {
    let host = Host::start_fixture("focus-truncate", "focus_host.py", &[]);
    host.control(HOLD, json!({"path":"/select","once":true,"truncate":true}));
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("first selection held", |_| {
        !host.requests("HELD", "/select").is_empty()
    });
    d.engine.select(&Session::new("mike"));
    host.control(HOLD, json!({}));
    d.until("Mike opens despite an interrupted acknowledgement", |e| {
        e.conversation("mike").is_some_and(|c| !c.rows().is_empty())
            && !host.requests("TRUNCATED", "/select").is_empty()
            && !writes(&host, "APPLIED").is_empty()
    });
    d.settle(Duration::from_millis(100));
    assert_eq!(writes(&host, "POST"), ["rachel", "mike"]);
    assert_eq!(writes(&host, "APPLIED"), ["mike"]);
    assert_eq!(d.engine.selected_session(), "mike");
    assert!(d.engine.error().is_empty(), "{}", d.engine.error());
}

fn start_recheck(host: &Host, d: &mut Driver) -> u64 {
    let count = host.requests("GET", "/server-info").len();
    host.control(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
    host.control(
        "/__control/event",
        json!({"type":"server-version", "version":"focus-probe"}),
    );
    d.until("Host identity and capability recheck held", |e| {
        e.notification_check("mike", "fake-host-1").is_some()
            && host.requests("GET", "/server-info").len() > count
    });
    d.engine.notification_check("mike", "fake-host-1").unwrap()
}

fn finish_recheck(host: &Host, d: &mut Driver, check: u64) {
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("Host identity confirmed", |e| {
        e.notification_check_finished("mike", check)
    });
}

#[test]
fn a_queued_legacy_selection_waits_for_the_capability_recheck() {
    let host = Host::start_fixture("focus-upgrade", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    let check = start_recheck(&host, &mut d);
    host.control(HOLD, json!({}));
    d.until("first visit applied", |_| {
        !writes(&host, "APPLIED").is_empty()
    });
    d.settle(Duration::from_millis(150));
    assert_eq!(
        writes(&host, "POST"),
        ["rachel"],
        "no legacy write during handshake"
    );
    finish_recheck(&host, &mut d, check);
    d.until("passive focus after upgrade", |_| {
        writes(&host, "APPLIED").len() >= 2
    });
    let rows = host.requests("POST", "/select");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["body"], json!({"session":"mike","read":false}));
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn a_new_click_during_a_recheck_replaces_the_unsent_intent() {
    let host = Host::start_fixture("focus-recheck-click", "focus_host.py", &[]);
    let mut d = held_start(&host, true);
    let check = start_recheck(&host, &mut d);
    d.engine.select(&Session::new("rachel"));
    finish_recheck(&host, &mut d, check);
    release(&host, &mut d, &["rachel", "rachel"]);
    assert_eq!(
        host.requests("POST", "/select")[1]["body"],
        json!({"session":"rachel","read":false})
    );
}

#[test]
fn a_replacement_host_receives_no_queued_selection_from_the_previous_one() {
    let host = Host::start_fixture("focus-mismatch", "focus_host.py", &[]);
    let mut d = held_start(&host, false);
    host.control("/__control/server-id", json!({"server_id":"other-host"}));
    start_recheck(&host, &mut d);
    host.control("/__control/chat-read-feature", json!({"enabled":true}));
    d.until("different Host rejected", |e| !e.error().is_empty());
    host.control(HOLD, json!({}));
    d.until("first visit completed", |_| {
        !writes(&host, "APPLIED").is_empty()
    });
    d.settle(Duration::from_millis(150));
    assert_eq!(writes(&host, "POST"), ["rachel"]);
}

#[test]
fn a_dispatched_selection_is_never_retried_by_a_recheck() {
    let host = Host::start_fixture("focus-dispatched", "focus_host.py", &[]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("startup completed", |_| {
        !writes(&host, "APPLIED").is_empty()
    });
    host.control(HOLD, json!({"path":"/select","once":true}));
    d.engine.select(&Session::new("mike"));
    d.until("current visit on the wire", |_| {
        !host.requests("HELD", "/select").is_empty()
    });
    let check = start_recheck(&host, &mut d);
    finish_recheck(&host, &mut d, check);
    host.control(HOLD, json!({}));
    d.until("both visits completed", |_| {
        writes(&host, "APPLIED").len() >= 2
    });
    d.settle(Duration::from_millis(150));
    assert_eq!(writes(&host, "POST"), ["rachel", "mike"]);
}

#[test]
fn a_truncated_acknowledgement_cannot_poison_a_revisited_session() {
    for reselect_before_release in [true, false] {
        let host = Host::start_fixture(
            if reselect_before_release {
                "focus-revisit"
            } else {
                "focus-late-switch"
            },
            "focus_host.py",
            &[],
        );
        host.control(HOLD, json!({"path":"/select","once":true,"truncate":true}));
        let mut d = Driver::new(&host.base);
        d.connect();
        d.until("first visit held", |_| {
            !host.requests("HELD", "/select").is_empty()
        });
        if reselect_before_release {
            d.engine.select(&Session::new("mike"));
            d.engine.select(&Session::new("rachel"));
        }
        host.control(HOLD, json!({}));
        d.until("response broken", |_| {
            !host.requests("TRUNCATED", "/select").is_empty()
        });
        d.settle(Duration::from_millis(100));
        if !reselect_before_release {
            d.engine.select(&Session::new("mike"));
        }
        let expected = if reselect_before_release {
            vec!["mike", "rachel"]
        } else {
            vec!["mike"]
        };
        d.until("new visits completed", |_| {
            writes(&host, "APPLIED").len() >= expected.len()
        });
        d.settle(Duration::from_millis(100));
        assert_eq!(writes(&host, "APPLIED"), expected);
        assert!(d.engine.error().is_empty(), "{}", d.engine.error());
    }
}

#[test]
fn an_explicit_host_refusal_of_the_current_visit_stays_visible() {
    let host = Host::start_fixture("focus-refused", "focus_host.py", &[]);
    let mut d = Driver::new(&host.base);
    d.connect();
    d.until("first visit completed", |_| {
        !writes(&host, "APPLIED").is_empty()
    });
    host.control(
        "/__control/fail",
        json!({"path":"/select","status":409,"response":{"error":"This chat cannot be opened now."}}),
    );
    d.engine.select(&Session::new("mike"));
    d.until("the refusal is reported", |e| {
        e.error() == "This chat cannot be opened now."
    });
    assert_eq!(d.engine.selected_session(), "mike");
    assert_eq!(writes(&host, "POST"), ["rachel", "mike"]);
}

// No OS keyring access. Use the asynchronous credential path and delay
// pumping its result until after a click in the cached roster.
fn cached_click(host: &Host) -> Driver {
    let dir = host.dir.join("cache");
    let roster = json!({"agents":[
        {"session":"rachel","agent_id":"a1","persona":"Rachel","last_activity":2000},
        {"session":"mike","agent_id":"a2","persona":"Mike","last_activity":1000}
    ]});
    TranscriptCache::new(&dir)
        .save_roster(&host.base, roster.as_object().unwrap())
        .unwrap();
    let file = host.dir.join("fixture.json");
    std::fs::write(
        &file,
        json!({(host.base.clone()):"probe-token"}).to_string(),
    )
    .unwrap();
    let mut settings = clarp_core::settings::Settings::in_memory();
    clarp_core::hosts::remember(&mut settings, &host.base, "Cached Host");
    clarp_core::hosts::set_identity(&mut settings, &host.base, "", "fake-host-1");
    settings.set("credentials/backend", "file");
    settings.set("credentials/file", file.to_str().unwrap());
    use clarp_net::credentials::Backend;
    assert!(matches!(Backend::from_settings(&settings), Backend::File{path: Some(p)} if p == file));
    let mut d = Driver::with_config(clarp_engine::Config {
        base_url: host.base.clone(),
        token: String::new(),
        settings,
        workspace_store: None,
        keyring: true,
        transcript_cache: Some(dir),
        form_events: None,
    });
    d.engine.start();
    assert_eq!(d.engine.selected_session(), "rachel");
    assert!(d.engine.roster().find("mike").is_some());
    d.engine.select(&Session::new("mike"));
    assert_eq!(d.engine.selected_session(), "mike");
    assert!(host.requests("GET", "/server-info").is_empty());
    d
}

#[test]
fn a_cached_click_survives_its_own_credential_lookup() {
    let host = Host::start_fixture("focus-keyring", "focus_host.py", &["--chat-read-cursor"]);
    let mut d = cached_click(&host);
    d.until("Mike's log after credential resolution", |e| {
        e.connected() && e.conversation("mike").is_some_and(|c| !c.is_empty())
    });
    d.settle(Duration::from_millis(300));
    assert_eq!(writes(&host, "APPLIED"), ["mike"]);
    assert_eq!(
        host.requests("POST", "/select")[0]["body"],
        json!({"session":"mike","read":false})
    );
    assert!(host.requests("POST", "/chat-read").is_empty());
}

#[test]
fn a_replacement_connection_cannot_inherit_a_cached_click() {
    for token in ["probe-token", ""] {
        let name = if token.is_empty() {
            "focus-second-lookup"
        } else {
            "focus-new-connection"
        };
        let host = Host::start_fixture(name, "focus_host.py", &["--chat-read-cursor"]);
        let mut d = cached_click(&host);
        d.engine.connect_to_server(&host.base, token);
        d.until("replacement connected", |e| {
            e.connected() && e.roster().find("mike").is_some()
        });
        d.settle(Duration::from_millis(300));
        assert!(writes(&host, "POST").is_empty());
        assert!(host.requests("POST", "/chat-read").is_empty());
    }
}

#[test]
fn a_cached_click_does_not_follow_a_reused_address_to_another_host() {
    let host = Host::start_fixture(
        "focus-reused-address",
        "focus_host.py",
        &["--chat-read-cursor"],
    );
    host.control(
        "/__control/server-id",
        json!({"server_id":"replacement-host"}),
    );
    let mut d = cached_click(&host);
    d.until("new Host owns the same address", |e| {
        e.server_id() == "replacement-host" && e.connected() && e.roster().find("mike").is_some()
    });
    d.settle(Duration::from_millis(250));
    assert!(
        writes(&host, "POST").is_empty(),
        "cached visit delivered to replacement: {:?}",
        writes(&host, "POST")
    );
    d.engine.select(&Session::new("mike"));
    d.until("a new click belongs to the replacement", |_| {
        !writes(&host, "APPLIED").is_empty()
    });
    assert_eq!(writes(&host, "POST"), ["mike"]);
    assert_eq!(
        host.requests("POST", "/select")[0]["body"],
        json!({"session":"mike","read":false})
    );
    assert!(host.requests("POST", "/chat-read").is_empty());
}
