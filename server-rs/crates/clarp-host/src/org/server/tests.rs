//! What an organization's server answers, as this computer reads it: against what the contract has
//! written down, where this tree has that, and with the stand-in that the other tests ask.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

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

#[test]
fn a_card_says_what_its_server_can() {
    let old = Card::of(&json!({ "capabilities": ["rooms", "sse", "artifacts"] }));
    assert_eq!((old.refs, old.dms, old.media_bytes), (false, false, MEDIA_UNTOLD));
    assert_eq!(Card::of(&Value::Null), old);
    let larger = Card::of(&json!({ "limits": { "media_bytes": MEDIA_MOST * 2 } }));
    assert_eq!(larger.media_bytes, MEDIA_MOST, "a Host takes no more than it can keep");
    for (name, record) in records("artifact-refs-v1") {
        if name == "peer-card" {
            let card = Card::of(&record["response"]["body"]);
            let most = record["response"]["body"]["limits"]["media_bytes"].as_u64();
            assert_eq!((card.refs, card.dms, Some(card.media_bytes)), (true, true, most));
        }
    }
}

#[test]
fn the_head_of_a_file_says_how_large_it_is_and_what_it_is() {
    let told = |head: &[(&str, &str)]| {
        let named = |(name, value): &(&str, &str)| {
            (name.parse::<header::HeaderName>().unwrap(), value.parse().unwrap())
        };
        Told::of(&head.iter().map(named).collect())
    };
    let digest = "fc19b1997119425765295aeab72d76faa6927d4f83985d328c26f20468d6cc76";
    let tag = format!("W/\"{digest}\"");
    let part = told(&[("Content-Range", "bytes 0-0/4000"), ("ETag", &tag), ("Content-Length", "1")]);
    assert_eq!((part.bytes, part.of_bytes, part.sha256.as_deref()), (Some(1), Some(4000), Some(digest)));
    // Not every server names a file by its digest.
    let other = told(&[("ETag", "\"v1\""), ("Content-Type", "audio/mpeg")]);
    assert_eq!((other.sha256, other.content_type.as_str()), (None, "audio/mpeg"));
    for (name, record) in records("artifact-refs-v1") {
        let answer = &record["response"];
        if !name.starts_with("media") || !answer["bytes"].is_u64() {
            continue;
        }
        let head = answer["headers"].as_object().unwrap().iter();
        let head: Vec<_> = head.map(|(name, value)| (name.as_str(), value.as_str().unwrap())).collect();
        let read = told(&head);
        let part = answer["status"] == 206;
        assert_eq!(read.bytes, answer["bytes"].as_u64(), "{name}");
        assert_eq!((read.of_bytes, read.sha256.is_some()), (part.then_some(4000), true), "{name}");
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
    assert_eq!(lines, [Line::Alive, Line::At(7), Line::Event(event), Line::At(8), Line::Alive]);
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
        let sharing = |revision: u64| json!({
            "scope": "org", "scope_role": "view", "members": [{ "user_id": "usr-bob", "role": "edit" }],
            "expected_sharing_revision": revision,
        });
        let mut answers = vec![("artifact-create", made), ("artifact", server.get(&at)?)];
        answers.push(("artifact-update", server.put_over(&at, &json!({ "summary": "New" }), 1)?));
        let merge = json!({ "title": "Weekly", "on_conflict": "merge" });
        answers.push(("artifact-merge", server.put_over(&at, &merge, 1)?));
        answers.push(("restore", server.restore(&at, &json!({ "revision": 1, "expected_revision": 3 }))?));
        answers.push(("revision", server.get(&format!("{at}/revisions/2"))?));
        answers.push(("revisions", server.get(&format!("{at}/revisions"))?));
        answers.push(("artifacts", server.get("/v1/artifacts")?));
        answers.push(("sharing", server.get(&format!("{at}/sharing"))?));
        answers.push(("sharing-put", server.put(&format!("{at}/sharing"), &sharing(1))?));
        for (name, asked) in [
            ("sharing-conflict", server.put(&format!("{at}/sharing"), &sharing(1))),
            ("artifact-update-stale", server.put_over(&at, &json!({ "title": "Late" }), 1)),
        ] {
            answers.push((name, asked.unwrap_err().body()));
        }
        Ok(answers)
    });
    for (name, answer) in answers.await.unwrap() {
        let (ours, theirs) = (shape(&answer), shape(&recorded[name]["response"]["body"]));
        for (under, fields) in &ours {
            assert_eq!(Some(fields), theirs.get(under).or(Some(fields)), "{name}: {under}");
        }
    }
}
