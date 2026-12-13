use super::*;

#[test]
fn what_the_push_service_did_is_read_off_the_relays_answer() {
    let answer = |status: u64, reason: &str| json!({ "results": [{ "status": status, "reason": reason, "apnsId": "x" }] });
    assert_eq!(delivered(&answer(200, "")), Outcome::Sent);
    assert_eq!(
        delivered(&answer(410, "Unregistered")),
        Outcome::Dead("Unregistered".to_string())
    );
    assert_eq!(
        delivered(&answer(400, "BadDeviceToken")),
        Outcome::Dead("BadDeviceToken".to_string())
    );
    assert_eq!(
        delivered(&answer(410, "")),
        Outcome::Dead("410".to_string())
    );
    assert_eq!(
        delivered(&answer(429, "TooManyRequests")),
        Outcome::Refused {
            status: 429,
            reason: "TooManyRequests".to_string()
        }
    );
    assert!(matches!(
        delivered(&answer(502, "RelayDeliveryFailed")),
        Outcome::Down(_)
    ));
    // The relay took the request and said nothing of the push: nothing is known.
    assert_eq!(
        delivered(&json!({ "results": [] })),
        Outcome::Refused {
            status: 0,
            reason: String::new()
        }
    );
    assert!(matches!(
        delivered(&json!("not what a relay says")),
        Outcome::Refused { status: 502, .. }
    ));
}

fn attempt(status: u16, answer: Value) -> Attempt {
    Response {
        status,
        answer,
        wait: Duration::from_secs(8),
    }
    .sent(Some("phone"))
}

#[test]
fn only_the_registered_recipient_can_be_retired() {
    let mut dead = json!({"results":[{"status":410,"reason":"Unregistered"}]});
    assert!(attempt(200, dead.clone()).uncertain);
    let grant = Response {
        status: 200,
        answer: dead.clone(),
        wait: Duration::ZERO,
    }
    .sent(None);
    assert!(matches!(grant.outcome, Outcome::Dead(_)));
    dead["results"][0]["deviceToken"] = json!("phone");
    assert!(matches!(attempt(200, dead).outcome, Outcome::Dead(_)));
}

#[test]
fn a_cleared_grant_checks_for_renewal_before_retiring_the_route() {
    let reply = |status, answer| Response {
        status,
        answer,
        wait: Duration::from_secs(7),
    };
    let dead = || {
        reply(
            200,
            json!({"results":[{
                "status":410, "reason":"Unregistered", "grantBindingCleared":true
            }]}),
        )
    };
    for check in [reply(200, json!({"bound":false})), reply(401, Value::Null)] {
        let attempt = dead().grant_result(|| Ok(check));
        assert!(matches!(attempt.outcome, Outcome::Dead(_)));
        assert_eq!(
            attempt.retry_after,
            attempt.grant_binding.map(|_| Duration::from_secs(7))
        );
    }
    for (check, seconds) in [
        (Ok(reply(200, json!({"bound":true}))), 7),
        (Ok(reply(503, Value::Null)), 7),
        (Ok(reply(200, json!({"bound":"false"}))), 7),
        (Err(Attempt::unknown()), 7),
    ] {
        let attempt = dead().grant_result(|| check);
        assert!(matches!(attempt.outcome, Outcome::Refused { .. }));
        assert_eq!(attempt.retry_after, Some(Duration::from_secs(seconds)));
    }
    assert_eq!(
        dead()
            .grant_result(|| Ok(reply(200, json!({"bound":false}))))
            .grant_binding,
        Some(false)
    );
    assert_eq!(
        dead()
            .grant_result(|| Ok(reply(200, json!({"bound":true}))))
            .grant_binding,
        Some(true)
    );
    for answer in [
        json!({"results":[{"status":410}]}),
        json!({"results":[{"status":200,"grantBindingCleared":true}]}),
        json!({"results":[{"status":0,"reason":"Unregistered","grantBindingCleared":true}]}),
        json!({"results":[{"status":410,"grantBindingCleared":true},{"status":200}]}),
    ] {
        let result = reply(200, answer).grant_result(|| unreachable!());
        assert!(result.retry_after.is_none());
    }
}

#[test]
fn an_install_change_during_grant_authorization_cannot_use_a_stale_direct_address() {
    use clarp_kernel::alert_routes::{Path, Routes};
    let mut wait = None;
    let result = Routes::new("auto", true, true, true).send(true, |route| {
        assert_eq!(route, Path::Grant);
        Response {
            status: 503,
            wait: Duration::from_secs(3),
            answer: json!({"error":{"code":"push_authorization_unavailable"}}),
        }
        .grant_result(|| unreachable!())
        .alert(&mut wait)
    });
    assert!(matches!(
        result.outcome,
        Outcome::Refused { status: 503, .. }
    ));
    assert!(!result.grant_revoked);
    assert_eq!(wait, Some(Duration::from_secs(3)));
}

#[test]
fn a_claim_race_still_blocks_direct_delivery_on_a_later_connection_refusal() {
    use clarp_kernel::alert_routes::{Path, Routes};
    for (field, bound) in [
        ("grantBindingChanged", true),
        ("grantBindingCleared", false),
    ] {
        let mut answer = json!({"results":[{"status":503,"reason":"RelayNotSent"}]});
        answer["results"][0][field] = json!(true);
        let probe = Response {
            status: 200,
            wait: Duration::ZERO,
            answer,
        }
        .grant_result(|| unreachable!());
        assert_eq!(probe.grant_binding, Some(bound));
        assert_eq!(probe.retry_after, Some(Duration::ZERO));
        let mut paths = Vec::new();
        let result = Routes::new("auto", true, true, true)
            .grant_only()
            .send(true, |path| {
                paths.push(path);
                Outcome::Down("connection refused before send".into())
            });
        assert_eq!(paths, [Path::Grant]);
        assert!(matches!(result.outcome, Outcome::Down(_)));
    }
}

#[test]
fn retry_requires_a_rejection_for_the_one_expected_device() {
    let refused = |status, reason| json!({"results":[{"status":status,"reason":reason}]});
    for result in [
        attempt(502, Value::Null),
        attempt(500, json!({"error":{"code":"internal_error"}})),
        attempt(200, refused(502, "RelayDeliveryFailed")),
        attempt(200, json!({"results":[]})),
        attempt(200, json!({"results":[{"status":200},{"status":410}]})),
        attempt(
            200,
            json!({"results":[{"status":410,"deviceToken":"other"}]}),
        ),
        attempt(200, json!({"results":[{"status":"200"}]})),
    ] {
        let mut wait = None;
        assert!(result.uncertain);
        assert!(matches!(
            result.alert(&mut wait),
            Outcome::Refused { status: 0, .. }
        ));
        assert!(wait.is_none());
    }
    for result in [
        attempt(429, json!({"error":{"code":"push_rate_limited"}})),
        attempt(503, json!({"error":{"code":"push_unconfigured"}})),
        attempt(200, refused(503, "RelayNotSent")),
        attempt(200, refused(429, "TooManyRequests")),
    ] {
        assert!(!result.uncertain);
        assert_eq!(result.retry_after, Some(Duration::from_secs(8)));
    }
    assert_eq!(
        attempt(200, refused(503, "ServiceUnavailable")).retry_after,
        Some(Duration::from_secs(900))
    );
    for reason in [
        "PayloadTooLarge",
        "Unregistered",
        "Forbidden",
        "BadDeviceToken",
    ] {
        assert!(attempt(200, refused(400, reason)).retry_after.is_none());
    }
}

#[test]
fn each_push_honors_its_own_provider_wait_without_repeating_an_ambiguous_send() {
    let receipt = |status: u16, reason: &str, seconds: u64| {
        attempt(
            200,
            json!({"results":[{"status":status,"reason":reason,"retryAfter":seconds}]}),
        )
        .retry_after
    };
    assert_eq!(
        receipt(429, "TooManyRequests", 62),
        Some(Duration::from_secs(62))
    );
    assert_eq!(
        receipt(503, "ServiceUnavailable", 1000),
        Some(Duration::from_secs(1000))
    );
    assert_eq!(receipt(502, "RelayDeliveryFailed", 120), None);
    assert_eq!(receipt(200, "", 12), None);
    let now = std::time::SystemTime::UNIX_EPOCH;
    assert_eq!(
        header_delay("Thu, 01 Jan 1970 00:01:05 GMT", now),
        Duration::from_secs(65)
    );
    assert_eq!(
        header_delay(
            "Thu, 01 Jan 1970 00:00:00 GMT",
            now + Duration::from_secs(10)
        ),
        Duration::ZERO
    );
}

#[test]
fn what_a_relay_says_of_waiting_is_never_made_shorter() {
    let said = |header: &str, answer: Value| limited(header, &answer);
    let wait = |retry_after: f64, whole_day: bool| Limited {
        retry_after,
        whole_day,
    };
    assert_eq!(said("", json!({})), wait(0.0, false));
    assert_eq!(said("30", json!({})), wait(30.0, false));
    assert_eq!(said(" 30 ", json!({ "retryAfter": 45 })), wait(45.0, false));
    assert_eq!(said("90", json!({ "retryAfter": 45.5 })), wait(90.0, false));
    // More than an hour in the header: the day's window is spent.
    assert_eq!(said("3600", json!({})), wait(3600.0, false));
    assert_eq!(said("3601", json!({})), wait(3601.0, true));
    assert_eq!(
        said("7", json!({ "retryAfter": 86400 })),
        wait(86400.0, false)
    );
    // What is no whole number of seconds, or no wait at all, is none.
    for header in ["soon", "1.5", "-3", "+3", "1e3"] {
        assert_eq!(
            said(header, json!({ "retryAfter": -1 })),
            wait(0.0, false),
            "{header}"
        );
    }
    assert_eq!(said("5", json!("no object")), wait(5.0, false));
}
