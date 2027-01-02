use std::collections::HashSet;

use serde_json::json;

use crate::routes::writes_rows;
use crate::{
    About, AgentPrivacy, Asked, Binding, CLASSES, Change, Class, Names, OrgMove, Reader, Withheld,
    across_words, apply_reader_list, binding_card, class_of, effective_class, evaluate_named,
    may_be_let_in, may_prompt, may_read, must_ask, org_move, other_org_words, path_segments,
    percent_decode_segment, read_with, reads_about, withheld_message, withheld_message_from,
};

fn bound_agent<'a>(
    id: &'a str,
    session: &'a str,
    persona: &'a str,
    home: &'a str,
    provider: &'a str,
    readers: &'a [String],
) -> AgentPrivacy<'a> {
    AgentPrivacy {
        agent_id: id,
        session,
        persona,
        bound: true,
        kind: "codex",
        home,
        provider,
        org_id: None,
        readers,
    }
}

fn unbound_agent<'a>(id: &'a str, session: &'a str, persona: &'a str) -> AgentPrivacy<'a> {
    AgentPrivacy {
        agent_id: id,
        session,
        persona,
        bound: false,
        kind: "",
        home: "",
        provider: "",
        org_id: None,
        readers: &[],
    }
}

fn org_agent<'a>(id: &'a str, org: &'a str, readers: &'a [String]) -> AgentPrivacy<'a> {
    AgentPrivacy {
        org_id: Some(org),
        readers,
        ..unbound_agent(id, id, id)
    }
}

#[test]
fn may_read_enforces_owner_same_binding_explicit_reader_and_fail_closed() {
    let readers = vec!["allowed-1".to_string()];
    let secret = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &readers);
    let peer_same = bound_agent("b2", "vault-helper", "Helper", "/h/a", "acme", &[]);
    let peer_other = bound_agent("b3", "other", "Other", "/h/b", "acme", &[]);
    let allowed = unbound_agent("allowed-1", "guest", "Guest");
    let stranger = unbound_agent("s1", "stranger", "Stranger");

    assert!(may_read(&Reader::Owner, &secret));
    assert!(may_read(&Reader::from_agent(&secret), &secret));
    assert!(may_read(&Reader::from_agent(&peer_same), &secret));
    assert!(may_read(&Reader::from_agent(&allowed), &secret));
    assert!(!may_read(&Reader::from_agent(&peer_other), &secret));
    assert!(!may_read(&Reader::from_agent(&stranger), &secret));
    assert!(!may_read(&Reader::Unknown, &secret));
    assert!(!may_read(&Reader::Elsewhere, &secret));
    // Unbound agents are readable by anyone.
    assert!(may_read(&Reader::Unknown, &stranger));
}

#[test]
fn read_with_requires_helper_to_match_maker_binding_and_readers() {
    let maker_readers = vec!["r1".to_string(), "h1".to_string()];
    let helper_readers_ok = vec!["r1".to_string()];
    let maker = bound_agent("m1", "maker", "Maker", "/h/a", "acme", &maker_readers);
    let helper_ok = bound_agent("h1", "helper", "Helper", "/h/a", "acme", &helper_readers_ok);
    let helper_missing_reader = bound_agent("h2", "helper2", "Helper2", "/h/a", "acme", &[]);
    let helper_unbound = unbound_agent("h3", "helper3", "Helper3");

    assert!(read_with(&helper_ok, &maker));
    assert!(!read_with(&helper_missing_reader, &maker));
    assert!(read_with(&helper_unbound, &maker));
}

#[test]
fn withheld_walk_redacts_bound_objects_strips_carried_and_keeps_metadata() {
    let secret = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &[]);
    let open = unbound_agent("u1", "public", "Public");
    let withheld = Withheld::among([secret, open], &Reader::Unknown).unwrap();

    let mut payload = json!({
        "agents": [
            {
                "agent_id": "b1",
                "session": "vault",
                "persona": "Vault",
                "state": "idle",
                "last_message": "confidential text",
                "last_message_preview": {"kind": "text", "text": "secret"},
                "preview_parts": {"kind": "text"},
                "pending_decision_ids": ["d1", "d2"],
                "pending_decision_count": 2,
                "reference_id": "secret-ref",
                "branch_from": {"agent_id":"u1","message_id":"source-of-a-bound-chat"},
                "rows": [{"text": "carried row"}],
                "rows_latest": 99
            },
            {
                "agent_id": "u1",
                "session": "public",
                "persona": "Public",
                "branch_from": {"agent_id":"b1","message_id":"cut-in-a-bound-chat"},
                "last_message": "hello world"
            }
        ]
    });

    assert!(withheld.walk(&mut payload));
    let b = &payload["agents"][0];
    assert_eq!(b["words_withheld"], json!(true));
    assert_eq!(b["persona"], json!("Vault"));
    assert_eq!(b["state"], json!("idle"));
    assert_eq!(b["last_message"], json!(""));
    assert_eq!(b["reference_id"], json!(""));
    assert!(b["last_message_preview"].is_null());
    assert!(b["preview_parts"].is_null());
    assert_eq!(b["pending_decision_ids"], json!([]));
    assert_eq!(b["pending_decision_count"], json!(0));
    assert!(b.get("rows").is_none());
    assert!(b.get("rows_latest").is_none());
    assert!(b.get("branch_from").is_none());

    let u = &payload["agents"][1];
    assert_eq!(u["last_message"], json!("hello world"));
    assert!(u.get("branch_from").is_none());
    assert!(u.get("words_withheld").is_none());
}

#[test]
fn withheld_sse_frame_and_tool_stdout_redaction() {
    let secret = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &[]);
    let withheld = Withheld::among([secret], &Reader::Unknown).unwrap();

    let frame = b"id: 7\nevent: msg\ndata: {\"session\":\"vault\",\"text\":\"top secret\"}\n\n";
    let filtered = String::from_utf8(withheld.frame(frame)).unwrap();
    assert!(filtered.starts_with("id: 7\nevent: msg\ndata: "));
    assert!(!filtered.contains("top secret"));
    assert!(filtered.contains("\"words_withheld\":true"));

    let stdout = r#"{"session":"vault","summary":"hidden plan"}"#;
    let blanked = withheld.blank_json_stdout(stdout).unwrap();
    assert!(!blanked.contains("hidden plan"));
    assert!(blanked.contains("\"words_withheld\": true"));
}

#[test]
fn route_classes_are_unique_and_fail_closed_on_unknown_routes() {
    let mut seen = HashSet::new();
    for (path, _) in CLASSES {
        assert!(seen.insert(*path), "duplicate route class entry: {path}");
    }
    assert_eq!(class_of("/server-info"), Some(Class::NoWords));
    assert_eq!(class_of("/events"), Some(Class::Stream));
    assert_eq!(class_of("/log"), Some(Class::Words(Names::Query)));
    assert_eq!(
        effective_class("/never-declared-route"),
        Class::OwnerOnly(Names::Nobody)
    );
}

#[test]
fn lists_of_the_whole_host_leave_out_rows_instead_of_refusing() {
    for route in [
        "/dashboards",
        "/hotseat/desk",
        "/widgets/{id}",
        "/past-sessions",
        "/vocab/runs",
        "/modules",
        "/proactive-audit",
        "/recordings",
        "/recordings/{id}/audio",
    ] {
        assert_eq!(class_of(route), Some(Class::Rows), "{route}");
    }
    assert!(writes_rows("/dashboards/{id}"));
    assert!(writes_rows("/recordings/{id}/keep"));
    assert!(!writes_rows("/widgets/{id}"));
}

#[test]
fn upload_writes_do_not_open_a_read_surface() {
    // The table covers GET/HEAD only. Every upload mutation must fail closed as a read.
    for route in [
        "/upload",
        "/upload/chunked/start",
        "/upload/chunked/{id}",
        "/upload/chunked/{id}/finish",
        "/uploads/{id}/original",
    ] {
        assert_eq!(class_of(route), None);
        assert_eq!(effective_class(route), Class::OwnerOnly(Names::Nobody));
    }
}

#[test]
fn operator_status_routes_explicitly_keep_the_restricted_read_policy() {
    for route in ["/audio-central/status", "/host/activity"] {
        assert_eq!(
            class_of(route),
            Some(Class::OwnerOnly(Names::Nobody)),
            "{route}"
        );
    }
}

#[test]
fn path_decoding_and_evaluate_named_classify_targets() {
    assert_eq!(percent_decode_segment("a+b%20c%2Fd"), "a+b c/d");
    assert_eq!(
        path_segments("/agents/my%20agent/diff"),
        vec!["agents", "my agent", "diff"]
    );

    let secret = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &[]);
    let withheld = Withheld::among([secret], &Reader::Unknown).unwrap();

    assert_eq!(
        evaluate_named(&["vault".into()], &withheld, |_| Some("Vault".into())),
        About::Withheld {
            persona: "Vault".into(),
            across_orgs: false,
        }
    );
    assert_eq!(
        evaluate_named(&["public".into()], &withheld, |_| Some("Public".into())),
        About::Readable
    );
    assert_eq!(evaluate_named(&[], &withheld, |_| None), About::Nobody);
}

#[test]
fn policy_cards_binding_must_ask_and_serde_roundtrip() {
    let current = Binding {
        codex_home: "/h/a".into(),
        codex_provider: "acme".into(),
        agy_home: String::new(),
        agy_provider: String::new(),
        cloud_speech: Some(false),
    };
    let unbind = Binding {
        codex_home: String::new(),
        codex_provider: String::new(),
        agy_home: String::new(),
        agy_provider: String::new(),
        cloud_speech: None,
    };
    assert!(unbind.is_unbound());
    assert!(!must_ask(&Reader::Owner, true, &current, &unbind));
    assert!(must_ask(&Reader::Unknown, true, &current, &unbind));
    assert!(!must_ask(&Reader::Unknown, true, &current, &current));

    let guest = unbound_agent("g1", "guest", "Guest");
    let of_alpha = AgentPrivacy {
        org_id: Some("org-alpha"),
        ..unbound_agent("o1", "alpha-one", "Alpha One")
    };
    assert!(may_be_let_in(&guest, &of_alpha));
    assert!(!may_be_let_in(&of_alpha, &guest));

    let bc = binding_card("ask", "Asker", "Vault", "acme", &unbind);
    assert_eq!(bc["title"], "Unbind Vault from its provider?");

    let asked = Asked {
        decision_id: "d1".into(),
        asker_id: "a1".into(),
        called: None,
        bound_id: "b1".into(),
        change: Change::Reader {
            reader_id: "r1".into(),
        },
        agreed_at: None,
    };
    let encoded = serde_json::to_string(&asked).unwrap();
    let decoded: Asked = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, asked);

    // A card that an older Host put there asks for what it asked for then.
    let before = json!({ "kind": "unshare", "artifact_id": "artifact-1" });
    for without in [false, true] {
        let change = Change::Unshare {
            artifact_id: "artifact-1".into(),
            without,
        };
        let mut kept = before.clone();
        if without {
            kept["without"] = json!(true);
        }
        assert_eq!(serde_json::to_value(&change).unwrap(), kept);
        assert_eq!(serde_json::from_value::<Change>(kept).unwrap(), change);
    }

    let updated = apply_reader_list(&["a".into(), "b".into()], &["b", "c"], true);
    assert_eq!(updated, vec!["a", "b", "c"]);
    let removed = apply_reader_list(&updated, &["b"], false);
    assert_eq!(removed, vec!["a", "c"]);
}

#[test]
fn withheld_messages_and_tool_verb_classification() {
    let secret = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &[]);
    let stranger = unbound_agent("s1", "stranger", "Stranger");
    assert!(
        withheld_message(&secret, &stranger)
            .unwrap()
            .contains("Vault sent you a message")
    );
    assert!(withheld_message(&stranger, &secret).is_none());
    for tool in [
        "pod-goal",
        "clarp-goal",
        "pod-agent-tasks",
        "clarp-agent-tasks",
    ] {
        assert!(reads_about(tool, "status"));
    }
    for tool in ["pod-agent-artifacts", "clarp-agent-artifacts"] {
        assert!(reads_about(tool, "list"));
        assert!(!reads_about(tool, "publish"));
    }
    for tool in ["pod-story", "clarp-story"] {
        assert!(reads_about(tool, "delete"));
        assert!(!reads_about(tool, "publish"));
    }
}

#[test]
fn native_ui_redaction_withholds_readings_and_arbitrary_keys_in_every_projection() {
    let secret = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &[]);
    let stranger = unbound_agent("reader", "reader", "Reader");
    let withheld = Withheld::among([secret], &Reader::from_agent(&stranger)).unwrap();
    let view = json!({"blocks":[{"type":"metrics","items":[{"value":802741,"label":"revenue"}]}]});
    let mut list = json!({"artifacts":[
        {"artifact_id":"a","type":"native_ui","session":"vault","type_id":"private-customer",
            "payload":{"definition":{"spec":view},"spec":view,"data":{"internal_id":"secret-id","secret_key":true}}},
        {"artifact_id":"b","type":"native_ui","agent_id":"b1","preview_only":true,"spec":view,"desktop_layout":view},
        {"artifact_id":"c","type":"native_ui","session":"reader","payload":{"visible":true}}
    ]});
    let tool = withheld.blank_json_stdout(&list.to_string()).unwrap();
    assert!(withheld.walk(&mut list));
    for body in [tool, list.to_string()] {
        for value in [
            "802741",
            "revenue",
            "secret_key",
            "internal_id",
            "secret-id",
            "private-customer",
        ] {
            assert!(!body.contains(value), "{value}");
        }
    }
    assert_eq!(list["artifacts"][0]["words_withheld"], true);
    assert_eq!(list["artifacts"][1]["artifact_id"], "b");
    assert_eq!(list["artifacts"][2]["payload"]["visible"], true);
}

/// Who reads and who writes to whom, over the line between organizations.
#[test]
fn organizations_and_the_owners_own_agents_are_kept_apart() {
    let let_in = vec!["personal-let-in".to_string(), "beta".to_string()];
    let personal = unbound_agent("personal", "personal", "Personal");
    let personal_let_in = unbound_agent("personal-let-in", "personal-let-in", "Let in");
    let alpha = org_agent("alpha", "org-alpha", &let_in);
    let alpha_too = org_agent("alpha-too", "org-alpha", &[]);
    let beta = org_agent("beta", "org-beta", &[]);
    let everyone = [personal, personal_let_in, alpha, alpha_too, beta];
    // What each may read, and prompt, beside itself.
    let allowed: &[(&str, &[&str])] = &[
        ("personal", &["personal-let-in"]),
        ("personal-let-in", &["personal", "alpha"]),
        ("alpha", &["alpha-too"]),
        ("alpha-too", &["alpha"]),
        // It is named among alpha's readers, and that opens nothing between organizations.
        ("beta", &[]),
    ];
    for reader in &everyone {
        let of = allowed
            .iter()
            .find(|(id, _)| *id == reader.agent_id)
            .map_or(&[][..], |(_, of)| *of);
        for agent in &everyone {
            let expected = reader.agent_id == agent.agent_id || of.contains(&agent.agent_id);
            let asks = Reader::from_agent(reader);
            let pair = format!("{} -> {}", reader.agent_id, agent.agent_id);
            assert_eq!(may_read(&asks, agent), expected, "reads {pair}");
            assert_eq!(may_prompt(&asks, agent), expected, "prompts {pair}");
        }
    }
    for agent in &everyone {
        assert!(may_read(&Reader::Owner, agent));
        assert!(may_prompt(&Reader::Owner, agent));
        for stranger in [Reader::Unknown, Reader::Elsewhere] {
            let expected = agent.org_id.is_none();
            assert_eq!(may_read(&stranger, agent), expected, "{}", agent.agent_id);
            assert_eq!(may_prompt(&stranger, agent), expected, "{}", agent.agent_id);
        }
    }
}

/// An agent bound to a provider of its own is written to as before: only the reading of it is
/// restricted.
#[test]
fn a_provider_binding_restricts_reading_and_not_writing() {
    let vault = bound_agent("b1", "vault", "Vault", "/h/a", "acme", &[]);
    let stranger = Reader::from_agent(&unbound_agent("s1", "stranger", "Stranger"));
    assert!(!may_read(&stranger, &vault));
    for reader in [stranger, Reader::Unknown, Reader::Elsewhere] {
        assert!(may_prompt(&reader, &vault));
    }
    // Both lines hold at once.
    let of_alpha = AgentPrivacy {
        org_id: Some("org-alpha"),
        ..vault
    };
    let colleague = Reader::from_agent(&org_agent("c1", "org-alpha", &[]));
    assert!(!may_read(&colleague, &of_alpha));
    assert!(may_prompt(&colleague, &of_alpha));
}

#[test]
fn a_helper_is_shown_with_its_maker_only_inside_one_organization() {
    let let_in = vec!["p1".to_string()];
    let maker = org_agent("maker", "org-alpha", &[]);
    let helper = org_agent("helper", "org-alpha", &[]);
    let elsewhere = org_agent("helper", "org-beta", &[]);
    let personal = unbound_agent("helper", "helper", "Helper");
    assert!(read_with(&helper, &maker));
    assert!(!read_with(&elsewhere, &maker));
    assert!(!read_with(&personal, &maker));
    assert!(!read_with(&helper, &personal));
    // Whoever the owner let read the maker was not let read the helper.
    let read_by_one = org_agent("maker", "org-alpha", &let_in);
    assert!(!read_with(&helper, &read_by_one));
    assert!(read_with(
        &org_agent("helper", "org-alpha", &let_in),
        &read_by_one
    ));
}

#[test]
fn another_organizations_name_is_not_in_what_an_agent_reads() {
    let alpha = org_agent("alpha", "org-alpha", &[]);
    let beta = org_agent("beta", "org-beta", &[]);
    let personal = unbound_agent("personal", "personal", "Personal");
    let withheld =
        Withheld::among([alpha, beta, personal], &Reader::from_agent(&alpha)).expect("two");
    assert!(withheld.has("beta") && withheld.has("personal") && !withheld.has("alpha"));
    assert!(withheld.across_orgs("beta") && withheld.across_orgs("personal"));
    let mut rows = json!({"sessions": [
        {"session": "alpha", "org_id": "org-alpha", "last_message": "mine"},
        {"session": "beta", "persona": "beta", "org_id": "org-beta", "last_message": "secret",
         "org_sync": {"org_id": "org-beta", "org_artifact_id": "art_1", "auto_push": true}},
        {"session": "personal", "last_message": "private"},
    ]});
    assert!(withheld.walk(&mut rows));
    let text = rows.to_string();
    for kept_out in ["org-beta", "art_1", "secret", "private"] {
        assert!(!text.contains(kept_out), "{kept_out}: {text}");
    }
    assert_eq!(rows["sessions"][0]["org_id"], "org-alpha");
    assert_eq!(rows["sessions"][1]["persona"], "beta");
    let about = evaluate_named(&["beta".to_string()], &withheld, |_| Some("Beta".into()));
    let expected = About::Withheld {
        persona: "Beta".into(),
        across_orgs: true,
    };
    assert_eq!(about, expected);
}

#[test]
fn who_puts_an_agent_in_an_organization_and_takes_it_out() {
    let personal = unbound_agent("p1", "p1", "Personal");
    let other = unbound_agent("p2", "p2", "Other");
    let alpha = org_agent("a1", "org-alpha", &[]);
    let alpha_too = org_agent("a2", "org-alpha", &[]);
    let by = |agent: &AgentPrivacy<'_>| Reader::from_agent(agent);
    let into_alpha = Some("org-alpha");
    let into_beta = Some("org-beta");
    for (reader, agent, to, expected) in [
        (Reader::Owner, &personal, into_alpha, OrgMove::Done),
        (Reader::Owner, &alpha, None, OrgMove::Done),
        (Reader::Owner, &alpha, into_beta, OrgMove::Done),
        (by(&personal), &personal, into_alpha, OrgMove::Done),
        (by(&personal), &other, into_alpha, OrgMove::Done),
        // What an organization's agent said would be open to others.
        (by(&personal), &alpha, None, OrgMove::AskOwner),
        (by(&personal), &alpha, into_beta, OrgMove::AskOwner),
        (by(&alpha), &alpha, None, OrgMove::AskOwner),
        // It would come to read what the personal agent said.
        (by(&alpha), &personal, into_alpha, OrgMove::AskOwner),
        // Nothing changes.
        (by(&alpha_too), &alpha, into_alpha, OrgMove::Done),
        (Reader::Unknown, &personal, into_alpha, OrgMove::Refused),
        (Reader::Elsewhere, &alpha, None, OrgMove::Refused),
    ] {
        let said = org_move(&reader, agent, to);
        assert_eq!(said, expected, "{reader:?} {} to {to:?}", agent.agent_id);
    }
}

#[test]
fn a_message_over_the_line_is_not_given_with_its_words() {
    let alpha = org_agent("alpha", "org-alpha", &[]);
    let personal = unbound_agent("personal", "personal", "Personal");
    let told = withheld_message(&alpha, &personal).unwrap_or_default();
    assert!(told.contains("organization"), "{told}");
    assert_eq!(
        withheld_message(&alpha, &org_agent("alpha-too", "org-alpha", &[])),
        None
    );
}

/// A request that shows no turn may well be the agent's own, and hears how to show that it is. Of
/// everybody else it is known that they are somebody else.
#[test]
fn who_shows_no_turn_is_told_how_to_show_one() {
    let words = across_words(&Reader::Unknown, "Otto");
    for named in [
        "Otto works for an organization",
        "X-Clarp-Turn",
        "CLARP_PROVIDER_TURN,",
        "CLARP_PROVIDER_TURN_FILE",
    ] {
        assert!(words.contains(named), "{named}: {words}");
    }
    let beta = Reader::from_agent(&org_agent("beta", "org-beta", &[]));
    for other in [Reader::Owner, Reader::Elsewhere, beta] {
        assert_eq!(across_words(&other, "Otto"), other_org_words("Otto"));
    }
}

#[test]
fn org_agent_reaching_owner_reads_and_prompts_personal_agents_but_never_other_orgs() {
    let alpha = org_agent("a1", "org-alpha", &[]);
    let beta = org_agent("b1", "org-beta", &[]);
    let personal = unbound_agent("p1", "personal", "Personal");
    let bound_personal = bound_agent("p2", "vault", "Vault", "/h/p", "acme", &[]);

    let closed = Reader::from_agent(&alpha);
    assert!(closed.kept_from_owner());
    assert!(!may_read(&closed, &personal));
    assert!(!may_prompt(&closed, &personal));
    assert!(!may_read(&closed, &beta));

    let open = Reader::from_agent(&alpha).with_reaches_owner(true);
    assert!(!open.kept_from_owner());
    assert!(open.reaches_owner());
    // Reaches owner's unbound personal agent.
    assert!(may_read(&open, &personal));
    assert!(may_prompt(&open, &personal));
    // Provider-bound personal agent can be prompted, but its binding still protects reads.
    assert!(may_prompt(&open, &bound_personal));
    assert!(!may_read(&open, &bound_personal));
    // Never crosses into another organization.
    assert!(!may_read(&open, &beta));
    assert!(!may_prompt(&open, &beta));

    // Direct message from an org agent that reaches the owner is not withheld from personal.
    assert_eq!(withheld_message_from(&open, &alpha, &personal), None);
    assert!(withheld_message_from(&closed, &alpha, &personal).is_some());
    assert!(withheld_message_from(&open, &alpha, &beta).is_some());

    // Change::OrgSettings round-trips via serde.
    let mut changes = std::collections::BTreeMap::new();
    changes.insert("room_full_access".to_string(), true);
    changes.insert("scrub_secrets".to_string(), false);
    let change = Change::OrgSettings {
        org_id: "org-alpha".to_string(),
        changes,
    };
    let wire = serde_json::to_value(&change).unwrap();
    assert_eq!(serde_json::from_value::<Change>(wire).unwrap(), change);
}
