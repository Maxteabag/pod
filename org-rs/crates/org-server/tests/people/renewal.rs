//! A device shows its refresh token once, and again only where it never got what it was given for
//! it. Whoever else has a copy of the token is given nothing that lasts.
use super::*;

/// The device, with the tokens that it was given last.
fn with(device: &Person, given: &Value) -> Person {
    Person {
        token: text(&given["access_token"]),
        refresh: text(&given["refresh_token"]),
        ..device.clone()
    }
}

#[tokio::test]
async fn a_phone_that_missed_its_new_tokens_is_given_others() {
    let disk = Disk::new();
    let org = disk.open();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    // It was put away before the answer came. What it has from before is good for a while yet.
    org.renew(&alice, "app").await.is(200);
    org.get(ME, &alice).await;

    // It comes back hours later, and the server was started again in between.
    org.sql("UPDATE tokens SET expires_at = 1 WHERE kind = 'access'");
    drop(org);
    let org = disk.open();
    let phone = with(&alice, &org.renew(&alice, "app").await.is(200));
    assert_eq!(org.get(ME, &phone).await["device_id"], alice.device);
    org.renew(&phone, "app").await.is(200);
}

/// Somebody has a copy of what the phone keeps. They ask before it does, and use nothing, so that
/// nobody notices.
#[tokio::test]
async fn a_copy_of_the_token_does_not_go_on_beside_the_phone() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let copy = with(&alice, &org.renew(&alice, "app").await.is(200));
    let phone = with(&alice, &org.renew(&alice, "app").await.is(200));
    let read = org.read(ME, &copy).await;
    read.refused(401, "token_revoked_or_expired");
    org.get(ME, &phone).await;
    // Once the phone goes on, what they put aside gives them away.
    let shown = org.renew(&copy, "app").await;
    shown.refused(401, "refresh_token_reused");
    let signed_out = org.read(ME, &phone).await;
    signed_out.refused(401, "token_revoked_or_expired");
}

/// It asks twice at once, or once more because the first answer is late. Whichever of them it
/// keeps, it goes on with that.
#[tokio::test]
async fn a_phone_that_is_given_two_answers_goes_on_with_either() {
    for keeps_first in [true, false] {
        let org = Org::memory();
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let first = org.renew(&alice, "app").await.is(200);
        let last = org.renew(&alice, "app").await.is(200);
        let mut phone = with(&alice, if keeps_first { &first } else { &last });
        if keeps_first {
            // It is refused, and renews as it does when its hour is over.
            let read = org.read(ME, &phone).await;
            read.refused(401, "token_revoked_or_expired");
            phone = with(&phone, &org.renew(&phone, "app").await.is(200));
        }
        assert_eq!(org.get(ME, &phone).await["device_id"], alice.device);
        org.renew(&phone, "app").await.is(200);
    }
}

#[tokio::test]
async fn a_refresh_token_ends_with_the_first_use_of_what_came_for_it() {
    for by_access in [true, false] {
        let org = Org::memory();
        let carol = org.found("carol").await;
        let alice = org.join(&carol, "alice", json!({})).await;
        let mut phone = with(&alice, &org.renew(&alice, "app").await.is(200));
        if by_access {
            org.get(ME, &phone).await;
        } else {
            phone = with(&phone, &org.renew(&phone, "app").await.is(200));
        }
        // Two have the old one, and nobody can tell which of them is alice.
        for _ in 0..3 {
            let twice = org.renew(&alice, "app").await;
            twice.refused(401, "refresh_token_reused");
        }
        let signed_out = org.read(ME, &phone).await;
        signed_out.refused(401, "token_revoked_or_expired");
        let signed_out = org.renew(&phone, "app").await;
        signed_out.refused(401, "refresh_token_revoked");
        // That is written down once, however often somebody tries.
        let written = "SELECT count(*) FROM audit_log WHERE action = 'auth.refresh_reuse'";
        assert_eq!(org.look(written), json!(1));
    }
}

/// The phone may have been given away by then. What was approved on it ends all the same.
#[tokio::test]
async fn a_copy_that_shows_up_late_is_written_down_with_what_it_ends() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let desktop = org.second(&carol, &alice, "alice").await;
    let phone = with(&alice, &org.renew(&alice, "app").await.is(200));
    let host = org.host(&phone).await;
    let revoke = format!("/v1/devices/{}", alice.device);
    org.ask("DELETE", &revoke, &desktop).send("").await.is(200);
    org.get(ME, &host).await;
    for _ in 0..2 {
        let copied = org.renew(&alice, "app").await;
        copied.refused(401, "refresh_token_reused");
    }
    let ended = org.look(
        "SELECT json_group_array(json_extract(metadata_json, '$.revoked_host_ids[0]'))
         FROM audit_log WHERE action = 'auth.refresh_reuse'",
    );
    assert_eq!(ended, json!([host.device]));
}

#[tokio::test]
async fn nothing_is_given_again_to_a_device_that_is_signed_out_or_whose_time_is_over() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let desktop = org.second(&carol, &alice, "alice").await;
    let missed = with(&alice, &org.renew(&alice, "app").await.is(200));
    for device in [&alice, &desktop] {
        org.renew(device, "app").await.is(200);
    }
    // One is signed out from the other.
    let revoke = format!("/v1/devices/{}", alice.device);
    org.ask("DELETE", &revoke, &desktop).send("").await.is(200);
    for device in [&alice, &missed] {
        let over = org.renew(device, "app").await;
        over.refused(401, "refresh_token_revoked");
    }
    // The other is not used for a month.
    org.renew(&desktop, "app").await.is(200);
    org.sql("UPDATE tokens SET expires_at = 1 WHERE kind = 'refresh' AND used = 1");
    let over = org.renew(&desktop, "app").await;
    over.refused(401, "refresh_token_revoked");
}

#[tokio::test]
async fn a_member_who_was_taken_out_is_told_so_and_not_to_sign_in_again() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    org.offboard(&carol, &alice).await;
    let out = org.renew(&alice, "app").await;
    out.refused(401, "user_inactive");
    // Back again, they sign in like anybody else.
    let account = format!("/v1/users/{}", alice.id);
    let back = org.ask("PATCH", &account, &carol);
    back.json(json!({"active":true})).await.is(200);
    let over = org.renew(&alice, "app").await;
    over.refused(401, "refresh_token_revoked");
}
