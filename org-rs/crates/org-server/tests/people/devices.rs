use super::*;

/// What the member is told of this device of theirs.
pub async fn device(org: &Org, who: &Person, id: &str) -> Value {
    let devices = org.get(DEVICES, who).await;
    let mut devices = devices["devices"].as_array().unwrap().iter();
    let found = devices.find(|device| device["device_id"] == id);
    found.cloned().unwrap_or(Value::Null)
}

/// Signs this device on again, as this kind, and says what it is from then on.
async fn as_kind(org: &Org, who: &mut Person, kind: &str) -> String {
    let fresh = org.renew(who, kind).await.is(200);
    who.token = text(&fresh["access_token"]);
    who.refresh = text(&fresh["refresh_token"]);
    let told = text(&fresh["device_kind"]);
    let listed = device(org, who, &who.device).await;
    assert_eq!(listed["kind"], told);
    told
}

/// From when on this device reads direct messages.
pub fn opens_from(org: &Org, device: &Person) -> Value {
    let sql = format!(
        "SELECT private_from_ms FROM devices WHERE id = '{}'",
        device.device
    );
    org.look(&sql)
}

#[tokio::test]
async fn a_device_says_what_it_is() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let code = org.code(&carol, "alice", json!({})).await;
    let wrong = org.redeem(&code, "alice phone", "browser").await;
    wrong.refused(400, "invalid_device_kind");
    // The code is still good. An app from before this says nothing.
    let joined = org.redeem(&code, "alice phone", "").await.is(200);
    assert_eq!(joined["device_kind"], "unknown");
    let mut alice = signed_in(&joined);
    assert_eq!(as_kind(&org, &mut alice, "").await, "unknown");
    let wrong = org.renew(&alice, "browser").await;
    wrong.refused(400, "invalid_device_kind");
    assert_eq!(as_kind(&org, &mut alice, "app").await, "app");
    assert_eq!(as_kind(&org, &mut alice, "").await, "app");
    assert_eq!(as_kind(&org, &mut alice, "host").await, "host");
    // A Host that got hold of a person's session does not turn into that person.
    assert_eq!(as_kind(&org, &mut alice, "app").await, "host");
    let listed = device(&org, &alice, &alice.device).await;
    assert_eq!(listed["approved"], false);
    assert_eq!(listed["private_from_ms"], Value::Null);
}

#[tokio::test]
async fn a_device_that_an_administrator_let_in_waits_for_the_member() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let code = org.code(&carol, "alice", json!({})).await;
    let joined = org.redeem(&code, "alice desktop", "app").await.is(200);
    assert_eq!(joined["private_from_ms"], Value::Null);
    let new = signed_in(&joined);
    assert_eq!(new.id, alice.id);

    let phone = device(&org, &alice, &alice.device).await;
    assert_eq!(phone["current"], true);
    assert_eq!(phone["approved"], true);
    let waiting = device(&org, &alice, &new.device).await;
    assert_eq!(waiting["name"], "alice desktop");
    assert_eq!(waiting["current"], false);
    assert_eq!(waiting["approved"], false);

    // It does everything else, but not this for itself.
    org.rename(&new, json!({"bio":"from the desktop"})).await;
    let own = org.approve(&new, &new).await;
    own.refused(403, "device_not_approved");
    let fresh = org.post(FRESH, &new, json!({})).await;
    fresh.refused(409, "approved_device_exists");

    // Nor does anybody else do it.
    let gone = Person {
        device: "dev_unknown".into(),
        ..new.clone()
    };
    for (who, device) in [(&carol, &new), (&alice, &gone)] {
        let reply = org.approve(who, device).await;
        reply.refused(404, "device_not_found");
    }
    let host = org.host(&alice).await;
    let session = org.again(&carol, "alice", "alice host", "host").await;
    let old = org.again(&carol, "alice", "alice tablet", "").await;
    for (who, code) in [
        (&host, "person_required"),
        (&session, "person_required"),
        (&old, "app_update_required"),
    ] {
        org.approve(who, &new).await.refused(403, code);
    }

    let approved = org.approve(&alice, &new).await.is(200);
    assert_eq!(approved["device"]["approved"], true);
    assert_eq!(approved["device"]["private_from_ms"], 0);
    assert_eq!(device(&org, &new, &new.device).await["approved"], true);
    // From here on it is one of her devices, and can speak for the next one.
    let third = org.again(&carol, "alice", "alice watch", "app").await;
    org.approve(&new, &third).await.is(200);
    // A Host stays outside, whoever would let it in.
    let refused = org.approve(&alice, &session).await;
    refused.refused(409, "device_is_host");
}

#[tokio::test]
async fn without_another_device_a_member_starts_fresh() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let new = org.again(&carol, "alice", "alice desktop", "app").await;
    let before = org_core::now_ms();
    let revoke = format!("/v1/devices/{}", alice.device);
    org.ask("DELETE", &revoke, &new).send("").await.is(200);
    let fresh = org.post(FRESH, &new, json!({})).await.is(200);
    let from = fresh["device"]["private_from_ms"].as_i64().unwrap();
    assert!(from >= before);
    assert_eq!(fresh["device"]["approved"], true);
    // Asked again it is the same time.
    let again = org.post(FRESH, &new, json!({})).await.is(200);
    assert_eq!(again["device"]["private_from_ms"], from);

    // It cannot open to another what is closed to itself, nor close what is open.
    let other = org.again(&carol, "alice", "alice phone", "app").await;
    let approved = org.approve(&new, &other).await.is(200);
    assert_eq!(approved["device"]["private_from_ms"], from);
    let first = org.join(&carol, "bob", json!({})).await;
    let second = org.second(&carol, &first, "bob").await;
    org.sql(&format!(
        "UPDATE devices SET private_from_ms = {from} WHERE id = '{}'",
        second.device
    ));
    org.approve(&second, &first).await.is(200);
    assert_eq!(opens_from(&org, &first), 0);

    for (kind, code) in [("host", "person_required"), ("", "app_update_required")] {
        let device = org.again(&carol, "alice", "alice other", kind).await;
        let reply = org.post(FRESH, &device, json!({})).await;
        reply.refused(403, code);
    }
}

/// A phone that was lost a long time ago cannot approve anything any more, and is not listed as one
/// that reads their messages.
#[tokio::test]
async fn a_device_whose_sign_in_ran_out_is_none_of_theirs_any_more() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let new = org.again(&carol, "alice", "alice desktop", "app").await;
    org.sql(&format!(
        "UPDATE tokens SET expires_at = 1 WHERE device_id = '{}'",
        alice.device
    ));
    org.post(FRESH, &new, json!({})).await.is(200);
    assert_eq!(device(&org, &new, &alice.device).await, Value::Null);
}

#[tokio::test]
async fn a_new_sign_in_at_the_provider_waits_until_the_member_has_seen_it() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let idp = Idp::of(&org, &carol).await;

    // Somebody who is new here has nothing to protect yet.
    let bob = idp.sign_in(&org, "bob", json!({})).await.is(200);
    assert_eq!(bob["device_kind"], "app");
    assert_eq!(bob["private_from_ms"], 0);
    let again = idp.sign_in(&org, "bob", json!({})).await.is(200);
    assert_eq!(again["private_from_ms"], 0);

    // An account that was there before is joined to the provider's. Signing in twice does not
    // make it any more certain that this is alice.
    let first = idp.sign_in(&org, "alice", json!({})).await.is(200);
    assert_eq!(first["user"]["id"], alice.id);
    assert_eq!(first["private_from_ms"], Value::Null);
    let second = idp.sign_in(&org, "alice", json!({})).await.is(200);
    assert_eq!(second["private_from_ms"], Value::Null);
    // She says that it is her, and from then on the provider's word is enough.
    org.approve(&alice, &signed_in(&second)).await.is(200);
    let third = idp.sign_in(&org, "alice", json!({})).await.is(200);
    assert_eq!(third["private_from_ms"], 0);
    assert_eq!(opens_from(&org, &signed_in(&first)), Value::Null);
}

/// A directory can make an account with a subject of its choice. Whoever used the account since
/// then is not that subject.
#[tokio::test]
async fn an_account_made_by_a_directory_belongs_to_whoever_used_it_first() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let idp = Idp::of(&org, &carol).await;
    let scim = org.post("/v1/auth/scim/token", &carol, json!({})).await;
    let mut directory = Person::nobody();
    directory.token = text(&scim.is(201)["token"]);
    for name in ["alice", "bob"] {
        let made = json!({"userName":format!("{name}@example.test"),"displayName":name,
            "externalId":format!("{name}-at-idp")});
        org.post("/scim/v2/Users", &directory, made).await.is(201);
    }
    let bob = idp.sign_in(&org, "bob", json!({})).await.is(200);
    assert_eq!(bob["private_from_ms"], 0, "the first to use it");
    let alice = org.again(&carol, "alice", "alice phone", "app").await;
    org.post(FRESH, &alice, json!({})).await.is(200);
    let other = idp.sign_in(&org, "alice", json!({})).await.is(200);
    assert_eq!(other["user"]["id"], alice.id);
    assert_eq!(other["private_from_ms"], Value::Null);
}

/// Whether it works for the member in person is between the two of them, and not in the list.
#[tokio::test]
async fn an_administrator_signs_out_a_single_computer_of_a_member() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let admin = json!({"role":"org_admin"});
    let erin = org.join(&carol, "erin", admin).await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let (lost, stays) = (org.host(&alice).await, org.host(&alice).await);
    let hosts = format!("/v1/users/{}/hosts", alice.id);
    let path = format!("{hosts}/{}", lost.device);
    let one = |host: &Person| {
        json!({"host_id":host.device,"name":"host-example","managed":false,
            "let_in_by":{"device_id":alice.device,"name":"alice phone"}})
    };
    for who in [&alice, &stays] {
        let refused = org.read(&hosts, who).await;
        refused.refused(403, "forbidden");
        let refused = org.ask("DELETE", &path, who).send("").await;
        refused.refused(403, "forbidden");
    }
    let listed = org.get(&hosts, &erin).await;
    let listed = listed["hosts"].as_array().unwrap();
    assert_eq!(listed.len(), 2);
    for host in [&lost, &stays] {
        assert!(listed.contains(&one(host)), "{listed:?}");
    }

    let mut events = org.listen(EVENTS, &alice, "").await;
    let out = org.ask("DELETE", &path, &erin).send("").await;
    assert_eq!(out.status, 204);
    assert_eq!(events.next("me_updated").await.data["change"], "hosts");
    // It learns that somebody else ended it, and the log alone knows who.
    let gone = org.read("/v1/me", &lost).await;
    gone.refused(401, "token_revoked_or_expired");
    assert_eq!(gone.json()["signed_out_by"], "administrator");
    for who in [&alice, &stays] {
        org.read("/v1/me", who).await.is(200);
    }
    let listed = org.get(&hosts, &erin).await;
    assert_eq!(listed["hosts"], json!([one(&stays)]));
    let again = org.ask("DELETE", &path, &erin).send("").await;
    again.refused(404, "host_not_found");
    let noted = org.look(
        "SELECT actor_user_id || ' ' || resource || ' ' || (metadata_json ->> 'target_user_id')
         FROM audit_log WHERE action = 'member.host_sign_out'",
    );
    let expected = format!("{} {} {}", erin.id, lost.device, alice.id);
    assert_eq!(noted, expected);

    // Those of an owner are for an owner, as their devices are.
    let own = org.host(&carol).await;
    let hosts = format!("/v1/users/{}/hosts", carol.id);
    let path = format!("{hosts}/{}", own.device);
    let refused = org.read(&hosts, &erin).await;
    refused.refused(403, "owner_required");
    let refused = org.ask("DELETE", &path, &erin).send("").await;
    refused.refused(403, "owner_required");
    let out = org.ask("DELETE", &path, &carol).send("").await;
    assert_eq!(out.status, 204);
    let gone = org.read("/v1/me", &own).await;
    gone.refused(401, "token_revoked_or_expired");
    assert_eq!(gone.json()["signed_out_by"], Value::Null);
    let nobody = org.read("/v1/users/usr_nobody/hosts", &erin).await;
    nobody.refused(404, "user_not_found");

    // A phone is told the same, also where the answer was lost when it renewed last. The computer that
    // was approved on it goes on. When its member signs that one out afterwards, nobody else did.
    let desktop = org.second(&carol, &alice, "alice").await;
    let tablet = org.second(&carol, &alice, "alice").await;
    org.renew(&tablet, "app").await.is(200);
    for device in [&alice, &tablet] {
        let path = format!("/v1/devices/{}", device.device);
        org.ask("DELETE", &path, &erin).send("").await.is(200);
        let (read, renewed) = (org.read(ME, device).await, org.renew(device, "app").await);
        read.refused(401, "token_revoked_or_expired");
        renewed.refused(401, "refresh_token_revoked");
        for gone in [read, renewed] {
            assert_eq!(gone.json()["signed_out_by"], "administrator");
        }
    }
    org.read(ME, &stays).await.is(200);
    let path = format!("/v1/me/hosts/{}", stays.device);
    org.ask("DELETE", &path, &desktop).send("").await.is(204);
    let gone = org.read(ME, &stays).await;
    gone.refused(401, "token_revoked_or_expired");
    assert_eq!(gone.json()["signed_out_by"], Value::Null);
}

/// What an administrator does that ends a sign-in by the way is no secret to that either.
#[tokio::test]
async fn whatever_an_administrator_ends_is_told_so() {
    let guest = json!({"role":"external_guest"});
    for (method, path, body, ends) in [
        (
            "DELETE",
            "/v1/managed-hosts/hst_managed",
            json!(null),
            [false, false, true],
        ),
        ("PATCH", "/v1/users/ALICE", guest, [false, true, true]),
        (
            "POST",
            "/v1/users/ALICE/offboard",
            json!({}),
            [true, true, true],
        ),
    ] {
        let org = Org::memory();
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let (own, managed) = (org.host(&alice).await, org.managed(&carol, &alice).await);
        let there = path.replace("ALICE", &alice.id);
        org.ask(method, &there, &carol).json(body).await.is(200);
        for (who, ends) in [&alice, &own, &managed].into_iter().zip(ends) {
            let read = org.read(ME, who).await;
            if !ends {
                read.is(200);
                continue;
            }
            read.refused(401, "token_revoked_or_expired");
            assert_eq!(read.json()["signed_out_by"], "administrator", "{path}");
        }
    }
}

/// Anybody can begin to sign in, and what they say of themselves is kept until they are done.
#[tokio::test]
async fn a_stranger_has_nothing_long_written_down() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let _idp = Idp::of(&org, &carol).await;
    let host = json!({"host_name":"h".repeat(200),"host_public_key":"k".repeat(1000)});
    let member = json!({"redirect_uri":"r".repeat(2000),"code_challenge":"c".repeat(128),
        "device_name":"d".repeat(200)});
    for (path, most, table) in [
        ("/v1/auth/device/start", host, "device_auth_sessions"),
        ("/v1/auth/oidc/start", member, "oidc_states"),
    ] {
        let nobody = Person::nobody();
        for (field, text) in most.as_object().unwrap() {
            let mut more = most.clone();
            more[field] = json!(format!("{}x", text.as_str().unwrap()));
            let refused = org.post(path, &nobody, more).await;
            refused.refused(400, &format!("invalid_{field}"));
        }
        let kept = format!("SELECT count(*) FROM {table}");
        assert_eq!(org.look(&kept), json!(0));
        org.post(path, &nobody, most).await.is(200);
    }
    // Somebody is asked about the computer by this name.
    let turned = json!({"host_name":"alice-laptop\nApproved"});
    let nobody = Person::nobody();
    let refused = org.post("/v1/auth/device/start", &nobody, turned).await;
    refused.refused(400, "invalid_host_name");
}
