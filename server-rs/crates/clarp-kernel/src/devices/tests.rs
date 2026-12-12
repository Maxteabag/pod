use super::*;

#[test]
fn a_limited_device_may_change_only_what_its_own_stream_follows() {
    assert!(!limited_refused(
        "POST",
        "/events/0123456789abcdef0123456789abcdef/live"
    ));
    assert!(limited_refused("POST", "/events//live"));
    assert!(limited_refused("POST", "/events/a/b/live"));
    assert!(limited_refused("POST", "/events/abc/other"));
    assert!(limited_refused("GET", "/events/abc/live"));
    assert!(!limited_refused("GET", "/events"));
}

#[test]
fn an_address_is_kept_only_when_it_is_safe_to_follow() {
    assert_eq!(
        device_base_url(" https://host.example:7682/ "),
        "https://host.example:7682"
    );
    assert_eq!(
        device_base_url("http://100.80.1.2:7682"),
        "http://100.80.1.2:7682",
        "an overlay network's address"
    );
    assert_eq!(
        device_base_url("http://192.168.1.20:7682/clarp/"),
        "http://192.168.1.20:7682/clarp"
    );
    assert_eq!(
        device_base_url("http://printer.local:7682"),
        "http://printer.local:7682"
    );
    for refused in [
        "http://8.8.8.8:7682",
        "http://127.0.0.1:7682",
        "http://example.com",
        "https://user:secret@host.example/",
        "https://host.example/?token=1",
        "https://host.example/#part",
        "ftp://host.example/",
        "host.example",
        "",
    ] {
        assert_eq!(device_base_url(refused), "", "{refused}");
    }
}

#[test]
fn a_grant_is_one_only_in_its_own_form() {
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    assert_eq!(push_grant(&format!("  {grant} ")), grant);
    assert_eq!(push_grant("pg1.short"), "");
    assert_eq!(push_grant(&grant.to_uppercase()), "");
    assert_eq!(push_grant(""), "");
}

#[test]
fn even_an_identical_registration_fences_an_inflight_result_in_the_same_millisecond() {
    let token = "aa".repeat(32);
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    let registration = Registration {
        token: &token,
        owner: "phone",
        push_grant: &grant,
        base_url: "https://first.example",
        ..Registration::default()
    };
    let mut book = PushBook::new();
    book.apply(&book.register(&registration, 17).unwrap());
    let original = book.row(&token).unwrap().clone();
    book.apply(&book.register(&registration, 17).unwrap());
    let renewed = book.row(&token).unwrap().clone();
    assert_eq!(json!(original), json!(renewed));
    assert!(!book.current(&token, original.registration));
    assert!(book.current(&token, renewed.registration));

    let transfer = Registration {
        owner: "tablet",
        token: &token,
        ..Registration::default()
    };
    book.apply(&book.register(&transfer, 17).unwrap());
    let transferred = book.row(&token).unwrap().clone();
    assert_eq!(transferred.principal, "tablet");
    assert!(transferred.push_grant.is_empty() && transferred.base_url.is_empty());
    assert!(!book.current(&token, renewed.registration));
    book.apply(&[book.dead(&token, 18).unwrap()]);
    assert!(!book.current(&token, transferred.registration));
    book.apply(&book.register(&transfer, 18).unwrap());
    assert!(!book.current(&token, transferred.registration));
}

#[test]
fn one_phone_grant_cannot_target_the_same_install_twice_across_environments() {
    let token = "aa".repeat(32);
    let rotated = "bb".repeat(32);
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    let mut book = PushBook::new();
    for (token, environment) in [(&token, "sandbox"), (&rotated, "production")] {
        let registration = Registration {
            token,
            environment,
            push_grant: &grant,
            owner: "phone",
            ..Registration::default()
        };
        book.apply(&book.register(&registration, 1).unwrap());
    }
    assert_eq!(book.active().count(), 1);
    assert_eq!(book.active().next().unwrap().token, rotated);
}

#[test]
fn rotating_the_grant_and_environment_for_an_install_still_leaves_one_recipient() {
    let mut book = PushBook::new();
    let register = |book: &mut PushBook,
                    who: &str,
                    token: &str,
                    environment: &str,
                    install: &str,
                    grant: &str| {
        let token = token.repeat(64);
        let grant = format!(
            "pg1.{}.{}.{}",
            install.repeat(64),
            grant.repeat(16),
            "a".repeat(64)
        );
        let request = Registration {
            owner: who,
            token: &token,
            environment,
            push_grant: &grant,
            ..Registration::default()
        };
        book.apply(&book.register(&request, 1).unwrap());
    };
    register(&mut book, "one", "1", "production", "a", "b");
    register(&mut book, "one", "2", "sandbox", "a", "c");
    assert_eq!(book.active().count(), 1);
    register(&mut book, "one", "3", "production", "d", "e");
    register(&mut book, "two", "4", "sandbox", "a", "f");
    assert_eq!(book.active().count(), 3);
    assert!(book.row(&"1".repeat(64)).unwrap().disabled_at.is_some());
    assert!(book.active().any(|row| row.token == "2".repeat(64)));
    assert_eq!(grant_installation("pg1.partial"), None);
}

#[test]
fn a_rejected_address_retains_only_a_recoverable_grant_until_rotation_or_explicit_removal() {
    let token = "a".repeat(64);
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    let registration = Registration {
        owner: "phone",
        token: &token,
        push_grant: &grant,
        ..Registration::default()
    };
    let mut book = PushBook::new();
    book.apply(&book.register(&registration, 1).unwrap());
    let disabled = book.grant_route(&token, Some(2)).unwrap();
    let stored = serde_json::to_value(&disabled).unwrap();
    book.apply(&[serde_json::from_value(stored).unwrap()]);
    assert_eq!(book.active().count(), 0);
    assert_eq!(book.alert_routes().count(), 1);
    assert!(book.current(&token, disabled.registration));
    let mut unpaired = book.clone();
    unpaired.apply(&unpaired.disable("", "phone", None, 3).unwrap());
    assert_eq!(unpaired.alert_routes().count(), 0);
    assert!(!unpaired.current(&token, disabled.registration));
    let mut rotated = book.clone();
    let replacement = "b".repeat(64);
    rotated.apply(
        &rotated
            .register(
                &Registration {
                    token: &replacement,
                    ..registration
                },
                3,
            )
            .unwrap(),
    );
    assert_eq!(rotated.alert_routes().count(), 1);
    assert_eq!(rotated.active().next().unwrap().token, replacement);
    let mut revoked = book.clone();
    revoked.apply(&[revoked.grant_route(&token, None).unwrap()]);
    assert!(revoked.active().next().unwrap().grant_only);
    revoked.apply(&[revoked.grant_revoked(&token, 4).unwrap()]);
    assert_eq!(revoked.alert_routes().count(), 0);
    assert_eq!(revoked.row(&token).unwrap().disabled_at, Some(4));
    book.apply(&book.register(&registration, 5).unwrap());
    let refreshed = book.active().next().unwrap();
    assert!(!refreshed.grant_only);
    assert!(!book.current(&token, disabled.registration));
}

#[test]
fn a_token_only_registration_supersedes_a_grant_only_route_across_environments() {
    let first = "a".repeat(64);
    let next = "b".repeat(64);
    let independent = "c".repeat(64);
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    let registration = Registration {
        owner: "phone",
        token: &first,
        environment: "sandbox",
        push_grant: &grant,
        ..Registration::default()
    };
    for disabled_at in [None, Some(2)] {
        let mut book = PushBook::new();
        book.apply(&book.register(&registration, 1).unwrap());
        book.apply(
            &book
                .register(
                    &Registration {
                        owner: "other",
                        token: &independent,
                        ..registration
                    },
                    1,
                )
                .unwrap(),
        );
        let changed = book.grant_route(&first, disabled_at).unwrap();
        let persisted: PushRow =
            serde_json::from_slice(&serde_json::to_vec(&changed).unwrap()).unwrap();
        assert!(persisted.grant_only);
        book.apply(&[persisted]);
        book.apply(
            &book
                .register(
                    &Registration {
                        token: &next,
                        environment: "production",
                        push_grant: "",
                        ..registration
                    },
                    3,
                )
                .unwrap(),
        );
        assert!(!book.current(&first, 0));
        assert!(book.row(&first).unwrap().push_grant.is_empty());
        assert_eq!(book.alert_routes().count(), 2);
        book.apply(&book.disable(&next, "", Some("phone"), 4).unwrap());
        assert_eq!(book.alert_routes().count(), 1);
        assert_eq!(book.alert_routes().next().unwrap().principal, "other");
    }
}
