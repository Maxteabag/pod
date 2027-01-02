use super::*;
use serde_json::json;
use crate::settings::Settings;
use crate::sse::{SseMessage, SseParser};

#[test]
fn a_connection_strips_plaintext_tokens_and_clears_scim_on_sign_out_and_url_switch() {
    let mut settings = Settings::in_memory();
    // Simulate legacy plaintext tokens written by an older version.
    settings.set(ORG_ACCESS_TOKEN_KEY, "legacy_at");
    settings.set(ORG_REFRESH_TOKEN_KEY, "legacy_rt");
    settings.set(ORG_SCIM_TOKEN_KEY, "legacy_scim");

    let mut orgs = OrgConnections::from(OrgConnection {
        base_url: "https://org.acme.test///".into(),
        access_token: "pod_at_123".into(),
        refresh_token: "pod_rt_456".into(),
        org_name: "Acme Corp".into(),
        org_id: "org_abc".into(),
        user_id: "usr_1".into(),
        role: "org_owner".into(),
        device_id: "dev_9".into(),
        scim_token: "pod_scim_xyz".into(),
        color: None,
    });
    orgs.save(&mut settings);

    assert_eq!(settings.string(ORG_BASE_URL_KEY, ""), "https://org.acme.test");
    assert_eq!(settings.get(ORG_ACCESS_TOKEN_KEY), None, "access_token must never be serialized to plaintext settings.json");
    assert_eq!(settings.get(ORG_REFRESH_TOKEN_KEY), None, "refresh_token must never be serialized to plaintext settings.json");
    assert_eq!(settings.get(ORG_SCIM_TOKEN_KEY), None, "scim_token must never be serialized to plaintext settings.json");
    assert_eq!(settings.string(ORG_NAME_KEY, ""), "Acme Corp");
    assert_eq!(settings.string(ORG_ID_KEY, ""), "org_abc");
    assert_eq!(settings.string(ORG_USER_ID_KEY, ""), "usr_1");
    assert_eq!(settings.string(ORG_ROLE_KEY, ""), "org_owner");

    // The secrets of an older version, in one entry bound to the normalized base URL.
    assert_eq!(org_credential_key("https://org.acme.test/"), "org-session:https://org.acme.test");
    let encoded = json!({"access_token": "pod_at_123", "refresh_token": "pod_rt_456", "scim_token": "pod_scim_xyz"}).to_string();
    let mut again = OrgConnections::load(&settings);
    let reloaded = &mut again.active;
    assert_eq!(reloaded.base_url, "https://org.acme.test");
    assert!(reloaded.access_token.is_empty());
    assert!(reloaded.refresh_token.is_empty());
    assert!(reloaded.scim_token.is_empty());
    assert!(reloaded.apply_secrets_json(&encoded));
    assert_eq!(reloaded.access_token, "pod_at_123");
    assert_eq!(reloaded.refresh_token, "pod_rt_456");
    assert_eq!(reloaded.scim_token, "pod_scim_xyz");
    assert!(reloaded.is_org_owner());
    assert!(reloaded.is_org_admin());

    // Switching base_url must clear stale tokens so credentials cannot leak to another server.
    assert!(again.go_to("https://other.example/", &mut settings));
    let reloaded = &again.active;
    assert_eq!(reloaded.base_url, "https://other.example");
    assert!(reloaded.access_token.is_empty());
    assert!(reloaded.refresh_token.is_empty());
    assert!(reloaded.scim_token.is_empty());
    assert!(reloaded.user_id.is_empty());
    assert!(reloaded.org_id.is_empty());

    // Sign out / revoke device must also clear scim_token in memory and settings.
    orgs.sign_out(&mut settings);
    let cfg = &orgs.active;
    assert!(cfg.access_token.is_empty());
    assert!(cfg.refresh_token.is_empty());
    assert!(cfg.scim_token.is_empty(), "scim_token must be cleared on sign out / revoke");
    assert!(cfg.user_id.is_empty());
    assert!(cfg.role.is_empty());
    assert!(cfg.device_id.is_empty());
    assert_eq!(settings.get(ORG_SCIM_TOKEN_KEY), None);
}

#[test]
fn pod_org_join_deep_link_and_raw_code_parser() {
    let deep = parse_org_join_link(
        "pod://org-join?org_id=org_123&code=code_abcdef&url=https%3A%2F%2Forg.acme.test%2F",
    );
    assert_eq!(deep.code, "code_abcdef");
    assert_eq!(deep.org_id.as_deref(), Some("org_123"));
    assert_eq!(deep.server_url.as_deref(), Some("https://org.acme.test"));

    // Unsafe URL schemes or userinfo in org-join links are rejected.
    let bad_scheme = parse_org_join_link("pod://org-join?code=c1&url=file%3A%2F%2F%2Fetc%2Fpasswd");
    assert_eq!(bad_scheme.server_url, None);
    let userinfo = parse_org_join_link("pod://org-join?code=c1&url=https%3A%2F%2Fuser%3Apass%40evil.test");
    assert_eq!(userinfo.server_url, None);

    let no_url = parse_org_join_link("pod://org-join?org_id=org_999&code=code_xyz");
    assert_eq!(no_url.code, "code_xyz");
    assert_eq!(no_url.org_id.as_deref(), Some("org_999"));
    assert_eq!(no_url.server_url, None);

    let raw = parse_org_join_link("  code_direct_token  ");
    assert_eq!(raw.code, "code_direct_token");
    assert_eq!(raw.org_id, None);
    assert_eq!(raw.server_url, None);

    let empty = parse_org_join_link("   ");
    assert!(empty.code.is_empty());
}

/// The page for joining is offered where the organization has one: it is an
/// ordinary address, so no mail program takes it out. Whatever does not carry
/// this very code, or carries it where a browser would send it on, is not.
#[test]
fn a_new_invitation_is_handed_out_as_the_page_for_joining() {
    let made = |page: Value| {
        let answer = json!({"invite_id": "inv_1", "code": "a+b", "join_url": "pod://org-join?code=a%2Bb", "join_page_url": page});
        console::created(&answer, "https://org.example.test", "org_alpha").unwrap().join_url
    };
    let page = "https://join.example.test/join#org_id=org_alpha&code=a%2Bb";
    assert_eq!(made(json!(page)), page);
    let direct = "pod://org-join?org_id=org_alpha&code=a%2Bb&url=https%3A%2F%2Forg.example.test";
    for other in [
        json!(null), json!(""), json!(direct), json!("https://join.example.test/join?org_id=org_alpha&code=a%2Bb"),
        json!("https://join.example.test/join#org_id=org_alpha&code=other"), json!("https://join.example.test/join#org_id=org_beta&code=a%2Bb"),
        json!("http://join.example.test/join#org_id=org_alpha&code=a%2Bb"),
    ] {
        assert_eq!(made(other.clone()), direct, "{other}");
    }
}

/// A code and the sign-in it is traded for never go to an address that
/// anybody on the way can read, unless that is this computer itself.
#[test]
fn an_invitation_never_leads_to_an_address_without_encryption() {
    let leads_to = |address: &str| {
        let mut link = url::Url::parse("pod://org-join?code=c1").unwrap();
        link.query_pairs_mut().append_pair("url", address);
        parse_org_join_link(link.as_str()).server_url
    };
    for open in [
        "http://org.example.test", "HTTP://org.example.test", "http://192.0.2.5:7690", "http://[2001:db8::1]:7690", "http://0.0.0.0:7690",
        "http://localhost.example.test", "http://127.0.0.1.example.test", "http://example.test/localhost", "ws://127.0.0.1:7690",
    ] {
        assert_eq!(leads_to(open), None, "{open}");
    }
    for kept in ["https://org.example.test", "HTTPS://org.example.test", "http://127.0.0.1:7690", "http://localhost:7690", "http://LOCALHOST:7690", "http://[::1]:7690"] {
        assert_eq!(leads_to(kept).as_deref(), Some(kept), "{kept}");
    }
}

#[test]
fn the_address_of_the_join_page_is_an_invitation() {
    let link = parse_org_join_link(" https://org.example.test/team/join#org_id=org_alpha&code=a%2Bb ");
    assert_eq!(link.code, "a+b");
    assert_eq!(link.org_id.as_deref(), Some("org_alpha"));
    assert_eq!(link.server_url.as_deref(), Some("https://org.example.test/team"));
    let own = parse_org_join_link("http://127.0.0.1:7690/join#code=c1");
    assert_eq!((own.code.as_str(), own.server_url.as_deref()), ("c1", Some("http://127.0.0.1:7690")));
    // A code in the query has already been told to everything on the way, and
    // is not used. What is no such address stays the text it was.
    for other in [
        "https://org.example.test/join?code=c1", "https://org.example.test/join", "https://org.example.test/elsewhere#code=c1",
        "http://org.example.test/join#code=c1", "https://user:pass@org.example.test/join#code=c1", "https://org.example.test/join#org_id=org_alpha",
    ] {
        let link = parse_org_join_link(other);
        assert_eq!((link.code.as_str(), link.server_url), (other, None), "{other}");
    }
    // A second code or another address beside it is counted, so that the form
    // can refuse to choose.
    let counted = |link: &str| org_join_field_counts(&url::Url::parse(link).unwrap());
    assert_eq!(counted("https://org.example.test/join#org_id=o&code=c1"), (1, 1));
    assert_eq!(counted("https://org.example.test/join#code=c1&invite=c2"), (2, 1));
    assert_eq!(counted("https://org.example.test/join#code=c1&url=https://other.example.test"), (1, 2));
    assert_eq!(counted("pod://org-join?code=c1&url=https://org.example.test"), (1, 1));
}

#[test]
fn dlp_redaction_summary_formatting() {
    assert_eq!(format_dlp_redaction_summary(2, &[]), "Redactions: 2");
    assert_eq!(
        format_dlp_redaction_summary(3, &["name".into(), " ".into(), "other".into()]),
        "Redactions: 3, Agent name, other"
    );
    assert_eq!(
        format_dlp_redaction_summary(0, &[]),
        "No redactions reported."
    );
    assert_eq!(
        format_dlp_redaction_summary(1, &["summary".into()]),
        "Redactions: 1, Summary"
    );
    assert_eq!(
        format_dlp_redaction_summary(
            4,
            &["summary".into(), "transcript[0].text".into()]
        ),
        "Redactions: 4, Summary, Message 1"
    );
}

#[test]
fn request_builder_constructs_urls_headers_and_bodies() {
    let api = OrgApiBuilder::new("https://org.acme.test/", "tok_abc");

    let health = api.healthz();
    assert_eq!(health.method, "GET");
    assert_eq!(health.url, "https://org.acme.test/healthz");
    assert!(health.headers.is_empty());

    let bundle = api.get_bundle(Some("\"deadbeef\""));
    assert_eq!(bundle.url, "https://org.acme.test/v1/bundle");
    assert!(bundle
        .headers
        .contains(&("Authorization".into(), "Bearer tok_abc".into())));
    assert!(bundle
        .headers
        .contains(&("If-None-Match".into(), "\"deadbeef\"".into())));

    let artifacts = api.list_artifacts(Some("group:sales"), Some("Q4 deck"), Some("after_plan"));
    assert_eq!(
        artifacts.url,
        "https://org.acme.test/v1/artifacts?payload=none&limit=200&scope=group%3Asales&q=Q4+deck&before=after_plan"
    );

    let all_artifacts = api.list_artifacts(Some("all"), None, None);
    assert_eq!(all_artifacts.url, "https://org.acme.test/v1/artifacts?payload=none&limit=200");

    let events = api.room_events("room_1", 42);
    // It names the newer events that it knows, or the organization keeps them to itself.
    assert_eq!(events.url, "https://org.acme.test/v1/rooms/room_1/events?knows=room-resumed");
    assert!(events
        .headers
        .contains(&("Last-Event-ID".into(), "42".into())));
    // A room without messages also says where it is, so the first one posted
    // while the stream connects is not missed.
    assert!(api.room_events("room_1", 0).headers.contains(&("Last-Event-ID".into(), "0".into())));
    assert!(events
        .headers
        .contains(&("Accept".into(), "text/event-stream".into())));

    let skill = api.publish_skill("sales-rfp", "1.0.0", "group:sales", "hello world");
    let skill_body = skill.body.expect("body");
    assert_eq!(
        skill_body["sha256"].as_str(),
        Some("b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9")
    );

    let approval = api.resolve_approval("apr_7", true, Some("looks good"));
    assert_eq!(
        approval.url,
        "https://org.acme.test/v1/approvals/apr_7/resolve"
    );
    let apr_body = approval.body.expect("body");
    assert_eq!(apr_body["approved"], json!(true));
    assert_eq!(apr_body["decision"], json!("approved"));
    assert_eq!(apr_body["note"], json!("looks good"));

    let scim = api.scim_deactivate_user("pod_scim_secret", "usr_42", false);
    assert_eq!(scim.method, "PATCH");
    assert_eq!(scim.url, "https://org.acme.test/scim/v2/Users/usr_42");
    assert!(scim
        .headers
        .contains(&("Authorization".into(), "Bearer pod_scim_secret".into())));
    assert_eq!(scim.body, Some(json!({ "active": false })));
}

#[test]
fn response_parsers_handle_bundle_rooms_agents_approvals_and_audit() {
    let bundle_json = json!({
        "org_id": "org_1",
        "revision": 7,
        "issued_at": 1700000000000i64,
        "user_id": "usr_1",
        "groups": ["sales", "engineering"],
        "effective_classification": "confidential_local",
        "require_local_stt": true,
        "org_rules": [{"id": "no-ext", "text": "No external email", "enforcement": "deny"}],
        "group_rules": [{"group_slug": "sales", "id": "rfp", "text": "Review pricing", "enforcement": "approval_required"}],
        "denied_tools": ["shell_rm"],
        "denied_domains": ["pastebin.com"],
        "skills": [{"name": "sales-rfp", "version": "1.0.0", "scope": "group:sales", "content": "# RFP", "sha256": "abc"}],
        "mcp_servers": [{"id": "hubspot", "name": "HubSpot", "transport": "streamable_http", "url": "https://mcp.test", "scope": "group:sales", "policy": "approved", "requires_approval_tools": ["send_email"]}],
        "signature": "sig_b64"
    });
    let bundle = parse_signed_bundle(bundle_json.as_object().unwrap(), Some("\"e1\"".into()));
    assert_eq!(bundle.revision, 7);
    assert_eq!(bundle.effective_classification, "confidential_local");
    assert!(bundle.require_local_stt);
    assert_eq!(bundle.org_rules.len(), 1);
    assert_eq!(bundle.group_rules[0].group_slug.as_deref(), Some("sales"));
    assert_eq!(bundle.skills[0].name, "sales-rfp");
    assert_eq!(bundle.mcp_servers[0].requires_approval_tools, vec!["send_email"]);

    let transfer_json = json!({
        "agent_id": "agt_1",
        "name": "Sales Helper",
        "group_slug": "sales",
        "mode": "scrubbed_history",
        "summary": "Clean summary",
        "redactions_count": 3,
        "redacted_fields": ["summary", "transcript[0].text"],
        "created_at": 1700000001000i64
    });
    let transfer = parse_agent_transfer_result(transfer_json.as_object().unwrap());
    assert_eq!(transfer.agent_id, "agt_1");
    assert_eq!(transfer.redactions_count, 3);
    assert_eq!(transfer.redacted_fields.len(), 2);
    for (said, left_in) in [(json!({}), false), (json!({"checked": true}), false), (json!({"checked": false}), true)] {
        let said = said.as_object().unwrap();
        assert_eq!((parse_agent_transfer_result(said).left_in, parse_shared_agent(said).left_in), (left_in, left_in), "{said:?}");
    }

    let audit_json = json!({
        "entries": [{
            "seq": 1,
            "ts_ms": 1700000000000i64,
            "actor_user_id": "usr_1",
            "action": "auth.bootstrap",
            "resource": "usr_1",
            "outcome": "success",
            "prev_hash": "0000",
            "entry_hash": "abcd",
            "metadata": {"device_id": "dev_1"}
        }]
    });
    let entries = parse_audit_list(audit_json.as_object().unwrap());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].action, "auth.bootstrap");
    assert_eq!(entries[0].entry_hash, "abcd");

    let mut parser = SseParser::default();
    let raw_sse = b"event: message\nid: 5\ndata: {\"id\":\"msg_1\",\"seq\":5,\"room_id\":\"room_1\",\"from_user_id\":\"usr_1\",\"from_display_name\":\"Alice\",\"trust_tier\":\"internal\",\"body\":\"Hello room\",\"mentions\":[],\"hop_count\":0,\"artifacts\":[],\"ts_ms\":100,\"org_signature\":\"sig\"}\n\nevent: room-stopped\nid: 5\ndata: {\"room_id\":\"room_1\",\"stopped\":true,\"stopped_by\":\"usr_1\",\"ts_ms\":200}\n\n";
    let events: Vec<OrgRoomStreamEvent> = parser
        .feed(raw_sse)
        .iter()
        .filter_map(parse_room_stream_event)
        .collect();
    assert_eq!(events.len(), 2);
    match &events[0] {
        OrgRoomStreamEvent::Message(m) => {
            assert_eq!(m.seq, 5);
            assert_eq!(m.from_display_name, "Alice");
            assert_eq!(m.trust_tier, "internal");
        }
        _ => panic!("expected message event"),
    }
    match &events[1] {
        OrgRoomStreamEvent::RoomStopped { room_id, stopped, stopped_by, .. } => {
            assert_eq!(room_id, "room_1");
            assert!(*stopped);
            assert_eq!(stopped_by, "usr_1");
        }
        _ => panic!("expected room-stopped event"),
    }
}

#[test]
fn the_agents_in_a_room_are_stopped_and_go_on() {
    let heard = |event: &str, data: serde_json::Value| {
        parse_room_stream_event(&SseMessage { id: "7".into(), event: event.into(), data: data.as_object().unwrap().clone() })
    };
    let told = |stopped| {
        Some(OrgRoomStreamEvent::RoomStopped { room_id: "room-shared".into(), stopped, stopped_by: "bob".into(), ts_ms: 4 })
    };
    let said = |stopped: bool| json!({"room_id": "room-shared", "stopped": stopped, "stopped_by": "bob", "ts_ms": 4});
    assert_eq!(heard("room-stopped", said(true)), told(true));
    assert_eq!(heard("room-resumed", said(false)), told(false));
    assert_eq!(heard("room-stopped", said(false)), told(false), "what it says counts, not its name");
    // Where it does not say it, the event itself does.
    let silent = json!({"room_id": "room-shared", "stopped_by": "bob", "ts_ms": 4});
    assert_eq!(heard("room-stopped", silent.clone()), told(true));
    assert_eq!(heard("room-resumed", silent), told(false));
    // What the app does not know is no message.
    for event in ["artifact_updated", "room-renamed"] {
        assert_eq!(heard(event, json!({"id": "plan", "body": "Plan", "room_id": "room-shared"})), None, "{event}");
    }
}
