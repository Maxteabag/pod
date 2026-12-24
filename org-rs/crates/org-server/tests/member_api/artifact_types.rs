use super::*;
use org_core::{canonical_json_bytes, control, sha256_hex, OrgSigningKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LIST: &str = "/v1/org/artifact-types";
const ONE: &str = "/v1/org/artifact-types/team-report";

fn definition() -> Value {
    serde_json::from_str(include_str!("fixtures/team-report.json")).unwrap()
}

// Exercise public enrollment for the integrated lab. Each device approval
// exchanges its own code and proves its identity with a signed bundle.
async fn enroll(s: &Server, account: &Value) -> String {
    let start = s
        .expect(
            Method::POST,
            "/v1/auth/device/start",
            "",
            json!({"host_name":account["user"]["display_name"],"mode":"personal"}),
            200,
        )
        .await;
    let approved = s
        .expect(
            Method::POST,
            "/v1/auth/device/approve",
            account["access_token"].as_str().unwrap(),
            json!({"user_code":start["user_code"]}),
            200,
        )
        .await;
    let poll = s
        .expect(
            Method::POST,
            "/v1/auth/device/poll",
            "",
            json!({"device_code":start["device_code"]}),
            200,
        )
        .await;
    assert_eq!(poll["status"], "approved");
    assert_eq!(poll["host_id"], approved["host_id"]);
    assert_eq!(poll["user_id"], account["user"]["id"]);
    let token = poll["host_token"].as_str().unwrap();
    let mut bundle = s
        .expect(Method::GET, "/v1/bundle", token, Value::Null, 200)
        .await;
    assert_eq!(bundle["user_id"], account["user"]["id"]);
    assert_eq!(bundle["org_id"], poll["org_id"]);
    let signature = bundle.as_object_mut().unwrap().remove("signature").unwrap();
    assert!(OrgSigningKey::verify_b64(
        poll["org_public_key"].as_str().unwrap(),
        &canonical_json_bytes(&bundle),
        signature.as_str().unwrap()
    ));
    token.to_owned()
}

async fn invited(s: &Server, owner: &str, name: &str, role: &str) -> Value {
    let invite = s.invite(owner, name, role, &[]).await;
    let account = s.join(&invite, 200).await;
    assert_eq!(account["user"]["role"], role);
    account
}

#[tokio::test]
async fn catalog_survives_reopen_and_two_members_see_only_the_current_definition() {
    let disk = Disk::new();
    let s = disk.open().await;
    let bootstrap = s.expect(Method::POST, "/v1/auth/bootstrap", "",
        json!({"bootstrap_token":"test-only","display_name":"owner","email":"owner@example.test","device_name":"lab"}), 200).await;
    let owner_access = bootstrap["access_token"].as_str().unwrap();
    let uid = bootstrap["user"]["id"].as_str().unwrap();
    let publisher = invited(&s, owner_access, "publisher", "org_admin").await;
    let aid = publisher["user"]["id"].as_str().unwrap();
    let alice_account = invited(&s, owner_access, "alice", "member").await;
    let bob_account = invited(&s, owner_access, "bob", "member").await;
    assert_ne!(alice_account["user"]["id"], bob_account["user"]["id"]);
    let owner = enroll(&s, &bootstrap).await;
    let admin = enroll(&s, &publisher).await;
    let alice = enroll(&s, &alice_account).await;
    let bob = enroll(&s, &bob_account).await;
    assert!(alice != bob && alice != admin && bob != admin);
    assert_eq!(
        s.expect(Method::GET, LIST, &alice, Value::Null, 200).await,
        json!({"artifact_types":[]})
    );
    let mut spec = definition();
    let expected = json!({"type_id":"team-report","spec":spec});
    assert_eq!(
        s.expect(Method::PUT, ONE, &owner, spec.clone(), 200).await,
        expected
    );
    drop(s);
    let s = disk.open().await;
    for token in [&alice, &bob] {
        s.expect(Method::PUT, ONE, token, spec.clone(), 403).await;
        s.expect(Method::DELETE, ONE, token, Value::Null, 403).await;
        assert_eq!(
            s.expect(Method::GET, LIST, token, Value::Null, 200).await,
            json!({"artifact_types":[expected]})
        );
        assert_eq!(
            s.expect(Method::GET, ONE, token, Value::Null, 200).await,
            expected
        );
    }
    spec["name"] = json!("Updated report");
    let updated = json!({"type_id":"team-report","spec":spec});
    assert_eq!(
        s.expect(Method::PUT, ONE, &admin, spec.clone(), 200).await,
        updated
    );
    assert_eq!(
        s.expect(Method::GET, LIST, &bob, Value::Null, 200).await,
        json!({"artifact_types":[updated]})
    );
    assert_eq!(
        s.expect(Method::DELETE, ONE, &admin, Value::Null, 200)
            .await,
        json!({"ok":true,"type_id":"team-report"})
    );
    s.expect(Method::GET, ONE, &alice, Value::Null, 404).await;
    s.expect(Method::DELETE, ONE, &owner, Value::Null, 404)
        .await;
    assert_eq!(
        s.expect(Method::GET, LIST, &bob, Value::Null, 200).await,
        json!({"artifact_types":[]})
    );

    let audit = s
        .expect(Method::GET, "/v1/audit", &owner, Value::Null, 200)
        .await;
    let changes: Vec<_> = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["resource"] == "team-report")
        .collect();
    assert_eq!(changes.len(), 3);
    for (entry, action, actor, body) in [
        (changes[0], "artifact_type.publish", uid, definition()),
        (changes[1], "artifact_type.publish", aid, spec.clone()),
        (changes[2], "artifact_type.delete", aid, spec),
    ] {
        assert_eq!(entry["action"], action);
        assert_eq!(entry["actor_user_id"], actor);
        assert_eq!(entry["outcome"], "success");
        assert_eq!(
            entry["metadata"],
            json!({"sha256":sha256_hex(body.to_string().as_bytes())})
        );
    }
    s.audit();
}

#[tokio::test]
async fn only_member_credentials_can_read_and_only_org_managers_can_publish() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, guest) = s.account("guest", Role::ExternalGuest);
    let (uid, member) = s.account("member", Role::Member);
    let (_, group) = create_test_user_and_token(
        &s.state,
        "group@example.test",
        "group",
        Role::GroupAdmin,
        &[],
        &["team"],
    )
    .unwrap();
    s.sql(&format!("INSERT INTO runners(id,name,enrollment_token_hash,enrolled,created_at) VALUES('r','test','unused',1,0);
        INSERT INTO tokens(token_hash,kind,host_id,expires_at,created_at) VALUES('{}','runner','r',9999999999999,0)",sha256_hex(b"runner")));
    s.expect(Method::PUT, ONE, &owner, definition(), 200).await;
    for (token, read, write) in [
        ("", 401, 401),
        ("invalid", 401, 401),
        ("runner", 403, 403),
        (guest.as_str(), 403, 403),
        (group.as_str(), 200, 403),
        (member.as_str(), 200, 403),
    ] {
        s.expect(Method::GET, LIST, token, Value::Null, read).await;
        s.expect(Method::GET, ONE, token, Value::Null, read).await;
        s.expect(Method::PUT, ONE, token, definition(), write).await;
        s.expect(Method::DELETE, ONE, token, Value::Null, write)
            .await;
    }
    s.sql(&format!("UPDATE users SET active=0 WHERE id='{uid}'"));
    s.expect(Method::GET, ONE, &member, Value::Null, 401).await;
    s.expect(Method::GET, LIST, &member, Value::Null, 401).await;
    assert_eq!(
        s.count("SELECT count(*) FROM audit_log WHERE action LIKE 'artifact_type.%'"),
        1
    );
    assert_eq!(s.count("SELECT count(*) FROM artifact_types"), 1);
}

#[tokio::test]
async fn host_bearer_obeys_current_assignment_and_effective_role() {
    let s = Server::memory().await;
    let (uid, _) = s.account("admin", Role::OrgAdmin);
    s.sql(&format!(
        "INSERT INTO tokens(token_hash,kind,user_id,host_id,expires_at,created_at)
        VALUES('{}','host','{uid}','example',9999999999999,0)",
        sha256_hex(b"host")
    ));
    s.expect(Method::PUT, ONE, "host", definition(), 200).await;
    s.sql(&format!("INSERT INTO managed_hosts(id,org_id,user_id,host_name,host_url,created_at_ms,updated_at_ms)
        VALUES('example','{}','{uid}','test','https://example.test',0,0)",s.state.org_id));
    s.expect(Method::GET, ONE, "host", Value::Null, 200).await;
    s.expect(Method::PUT, ONE, "host", definition(), 403).await;
    s.expect(Method::DELETE, ONE, "host", Value::Null, 403)
        .await;
    s.sql("UPDATE managed_hosts SET disabled=1 WHERE id='example'");
    s.expect(Method::GET, LIST, "host", Value::Null, 401).await;
}

#[tokio::test]
async fn reject_instance_data_execution_hooks_and_malformed_native_layouts_without_replacement() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let initial = s.expect(Method::PUT, ONE, &owner, definition(), 200).await;
    for (key, invalid) in [
        ("schema", json!("pod_ui_v3")),
        ("schema", json!("pod_ui_v20")),
        ("schema", json!("")),
        ("schema", Value::Null),
        ("type_id", json!("other")),
        ("name", json!(" ")),
        ("parameters", json!({"x":"script"})),
        ("desktop_only", json!("false")),
        ("refresh_interval_sec", json!(-1)),
        ("refresh_interval_sec", json!(4)),
        ("parameters", json!({"Invalid-Key":"number"})),
        (
            "spec",
            json!({"blocks":[{"type":"list","items":[{"label":"needs title"}]}]}),
        ),
        (
            "spec",
            json!({"blocks":[{"type":"table","headers":["a"],"rows":[["one","two"]]}]}),
        ),
        ("spec", json!({"blocks":[{"type":"tabs","items":[]}]})),
        ("data", json!({"score":123})),
        ("command", json!("generate")),
        ("action_command", json!("run")),
        ("html", json!("<div>")),
        ("spec", json!({})),
        ("spec", json!({"blocks":{}})),
        (
            "spec",
            json!({"sections":[{"blocks":[{"type":"webview"}]}]}),
        ),
        ("spec", json!({"header":{"command":"generate"}})),
        (
            "spec",
            json!({"blocks":[{"type":"card","body":{"command":"run"}}]}),
        ),
        (
            "spec",
            json!({"blocks":[{"type":"card","id":"a"},{"type":"divider","id":"a"}]}),
        ),
        (
            "spec",
            json!({"blocks":[{"type":"list","items":[{"action":{"type":"open_url","url":"javascript:alert(1)"}}]}]}),
        ),
        (
            "spec",
            json!({"blocks":[{"type":"actions","items":[{"action":{"id":"x","payload":{"command":"run"}}}]}]}),
        ),
        (
            "spec",
            json!({"blocks":[{"type":"actions","items":[{"action":{"type":"shell"}}]}]}),
        ),
        (
            "desktop_layout",
            json!({"blocks":[{"type":"columns","items":[{"blocks":[{"type":"card","action_command":"run"}]}]}]}),
        ),
        (
            "desktop_layout",
            json!({"blocks":[{"type":"table","headers":["a"],"rows":[[{"script":"run"}]]}]}),
        ),
    ] {
        let mut modified = definition();
        modified[key] = invalid;
        let error = s.expect(Method::PUT, ONE, &owner, modified, 400).await;
        assert_eq!(error["error"], "invalid_artifact_type");
    }
    let mut huge = definition();
    huge["name"] = json!("a".repeat(256 * 1024));
    s.expect(Method::PUT, ONE, &owner, huge, 413).await;
    let mut bad = definition();
    bad["type_id"] = json!("bad id");
    s.expect(Method::PUT, &format!("{LIST}/bad%20id"), &owner, bad, 400)
        .await;
    assert_eq!(
        s.expect(Method::GET, ONE, &owner, Value::Null, 200).await,
        initial
    );
    assert_eq!(
        s.count("SELECT count(*) FROM audit_log WHERE action='artifact_type.publish'"),
        1
    );
}

#[tokio::test]
async fn v2_layouts_publish_but_cannot_carry_hooks_in_their_nested_containers() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let mut spec = definition();
    spec["schema"] = json!("pod_ui_v2");
    spec["spec"] = json!({"blocks":[
        {"type":"hero","title":"Overview","primary_action":{"label":"Open","type":"drill_down",
            "title":"More","spec":{"blocks":[{"type":"markdown","body":"Detail"}]}}},
        {"type":"grid","columns":2,"blocks":[{"type":"card","body":"One"}]},
        {"type":"disclosure","title":"Notes","blocks":[{"type":"divider"}]},
        {"type":"input","placeholder":"Ask","action_id":"ask"}
    ]});
    let expected = json!({"type_id":"team-report","spec":spec});
    assert_eq!(
        s.expect(Method::PUT, ONE, &owner, spec.clone(), 200).await,
        expected
    );
    for key in ["command", "action_command"] {
        let mut hooked = spec.clone();
        hooked[key] = json!("run");
        s.expect(Method::PUT, ONE, &owner, hooked, 400).await;
    }
    let hook = json!({"type":"card","command":"run"});
    for block in [
        json!({"type":"grid","blocks":[hook]}),
        json!({"type":"disclosure","title":"Notes","blocks":[hook]}),
        json!({"type":"tabs","tabs":[{"id":"a","label":"A","blocks":[hook]}]}),
        json!({"type":"input","placeholder":"Ask","action_id":"ask","command":"run"}),
        json!({"type":"hero","title":"A","primary_action":{"id":"go","command":"run"}}),
        json!({"type":"hero","title":"A","primary_action":{"id":"go","payload":{"script":"run"}}}),
        json!({"type":"hero","title":"A","secondary_action":{"type":"drill_down","title":"B",
            "spec":{"blocks":[hook]}}}),
        json!({"type":"list","items":[{"title":"A","action":{"type":"drill_down","title":"B",
            "spec":{"blocks":[],"action_command":"run"}}}]}),
    ] {
        let mut modified = spec.clone();
        modified["spec"]["blocks"] = json!([block]);
        let error = s.expect(Method::PUT, ONE, &owner, modified, 400).await;
        assert_eq!(error["error"], "invalid_artifact_type");
    }
    assert_eq!(
        s.expect(Method::GET, ONE, &owner, Value::Null, 200).await,
        expected
    );
}

#[tokio::test]
async fn administrative_preconditions_and_audit_failure_are_atomic() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, tag) = s.state.db.with_conn(control::revision).unwrap();
    let original = s.expect(Method::PUT, ONE, &owner, definition(), 200).await;
    let stale = s
        .client
        .delete(format!("{}{ONE}", s.base))
        .bearer_auth(&owner)
        .header("If-Match", tag)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status().as_u16(), 412);
    s.sql("CREATE TRIGGER fail_catalog_audit BEFORE INSERT ON audit_log BEGIN SELECT RAISE(ABORT,'audit unavailable'); END;");
    let mut replacement = definition();
    replacement["name"] = json!("Should roll back");
    s.expect(Method::PUT, ONE, &owner, replacement, 500).await;
    s.expect(Method::DELETE, ONE, &owner, Value::Null, 500)
        .await;
    assert_eq!(
        s.expect(Method::GET, ONE, &owner, Value::Null, 200).await,
        original
    );
    s.audit();
}

#[tokio::test]
async fn demotion_during_put_prevents_publish() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (uid, admin) = s.account("admin", Role::OrgAdmin);
    let mut stream = tokio::net::TcpStream::connect(s.base.trim_start_matches("http://"))
        .await
        .unwrap();
    let body = definition().to_string();
    let header = format!(
        "PUT {ONE} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {admin}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await.unwrap();
    let mut interim = [0; 25];
    stream.read_exact(&mut interim).await.unwrap();
    assert_eq!(&interim, b"HTTP/1.1 100 Continue\r\n\r\n");
    s.patch(&owner, &uid, json!({"role":"member"}), 200).await;
    stream.write_all(body.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    assert!(response.starts_with("HTTP/1.1 403"));
    assert_eq!(s.count("SELECT count(*) FROM artifact_types"), 0);
    assert_eq!(
        s.count("SELECT count(*) FROM audit_log WHERE action='artifact_type.publish'"),
        0
    );
}

#[tokio::test]
async fn native_aliases_and_layouts_round_trip_in_id_order_and_stay_in_one_org() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    s.expect(Method::PUT, ONE, &owner, definition(), 200).await;
    let mut blocks = vec![
        json!({"type":"header","title":"Overview"}),
        json!({"type":"card","text":"Legacy text"}),
        json!({"type":"columns","items":[{"blocks":[{"type":"divider"}]}]}),
        json!({"type":"filter_bar","placeholder":"Search"}),
        json!({"type":"diff","body":"-before\n+after"}),
        json!({"type":"markdown","body":"**Hello**"}),
        json!({"type":"actions","items":[{"label":"Inspect","action":{"id":"inspect","payload":{"row":"{{row}}"}}}]}),
    ];
    for kind in [
        "metrics",
        "stats",
        "progress",
        "gauges",
        "bars",
        "sparkline",
        "list",
        "rows",
        "kv",
        "key_value",
        "pills",
        "tags",
        "status",
        "timeline",
    ] {
        let item = if matches!(kind, "list" | "rows" | "timeline") {
            json!({"title":"A","value":1})
        } else {
            json!({"label":"A","value":1})
        };
        blocks.push(json!({"type":kind,"items":[item]}));
    }
    let report =
        json!({"type_id":"basic","schema":"pod_ui_v1","name":"Basic","spec":{"blocks":blocks}});
    let path = format!("{LIST}/basic");
    let row = s
        .expect(Method::PUT, &path, &owner, report.clone(), 200)
        .await;
    assert_eq!(row, json!({"type_id":"basic","spec":report}));
    assert_eq!(
        s.expect(Method::GET, LIST, &owner, Value::Null, 200).await,
        json!({"artifact_types":[row,{"type_id":"team-report","spec":definition()}]})
    );
    assert_eq!(s.count("SELECT count(*) FROM artifacts"), 0);
    let other = Server::memory().await;
    let (_, other_owner) = other.account("owner", Role::OrgOwner);
    other
        .expect(Method::GET, &path, &owner, Value::Null, 401)
        .await;
    other
        .expect(Method::GET, &path, &other_owner, Value::Null, 404)
        .await;
    assert_eq!(
        other
            .expect(Method::GET, LIST, &other_owner, Value::Null, 200)
            .await,
        json!({"artifact_types":[]})
    );
}

#[tokio::test]
async fn named_collection_mutations_keep_the_same_role_check_and_target_one_type() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, member) = s.account("member", Role::Member);
    let mut entry = definition();
    entry["type_id"] = json!("command-view");
    let delete = format!("{LIST}?type_id=command-view");
    s.expect(Method::PUT, LIST, &member, entry.clone(), 403)
        .await;
    s.expect(Method::PUT, LIST, &owner, entry.clone(), 200)
        .await;
    s.expect(Method::PUT, ONE, &owner, definition(), 200).await;
    s.expect(Method::DELETE, &delete, &member, Value::Null, 403)
        .await;
    s.expect(Method::DELETE, &delete, &owner, Value::Null, 200)
        .await;
    let list = s.expect(Method::GET, LIST, &member, Value::Null, 200).await;
    assert_eq!(list["artifact_types"].as_array().unwrap().len(), 1);
    assert_eq!(list["artifact_types"][0]["spec"], definition());
}

#[tokio::test]
async fn native_ui_gallery_publishes_and_round_trips_across_members() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, member) = s.account("member", Role::Member);
    let sample: Value = serde_json::from_str(include_str!(
        "../../../../../contract/fixtures/pod-ui-gallery.json"
    ))
    .unwrap();
    let saved = s
        .expect(Method::PUT, LIST, &owner, sample.clone(), 200)
        .await;
    let other = s
        .expect(
            Method::GET,
            &format!("{LIST}/lab-brief"),
            &member,
            Value::Null,
            200,
        )
        .await;
    assert_eq!(other, saved);
    assert_eq!(other["spec"], sample);
}

#[tokio::test]
async fn catalog_pages_large_definitions_and_isolates_unreadable_history() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let (_, member) = s.account("reader", Role::Member);
    // An incompatible older row is still a cursor position. Never return
    // its contents, or let it prevent another member reading current rows.
    s.sql("INSERT INTO artifact_types (type_id,definition_json) VALUES ('old-type','unreadable history')");
    let mut expected = vec![];
    for i in 0..35 {
        let id = format!("reading-{i:02}");
        let def = json!({"type_id":id,"schema":"pod_ui_v1","name":"Readings",
            "spec":{"blocks":[{"type":"code","body":"b".repeat(120*1024)}]}});
        s.expect(Method::PUT, &format!("{LIST}/{id}"), &owner, def, 200)
            .await;
        expected.push(id);
    }
    let mut page = s.expect(Method::GET, LIST, &member, Value::Null, 200).await;
    assert_eq!(page["incompatible"], json!(["old-type"]));
    assert!(!page.to_string().contains("unreadable history"));
    let mut ids = vec![];
    let mut pages = 0;
    loop {
        pages += 1;
        assert!(serde_json::to_vec(&page).unwrap().len() <= pod_ui_v1::CATALOG_PAGE_BYTES);
        for row in page["artifact_types"].as_array().unwrap() {
            ids.push(row["type_id"].as_str().unwrap().to_owned());
        }
        let Some(after) = page["next_after"].as_str() else {
            break;
        };
        assert!(pages <= expected.len());
        assert_eq!(Some(after), ids.last().map(String::as_str));
        page = s
            .expect(
                Method::GET,
                &format!("{LIST}?after={after}"),
                &member,
                Value::Null,
                200,
            )
            .await;
    }
    assert!(pages > 1);
    assert_eq!(ids, expected);
    s.expect(
        Method::GET,
        &format!("{LIST}?after=.."),
        &member,
        Value::Null,
        400,
    )
    .await;
}

#[tokio::test]
async fn registry_slug_and_field_key_boundaries_apply_to_both_layouts_and_routes() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let long = "a".repeat(65);
    for id in [
        "a", "5a", "A1", "aB", "_a", "-a", "ab_", "ab-", "a.b", "aé", &long,
    ] {
        let path = format!("{LIST}/{id}");
        let mut spec = definition();
        spec["type_id"] = json!(id);
        s.expect(Method::PUT, &path, &owner, spec, 400).await;
        s.expect(Method::GET, &path, &owner, Value::Null, 400).await;
        s.expect(Method::DELETE, &path, &owner, Value::Null, 400)
            .await;
    }
    for key in ["", "a_", "A", "_a", "1a", "a-b", "a.b", "a b", "é", &long] {
        let mut spec = definition();
        spec["parameters"][key] = json!("number");
        s.expect(Method::PUT, ONE, &owner, spec, 400).await;
        let mut spec = definition();
        spec["spec"]["header"]["title"] = json!(format!("Report {{{{{key}}}}}"));
        s.expect(Method::PUT, ONE, &owner, spec, 400).await;
        let mut spec = definition();
        spec["desktop_layout"] =
            json!({"blocks":[{"type":"list","items":format!("{{{{{key}}}}}")}]});
        s.expect(Method::PUT, ONE, &owner, spec, 400).await;
    }
    assert_eq!(s.count("SELECT count(*) FROM artifact_types"), 0);
    for id in ["a1", "team_-v2", &"z".repeat(64)] {
        let mut spec = definition();
        spec["type_id"] = json!(id);
        spec["parameters"]["z"] = json!("string");
        spec["parameters"]["a__b2"] = json!("number");
        spec["parameters"]["f".repeat(64).as_str()] = json!("array");
        s.expect(Method::PUT, &format!("{LIST}/{id}"), &owner, spec, 200)
            .await;
    }
}

#[tokio::test]
async fn whole_collection_bindings_survive_round_trip_without_accepting_mixed_fields() {
    let s = Server::memory().await;
    let (_, owner) = s.account("owner", Role::OrgOwner);
    let mut spec = definition();
    spec["spec"] = json!({"header":"{{heading}}","blocks":[
        {"type":"header","title":"{{team}}","subtitle":"Standings","badge":"New","badge_tone":"good"},
        {"type":"table","headers":"{{headers}}","rows":"{{rows}}"},
        {"type":"table","headers":["Name","Score"],"items":"{{rows}}"},
        {"type":"list","items":"{{list_items}}"},
        {"type":"rows","rows":"{{list_items}}"},
        {"type":"list","rows":"{{list_items}}"},
        {"type":"code","body":"if a {if b {}}"}
    ]});
    let expected = json!({"type_id":"team-report","spec":spec});
    assert_eq!(
        s.expect(Method::PUT, ONE, &owner, spec.clone(), 200).await,
        expected
    );
    assert_eq!(
        s.expect(Method::GET, ONE, &owner, Value::Null, 200).await,
        expected
    );
    for block in [
        json!({"type":"table","headers":["Column"],"items":"{{a}}","rows":"{{b}}"}),
        json!({"type":"list","items":"prefix {{items}}"}),
        json!({"type":"list","rows":[{"command":"run"}]}),
        json!({"type":"rows","items":"{{one}}{{two}}"}),
        json!({"type":"table","headers":["Column"],"items":[[{"action_command":"run"}]]}),
        json!({"type":"actions","items":[{"action":{"id":"go","payload":{"bad-key":"x"}}}]}),
    ] {
        spec["spec"]["blocks"] = json!([block]);
        s.expect(Method::PUT, ONE, &owner, spec.clone(), 400).await;
    }
}
