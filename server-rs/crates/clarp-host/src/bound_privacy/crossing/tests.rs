//! What of a request and of a tool's call may name an agent, and what never does.

use axum::http::{HeaderName, HeaderValue};

use super::super::owners::owners_tool;
use super::*;

fn call(line: &str) -> ToolCall {
    let mut words = line.split(' ').map(str::to_owned);
    ToolCall {
        tool: words.next().unwrap(),
        argv: words.collect(),
        ..ToolCall::default()
    }
}

fn works_for(org_id: Option<&str>) -> Reader {
    Reader::Agent {
        agent_id: "agent-1".into(),
        kind: "codex".into(),
        home: String::new(),
        provider: String::new(),
        org_id: org_id.map(str::to_owned),
        reaches_owner: false,
    }
}

#[test]
fn a_header_is_read_as_its_route_reads_it_and_words_name_nobody() {
    let mut headers = HeaderMap::new();
    for (name, value) in [
        ("x-session", &b"agent-own\xa0"[..]),
        ("x-caption", b"agent-caption"),
        ("x-recording-title", b"agent-title"),
        (crate::turn_identity::HEADER, b"agent-turn"),
        ("content-type", b"agent-type"),
    ] {
        let name = HeaderName::from_bytes(name.to_lowercase().as_bytes()).unwrap();
        headers.insert(name, HeaderValue::from_bytes(value).unwrap());
    }
    assert_eq!(in_headers(&headers), ["agent-own"]);
}

/// The route says whether it takes JSON: what a caller calls its body does not.
#[test]
fn a_body_is_read_wherever_its_route_takes_json() {
    for (method, route) in [
        (Method::POST, "/agent-schedules"),
        (Method::DELETE, "/background-jobs/{id}"),
        (Method::PUT, "/widgets/{id}"),
        (Method::POST, "/upload/chunked/{id}"),
    ] {
        assert!(json_limit(&method, route).is_some(), "{method} {route}");
    }
    for (method, route) in [
        (Method::POST, "/media"),
        (Method::POST, "/tools/media"),
        (Method::POST, "/transcribe"),
        (Method::PUT, "/uploads/{id}/original"),
        (Method::PUT, "/upload/chunked/{id}"),
        (Method::PUT, "/recordings/sessions/{id}/chunks/{seq}"),
    ] {
        assert!(json_limit(&method, route).is_none(), "{method} {route}");
    }
}

/// One of the readers behind the routes takes what JSON does not have, and it is heard here too.
#[test]
fn a_body_is_understood_as_any_of_its_readers_understands_it() {
    let strict = br#"{"session": "agent-own"}"#;
    let loose = br#"{"session": "agent-own", "payload": NaN}"#;
    for said in [&strict[..], loose] {
        assert_eq!(read(said).unwrap()["session"], "agent-own");
    }
    assert!(read(b"--boundary\r\nagent-own").is_none());
}

#[test]
fn the_words_of_a_command_line_are_told_from_its_text() {
    let line = "schedule add --session agent-a --text agent-b --cron=daily --name= agent-c";
    let line: Vec<&str> = line.split(' ').collect();
    let expected = [
        ("", "schedule"),
        ("", "add"),
        ("session", "agent-a"),
        ("cron", "daily"),
        ("name", ""),
        ("", "agent-c"),
    ];
    assert_eq!(words(&line), expected);
}

#[test]
fn a_call_names_agents_only_where_its_command_does() {
    for (line, expected) in [
        ("call start Alice Bob", &["Alice", "Bob"][..]),
        ("call start --call call-1 Alice", &["Alice"]),
        ("call add Alice", &["Alice"]),
        ("call ring --agent Alice --reason Bob", &["Alice"]),
        ("call ring --agent=Alice", &["Alice"]),
        ("call ring-cancel ring-1", &[]),
        ("call end", &[]),
        ("oracle connect Alice --principal phone-1", &["Alice"]),
        ("agent list Alice", &[]),
    ] {
        let words: Vec<&str> = line.split(' ').collect();
        assert_eq!(calling(&words), expected, "{line}");
    }
}

/// The background job is the one the tool names, whichever session stands before it.
#[test]
fn a_job_is_found_by_its_id() {
    let about = |line: &str| job(&call(line));
    let named = "pod-agent-bg agent-a job-finish nightly";
    assert_eq!(about(named).as_deref(), Some("nightly"));
    assert_eq!(about("pod-agent-bg agent-a list nightly"), None);
    assert_eq!(about("pod-admin agent-a job-finish nightly"), None);
}

/// What only the owner does is refused to an organization's agent and to nobody else, and what an
/// agent does for itself is left to it.
#[test]
fn the_owners_own_requires_an_identified_caller_on_a_mixed_host() {
    let owners = [
        "pod-app chats open",
        "pod-admin backup create",
        "pod-admin call end",
        "pod-admin call rings off",
        "pod-admin call start Alice",
        "pod-admin controller-action list",
        "pod-admin calendar --session agent-own --title Sync",
        "pod-admin intention delete int-1",
        "pod-admin janitor pause janitor-1",
        "pod-admin location --session agent-own",
        "pod-admin oracle connect Alice",
        "pod-admin pair phone",
        "pod-admin persona create Reader",
        "pod-admin transcription settings",
        "pod-admin transcription settings --engines local",
        "pod-admin voice migrate",
    ];
    let its_own = [
        "pod-app --help",
        "pod-admin call ring --reason Hello --say Hello",
        "pod-admin call ring-cancel ring-1",
        "pod-admin call rings status",
        "pod-admin call status",
        "pod-admin janitor list",
        "pod-admin transcription agent",
        "pod-admin transcription discover",
        "pod-admin org list",
        "pod-admin schedule list",
        "pod-agent-artifacts list",
    ];
    let of_alpha = works_for(Some("org-alpha"));
    for line in owners {
        let refused = owners_tool(&call(line), &of_alpha, true).expect(line);
        assert_eq!(refused.exit, super::super::TOOL_REFUSED, "{line}");
        assert!(refused.stderr.contains(super::super::OTHER_ORG), "{line}");
    }
    for line in its_own {
        assert!(
            owners_tool(&call(line), &of_alpha, true).is_none(),
            "{line}"
        );
    }
    for line in owners {
        assert!(
            owners_tool(&call(line), &Reader::Unknown, true)
                .expect(line)
                .stderr
                .contains("verified_turn_required")
        );
        for reader in [works_for(None), Reader::Owner] {
            assert!(owners_tool(&call(line), &reader, true).is_none());
        }
    }
    for reader in [works_for(None), Reader::Owner, Reader::Unknown] {
        for line in owners.iter().chain(&its_own) {
            let refused = owners_tool(&call(line), &reader, false);
            assert!(refused.is_none(), "{reader:?}: {line}");
        }
    }
}

#[test]
fn a_place_is_a_route_and_what_lies_under_it() {
    let places = ["/calls", "/client-control/"];
    for route in ["/calls", "/calls/end", "/client-control/state"] {
        assert!(under(route, &places), "{route}");
    }
    for route in ["/callsign", "/client-controls", "/call"] {
        assert!(!under(route, &places), "{route}");
    }
}
