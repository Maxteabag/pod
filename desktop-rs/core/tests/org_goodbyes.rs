//! What is kept of a sign-in that ended here until its organization has heard
//! it, and what counts as its answer.

use clarp_core::org_client::{Goodbye, OrgConnection, OrgFailure, OrgRefreshResult, Turn};
use clarp_core::settings::Settings;

/// The first moment of 2026.
const THEN: i64 = 1_767_225_600_000;
const DAY: i64 = 24 * 60 * 60 * 1000;

fn left() -> OrgConnection {
    OrgConnection {
        base_url: "https://alpha.example.test/".into(),
        org_id: "org-alpha".into(),
        user_id: "usr_alice".into(),
        device_id: "dev_alice_desktop".into(),
        access_token: "pod_at_example".into(),
        refresh_token: "pod_rt_example".into(),
        ..OrgConnection::default()
    }
}

fn goodbye(left: &OrgConnection, now_ms: i64) -> Goodbye {
    Goodbye::to(left, now_ms).unwrap().0
}

/// Another window may have saved since this one read the settings.
#[test]
fn it_waits_in_the_settings_until_it_is_heard() {
    let folder = std::env::temp_dir().join(format!("clarp-goodbyes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let file = folder.join("settings.json");
    let (mut here, mut there) = (Settings::at(&file), Settings::at(&file));
    let first = goodbye(&left(), THEN);
    let second = goodbye(&OrgConnection { device_id: "dev_alice_old".into(), ..left() }, THEN + DAY);
    first.remember(&mut here);
    second.remember(&mut there);
    first.remember(&mut there);
    assert_eq!(Goodbye::waiting(&Settings::at(&file)), [second.clone(), first.clone()], "each once");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(!text.contains("pod_at") && !text.contains("pod_rt"), "its tokens are secrets: {text}");

    first.forget(&mut here);
    assert_eq!(Goodbye::waiting(&here), std::slice::from_ref(&second), "the other window's stays");
    second.forget(&mut here);
    assert!(here.get("org/goodbyes").is_none(), "nothing is left behind");
    let _ = std::fs::remove_dir_all(&folder);
}

/// After the next start it is still told as an agent's, where one did it.
#[test]
fn who_ended_it_is_kept_with_it() {
    let mut settings = Settings::in_memory();
    let theirs = goodbye(&left(), THEN);
    theirs.remember(&mut settings);
    let line = settings.get("org/goodbyes").unwrap()[0].clone();
    assert!(line["by_agent"].is_null() && line["turn"].is_null(), "the person did it themselves: {line}");
    for turn in [Turn::Owner, Turn::Other, Turn::Person] {
        let agents = Goodbye { by: Some(("agent-alice".into(), turn)), ..theirs.clone() };
        agents.remember(&mut settings);
        assert_eq!(Goodbye::waiting(&settings), [agents]);
    }
}

#[test]
fn what_nobody_can_tell_is_passed_over() {
    let mut settings = Settings::in_memory();
    for odd in [serde_json::json!("no list"), serde_json::json!({}), serde_json::json!([{"device": 1}, {"device": "dev_a"}, 7])] {
        settings.set("org/goodbyes", odd.clone());
        assert!(Goodbye::waiting(&settings).is_empty(), "{odd}");
    }
}

/// What it takes to say goodbye is a secret, and others would read it there.
#[test]
fn an_address_that_keeps_no_secret_is_told_nothing() {
    let at = |address: &str| Goodbye::to(&OrgConnection { base_url: address.into(), ..left() }, THEN).is_some();
    assert!(at("https://alpha.example.test") && at("http://127.0.0.1:7690"));
    assert!(!at("http://alpha.example.test") && !at("http://192.0.2.5:7690"));
}

/// By then the organization has forgotten the sign-in by itself.
#[test]
fn it_is_over_after_a_month() {
    let said = goodbye(&left(), THEN);
    assert!(!said.is_over(THEN + 29 * DAY) && said.is_over(THEN + 30 * DAY));
}

#[test]
fn its_tokens_are_kept_apart_from_every_other_secret() {
    let (said, tokens) = Goodbye::to(&left(), THEN).unwrap();
    assert_eq!(said.credential(), "org.org-alpha.goodbye.dev_alice_desktop@https://alpha.example.test");
    assert_eq!(Goodbye::unseal(&Goodbye::seal(&tokens)), Some(tokens));
    for nothing in ["", "{}", "no object", r#"{"access_token": ""}"#] {
        assert_eq!(Goodbye::unseal(nothing), None, "{nothing}");
    }
}

#[test]
fn who_was_not_signed_in_has_nothing_to_tell() {
    let nowhere = OrgConnection { device_id: String::new(), ..left() };
    let ended = OrgConnection { access_token: String::new(), refresh_token: String::new(), ..left() };
    assert_eq!([nowhere, ended].map(|left| Goodbye::to(&left, THEN)), [None, None]);
    let renewable = OrgConnection { access_token: String::new(), ..left() };
    let wanted = OrgRefreshResult { access_token: String::new(), refresh_token: "pod_rt_example".into() };
    assert_eq!(Goodbye::to(&renewable, THEN).map(|(_, tokens)| tokens), Some(wanted), "it can still get access");
}

/// A machine on the way may answer for an organization that is away.
#[test]
fn only_a_word_of_the_organization_is_its_answer() {
    let decided = |status, body| OrgFailure::read(status, body).is_decided();
    assert!(decided(404, r#"{"error": "device_not_found", "message": "device not found"}"#));
    assert!(decided(401, r#"{"error": "user_inactive"}"#) && decided(401, r#"{"error": "unauthorized"}"#));
    assert!(!decided(404, "<html>no such page</html>") && !decided(403, ""), "nobody there said that");
    assert!(!decided(503, r#"{"error": "unavailable"}"#) && !decided(429, r#"{"error": "slow_down"}"#), "it will take it later");
    assert!(!OrgFailure::Unreachable.is_decided());
}

/// What was saved goes with the sign-in, so nobody else can say that it is
/// over: it may still be good.
#[test]
fn only_the_organization_says_that_a_sign_in_is_over() {
    for code in ["refresh_token_revoked", "refresh_token_reused", "invalid_refresh_token"] {
        let body = format!(r#"{{"error": "{code}", "message": "sign in again"}}"#);
        assert!(OrgFailure::ends_sign_in(401, &body), "{code}");
        assert!(!OrgFailure::ends_sign_in(503, &body), "{code}");
    }
    // Access alone lasts an hour, and somebody who was taken out is another matter.
    for body in ["", "<html>Sign in to this network</html>", "{}", r#"{"error": "unauthorized"}"#, r#"{"error": "token_revoked_or_expired"}"#, r#"{"error": "user_inactive"}"#] {
        assert!(!OrgFailure::ends_sign_in(401, body), "{body}");
    }
}
