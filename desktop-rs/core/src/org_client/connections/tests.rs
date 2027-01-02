use super::*;
use crate::org_client::{
    ORG_ACCESS_TOKEN_KEY, ORG_BASE_URL_KEY, ORG_DEVICE_ID_KEY, ORG_ID_KEY, ORG_NAME_KEY,
    ORG_REFRESH_TOKEN_KEY, ORG_ROLE_KEY, ORG_SCIM_TOKEN_KEY, ORG_USER_ID_KEY, OrgAuthSession,
    OrgRefreshResult, OrgUserProfile,
};
use serde_json::json;

const ALPHA: &str = "https://alpha.example.test";
const BETA: &str = "https://beta.example.test/team";

fn session(user: &str, role: &str) -> OrgAuthSession {
    OrgAuthSession {
        user: OrgUserProfile {
            id: user.into(),
            role: role.into(),
            ..Default::default()
        },
        device_id: format!("device-{user}"),
        access_token: format!("access-{user}"),
        refresh_token: format!("refresh-{user}"),
    }
}

/// Alice in org-alpha first, then Bob in org-beta, which is on screen.
fn both(settings: &mut Settings) -> OrgConnections {
    let mut orgs = OrgConnections::default();
    orgs.sign_in(ALPHA, "org-alpha", "Alpha", &session("alice", "org_owner"), settings);
    orgs.active.scim_token = "scim-alice".into();
    orgs.sign_in(BETA, "org-beta", "Beta", &session("bob", "member"), settings);
    orgs
}

fn alpha() -> OrgKey {
    OrgKey::new("org-alpha", ALPHA)
}

fn beta() -> OrgKey {
    OrgKey::new("org-beta", BETA)
}

fn keys(orgs: &OrgConnections) -> Vec<OrgKey> {
    orgs.all().map(OrgConnection::key).collect()
}

/// The settings an older version left: one organization, one key per field.
fn older(values: &[(&str, &str)]) -> Settings {
    let mut settings = Settings::in_memory();
    for (key, value) in values {
        settings.set(key, *value);
    }
    settings
}

#[test]
fn whose_account_it_is_is_known_without_a_session() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    let member = |settings: &Settings, org: &OrgKey| member_in(settings, org);
    assert_eq!(member(&settings, &alpha()), UserId::new("alice"));
    assert_eq!(member(&settings, &beta()), UserId::new("bob"));
    assert_eq!(member(&settings, &OrgKey::new("org-alpha", "https://elsewhere.example.test")), None, "another address is another organization");
    // Another person signs in to the one on screen, and then out of it.
    orgs.sign_in(BETA, "org-beta", "Beta", &session("carol", "member"), &mut settings);
    assert_eq!(member(&settings, &beta()), UserId::new("carol"));
    orgs.sign_out(&mut settings);
    assert_eq!(member(&settings, &beta()), None);
    assert_eq!(member(&settings, &alpha()), UserId::new("alice"));

    let single = older(&[(ORG_BASE_URL_KEY, ALPHA), (ORG_ID_KEY, "org-alpha"), (ORG_USER_ID_KEY, "alice")]);
    assert_eq!(member(&single, &alpha()), UserId::new("alice"), "an older version kept one without a list");
}

#[test]
fn a_single_saved_organization_becomes_the_first_connection() {
    let mut settings = older(&[
        (ORG_BASE_URL_KEY, ALPHA),
        (ORG_NAME_KEY, "Alpha"),
        (ORG_ID_KEY, "org-alpha"),
        (ORG_USER_ID_KEY, "alice"),
        (ORG_ROLE_KEY, "org_owner"),
        (ORG_DEVICE_ID_KEY, "device-alice"),
    ]);
    let mut orgs = OrgConnections::load(&settings);
    assert_eq!(keys(&orgs), [alpha()]);
    assert_eq!(orgs.active.user_id, "alice");
    assert_eq!(orgs.active.role, "org_owner");
    assert_eq!(orgs.active.device_id, "device-alice");
    assert_eq!(orgs.active.org_name, "Alpha");

    orgs.save(&mut settings);
    let list = settings.get(ORG_CONNECTIONS_KEY).and_then(Value::as_array).unwrap();
    assert_eq!(list.len(), 1);
    // The older version still finds its organization.
    assert_eq!(settings.string(ORG_BASE_URL_KEY, ""), ALPHA);
    assert_eq!(settings.string(ORG_USER_ID_KEY, ""), "alice");
    // Read again, it is the same connection and not one more.
    let again = OrgConnections::load(&settings);
    assert_eq!(again, orgs);
    assert_eq!(keys(&again), [alpha()]);
}

#[test]
fn an_organization_that_is_left_is_gone_and_the_next_one_shows() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    let gone = orgs.forget(&beta(), &mut settings).unwrap();
    assert_eq!((gone.key(), gone.refresh_token.as_str()), (beta(), "refresh-bob"), "with what ends its session");
    assert_eq!(keys(&orgs), [alpha()]);
    assert_eq!((orgs.active.key(), orgs.active.access_token.as_str()), (alpha(), "access-alice"));
    assert_eq!(keys(&OrgConnections::load(&settings)), [alpha()]);
    assert_eq!(settings.string(ORG_BASE_URL_KEY, ""), ALPHA);

    assert!(orgs.forget(&beta(), &mut settings).is_none(), "it is gone already");
    assert!(orgs.forget(&alpha(), &mut settings).is_some());
    assert_eq!(orgs.all().count(), 0);
    for key in [ORG_CONNECTIONS_KEY, ORG_BASE_URL_KEY, ORG_ID_KEY, ORG_USER_ID_KEY] {
        assert_eq!(settings.get(key), None, "{key}");
    }
}

/// The page on screen is about the one that stays.
#[test]
fn leaving_an_organization_that_is_not_on_screen_changes_nothing_on_it() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    let shown = orgs.active.clone();
    assert_eq!(orgs.forget(&alpha(), &mut settings).map(|gone| gone.scim_token).as_deref(), Some("scim-alice"));
    assert_eq!(orgs.active, shown);
    assert_eq!(keys(&orgs), [beta()]);
    assert_eq!(keys(&OrgConnections::load(&settings)), [beta()]);
}

/// Another account in the same organization is another matter, and so is the
/// same organization's name at another address.
#[test]
fn only_the_organization_that_is_meant_is_left() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    for other in [OrgKey::new("org-alpha", BETA), OrgKey::new("", ALPHA), OrgKey::new("org-gamma", ALPHA)] {
        assert!(orgs.forget(&other, &mut settings).is_none(), "{other}");
    }
    assert_eq!(keys(&orgs), [alpha(), beta()]);
}

#[test]
fn an_address_without_an_account_is_carried_over() {
    let mut settings = older(&[(ORG_BASE_URL_KEY, ALPHA)]);
    let mut orgs = OrgConnections::load(&settings);
    assert_eq!(keys(&orgs), [OrgKey::new("", ALPHA)]);
    assert!(!orgs.active.is_member());
    orgs.save(&mut settings);
    assert_eq!(OrgConnections::load(&settings), orgs);

    let nothing = OrgConnections::load(&Settings::in_memory());
    assert_eq!(nothing.all().count(), 0);
}

#[test]
fn plaintext_tokens_of_an_older_version_are_read_once_and_never_written() {
    let mut settings = older(&[
        (ORG_BASE_URL_KEY, ALPHA),
        (ORG_ID_KEY, "org-alpha"),
        (ORG_USER_ID_KEY, "alice"),
        (ORG_ACCESS_TOKEN_KEY, "access-alice"),
        (ORG_REFRESH_TOKEN_KEY, "refresh-alice"),
        (ORG_SCIM_TOKEN_KEY, "scim-alice"),
    ]);
    let mut orgs = OrgConnections::default();
    assert!(orgs.reload(&settings));
    assert_eq!(orgs.active.access_token, "access-alice");
    assert_eq!(orgs.active.refresh_token, "refresh-alice");
    assert_eq!(orgs.active.scim_token, "scim-alice");
    orgs.save(&mut settings);
    for key in [ORG_ACCESS_TOKEN_KEY, ORG_REFRESH_TOKEN_KEY, ORG_SCIM_TOKEN_KEY] {
        assert_eq!(settings.get(key), None, "{key}");
    }
    assert!(!OrgConnections::load(&settings).active.has_secrets());
    assert!(!orgs.reload(&settings));
    assert_eq!(orgs.active.access_token, "access-alice");
}

#[test]
fn one_address_has_one_form_and_a_path_is_part_of_it() {
    for same in [
        "https://alpha.example.test",
        " https://alpha.example.test/ ",
        "HTTPS://Alpha.Example.TEST:443//",
        "https://alpha.example.test/?page=1#top",
        "https://someone@alpha.example.test",
    ] {
        assert_eq!(canonical_origin(same), ALPHA, "{same}");
    }
    let others = [
        "http://alpha.example.test",
        "https://alpha.example.test:8443",
        "https://alpha.example.test/team",
        "https://alpha.example.test.other.test",
    ];
    for other in others {
        assert_ne!(canonical_origin(other), ALPHA, "{other}");
    }
    assert_eq!(canonical_origin(""), "");
    assert_eq!(canonical_origin("not an address"), "not an address");
}

#[test]
fn an_id_claimed_at_another_address_is_another_organization() {
    let mut settings = Settings::in_memory();
    let mut orgs = OrgConnections::default();
    orgs.sign_in(ALPHA, "org-alpha", "Alpha", &session("alice", "org_owner"), &mut settings);
    let claimed = "https://claims.example.test";
    orgs.sign_in(claimed, "org-alpha", "Alpha", &session("mallory", "member"), &mut settings);
    assert_eq!(orgs.all().count(), 2);
    assert_eq!(orgs.get(&alpha()).unwrap().access_token, "access-alice");
    assert_eq!(orgs.get(&OrgKey::new("org-alpha", claimed)).unwrap().access_token, "access-mallory");
    // Nor do they share a place in the credential store.
    let names = |key: OrgKey| ["accessToken", "refreshToken", "scimToken"].map(|name| key.credential(name));
    let (first, second) = (names(alpha()), names(OrgKey::new("org-alpha", claimed)));
    assert!(first.iter().all(|name| !second.contains(name)));
    assert_eq!(first[0], "org.org-alpha.accessToken@https://alpha.example.test");
}

#[test]
fn a_credential_name_cannot_be_forged_by_an_odd_id() {
    let odd = OrgKey::new("x.accessToken@https://alpha.example.test\n;$(id)", "https://odd.example.test");
    let name = odd.credential("accessToken");
    assert!(name.ends_with("@https://odd.example.test"));
    assert_eq!(name.matches('@').count(), 1);
    assert!(name.bytes().all(|b| b.is_ascii_graphic() && !b"$;()'\"`".contains(&b)), "{name}");
}

#[test]
fn a_control_names_an_organization_in_one_way() {
    assert_eq!(alpha().to_string(), "org-alpha@https://alpha.example.test");
    assert_ne!(alpha().to_string(), OrgKey::new("org-alpha", BETA).to_string());
    assert_eq!(OrgKey::new("a@b c", BETA).to_string(), "a%40b%20c@https://beta.example.test/team");
}

#[test]
fn switching_leaves_the_order_as_it_was_joined() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    orgs.sign_in("https://gamma.example.test", "org-gamma", "Gamma", &session("alice", "member"), &mut settings);
    let joined = keys(&orgs);
    assert_eq!(joined, [alpha(), beta(), OrgKey::new("org-gamma", "https://gamma.example.test")]);
    for key in [&joined[1], &joined[0], &joined[2], &joined[1]] {
        assert!(orgs.switch_to(key, &mut settings));
        assert_eq!(orgs.active.key(), *key);
        assert_eq!(keys(&orgs), joined);
        assert_eq!(keys(&OrgConnections::load(&settings)), joined);
    }
}

#[test]
fn two_organizations_keep_their_own_account_and_session() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    assert_eq!(orgs.active.key(), beta());
    assert_eq!(orgs.active.access_token, "access-bob");
    assert_eq!(orgs.active.role, "member");
    assert!(orgs.active.scim_token.is_empty(), "a directory token stays in its own organization");

    assert!(orgs.switch_to(&alpha(), &mut settings));
    assert_eq!(orgs.active.access_token, "access-alice");
    assert_eq!(orgs.active.refresh_token, "refresh-alice");
    assert_eq!(orgs.active.scim_token, "scim-alice");
    assert_eq!(orgs.active.user_id, "alice");
    assert_eq!(orgs.active.device_id, "device-alice");
    assert_eq!(orgs.active.role, "org_owner");
    assert_eq!(orgs.get(&beta()).unwrap().access_token, "access-bob");
    assert_eq!(orgs.all().count(), 2, "no token has a second copy");

    // What is stored names both, the chosen one, and no secret of either.
    let stored = OrgConnections::load(&settings);
    assert_eq!(stored.active.key(), alpha());
    assert_eq!(stored.get(&beta()).unwrap().user_id, "bob");
    let text = serde_json::to_string(settings.values()).unwrap();
    for secret in ["access-", "refresh-", "scim-"] {
        assert!(!text.contains(secret), "{secret} was written");
    }
    assert!(!orgs.switch_to(&OrgKey::new("org-gamma", ALPHA), &mut settings));
    assert!(!orgs.switch_to(&alpha(), &mut settings), "it is open already");
}

#[test]
fn signing_out_ends_one_session_and_leaves_the_other() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    let left = orgs.sign_out(&mut settings);
    assert_eq!((left.key(), left.device_id.as_str()), (beta(), "device-bob"));
    // The page still says where the member can sign in again.
    assert_eq!(orgs.active.base_url, BETA);
    assert_eq!(orgs.active.org_name, "Beta");
    assert!(!orgs.active.is_member() && !orgs.active.has_secrets());
    assert_eq!(settings.get(ORG_USER_ID_KEY), None);
    assert_eq!(settings.get(ORG_DEVICE_ID_KEY), None);
    assert_eq!(orgs.get(&alpha()).unwrap().access_token, "access-alice");

    // Going on to the other one leaves nothing of the first.
    assert!(orgs.switch_to(&alpha(), &mut settings));
    assert_eq!(keys(&orgs), [alpha()]);
    assert_eq!(keys(&OrgConnections::load(&settings)), [alpha()]);
}

#[test]
fn another_address_never_ends_or_borrows_a_session() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    assert!(orgs.go_to("https://gamma.example.test/", &mut settings));
    assert!(!orgs.active.has_secrets() && !orgs.active.is_member());
    assert!(orgs.active.org_id.is_empty() && orgs.active.org_name.is_empty());
    assert_eq!(orgs.get(&alpha()).unwrap().access_token, "access-alice");
    assert_eq!(orgs.get(&beta()).unwrap().access_token, "access-bob");

    // An address that was only looked at is not kept beside the next one.
    assert!(orgs.go_to("https://delta.example.test", &mut settings));
    assert_eq!(orgs.all().count(), 3);
    // A known address opens the membership there, however it is written.
    assert!(orgs.go_to("HTTPS://ALPHA.example.test:443/", &mut settings));
    assert_eq!(orgs.active.access_token, "access-alice");
    assert_eq!(orgs.all().count(), 2);
    assert!(!orgs.go_to(ALPHA, &mut settings));
    assert!(!orgs.go_to("  ", &mut settings));
}

#[test]
fn the_same_organization_joined_again_replaces_the_old_account() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    orgs.sign_in(ALPHA, "org-alpha", "Alpha", &session("carol", "member"), &mut settings);
    assert_eq!(orgs.all().count(), 2);
    assert_eq!(orgs.active.user_id, "carol");
    assert_eq!(orgs.active.access_token, "access-carol");
    assert!(orgs.active.scim_token.is_empty(), "the old account's directory token is gone");
    // The same member, whose access ran out.
    orgs.active.scim_token = "scim-carol".into();
    orgs.sign_in(ALPHA, "org-alpha", "Alpha", &session("carol", "org_owner"), &mut settings);
    assert_eq!(orgs.active.scim_token, "scim-carol");
}

#[test]
fn a_server_names_its_organization_once() {
    let mut settings = Settings::in_memory();
    let mut orgs = OrgConnections::default();
    orgs.sign_in(ALPHA, "", "", &session("alice", "org_owner"), &mut settings);
    assert_eq!(orgs.active.key(), OrgKey::new("", ALPHA));
    assert!(orgs.identify("org-alpha", "Alpha", &mut settings));
    assert_eq!(keys(&OrgConnections::load(&settings)), [alpha()]);
    assert!(orgs.identify("org-alpha", "Alpha renamed", &mut settings));
    assert_eq!(orgs.active.org_name, "Alpha renamed");
    assert_eq!(orgs.active.access_token, "access-alice");
    // The address now belongs to somebody else: the session is not theirs.
    assert!(!orgs.identify("org-other", "Other", &mut settings));
    assert_eq!(orgs.active.key(), alpha());
    assert_eq!(orgs.active.org_name, "Alpha renamed");
}

#[test]
fn renewed_access_belongs_to_the_session_it_was_asked_for() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    let renewed = |user: &str| OrgRefreshResult {
        access_token: format!("access-{user}-2"),
        refresh_token: format!("refresh-{user}-2"),
    };
    // One that is not on screen is renewed all the same, and only that one.
    assert!(orgs.renew(&alpha(), "refresh-alice", renewed("alice")));
    let other = orgs.get(&alpha()).unwrap();
    assert_eq!((other.access_token.as_str(), other.refresh_token.as_str()), ("access-alice-2", "refresh-alice-2"));
    assert_eq!(other.scim_token, "scim-alice");
    assert_eq!(orgs.active.access_token, "access-bob");
    // Somebody signed in again, or out, while the answer was on its way.
    assert!(!orgs.renew(&alpha(), "refresh-alice", renewed("alice")));
    orgs.sign_out(&mut settings);
    assert!(!orgs.renew(&beta(), "refresh-bob", renewed("bob")));
    assert!(!orgs.active.has_secrets());
    // An empty answer is no session.
    assert!(!orgs.renew(&alpha(), "refresh-alice-2", OrgRefreshResult::default()));
    assert_eq!(orgs.get(&alpha()).unwrap().access_token, "access-alice-2");
}

/// An older version took any address. What it kept counts no more where
/// others can read it on the way, and the membership stays.
#[test]
fn nobody_is_signed_in_where_others_can_listen() {
    let at = |address: &str| OrgConnection { base_url: address.into(), user_id: "usr_alice".into(), access_token: "access-alice".into(), ..Default::default() };
    for open in ["http://alpha.example.test", "http://192.0.2.5:7690", "http://0.0.0.0:7690"] {
        let org = at(open);
        assert!(org.is_member() && !org.has_session() && org.has_secrets(), "{open}");
    }
    for closed in ["https://alpha.example.test", "http://127.0.0.1:7690", "http://localhost:7690", "http://[::1]:7690"] {
        assert!(at(closed).has_session(), "{closed}");
    }
    assert!(!OrgConnection { access_token: " ".into(), ..at("https://alpha.example.test") }.has_session());
}

#[test]
fn a_session_that_ran_out_leaves_the_membership() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    assert!(!orgs.expire(&alpha(), "refresh-older"), "that was another session");
    assert!(orgs.expire(&alpha(), "refresh-alice"));
    let left = orgs.get(&alpha()).unwrap().clone();
    assert!(left.is_member() && !left.has_session() && left.refresh_token.is_empty());
    assert_eq!(left.scim_token, "scim-alice", "a directory token is another secret");
    assert_eq!(orgs.active.access_token, "access-bob");
    assert_eq!(keys(&OrgConnections::load(&settings)), [alpha(), beta()]);
    // Another window may have signed in again since.
    let mut found = left;
    found.access_token = "access-alice-2".into();
    found.refresh_token = "refresh-alice-2".into();
    assert!(orgs.restore(&found));
    assert_eq!(orgs.get(&alpha()).unwrap().access_token, "access-alice-2");
}

#[test]
fn a_session_whose_member_was_never_stored_is_found_again() {
    let settings = older(&[(ORG_BASE_URL_KEY, ALPHA)]);
    let mut orgs = OrgConnections::load(&settings);
    let mut found = orgs.active.clone();
    assert!(!orgs.restore(&found), "nobody was signed in");
    found.access_token = "access-alice".into();
    assert!(orgs.restore(&found));
    assert!(!orgs.reload(&settings), "nothing was in plain text");
    assert_eq!(orgs.active.access_token, "access-alice");
}

#[test]
fn a_looked_up_address_can_change_hands() {
    let mut settings = Settings::in_memory();
    let mut orgs = OrgConnections::default();
    orgs.go_to(ALPHA, &mut settings);
    assert!(orgs.identify("org-alpha", "Alpha", &mut settings));
    // Nobody is signed in there, so there is no session to protect.
    assert!(orgs.identify("org-other", "Other", &mut settings));
    assert_eq!(orgs.active.org_id, "org-other");
}

#[test]
fn an_older_version_that_signed_in_elsewhere_adds_that_organization() {
    let mut settings = Settings::in_memory();
    both(&mut settings);
    for (key, value) in [
        (ORG_BASE_URL_KEY, "https://gamma.example.test"),
        (ORG_ID_KEY, "org-gamma"),
        (ORG_NAME_KEY, "Gamma"),
        (ORG_USER_ID_KEY, "alice"),
        (ORG_ROLE_KEY, "member"),
    ] {
        settings.set(key, value);
    }
    let orgs = OrgConnections::load(&settings);
    assert_eq!(orgs.active.key(), OrgKey::new("org-gamma", "https://gamma.example.test"));
    assert_eq!(orgs.all().count(), 3);
}

#[test]
fn reading_the_list_again_keeps_the_sessions_of_the_same_accounts() {
    let mut settings = Settings::in_memory();
    let mut orgs = both(&mut settings);
    // Another window went back to org-alpha and changed the account in org-beta.
    let mut elsewhere = OrgConnections::load(&settings);
    elsewhere.sign_in(BETA, "org-beta", "Beta", &session("carol", "member"), &mut settings);
    elsewhere.switch_to(&alpha(), &mut settings);
    orgs.reload(&settings);
    assert_eq!(orgs.active.key(), alpha());
    assert_eq!(orgs.active.access_token, "access-alice");
    let other = orgs.get(&beta()).unwrap();
    assert_eq!(other.user_id, "carol");
    assert!(!other.has_secrets(), "one account never gets the session of another");
}

#[test]
fn a_connection_another_window_added_is_not_overwritten() {
    let folder = std::env::temp_dir().join(format!("clarp-organizations-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&folder).unwrap();
    let path = folder.join("settings.json");
    let mut first = Settings::at(path.clone());
    let mut orgs = OrgConnections::default();
    orgs.sign_in(ALPHA, "org-alpha", "Alpha", &session("alice", "org_owner"), &mut first);

    let mut second = Settings::at(path.clone());
    let mut others = OrgConnections::load(&second);
    others.sign_in(BETA, "org-beta", "Beta", &session("bob", "member"), &mut second);

    orgs.identify("org-alpha", "Alpha renamed", &mut first);
    let stored = OrgConnections::load(&Settings::at(path.clone()));
    assert_eq!(stored.all().count(), 2);
    assert_eq!(stored.get(&alpha()).unwrap().org_name, "Alpha renamed");
    assert_eq!(stored.get(&beta()).unwrap().user_id, "bob");
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    assert!(!text.contains("access-") && !text.contains("refresh-"));
}

#[test]
fn every_organization_has_its_own_colour_for_as_long_as_it_is_connected() {
    let mut settings = Settings::in_memory();
    let mut orgs = OrgConnections::default();
    let at = |n: usize| (format!("https://org-{n}.example.test"), format!("org-{n}"));
    for n in 0..ORG_COLORS {
        let (address, id) = at(n);
        orgs.sign_in(&address, &id, &id, &session("alice", "member"), &mut settings);
    }
    let colors = |orgs: &OrgConnections| {
        orgs.all().map(|c| (c.key(), c.color.unwrap())).collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = colors(&orgs);
    let distinct: std::collections::BTreeSet<_> = before.values().collect();
    assert_eq!(distinct.len(), ORG_COLORS);
    assert!(before.values().all(|color| *color < ORG_COLORS));
    assert_eq!(colors(&OrgConnections::load(&settings)), before);

    orgs.sign_out(&mut settings);
    let (address, id) = at(0);
    orgs.switch_to(&OrgKey::new(&id, &address), &mut settings);
    let after = colors(&orgs);
    assert_eq!(after.len(), ORG_COLORS - 1);
    assert!(after.iter().all(|(key, color)| before[key] == *color));
    // More organizations than colours: one is used twice, none is left out.
    for n in ORG_COLORS..ORG_COLORS + 2 {
        let (address, id) = at(n);
        orgs.sign_in(&address, &id, &id, &session("alice", "member"), &mut settings);
        assert!(orgs.active.color.unwrap() < ORG_COLORS);
    }
}

#[test]
fn an_unreadable_entry_is_passed_over() {
    let mut settings = Settings::in_memory();
    both(&mut settings);
    let mut list = settings.get(ORG_CONNECTIONS_KEY).cloned().unwrap();
    let rows = list.as_array_mut().unwrap();
    rows.extend([json!(null), json!("org"), json!({"org_id": "org-gamma"}), json!({"base_url": 4})]);
    rows[0]["color"] = json!(900);
    settings.set(ORG_CONNECTIONS_KEY, list);
    let orgs = OrgConnections::load(&settings);
    assert_eq!(orgs.all().count(), 2);
    assert!(orgs.all().all(|c| c.color.unwrap() < ORG_COLORS));

    settings.set(ORG_CONNECTIONS_KEY, "damaged");
    assert_eq!(keys(&OrgConnections::load(&settings)), [beta()], "the one on screen is known without the list");
}

#[test]
fn a_bound_computer_finds_its_member_in_any_organization() {
    let mut settings = Settings::in_memory();
    both(&mut settings);
    let orgs = OrgConnections::load(&settings);
    assert_eq!(orgs.member_at(ALPHA, "alice", "").unwrap().key(), alpha());
    assert_eq!(orgs.member_at("https://ALPHA.example.test/", "alice", "org-alpha").unwrap().key(), alpha());
    assert!(orgs.member_at(ALPHA, "bob", "").is_none(), "another account at the same address");
    assert!(orgs.member_at(BETA, "alice", "").is_none(), "the same name in another organization");
    assert!(orgs.member_at(ALPHA, "alice", "org-other").is_none());
    assert!(orgs.member_at(ALPHA, "", "").is_none());
}
