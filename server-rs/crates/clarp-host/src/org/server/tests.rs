//! What an organization's server answers, as this computer reads it: against what the contract has
//! written down, where this tree has that, and with the stand-in that the other tests ask.

use std::collections::{BTreeMap, BTreeSet};
use std::net::TcpListener;
use std::ops::ControlFlow;

use axum::http::{HeaderName, HeaderValue};
use serde_json::Map;

use super::*;
use crate::org::routes::beside;
use crate::org::testing::{Host, OrgServer, records};

const BASE: &str = "https://org-alpha.example.test";

/// The refusals of the contract by the names of their files.
fn refusals() -> Vec<(String, OrgRefusal, Value)> {
    let all = records("artifact-refs-v1").into_iter();
    let refused = all.filter_map(|(name, record)| {
        let answer = &record["response"];
        let status = answer["status"].as_u64().filter(|status| *status >= 400)?;
        let body = answer["body"].clone();
        let read = refused(BASE, u16::try_from(status).unwrap(), Some(body.clone()));
        Some((name, read, body))
    });
    refused.collect()
}

#[test]
fn a_refusal_keeps_its_code_and_everything_that_is_told_with_it() {
    for (name, read, told) in refusals() {
        assert_eq!(read.body(), told, "{name}");
        // Only these say that an artifact is not for this member, or is none.
        let shut = matches!(read.code.as_str(), "forbidden" | "artifact_not_found");
        assert_eq!(read.no_access(), shut, "{name}");
        assert!(!read.passing(), "{name}: asking again changes nothing");
    }
}

/// Without its name, and at a server that does not ask for it, what an agent does would pass for its
/// owner's own act.
#[test]
fn an_agent_is_named_there_whatever_letters_its_name_has() {
    let told = |can: &Value, name: &str| {
        let server = Server::new(BASE, "").for_its_owner(&Card::of(can), name, true);
        server.map(|server| server.by).map_err(|why| why.code)
    };
    let can = json!({ "capabilities": ["acts_by_agent"] });
    for (name, sent) in [
        ("agent-alice", "agent-alice"),
        ("Åse", "%C3%85se"),
        ("100% Åse", "100%25%20%C3%85se"),
    ] {
        let sent = HeaderValue::from_static(sent);
        let by = Some((sent, HeaderValue::from_static("owner")));
        assert_eq!(told(&can, name), Ok(by));
    }
    let refused = |why: &str| Err(why.to_owned());
    assert_eq!(told(&can, " "), refused("agent_name_required"));
    assert_eq!(
        told(&json!({}), "agent-alice"),
        refused("org_server_outdated")
    );
}

/// A server that tells what it can do, and breaks off at every other request.
fn breaks_off() -> String {
    let listens = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listens.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut asked in listens.incoming().flatten() {
            let mut head = [0; 4096];
            let read = asked.read(&mut head).unwrap_or(0);
            if head[..read].starts_with(format!("GET {CARD} ").as_bytes()) {
                let card = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                let _ = asked.write_all(card.as_bytes());
            }
        }
    });
    base
}

/// Everything waits for a server that is away. Where one request gets no answer, nothing waits for
/// that one.
#[tokio::test]
async fn one_request_without_an_answer_is_told_from_a_server_that_is_away() {
    async fn asks(server: Server) -> OrgRefusal {
        beside(move || server.get("/v1/me")).await.unwrap_err()
    }
    let waits = |why: &OrgRefusal| (why.passing(), why.away(), why.is_silence());
    let org = OrgServer::start("org-alpha");
    let server = Server::new(&org.url, "");
    org.loses("GET /v1/me");
    let why = asks(server.clone()).await;
    assert_eq!(waits(&why), (true, false, false), "{why}");
    org.away(true);
    let why = asks(server.clone()).await;
    assert_eq!(waits(&why), (true, true, true), "{why}");
    org.is_fronted();
    let why = asks(server).await;
    assert_eq!(waits(&why), (true, true, true), "{why}");

    let server = Server::new(&breaks_off(), "");
    let why = asks(server.clone()).await;
    assert_eq!(waits(&why), (true, false, false), "{why}");
    let why = beside(move || server.about("med_1")).await.unwrap_err();
    assert_eq!(
        (why.code.as_str(), why.is_silence()),
        ("media_broken", false)
    );
    let nobody = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let why = asks(Server::new(&base, "")).await;
    assert_eq!(waits(&why), (true, true, true), "{why}");
}

#[test]
fn a_file_says_which_room_it_was_sent_into_and_when() {
    let read = |fields: &[(&str, &str)]| {
        let field = |(name, value): &(&str, &str)| {
            let name = HeaderName::from_bytes(name.as_bytes()).unwrap();
            (name, HeaderValue::from_str(value).unwrap())
        };
        let about = Told::of(&fields.iter().map(field).collect()).about(1);
        (about.room, about.sent_ms)
    };
    let room = Some("room-two".to_owned());
    for (sent, read_as) in [
        ("1767225600000", 1_767_225_600_000),
        // It is as old as its room, then.
        ("soon", 0),
    ] {
        let of_a_room = read(&[(ROOM, "room-two"), (SENT, sent)]);
        assert_eq!(of_a_room, (room.clone(), Some(read_as)));
    }
    assert_eq!(read(&[(ROOM, "room-two")]), (room, None));
    assert_eq!(read(&[]), (None, None));

    // The contract has no other field of its own that would have to be read.
    for (name, record) in records("people-v1") {
        let fields = record["response"]["headers"].as_object();
        for field in fields.into_iter().flat_map(|fields| fields.keys()) {
            let is_known = !field.starts_with("Pod-") || [ROOM, SENT].contains(&field.as_str());
            assert!(is_known, "{name}: {field}");
        }
    }
}

#[test]
fn a_card_says_what_its_server_can() {
    let old = Card::of(&json!({ "capabilities": ["rooms", "sse", "artifacts"] }));
    assert_eq!(
        (old.refs, old.dms, old.media_bytes, old.bio_chars),
        (false, false, MEDIA_UNTOLD, 280)
    );
    let now = Card::of(&json!({ "limits": { "bio_chars": 2000 } }));
    assert_eq!(now.bio_chars, 2000);
    assert_eq!(Card::of(&Value::Null), old);
    let larger = Card::of(&json!({ "limits": { "media_bytes": MEDIA_MOST * 2 } }));
    assert_eq!(
        larger.media_bytes, MEDIA_MOST,
        "a Host takes no more than it can keep"
    );
    for (name, record) in records("artifact-refs-v1") {
        if name == "peer-card" {
            let card = Card::of(&record["response"]["body"]);
            let most = record["response"]["body"]["limits"]["media_bytes"].as_u64();
            assert_eq!(
                (card.refs, card.dms, Some(card.media_bytes)),
                (true, true, most.map(|most| most.min(MEDIA_MOST)))
            );
        }
    }
}

/// What an organization leaves to its members stands in its policy, in the words of its server.
#[test]
fn a_policy_says_what_is_left_to_the_owner_of_a_computer() {
    for (name, record) in records("policy-v1") {
        let is_left = match name.as_str() {
            "bundle" => false,
            "bundle-owner-decides" => true,
            _ => continue,
        };
        let policy = record["response"]["body"].clone();
        let policy: clarp_org::PolicyBundle = serde_json::from_value(policy).unwrap();
        let left = (policy.contact_details.0, policy.personal_agent_read.0);
        assert_eq!(left, (is_left, is_left), "{name}");
    }
}

#[test]
fn the_head_of_a_file_says_how_large_it_is_and_what_it_is() {
    let told = |head: &[(&str, &str)]| {
        let named = |(name, value): &(&str, &str)| {
            (
                name.parse::<header::HeaderName>().unwrap(),
                value.parse().unwrap(),
            )
        };
        Told::of(&head.iter().map(named).collect())
    };
    let digest = "fc19b1997119425765295aeab72d76faa6927d4f83985d328c26f20468d6cc76";
    let tag = format!("W/\"{digest}\"");
    let part = told(&[
        ("Content-Range", "bytes 0-0/4000"),
        ("ETag", &tag),
        ("Content-Length", "1"),
    ]);
    assert_eq!(
        (part.bytes, part.of_bytes, part.sha256.as_deref()),
        (Some(1), Some(4000), Some(digest))
    );
    // Not every server names a file by its digest.
    let other = told(&[("ETag", "\"v1\""), ("Content-Type", "audio/mpeg")]);
    assert_eq!(
        (other.sha256, other.content_type.as_str()),
        (None, "audio/mpeg")
    );
    for (name, record) in records("artifact-refs-v1") {
        let answer = &record["response"];
        if !name.starts_with("media") || !answer["bytes"].is_u64() {
            continue;
        }
        let head = answer["headers"].as_object().unwrap().iter();
        let head: Vec<_> = head
            .map(|(name, value)| (name.as_str(), value.as_str().unwrap()))
            .collect();
        let read = told(&head);
        let part = answer["status"] == 206;
        assert_eq!(read.bytes, answer["bytes"].as_u64(), "{name}");
        assert_eq!(
            (read.of_bytes, read.sha256.is_some()),
            (part.then_some(4000), true),
            "{name}"
        );
    }
}

/// A stream says where it stands: with each event, and by itself where there is nothing to tell.
#[test]
fn a_stream_is_read_line_by_line_with_where_it_stands() {
    let said = ": hello\nid: 7\n\nid: 8\nevent: artifact_updated\ndata: {\"a\":\ndata: 1}\n\n:\n\ndata: cut";
    let mut lines = Vec::new();
    let read = read_events(said.as_bytes(), |line| {
        lines.push(line);
        ControlFlow::Continue(())
    });
    assert!(read.is_err(), "what was cut off is no event");
    let event = Event {
        name: "artifact_updated".to_owned(),
        data: "{\"a\":\n1}".to_owned(),
    };
    assert_eq!(
        lines,
        [
            Line::Alive,
            Line::At(7),
            Line::Event(event),
            Line::At(8),
            Line::Alive
        ]
    );
}

/// The names of the fields of an answer, and of what lies in it. What an artifact holds itself is
/// its maker's to name, and an empty list says nothing of what it lists.
fn shape(answer: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut all = BTreeMap::new();
    let mut names = |under: &str, fields: &Map<String, Value>| {
        all.insert(under.to_owned(), fields.keys().cloned().collect());
    };
    let fields = answer.as_object().unwrap();
    names("", fields);
    for (name, value) in fields.iter().filter(|(name, _)| *name != "payload") {
        let first = value.as_array().and_then(|several| several.first());
        if let Some(inside) = first.unwrap_or(value).as_object() {
            names(name, inside);
        }
    }
    all
}

/// Whether each of these answers has the fields that the contract's of this name has.
fn as_recorded(recorded: &BTreeMap<String, Value>, answers: Vec<(&str, Value)>) {
    for (name, answer) in answers {
        let (ours, theirs) = (shape(&answer), shape(&recorded[name]["response"]["body"]));
        for (under, fields) in &ours {
            assert_eq!(
                Some(fields),
                theirs.get(under).or(Some(fields)),
                "{name}: {under}"
            );
        }
    }
}

/// The other tests are worth as much as the server they ask is like the real one.
#[tokio::test]
async fn the_stand_in_answers_as_the_contract_has_it() {
    let recorded: BTreeMap<_, _> = records("artifact-refs-v1").into_iter().collect();
    if recorded.is_empty() {
        return;
    }
    let org = OrgServer::start("org-alpha");
    for who in ["alice", "bob"] {
        org.person(who, "member");
    }
    let host = Host::new("stand-in").await;
    host.joins(&org, "usr-alice").await;
    let server = host.app.org.reach("org-alpha").unwrap().server();
    let answers = beside(move || {
        let file = server.upload("audio/mpeg", b"ID3 a talk", None)?;
        let file = file["media_id"].as_str().unwrap();
        let made = server.post("/v1/artifacts", &json!({
            "title": "Weekly update", "artifact_kind": "audio", "media_id": file,
            "payload": { "url": format!("/v1/media/{file}") }, "scope": "private",
            "members": [{ "user_id": "usr-bob", "role": "edit" }], "updated_by_agent": "agent-alice",
        }))?;
        let at = format!("/v1/artifacts/{}", made["id"].as_str().unwrap());
        let sharing = |revision: u64| {
            json!({
                "scope": "org", "scope_role": "view", "members": [{ "user_id": "usr-bob", "role": "edit" }],
                "expected_sharing_revision": revision,
            })
        };
        let mut answers = vec![("artifact-create", made), ("artifact", server.get(&at)?)];
        answers.push((
            "artifact-update",
            server.put_over(&at, &json!({ "summary": "New" }), 1)?,
        ));
        let merge = json!({ "title": "Weekly", "on_conflict": "merge" });
        answers.push(("artifact-merge", server.put_over(&at, &merge, 1)?));
        answers.push((
            "restore",
            server.restore(&at, &json!({ "revision": 1, "expected_revision": 3 }))?,
        ));
        answers.push(("revision", server.get(&format!("{at}/revisions/2"))?));
        answers.push(("revisions", server.get(&format!("{at}/revisions"))?));
        answers.push(("artifacts", server.get("/v1/artifacts")?));
        answers.push(("sharing", server.get(&format!("{at}/sharing"))?));
        answers.push((
            "sharing-put",
            server.put(&format!("{at}/sharing"), &sharing(1))?,
        ));
        for (name, asked) in [
            (
                "sharing-conflict",
                server.put(&format!("{at}/sharing"), &sharing(1)),
            ),
            (
                "artifact-update-stale",
                server.put_over(&at, &json!({ "title": "Late" }), 1),
            ),
        ] {
            answers.push((name, asked.unwrap_err().body()));
        }
        Ok(answers)
    });
    as_recorded(&recorded, answers.await.unwrap());
}

const AVATAR: &str = "/v1/me/avatar";

/// The same for the people there, for chats between two of them, and for their calls.
#[tokio::test]
async fn the_stand_in_tells_of_people_and_of_what_two_of_them_have_as_the_contract_has_it() {
    let recorded: BTreeMap<_, _> = ["people-v1", "calls-v1"]
        .into_iter()
        .flat_map(records)
        .collect();
    if recorded.is_empty() {
        return;
    }
    let org = OrgServer::start("org-alpha");
    // The examples may be of a server that recorded no calls yet.
    if recorded["calls-host"]["response"]["body"]["calls"][0]["recorded"].is_null() {
        org.before_recordings();
    }
    for (who, role) in [("alice", "member"), ("bob", "member"), ("dave", "guest")] {
        org.person(who, role);
    }
    let host = Host::new("stand-in-people").await;
    host.joins(&org, "usr-alice").await;
    let (orgs, alice) = (
        host.app.org.clone(),
        host.app.org.reach("org-alpha").unwrap(),
    );
    let server = alice.server();
    let answers = beside(move || {
        let asked = json!({ "user_id": "usr-bob", "agent_name": "agent-alice" });
        let opened = server.post("/v1/dms", &asked)?;
        let at = format!("/v1/rooms/{}/agents", opened["room_id"].as_str().unwrap());
        let again = server.post(
            &format!("{at}/request"),
            &json!({ "agent_name": "agent-alice" }),
        )?;
        let me = orgs.device(&alice)?;
        Ok(vec![
            ("members-page", server.get("/v1/members?limit=1")?),
            ("member", server.member("usr-bob")?),
            ("me-host", server.get("/v1/me")?),
            ("me", me.get("/v1/me")?),
            (
                "me-patch",
                me.patch_over("/v1/me", &json!({ "bio": "Here." }), 1)?,
            ),
            (
                "me-avatar-put",
                me.put_picture(AVATAR, "image/png", b"\x89PNG of her")?,
            ),
            ("me-avatar-delete", me.delete(AVATAR)?),
            ("dms-open-by-host", opened),
            ("agent-request", again),
        ])
    });
    as_recorded(&recorded, answers.await.unwrap());

    let room = org.chat_between("usr-alice", "usr-bob").unwrap();
    org.answers(&room, "agent-alice", true);
    let two = json!({ "body": "On Monday.", "from_agent": "agent-alice", "mentions": [] });
    let (call, _) = org.transcribed(&room, &["usr-alice", "usr-bob"], "Shall we?\nYes.", "ready");
    let server = host.app.org.reach("org-alpha").unwrap().server();
    let (at, asker) = (format!("/v1/rooms/{room}"), server.clone());
    let answers = beside(move || {
        server.post(&format!("{at}/messages"), &two)?;
        Ok(vec![
            ("dms-list-host", server.get("/v1/dms")?),
            ("agents", server.get(&format!("{at}/agents"))?),
            ("calls-host", server.get(&format!("{at}/calls"))?),
            ("call-ended", server.get(&format!("/v1/calls/{call}"))?),
            (
                "call-transcript",
                server.get(&format!("/v1/calls/{call}/transcript"))?,
            ),
        ])
    });
    as_recorded(&recorded, answers.await.unwrap());

    // What it refuses, it refuses as they do.
    let (orgs, alice) = (
        host.app.org.clone(),
        host.app.org.reach("org-alpha").unwrap(),
    );
    let refusals = beside(move || {
        let ask = |more: Value| asker.post("/v1/dms", &more).unwrap_err();
        let me = orgs.device(&alice)?;
        let mine = |fields: Value, seen| me.patch_over("/v1/me", &fields, seen).unwrap_err();
        let hidden = json!({ "display_name": "" });
        let seen_as = |picture: &[u8]| {
            let put = me.put_picture(AVATAR, "image/png", picture);
            put.unwrap_err()
        };
        Ok(vec![
            ("me-avatar-unsupported", seen_as(b"Release notes")),
            (
                "me-avatar-too-large",
                seen_as(&vec![0; 5 * 1024 * 1024 + 1]),
            ),
            ("member-not-found", asker.member("usr-nobody").unwrap_err()),
            (
                "dms-open-self",
                ask(json!({ "user_id": "usr-alice", "agent_name": "agent-alice" })),
            ),
            (
                "dms-open-unknown",
                ask(json!({ "user_id": "usr-nobody", "agent_name": "agent-alice" })),
            ),
            (
                "dms-open-guest",
                ask(json!({ "user_id": "usr-dave", "agent_name": "agent-alice" })),
            ),
            (
                "dms-open-by-host-unnamed",
                ask(json!({ "user_id": "usr-bob" })),
            ),
            ("me-patch-stale", mine(json!({ "bio": "Late." }), 1)),
            ("me-patch-empty", mine(json!({}), 2)),
            ("me-patch-invalid-name", mine(hidden, 2)),
            (
                "me-patch-invalid-bio",
                mine(json!({ "bio": "x".repeat(281) }), 2),
            ),
            (
                "call-not-found",
                asker.get("/v1/calls/call_nowhere").unwrap_err(),
            ),
        ])
    });
    for (name, refused) in refusals.await.unwrap() {
        let answer = &recorded[name]["response"];
        let expected = (answer["status"].as_u64(), answer["body"]["error"].as_str());
        let read = (Some(u64::from(refused.status)), Some(refused.code.as_str()));
        assert_eq!(read, expected, "{name}");
    }
}
