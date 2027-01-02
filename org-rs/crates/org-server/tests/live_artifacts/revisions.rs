use super::*;
use std::time::{Duration, Instant};

/// A change sent with this `If-Match`, or without one where it is empty.
fn put(who: &Person, artifact: &Value, if_match: &str, body: Value) -> Request<Body> {
    let mut head = request("PUT", &path_of(artifact), who);
    if !if_match.is_empty() {
        head = head.header("if-match", if_match);
    }
    with_json(head, body.to_string())
}

#[tokio::test]
async fn a_new_artifact_carries_its_whole_state() {
    let org = Org::memory();
    let alice = org.member("alice");
    let body = json!({"title":" Plan ","summary":"first","content":"# One","scope":"org"});
    let made = org
        .ask(with_json(
            request("POST", ARTIFACTS, &alice),
            body.to_string(),
        ))
        .await;
    assert_eq!((made.status, made.header("etag")), (201, "\"1\""));
    let artifact = made.json();
    assert!(artifact["created_at"].as_i64().unwrap() > 0);
    assert_eq!(
        artifact,
        json!({
            "id": artifact["id"], "artifact_id": artifact["id"], "org_id": org.state.org_id,
            "scope": "org", "title": "Plan", "summary": "first", "artifact_kind": null,
            "content_type": "text/markdown", "content": "# One", "media_id": null,
            "size_bytes": null, "sha256": sha256_hex(b"# One"), "payload": null,
            "version_label": null, "members": [],
            "sharing": {"mode": "org", "shared_count": 0, "scope_role": "edit",
                "sharing_revision": 1, "can_manage": true, "my_role": "owner"},
            "revision": 1, "restored_from": null,
            "created_at": artifact["created_at"], "updated_at": artifact["created_at"],
            "created_by": alice.id, "updated_by": alice.id, "updated_by_name": "alice",
            "updated_by_agent": null, "owner_user_id": alice.id, "source_room_id": null,
            "source_agent": null, "copied_from": null,
        })
    );

    let head = request("GET", &path_of(&artifact), &alice);
    let read = org.ask(head.body(Body::empty()).unwrap()).await;
    assert_eq!((read.status, read.header("etag")), (200, "\"1\""));
    assert_eq!(read.json(), artifact);

    let mut listed = artifact;
    listed.as_object_mut().unwrap().remove("content");
    let list = org.get(ARTIFACTS, &alice).await;
    assert_eq!(list, json!({"artifacts":[listed]}));
}

/// The answer may have been lost, and whoever sends it again wants no second one.
#[tokio::test]
async fn an_artifact_that_is_sent_twice_is_there_once() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let sends = async |who: &Person, name: &str, status: u16| {
        let plan = json!({"title":"Plan","content":"one","scope":"org","client_artifact_id":name});
        org.call("POST", ARTIFACTS, who, plan, status).await
    };
    let plan = sends(&alice, "plan-1", 201).await;
    assert_eq!(sends(&alice, "plan-1", 200).await, plan);
    let changed = json!({"content":"two","expected_revision":1});
    org.call("PUT", &path_of(&plan), &alice, changed, 200).await;
    assert_eq!(sends(&alice, "plan-1", 200).await["content"], "two");
    // Another one of hers, and one of somebody else, who has names of their own.
    sends(&alice, "plan-2", 201).await;
    sends(&bob, "plan-1", 201).await;
    for wrong in ["", &"x".repeat(65)] {
        let refused = sends(&alice, wrong, 400).await;
        assert_eq!(refused["error"], "invalid_client_artifact_id");
    }
    assert_eq!(org.count("artifacts"), 3);

    // What she has deleted since does not come back.
    org.call("DELETE", &path_of(&plan), &alice, Value::Null, 200)
        .await;
    let gone = sends(&alice, "plan-1", 404).await;
    assert_eq!(gone["error"], "artifact_not_found");
    assert_eq!(org.count("artifacts"), 2);
}

#[tokio::test]
async fn every_revision_can_be_read_back() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let first = org
        .publish(&alice, json!({"summary":"start","content":"one"}))
        .await;
    let path = path_of(&first);

    let body = json!({"content":"two","summary":"second try"});
    let changed = org.ask(put(&bob, &first, "\"1\"", body)).await;
    assert_eq!((changed.status, changed.header("etag")), (200, "\"2\""));
    let second = changed.json();
    // What the two of them may do with it is not the same.
    let as_bob = org.get(&format!("{path}/revisions/1"), &bob).await["sharing"].clone();
    assert_eq!(
        (&as_bob["my_role"], &as_bob["can_manage"]),
        (&json!("edit"), &json!(false))
    );
    let mut expected = first.clone();
    for (name, value) in [
        ("content", json!("two")),
        ("sha256", json!(sha256_hex(b"two"))),
        ("summary", json!("second try")),
        ("revision", json!(2)),
        ("updated_at", second["updated_at"].clone()),
        ("updated_by", json!(bob.id)),
        ("updated_by_name", json!("bob")),
        ("sharing", as_bob),
    ] {
        expected[name] = value;
    }
    assert_eq!(second, expected);
    assert!(second["updated_at"].as_i64() >= first["updated_at"].as_i64());

    let body = json!({"title":"Plan B","content_type":"text/plain","expected_revision":2});
    let third = org.call("PUT", &path, &alice, body, 200).await;
    assert_eq!(
        (&third["title"], &third["content_type"], &third["content"]),
        (&json!("Plan B"), &json!("text/plain"), &json!("two"))
    );
    let same = |one: &Value, other: &Value| {
        let but_for_the_reader = |artifact: &Value| {
            let mut artifact = artifact.clone();
            artifact.as_object_mut().unwrap().remove("sharing");
            artifact
        };
        assert_eq!(but_for_the_reader(one), but_for_the_reader(other));
    };
    same(&org.get(&path, &bob).await, &third);

    let history = org.get(&format!("{path}/revisions"), &bob).await;
    let entry = |artifact: &Value| {
        let mut entry = json!({});
        for field in [
            "revision",
            "version_label",
            "title",
            "summary",
            "sha256",
            "media_id",
            "updated_at",
            "updated_by",
            "updated_by_name",
            "updated_by_agent",
            "restored_from",
        ] {
            entry[field] = artifact[field].clone();
        }
        entry
    };
    assert_eq!(
        history,
        json!({"artifact_id":first["id"],"has_more":false,
            "revisions":[entry(&third),entry(&second),entry(&first)]})
    );
    for artifact in [&first, &second, &third] {
        let path = format!("{path}/revisions/{}", artifact["revision"]);
        same(&org.get(&path, &bob).await, artifact);
    }
    for missing in ["0", "4", "-1"] {
        org.refuse(&format!("{path}/revisions/{missing}"), &bob, 404)
            .await;
    }
}

#[tokio::test]
async fn a_stale_writer_is_told_the_current_revision() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let artifact = org.publish(&alice, json!({})).await;
    let current = org
        .change(&alice, &artifact, json!({"content":"two"}))
        .await;
    let log = org.count("audit_log");

    let by_header = put(&bob, &artifact, "\"1\"", json!({"content":"lost"}));
    let by_body = |revision: i64| {
        let body = json!({"content":"lost","expected_revision":revision});
        put(&bob, &artifact, "", body)
    };
    for stale in [by_header, by_body(1), by_body(0), by_body(99)] {
        let reply = org.ask(stale).await;
        reply.refused(409, "revision_conflict");
        assert_eq!(reply.json()["current_revision"], 2);
        assert_eq!(reply.header("etag"), "\"2\"");
    }
    assert_eq!(org.get(&path_of(&artifact), &alice).await, current);
    assert_eq!(org.count("artifact_revisions"), 2);
    assert_eq!(org.count("audit_log"), log);

    let body = json!({"content":"three"});
    let retried = org.ask(put(&bob, &artifact, "\"2\"", body)).await;
    assert_eq!(
        (retried.status, &retried.json()["revision"]),
        (200, &json!(3))
    );
}

#[tokio::test]
async fn a_change_names_the_revision_it_was_made_from() {
    let org = Org::memory();
    let alice = org.member("alice");
    let artifact = org.publish(&alice, json!({})).await;
    for (if_match, body, status, code) in [
        ("", json!({"title":"x"}), 428, "revision_required"),
        ("*", json!({"title":"x"}), 400, "invalid_revision"),
        ("\"one\"", json!({"title":"x"}), 400, "invalid_revision"),
        ("\"\"", json!({"title":"x"}), 400, "invalid_revision"),
        (
            "\"1\", \"2\"",
            json!({"title":"x"}),
            400,
            "invalid_revision",
        ),
        // The two ways to name it must not disagree.
        (
            "\"1\"",
            json!({"title":"x","expected_revision":2}),
            400,
            "invalid_revision",
        ),
        ("\"1\"", json!({}), 400, "empty_update"),
        ("", json!({"expected_revision":1}), 400, "empty_update"),
        // It stays with the readers it was made for. Taking the field in silence would leave
        // somebody thinking that they had made it private.
        ("\"1\"", json!({"scope":"private"}), 400, "scope_fixed"),
        (
            "\"1\"",
            json!({"title":"x","scope":"private"}),
            400,
            "scope_fixed",
        ),
    ] {
        let reply = org.ask(put(&alice, &artifact, if_match, body)).await;
        reply.refused(status, code);
    }
    assert_eq!(org.get(&path_of(&artifact), &alice).await, artifact);

    for (if_match, body) in [
        ("\"1\"", json!({"title":"a"})),
        ("2", json!({"title":"b"})),
        ("W/\"3\"", json!({"title":"c"})),
        ("\"4\"", json!({"title":"d","expected_revision":4})),
        // A client may send back all it read.
        ("\"5\"", {
            let mut whole = artifact.clone();
            whole["title"] = json!("e");
            whole
        }),
    ] {
        let reply = org.ask(put(&alice, &artifact, if_match, body)).await;
        assert_eq!(reply.status, 200, "{if_match}: {}", reply.json());
    }
    assert_eq!(org.get(&path_of(&artifact), &alice).await["revision"], 6);
}

/// Two servers on the same data, and many writers who all read the first revision.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_those_who_saw_the_same_revision_one_wins() {
    let disk = Disk::new();
    let servers = [disk.open(), disk.open()];
    let alice = servers[0].member("alice");
    let artifact = servers[1].publish(&alice, json!({})).await;
    let mut writers = Vec::new();
    for n in 0..16 {
        let org = servers[n % 2].clone();
        let change = put(
            &alice,
            &artifact,
            "\"1\"",
            json!({"content":format!("by {n}")}),
        );
        writers.push(tokio::spawn(async move { (n, org.ask(change).await) }));
    }
    let mut winners = Vec::new();
    for writer in writers {
        let (n, reply) = writer.await.unwrap();
        if reply.status == 200 {
            winners.push(n);
        } else {
            reply.refused(409, "revision_conflict");
            assert_eq!(reply.json()["current_revision"], 2);
        }
    }
    assert_eq!(winners.len(), 1, "{winners:?}");
    let left = servers[0].get(&path_of(&artifact), &alice).await;
    assert_eq!(left["content"], format!("by {}", winners[0]));
    assert_eq!(left["revision"], 2);
    assert_eq!(servers[0].count("artifact_revisions"), 2);
}

/// To put two long texts together takes a while. Nobody else has to wait for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn others_go_on_while_two_long_texts_are_put_together() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let text = |first: &str, last: &str| format!("{first}\n{}{last}\n", "x\n".repeat(500_000));
    let base = org
        .publish(&alice, json!({"content":text("first", "last")}))
        .await;
    let theirs = json!({"content":text("first", "their last")});
    org.change(&alice, &base, theirs).await;

    let mine = json!({"content":text("my first", "last"),"expected_revision":1,
        "on_conflict":"merge"});
    let (at, path) = (org.clone(), path_of(&base));
    let writes = tokio::spawn(async move {
        let began = Instant::now();
        let made = at.call("PUT", &path, &alice, mine, 200).await;
        (made, began.elapsed())
    });
    let mut longest = Duration::ZERO;
    while !writes.is_finished() {
        let began = Instant::now();
        org.get("/v1/me", &bob).await;
        longest = longest.max(began.elapsed());
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let (made, took) = writes.await.unwrap();
    assert_eq!(made["merged_from"], json!([1, 2]));
    assert_eq!(made["content"], text("my first", "their last"));
    assert!(longest * 2 < took, "{longest:?} of {took:?}");
}

#[tokio::test]
async fn the_audit_chain_covers_each_change_and_each_file() {
    let org = Org::memory();
    let owner = org.person("owner", Role::OrgOwner, &[]);
    let alice = org.member("alice");
    let artifact = org.publish(&alice, json!({})).await;
    let changed = org
        .change(&alice, &artifact, json!({"content":"two"}))
        .await;
    let media = org.uploaded(&alice, "picture").await;

    let audit = org.get("/v1/audit", &owner).await;
    let entries: Vec<_> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            json!([
                e["action"],
                e["actor_user_id"],
                e["resource"],
                e["outcome"],
                e["metadata"]
            ])
        })
        .collect();
    let id = &artifact["id"];
    assert_eq!(
        json!(entries),
        json!([
            ["artifact.create", alice.id, id, "success", {
                "scope": "org", "members": [], "sha256": artifact["sha256"]
            }],
            ["artifact.update", alice.id, id, "success", {
                "revision": 2, "sha256": changed["sha256"]
            }],
            ["media.upload", alice.id, media, "success", {
                "sha256": sha256_hex(b"picture"), "size_bytes": 7, "content_type": "image/png"
            }],
        ])
    );
    let verdict = org.get("/v1/audit/verify", &owner).await;
    assert_eq!(verdict, json!({"ok":true,"checked":3}));

    org.sql(
        "UPDATE audit_log SET metadata_json = replace(metadata_json, '\"revision\":2', '\"revision\":3')
         WHERE action = 'artifact.update'",
    );
    let verdict = org.get("/v1/audit/verify", &owner).await;
    assert_eq!(verdict, json!({"ok":false,"checked":1}));
}

/// A front desk answers with the text that was approved for it, and not with a later one.
#[tokio::test]
async fn a_change_withdraws_what_a_front_desk_was_given() {
    let org = Org::memory();
    let curator = org.person("curator", Role::OrgAdmin, &["team"]);
    let artifact = org.publish(&curator, json!({"scope":"group:team"})).await;
    let desk = json!({
        "desk_id":"help","group_slug":"team","owner_user_id":curator.id,
        "artifact_ids":[artifact["id"]]
    });
    org.call("POST", "/v1/front-desk", &curator, desk, 201)
        .await;
    assert_eq!(org.count("desk_publications"), 1);
    org.change(&curator, &artifact, json!({"content":"never approved"}))
        .await;
    assert_eq!(org.count("desk_publications"), 0);
}
