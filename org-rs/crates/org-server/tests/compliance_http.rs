//! Black-box posture, policy and signing tests against the same router used in production.
use axum::{
    body::{to_bytes, Body},
    http::Request,
    Router,
};
use org_core::{
    canonical_json_bytes, create_test_user_and_token, now_ms, sha256_hex, AppState, OrgSigningKey,
    Role,
};
use org_server::build_app;
use serde_json::{json, Value};
use tower::ServiceExt;

struct Org {
    app: Router,
    state: AppState,
    token: String,
    id: String,
}

impl Org {
    fn new() -> Self {
        let state = AppState::new_in_memory("test").unwrap();
        let (id, token) = create_test_user_and_token(
            &state,
            "a@example.org",
            "Owner",
            Role::OrgOwner,
            &["staff"],
            &[],
        )
        .unwrap();
        Self {
            app: build_app(state.clone()),
            state,
            token,
            id,
        }
    }

    async fn request(
        &self,
        token: &str,
        path: &str,
        body: Value,
        tag: Option<&str>,
        expected: u16,
    ) -> Value {
        let method = match path {
            "posture" | "audit" => "GET",
            "frameworks" => "PUT",
            _ => "POST",
        };
        let mut req = Request::builder()
            .uri(format!("/v1/org/compliance/{path}"))
            .method(method)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json");
        if let Some(tag) = tag {
            req = req.header("if-match", tag);
        }
        let response = self
            .app
            .clone()
            .oneshot(req.body(Body::from(body.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status().as_u16();
        let (parts, body) = response.into_parts();
        let raw = to_bytes(body, usize::MAX).await.unwrap();
        assert_eq!(status, expected, "{}", String::from_utf8_lossy(&raw));
        assert_eq!(parts.headers["cache-control"], "no-store");
        if status == 422 {
            return Value::Null;
        }
        let data: Value = serde_json::from_slice(&raw).unwrap();
        if path == "posture" && status == 200 {
            assert_eq!(parts.headers["etag"].to_str().unwrap(), data["etag"]);
        }
        data
    }

    async fn read(&self) -> Value {
        self.request(&self.token, "posture", Value::Null, None, 200)
            .await
    }

    async fn write(&self, path: &str, body: Value, previous: &Value, status: u16) -> Value {
        self.request(&self.token, path, body, previous["etag"].as_str(), status)
            .await
    }

    async fn select(&self, profile: Value) -> Value {
        let before = self.read().await;
        let result = self.write("frameworks", profile, &before, 200).await;
        let next = self.read().await;
        assert_eq!(result["etag"], next["etag"]);
        next
    }
}

fn row<'a>(p: &'a Value, key: &str) -> &'a Value {
    p["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["setting_key"] == key)
        .unwrap_or_else(|| panic!("missing {key}"))
}

#[tokio::test]
async fn only_current_device_administrators_can_access_the_profile_and_evidence() {
    let org = Org::new();
    let (_, member) = create_test_user_and_token(
        &org.state,
        "b@example.org",
        "Member",
        Role::Member,
        &[],
        &[],
    )
    .unwrap();
    let p = org.read().await;
    assert_eq!(p["diagnostics"], json!([]));
    assert_eq!(p["profile"], json!({"frameworks":[],"custom_rules":{}}));
    let empty = json!({"frameworks":[]});
    org.request(&org.token, "frameworks", empty.clone(), None, 428)
        .await;
    for path in ["posture", "audit", "frameworks"] {
        org.request(&member, path, empty.clone(), p["etag"].as_str(), 403)
            .await;
    }
    org.request("bad", "posture", Value::Null, None, 401).await;
    let other = Org::new().read().await;
    org.write("frameworks", empty.clone(), &other, 412).await;
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "UPDATE tokens SET revoked=1 WHERE token_hash=?1",
                [sha256_hex(org.token.as_bytes())],
            )?;
            Ok(())
        })
        .unwrap();
    org.request(&org.token, "posture", Value::Null, None, 401)
        .await;
    org.write("frameworks", empty, &p, 401).await;
}

#[tokio::test]
async fn reject_unknown_rules_and_serialize_concurrent_profile_updates() {
    let org = Org::new();
    let p = org.read().await;
    for body in [
        json!({"frameworks":["unknown"]}),
        json!({"frameworks":["soc2","soc2"]}),
        json!({"frameworks":[],"custom_rules":{"min_log_retention_days":0}}),
        json!({"frameworks":[],"custom_rules":{"require_offboarding_sla_ms":-1}}),
        json!({"frameworks":[],"custom_rules":{"attestations":[{"id":"x","clause":"one"},{"id":"x","clause":"two"}]}}),
    ] {
        org.write("frameworks", body, &p, 400).await;
    }
    org.write("frameworks", json!([["gdpr"]]), &p, 422).await;
    for rules in [
        Value::Null,
        json!([]),
        json!({"attestations":[["id","label"]]}),
        json!({"log_retention_days":180}),
        json!({"require_ai_marking":"true"}),
        json!({"require_atomic_budget":null}),
    ] {
        org.write(
            "frameworks",
            json!({"frameworks":[],"custom_rules":rules}),
            &p,
            422,
        )
        .await;
    }
    assert_eq!(p["etag"], org.read().await["etag"]);
    let first = org
        .select(json!({"frameworks":["soc2"],"custom_rules":{"min_log_retention_days":90}}))
        .await;
    org.write("frameworks", json!({"frameworks":[]}), &p, 412)
        .await;
    let second = org.select(json!({"frameworks":["gdpr"]})).await;
    assert_eq!(
        first["profile"]["custom_rules"],
        second["profile"]["custom_rules"]
    );
    assert_eq!(
        second["etag"],
        org.select(json!({"frameworks":["gdpr"]})).await["etag"]
    );
    assert_eq!(
        org.select(json!({"frameworks":[],"custom_rules":{}})).await["diagnostics"],
        json!([])
    );
}

#[tokio::test]
async fn all_packs_expiry_review_identity_and_attestation_isolation() {
    let org = Org::new();
    let initial = org.read().await;
    let mut profile = json!({"frameworks":initial["available_frameworks"],"custom_rules":{
        "require_ai_marking":false,"require_eu_residency":true,"require_immutable_digests":true,
        "min_log_retention_days":180,"retention_clause":"Internal §8",
        "require_offboarding_sla_ms":5000,"require_atomic_budget":true,
        "attestations":[{"id":"review","clause":"Review version 1"}]}});
    let p = org.select(profile.clone()).await;
    assert_eq!(p["profile"]["frameworks"].as_array().unwrap().len(), 7);
    for gate in [
        "dpia",
        "subprocessor_register",
        "soa",
        "ai_literacy",
        "ai_impact_assessment",
        "quality_management_review",
        "environmental_aspects",
        "access_review",
        "custom.review",
    ] {
        let r = row(&p, &format!("attestations.{gate}"));
        assert_eq!(r["status"], "attestation_required");
        assert_eq!(r["control_type"], "organizational");
        assert!(r["remediation_action"].is_null());
    }
    for key in [
        "infrastructure.log_retention_days",
        "infrastructure.ai_marking",
        "infrastructure.eu_residency",
        "infrastructure.immutable_digests",
        "members.offboarding_sla_ms",
        "budgets.atomic",
    ] {
        let r = row(&p, key);
        assert_eq!(r["status"], "warning");
        assert_eq!(r["violated_frameworks"], json!([]));
        assert!(r["current_value"].is_null());
        assert!(r["remediation_action"].is_null());
    }
    assert_eq!(
        row(&p, "infrastructure.log_retention_days")["clauses"],
        json!(["ISO 27001 A.8.15/A.8.16", "Internal §8"])
    );
    let now = now_ms();
    let key = "attestations.custom.review";
    let review = json!({"setting_key":key,"owner":"Review team","reviewed_at_ms":now,"expires_at_ms":now+60000});
    for (field, bad) in [
        ("setting_key", json!("infrastructure.ai_marking")),
        ("owner", json!(" ")),
        ("reviewed_at_ms", json!(now + 30000)),
        ("expires_at_ms", json!(now)),
    ] {
        let mut invalid = review.clone();
        invalid[field] = bad;
        org.write("attestations", invalid, &p, 400).await;
    }
    org.write("attestations", review.clone(), &p, 200).await;
    org.write("attestations", review, &p, 412).await;
    let signed = org.read().await;
    let r = row(&signed, key);
    assert_eq!(r["current_value"]["recorded_by"], org.id);
    assert_eq!(r["status"], "compliant");
    assert_eq!(
        row(&signed, "infrastructure.ai_marking")["status"],
        "warning"
    );
    org.state
        .db
        .with_conn(|c| {
            c.execute("UPDATE compliance_attestations SET expires_at_ms=?1", [now])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        row(&org.read().await, key)["status"],
        "attestation_required"
    );
    profile["custom_rules"]["attestations"][0]["clause"] = json!("Review version 2");
    let changed = org.select(profile).await;
    assert!(row(&changed, key)["current_value"].is_null());
    assert!(org
        .state
        .db
        .with_conn(|c| Ok(org_core::verify_audit_chain(c)?.0))
        .unwrap());
}

#[tokio::test]
async fn remediation_rechecks_live_configuration_preserves_unrelated_fields_and_signs_results() {
    let org = Org::new();
    org.state.db.with_conn(|c|{
        c.execute("INSERT INTO routing_policies(scope,policy_json,updated_at_ms) VALUES ('org',?1,0)",
            [json!({"managed_mode":false,"gateway_url":"https://gateway.invalid/private-marker",
             "allow_raw_models":true,"profiles":[{"id":"tier","label":"private-marker","default":true}]}).to_string()])?;
        c.execute("INSERT INTO usage_budgets(user_id,monthly_usd_micros,enforcement) VALUES (?1,1234567,'soft')",[&org.id])?;
        c.execute_batch(r#"
            INSERT INTO mcp_servers(id,name,scope,policy,transport,allowed_tools_json,requires_approval_tools_json,created_at)
            VALUES ('one','one','org','approved','streamable_http','["send","private-marker"]','["send","other"]',0),
                   ('open','open','org','approved','streamable_http','[]','[]',0);
            INSERT INTO org_meta(key,value) VALUES ('org_policy','{"data_classification":"internal","denied_tools":["private-marker"]}');
            INSERT INTO skills(id,name,version,scope,content,sha256,created_at)
            VALUES ('s','policy','1','org','private-marker','wrong',0);"#)?;
        Ok(())
    }).unwrap();
    let mut p = org
        .select(json!({"frameworks":["iso_27001"],"custom_rules":{"require_atomic_budget":true,"require_local_stt":true}}))
        .await;
    assert!(!p.to_string().contains("private-marker"));
    let budget = format!("budgets.user.{}.enforcement", org.id);
    let key = "mcps.one.requires_approval_tools";
    let open = "mcps.open.requires_approval_tools";
    assert!(row(&p, open)["remediation_action"].is_null());
    assert_eq!(
        row(&p, "skills.s.digest_matches")["status"],
        "non_compliant"
    );
    org.write("remediate", json!({"setting_key":open}), &p, 409)
        .await;
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "UPDATE mcp_servers SET description='reviewed' WHERE id='one'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    org.write("remediate", json!({"setting_key":key}), &p, 412)
        .await;
    p = org.read().await;
    for setting in [
        key,
        "routing.allow_raw_models",
        "routing.managed_mode",
        &budget,
        "policies.require_local_stt",
    ] {
        let action = &row(&p, setting)["remediation_action"];
        assert_eq!(
            action,
            &json!({"path":"/v1/org/compliance/remediate","method":"POST","body":{"setting_key":setting}})
        );
        org.write("remediate", action["body"].clone(), &p, 200)
            .await;
        p = org.read().await;
        assert_eq!(row(&p, setting)["status"], "compliant");
        org.write("remediate", json!({"setting_key":setting}), &p, 409)
            .await;
    }
    org.state
        .db
        .with_conn(|c| {
            assert_eq!(
                c.query_row("SELECT monthly_usd_micros FROM usage_budgets", [], |r| r
                    .get::<_, i64>(0))?,
                1234567
            );
            assert_eq!(
                c.query_row(
                    "SELECT requires_approval_tools_json FROM mcp_servers WHERE id='one'",
                    [],
                    |r| r.get::<_, String>(0)
                )?,
                r#"["send","other","private-marker"]"#
            );
            assert!(org_core::get_meta_conn(c, "org_policy")?
                .unwrap()
                .contains("private-marker"));
            Ok(())
        })
        .unwrap();
    let evidence = org
        .request(&org.token, "audit", Value::Null, None, 200)
        .await;
    assert!(!evidence.to_string().contains("private-marker"));
    let mut data = evidence["payload"].clone();
    assert_eq!(data["audit_chain"]["ok"], true);
    let verify = |v: &Value| {
        OrgSigningKey::verify_b64(
            &org.state.signing_key.public_key_b64(),
            &canonical_json_bytes(v),
            evidence["signature"].as_str().unwrap(),
        )
    };
    assert!(verify(&data));
    data["org_id"] = json!("another");
    assert!(!verify(&data));
}

#[tokio::test]
async fn policy_editor_receives_the_stored_setting_independently_of_applicable_checks() {
    let org = Org::new();
    let initial = org.read().await;
    assert_eq!(initial["org_policy"], json!({"require_local_stt":false}));
    let p = org
        .select(json!({"frameworks":[], "custom_rules":{"require_local_stt":true}}))
        .await;
    org.write(
        "remediate",
        json!({"setting_key":"policies.require_local_stt"}),
        &p,
        200,
    )
    .await;
    let unselected = org
        .select(json!({"frameworks":[], "custom_rules":{}}))
        .await;
    assert_eq!(unselected["diagnostics"], json!([]));
    assert_eq!(unselected["org_policy"], json!({"require_local_stt":true}));
    let stale_save = Request::put("/v1/policies/org")
        .header("authorization", format!("Bearer {}", org.token))
        .header("if-match", p["etag"].as_str().unwrap())
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"denied_domains":["sample.test"],"require_local_stt":false}"#,
        ))
        .unwrap();
    assert_eq!(
        org.app.clone().oneshot(stale_save).await.unwrap().status(),
        412
    );
    assert_eq!(org.read().await["org_policy"]["require_local_stt"], true);
    org.state.db.with_conn(|c| {
        org_core::set_meta_conn(c,"org_policy",r#"{"data_classification":"confidential_local","denied_domains":["private-marker"]}"#)?;
        Ok(())
    }).unwrap();
    let effective = org.select(json!({"frameworks":["gdpr"]})).await;
    assert_eq!(effective["org_policy"], json!({"require_local_stt":false}));
    assert_eq!(
        row(&effective, "policies.require_local_stt")["current_value"],
        true
    );
    assert!(!effective.to_string().contains("private-marker"));
}

#[tokio::test]
async fn connector_write_approval_honors_pending_work_and_retains_existing_consent() {
    let org = Org::new();
    let prior = org.select(json!({"frameworks":["iso_27001"], "custom_rules":{"require_tool_write_approval":true}})).await;
    let spec = json!({"id":"notes.v2","name":"Private catalog name",
        "url":"https://service.example.test/mcp","read_only_tools":["get"],
        "require_approval_for_writes":false});
    let request = Request::put("/v1/connectors/notes.v2")
        .header("authorization", format!("Bearer {}", org.token))
        .header("content-type", "application/json")
        .body(Body::from(spec.to_string()))
        .unwrap();
    let response = org.app.clone().oneshot(request).await.unwrap();
    assert!(response.status().is_success());
    let key = "connectors.notes.v2.require_approval_for_writes";
    let open = org.read().await;
    assert_ne!(open["etag"], prior["etag"]);
    assert_eq!(row(&open, key)["status"], "non_compliant");
    assert_eq!(
        row(&open, key)["remediation_action"]["body"]["setting_key"],
        key
    );
    assert_eq!(
        row(&open, "connectors.notes.v2.https")["status"],
        "compliant"
    );
    assert!(!open.to_string().contains("service.example.test"));
    assert!(!open.to_string().contains("Private catalog name"));
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO connector_pending(who,id,state,secret,expires)
             VALUES('user','notes.v2','pending-private',X'0102',?1)",
                [now_ms() / 1000 + 600],
            )?;
            c.execute(
                "INSERT INTO connector_grants(who,id,secret,login)
             VALUES('user','notes.v2',X'0102','private-login')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let blocked = org.read().await;
    assert_eq!(blocked["etag"], open["etag"]);
    assert!(row(&blocked, key)["remediation_action"].is_null());
    org.write("remediate", json!({"setting_key":key}), &open, 409)
        .await;
    org.state
        .db
        .with_conn(|c| {
            assert_eq!(
                c.execute(
                    "DELETE FROM connector_pending WHERE state='pending-private'",
                    []
                )?,
                1
            );
            Ok(())
        })
        .unwrap();
    org.write("remediate", json!({"setting_key":key}), &open, 200)
        .await;
    let fixed = org.read().await;
    assert_ne!(fixed["etag"], open["etag"]);
    assert_eq!(row(&fixed, key)["status"], "compliant");
    assert!(!fixed.to_string().contains("private-login"));
    org.state.db.with_conn(|c| {
        let (grant,raw):(Vec<u8>,String)=c.query_row(
           "SELECT g.secret,c.config FROM connector_grants g JOIN connector_catalog c USING(id) WHERE id='notes.v2'",
           [],|r|Ok((r.get(0)?,r.get(1)?)))?;
        assert_eq!(grant,[1,2]);
        let actual:Value=serde_json::from_str(&raw)?;
        assert_eq!(actual["require_approval_for_writes"], true);
        assert_eq!(actual["read_only_tools"],spec["read_only_tools"]);
        assert_eq!(actual["url"],spec["url"]);
        Ok(())
    }).unwrap();
}

#[tokio::test]
async fn a_custom_threshold_does_not_enable_other_policy_changes() {
    let org = Org::new();
    let p = org
        .select(json!({"frameworks":[],"custom_rules":{
            "require_eu_residency":true,"require_offboarding_sla_ms":1000
        }}))
        .await;
    for d in p["diagnostics"].as_array().unwrap() {
        let key = d["setting_key"].as_str().unwrap();
        assert!(key.starts_with("members.") || key == "infrastructure.eu_residency");
        assert!(d["remediation_action"].is_null());
    }
    org.state
        .db
        .with_conn(|c| {
            org_core::set_meta_conn(
                c,
                "org_policy",
                r#"{"data_classification":"confidential_local"}"#,
            )
        })
        .unwrap();
    let p = org
        .select(json!({"frameworks":[], "custom_rules":{"require_local_stt":true}}))
        .await;
    assert_eq!(row(&p, "policies.require_local_stt")["current_value"], true);
    assert!(row(&p, "policies.require_local_stt")["remediation_action"].is_null());
}

#[tokio::test]
async fn preserve_dormant_grants_and_withdraw_changes_that_would_stop_service() {
    let org = Org::new();
    org.state.db.with_conn(|c| {
        c.execute("INSERT INTO routing_policies(scope,policy_json,updated_at_ms) VALUES ('org',?1,0)",
            [json!({"gateway_url":"https://gateway.invalid",
                "profiles":[{"id":"safe","label":"Safe","default":true}]}).to_string()])?;
        c.execute("INSERT INTO raw_model_grants SELECT group_id,user_id FROM group_members WHERE user_id=?1",[&org.id])?;
        c.execute("INSERT INTO usage_budgets(user_id,monthly_usd_micros,enforcement) VALUES (?1,100,'soft')",[&org.id])?;
        Ok(())
    }).unwrap();
    let p = org
        .select(json!({"frameworks":["iso_27001"],"custom_rules":{"require_atomic_budget":true}}))
        .await;
    let managed = row(&p, "routing.managed_mode");
    assert_eq!(managed["status"], "non_compliant");
    assert!(managed["remediation_action"].is_null());
    org.write(
        "remediate",
        json!({"setting_key":"routing.managed_mode"}),
        &p,
        409,
    )
    .await;
    let key = format!("budgets.user.{}.enforcement", org.id);
    let action = &row(&p, &key)["remediation_action"];
    assert!(action.is_object());
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO usage_monthly_spend VALUES (strftime('%Y-%m','now'),'user',?1,100)",
                [&org.id],
            )?;
            Ok(())
        })
        .unwrap();
    let after = org.read().await;
    assert_eq!(p["etag"], after["etag"]);
    org.write("remediate", action["body"].clone(), &p, 409)
        .await;
    assert_eq!(row(&after, &key)["current_value"]["exhausted"], true);
    assert!(row(&after, &key)["remediation_action"].is_null());
    assert_eq!(row(&after, "routing.raw_model_grants")["current_value"], 1);
    let bundle = org
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/v1/bundle")
                .header("authorization", format!("Bearer {}", org.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bundle.status(), 200);
    let payload: Value =
        serde_json::from_slice(&to_bytes(bundle.into_body(), usize::MAX).await.unwrap()).unwrap();
    assert_eq!(payload["routing"]["allow_raw_models"], false);
}

#[tokio::test]
async fn host_and_runner_credentials_cannot_administer_even_with_a_current_revision() {
    let org = Org::new();
    org.state.db.with_conn(|c| {
        c.execute("INSERT INTO runners(id,name,enrollment_token_hash,enrolled,created_at) VALUES ('r','r','x',1,0)",[])?;
        for (credential,kind) in [("host-token","host"),("runner-token","runner")] {
            c.execute("INSERT INTO tokens(token_hash,kind,user_id,host_id,expires_at,created_at)
                       VALUES (?1,?2,?3,'r',?4,1)",
                rusqlite::params![sha256_hex(credential.as_bytes()),kind,org.id,now_ms()+60000])?;
        }
        Ok(())
    }).unwrap();
    let p = org.select(json!({"frameworks":["gdpr"]})).await;
    let now = now_ms();
    for token in ["host-token", "runner-token"] {
        for (path, body) in [
            ("posture", Value::Null),
            ("audit", Value::Null),
            ("frameworks", json!({"frameworks":[]})),
            (
                "attestations",
                json!({"setting_key":"attestations.dpia","owner":"Owner",
                "reviewed_at_ms":now,"expires_at_ms":now+60000}),
            ),
            ("remediate", json!({"setting_key":"routing.managed_mode"})),
        ] {
            org.request(token, path, body, p["etag"].as_str(), 403)
                .await;
        }
    }
    assert_eq!(org.read().await["etag"], p["etag"]);
}

#[tokio::test]
async fn failure_to_record_the_audit_rolls_back_the_profile_and_revision() {
    let org = Org::new();
    let before = org.read().await;
    org.state
        .db
        .with_conn(|c| {
            c.execute_batch(
                "CREATE TRIGGER reject_audit BEFORE INSERT ON audit_log
            BEGIN SELECT RAISE(ABORT, 'audit unavailable'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    org.write("frameworks", json!({"frameworks":["soc2"]}), &before, 500)
        .await;
    let after = org.read().await;
    assert_eq!(before["etag"], after["etag"]);
    assert_eq!(before["profile"], after["profile"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn competing_writers_on_separate_connections_cannot_both_replace_a_profile() {
    let path = std::env::temp_dir().join(format!("compliance-{}", org_core::random_token_hex(16)));
    let (first, _) = AppState::open(&path, Some("race"), None).unwrap();
    let (_, token) = create_test_user_and_token(
        &first,
        "owner@example.org",
        "Owner",
        Role::OrgOwner,
        &[],
        &[],
    )
    .unwrap();
    let tag = first.db.with_conn(org_core::control::revision).unwrap().1;
    let (second, _) = AppState::open(&path, None, None).unwrap();
    let replace = |state, pack: &str| {
        let request = Request::builder()
            .method("PUT")
            .uri("/v1/org/compliance/frameworks")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .header("if-match", &tag)
            .body(Body::from(json!({"frameworks":[pack]}).to_string()))
            .unwrap();
        build_app(state).oneshot(request)
    };
    let (a, b) = tokio::join!(replace(first, "soc2"), replace(second, "gdpr"));
    let mut statuses = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    statuses.sort();
    assert_eq!(statuses, [200, 412]);
    let (reopened, _) = AppState::open(&path, None, None).unwrap();
    reopened
        .db
        .with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT count(*) FROM audit_log WHERE action='compliance.frameworks'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(count, 1);
            assert!(org_core::verify_audit_chain(conn)?.0);
            Ok(())
        })
        .unwrap();
    drop(reopened);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn revocation_while_request_body_is_read_prevents_the_write() {
    let org = Org::new();
    let before = org.read().await;
    let db = org.state.db.clone();
    let hash = sha256_hex(org.token.as_bytes());
    let stream = futures_util::stream::once(async move {
        db.with_conn(|c| {
            c.execute("UPDATE tokens SET revoked=1 WHERE token_hash=?1", [hash])?;
            Ok(())
        })
        .unwrap();
        Ok::<_, std::io::Error>(r#"{"frameworks":["iso_27001"]}"#)
    });
    let request = Request::builder()
        .method("PUT")
        .uri("/v1/org/compliance/frameworks")
        .header("authorization", format!("Bearer {}", org.token))
        .header("content-type", "application/json")
        .header("if-match", before["etag"].as_str().unwrap())
        .body(Body::from_stream(stream))
        .unwrap();
    let response = org.app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), 401);
    assert_eq!(
        org.state
            .db
            .with_conn(org_core::control::revision)
            .unwrap()
            .1,
        before["etag"]
    );
}

#[tokio::test]
async fn stale_foreign_host_assignments_and_stops_cannot_enter_this_organizations_evidence() {
    let org = Org::new();
    let (disabled, _) = create_test_user_and_token(
        &org.state,
        "disabled@example.org",
        "Disabled",
        Role::Member,
        &[],
        &[],
    )
    .unwrap();
    org.state.db.with_conn(|c| {
        c.execute("UPDATE users SET active=0 WHERE id=?1",[&disabled])?;
        c.execute(
            "INSERT INTO managed_hosts(id,org_id,user_id,host_name,host_url,created_at_ms,updated_at_ms)
             VALUES ('foreign-marker','not-our-org',?1,'Hidden','http://hidden.invalid',0,0)",
            [&disabled],
        )?;
        c.execute(
            "INSERT INTO host_jobs(host_id,org_id,user_id,phase)
             VALUES ('foreign-marker','not-our-org',?1,'stopping')",
            [&disabled],
        )?;
        Ok(())
    }).unwrap();
    let p = org.select(json!({"frameworks":["iso_27001"]})).await;
    assert_eq!(row(&p, "members.pending_host_stops")["current_value"], 0);
    assert_eq!(
        row(&p, &format!("members.{disabled}.remaining_access"))["current_value"],
        0
    );
    assert!(!p.to_string().contains("foreign-marker"));
    let envelope = org
        .request(&org.token, "audit", Value::Null, None, 200)
        .await;
    assert!(!envelope.to_string().contains("foreign-marker"));
}

#[tokio::test]
async fn shared_configuration_does_not_publish_personal_skills_or_grant_desk_consent() {
    let org = Org::new();
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO skills(id,name,version,scope,content,sha256,created_at)
             VALUES ('personal-marker','private','1','personal:'||?1,'private', 'invalid',1)",
                [&org.id],
            )?;
            c.execute(
                "INSERT INTO front_desks(id,group_id,owner_user_id,accepted)
             SELECT 'help',group_id,user_id,0 FROM group_members WHERE user_id=?1",
                [&org.id],
            )?;
            Ok(())
        })
        .unwrap();
    let p = org.select(json!({"frameworks":["iso_27001"]})).await;
    assert!(!p.to_string().contains("personal-marker"));
    let owner = row(&p, "front_desks.help.owner");
    assert_eq!(owner["status"], "warning");
    assert!(owner["remediation_action"].is_null());
    org.state
        .db
        .with_conn(|c| {
            c.execute("UPDATE front_desks SET accepted=1 WHERE id='help'", [])?;
            Ok(())
        })
        .unwrap();
    let report = org
        .request(&org.token, "audit", Value::Null, None, 200)
        .await;
    assert_eq!(
        row(&report["payload"], "front_desks.help.owner")["status"],
        "compliant"
    );
    assert!(!report.to_string().contains("personal-marker"));
}

#[tokio::test]
async fn template_integrity_uses_the_latest_audited_publication_without_exporting_content() {
    let org = Org::new();
    org.select(json!({"frameworks":["iso_9001"]})).await;
    let key = "artifact_types.team-report.digest_matches";
    let mut spec: Value =
        serde_json::from_str(include_str!("member_api/fixtures/team-report.json")).unwrap();
    for name in ["First version", "Updated private label"] {
        spec["name"] = json!(name);
        let request = Request::put("/v1/org/artifact-types/team-report")
            .header("authorization", format!("Bearer {}", org.token))
            .header("content-type", "application/json")
            .body(Body::from(spec.to_string()))
            .unwrap();
        let response = org.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        let p = org.read().await;
        assert_eq!(row(&p, key)["status"], "compliant");
        assert!(!p.to_string().contains(name));
    }
    org.state
        .db
        .with_conn(|c| {
            c.execute("UPDATE artifact_types SET definition_json='{}'", [])?;
            c.execute("INSERT INTO artifact_types VALUES('unrecorded','{}')", [])?;
            Ok(())
        })
        .unwrap();
    let p = org.read().await;
    let changed = row(&p, key);
    assert_eq!(changed["current_value"], false);
    assert_eq!(changed["status"], "non_compliant");
    assert!(changed["remediation_action"].is_null());
    assert_eq!(
        row(&p, "artifact_types.unrecorded.digest_matches")["status"],
        "warning"
    );
    org.state
        .db
        .with_conn(|c| {
            c.execute("DELETE FROM artifact_types WHERE type_id='team-report'", [])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(row(&org.read().await, key)["status"], "non_compliant");
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO artifact_types VALUES('team-report',?1)",
                [spec.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let request = Request::delete("/v1/org/artifact-types/team-report")
        .header("authorization", format!("Bearer {}", org.token))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        org.app.clone().oneshot(request).await.unwrap().status(),
        200
    );
    assert!(!org.read().await.to_string().contains(key));
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO artifact_types VALUES('team-report',?1)",
                [spec.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(row(&org.read().await, key)["status"], "non_compliant");
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "UPDATE audit_log SET entry_hash='untrusted' WHERE action='artifact_type.publish'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let evidence = org
        .request(&org.token, "audit", Value::Null, None, 200)
        .await;
    let unverified = row(&evidence["payload"], key);
    assert!(unverified["current_value"].is_null());
    assert_eq!(unverified["status"], "warning");
    assert!(!evidence.to_string().contains("Updated private label"));
}

#[tokio::test]
async fn a_future_receipt_never_authorizes_a_future_review_or_reopens_a_spent_cap() {
    let org = Org::new();
    let now = now_ms();
    let future = now + 40 * 86_400_000;
    org.state
        .db
        .with_conn(|c| {
            c.execute(
                "INSERT INTO usage_budgets(user_id,monthly_usd_micros,enforcement)
                   VALUES (?1,100,'soft')",
                [&org.id],
            )?;
            c.execute(
                "INSERT INTO usage_ledger VALUES ('ahead',?1,NULL,'llm',1,0,0,100,1,?2)",
                rusqlite::params![org.id, future],
            )?;
            c.execute(
                "INSERT INTO usage_monthly_spend VALUES
                   (strftime('%Y-%m',?2/1000,'unixepoch'),'user',?1,100)",
                rusqlite::params![org.id, future],
            )?;
            Ok(())
        })
        .unwrap();
    let p = org
        .select(json!({"frameworks":["gdpr"],"custom_rules":{"require_atomic_budget":true}}))
        .await;
    assert!(p["as_of_ms"].as_i64().unwrap() <= now_ms());
    let key = format!("budgets.user.{}.enforcement", org.id);
    assert!(row(&p, &key)["remediation_action"].is_null());
    assert_eq!(row(&p, &key)["current_value"]["exhausted"], true);
    org.write("remediate", json!({"setting_key":key}), &p, 409)
        .await;
    let gate = "attestations.dpia";
    org.write(
        "attestations",
        json!({"setting_key":gate,"owner":"Owner",
        "reviewed_at_ms":future-1,"expires_at_ms":future+1}),
        &p,
        400,
    )
    .await;
    org.write(
        "attestations",
        json!({"setting_key":gate,"owner":"Owner",
        "reviewed_at_ms":now,"expires_at_ms":now+86_400_000}),
        &p,
        200,
    )
    .await;
    assert_eq!(row(&org.read().await, gate)["status"], "compliant");
}
