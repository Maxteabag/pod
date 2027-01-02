//! A device of the member's own lets in the next one, with a code that it shows.
use super::*;

pub const CODES: &str = "/v1/me/devices/codes";
const JOIN: &str = "/v1/auth/device/join";
const POLL: &str = "/v1/auth/device/join/poll";
const NAME: &str = "Alice's iPhone ";

/// A code that this device shows.
async fn shown(org: &Org, by: &Person) -> Value {
    org.post(CODES, by, json!({})).await.is(201)
}

/// A new device asks to be let in with it.
async fn asks(org: &Org, code: &Value, name: &str) -> Reply {
    let body = json!({"code":code["code"],"device_name":name,"device_kind":"app"});
    org.post(JOIN, &Person::nobody(), body).await
}

fn path(code: &Value) -> String {
    format!("{CODES}/{}", text(&code["code_id"]))
}

async fn answer(org: &Org, by: &Person, code: &Value, yes: bool) -> Reply {
    let path = format!("{}/answer", path(code));
    org.post(&path, by, json!({"let_in":yes})).await
}

/// The new device asks what became of it.
async fn poll(org: &Org, asked: &Value) -> Reply {
    let body = json!({"wait_token":asked["wait_token"]});
    org.post(POLL, &Person::nobody(), body).await
}

/// Another device of theirs, which they let in on this one.
async fn lets_in(org: &Org, by: &Person, name: &str) -> Person {
    let code = shown(org, by).await;
    let asked = asks(org, &code, name).await.is(202);
    answer(org, by, &code, true).await.is(200);
    signed_in(&poll(org, &asked).await.is(200))
}

async fn is_in(org: &Org, device: &Person) -> bool {
    org.read(ME, device).await.status == 200
}

async fn sign_out(org: &Org, by: &Person, device: &Person, more: &str) -> Value {
    let path = format!("/v1/devices/{}{more}", device.device);
    org.ask("DELETE", &path, by).send("").await.is(200)
}

#[tokio::test]
async fn a_member_lets_in_their_next_device_without_an_administrator() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let with_bob = json!({"user_id":bob.id});
    org.post("/v1/dms", &alice, with_bob).await.is(201);
    let mut events = org.listen(EVENTS, &alice, "").await;

    let code = shown(&org, &alice).await;
    let nobody_yet = json!({"status":"open","device_name":null,"number":null});
    assert_eq!(org.get(&path(&code), &alice).await, nobody_yet);
    // Whoever reads it off a screen types it like this.
    let typed = text(&code["code"]).to_lowercase().replace('-', " ");
    let asked = asks(&org, &json!({ "code": typed }), NAME).await.is(202);
    let number = text(&asked["number"]);
    assert!(number.len() == 2 && number.bytes().all(|b| b.is_ascii_digit()));
    assert_eq!(events.next("me_updated").await.data["change"], "devices");
    let seen = |status: &str| json!({"status":status,"device_name":NAME,"number":number});
    assert_eq!(org.get(&path(&code), &alice).await, seen("asking"));
    let waiting = poll(&org, &asked).await.is(202);
    assert_eq!(waiting, json!({"status":"waiting"}));

    let yes = answer(&org, &alice, &code, true).await.is(200);
    assert_eq!(yes, seen("let_in"));
    let joined = poll(&org, &asked).await.is(200);
    let new = signed_in(&joined);
    assert_eq!(new.id, alice.id);
    assert_eq!(joined["device_kind"], "app");
    // It reads what the first one reads, and bob is told nothing: it is no stranger to her.
    assert_eq!(joined["private_from_ms"], 0);
    let chats = org.get("/v1/dms", &new).await;
    assert_eq!(chats["dms"][0]["notices"], json!([]));
    let first = json!({"device_id":alice.device,"name":"alice phone"});
    assert_eq!(
        devices::device(&org, &new, &new.device).await["let_in_by"],
        first
    );
    let listed = devices::device(&org, &new, &alice.device).await;
    assert_eq!(listed["let_in_by"], Value::Null);
    let written = org.look(
        "SELECT json_group_array(json_array(actor_user_id, resource))
         FROM audit_log WHERE action = 'member.device_let_in'",
    );
    assert_eq!(written, json!([[alice.id, new.device]]));

    // Her answer may have been lost on its way. She cannot take it back with another.
    let again = answer(&org, &alice, &code, true).await.is(200);
    assert_eq!(again, seen("let_in"));
    let no = answer(&org, &alice, &code, false).await;
    no.refused(409, "code_answered");
}

#[tokio::test]
async fn a_new_device_that_did_not_hear_the_answer_asks_again() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let code = shown(&org, &alice).await;
    let asked = asks(&org, &code, NAME).await.is(202);
    answer(&org, &alice, &code, true).await.is(200);
    let lost = signed_in(&poll(&org, &asked).await.is(200));
    let new = signed_in(&poll(&org, &asked).await.is(200));
    assert_eq!(new.device, lost.device);
    assert!(!is_in(&org, &lost).await);
    assert!(is_in(&org, &new).await);
    // What it waited with opens nothing any more once it is in, and does it no harm.
    poll(&org, &asked).await.refused(410, "code_expired");
    assert!(is_in(&org, &new).await);
}

#[tokio::test]
async fn a_code_is_for_one_device_and_ends_by_itself() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let wrong = asks(&org, &json!({"code":"ABCD-2345"}), NAME).await;
    wrong.refused(404, "code_not_found");
    let nobody = json!({"wait_token":"pod_rt_unknown"});
    let wrong = org.post(POLL, &Person::nobody(), nobody).await;
    wrong.refused(404, "code_not_found");

    let code = shown(&org, &alice).await;
    for name in ["", " ", &"x".repeat(201)] {
        let refused = asks(&org, &code, name).await;
        refused.refused(400, "invalid_device_name");
    }
    let early = answer(&org, &alice, &code, true).await;
    early.refused(409, "code_not_taken");
    let asked = asks(&org, &code, &"x".repeat(200)).await.is(202);
    asks(&org, &code, NAME).await.refused(409, "code_used");
    let no = answer(&org, &alice, &code, false).await.is(200);
    assert_eq!(no["status"], "refused");
    poll(&org, &asked).await.refused(410, "device_refused");
    let changed = answer(&org, &alice, &code, true).await;
    changed.refused(409, "code_answered");

    let over = |code: &Value| {
        let id = text(&code["code_id"]);
        org.sql(&format!(
            "UPDATE device_codes SET expires_at = {} WHERE id = '{id}'",
            org_core::now_ms()
        ));
    };
    // The first device says yes to nobody who came too late.
    let (unused, taken) = (shown(&org, &alice).await, shown(&org, &alice).await);
    // There is one at a time, so that no older one is good which nobody thinks of any more.
    asks(&org, &unused, NAME).await.refused(410, "code_expired");
    assert_eq!(org.get(&path(&unused), &alice).await["status"], "ended");
    let asked = asks(&org, &taken, NAME).await.is(202);
    over(&taken);
    assert_eq!(org.get(&path(&taken), &alice).await["status"], "ended");
    let late = answer(&org, &alice, &taken, true).await;
    late.refused(410, "code_expired");
    poll(&org, &asked).await.refused(410, "code_expired");

    // Whom she let in is in, whatever becomes of the code and of the device that showed it.
    let code = shown(&org, &alice).await;
    let asked = asks(&org, &code, "alice desktop").await.is(202);
    answer(&org, &alice, &code, true).await.is(200);
    shown(&org, &alice).await;
    over(&code);
    let desktop = signed_in(&poll(&org, &asked).await.is(200));
    let (unused, taken) = (shown(&org, &alice).await, shown(&org, &desktop).await);
    let asked = asks(&org, &taken, NAME).await.is(202);
    assert_eq!(
        sign_out(&org, &desktop, &alice, "").await["revoked_device_ids"],
        json!([])
    );
    assert!(is_in(&org, &desktop).await);
    asks(&org, &unused, NAME).await.refused(410, "code_expired");
    poll(&org, &asked).await.is(202);
    org.offboard(&carol, &alice).await;
    poll(&org, &asked).await.refused(410, "code_expired");
}

#[tokio::test]
async fn only_the_device_that_shows_a_code_answers() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let desktop = lets_in(&org, &alice, "alice desktop").await;
    let code = shown(&org, &alice).await;
    asks(&org, &code, NAME).await.is(202);
    for other in [&desktop, &carol] {
        let seen = org.read(&path(&code), other).await;
        seen.refused(404, "code_not_found");
        let answered = answer(&org, other, &code, true).await;
        answered.refused(404, "code_not_found");
    }
}

#[tokio::test]
async fn nobody_lets_in_a_device_for_a_member_but_they_themselves() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let waiting = org.again(&carol, "alice", "alice desktop", "app").await;
    let old = org.again(&carol, "alice", "alice tablet", "").await;
    for (who, code) in [
        (&waiting, "device_not_approved"),
        (&old, "app_update_required"),
        (&org.host(&alice).await, "person_required"),
        (&org.runner(&carol, "shared", &[]).await, "person_required"),
    ] {
        org.post(CODES, who, json!({})).await.refused(403, code);
    }
    // An agent in her app, or at a computer that is signed in as her.
    let computer = org.again(&carol, "alice", "alice computer", "host").await;
    let by_agent = |who: &Person| {
        let ask = org.ask("POST", CODES, who);
        ask.header("pod-by-agent", "agent-alice")
            .header("pod-turn", "owner")
    };
    for who in [&alice, &computer] {
        let refused = by_agent(who).json(json!({})).await;
        refused.refused(403, "agents_may_not");
        assert_eq!(refused.json()["act"], "decide");
    }
    let leaves = json!({"agents_may":{"decide":"always"}});
    settings::decide(&org, &alice, leaves).await.is(200);
    by_agent(&computer).json(json!({})).await.is(201);
}

/// Agents work there, so its word alone opens nobody's messages.
#[tokio::test]
async fn a_computer_lets_in_a_phone_and_passes_on_no_reading() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let computer = org.again(&carol, "alice", "alice computer", "host").await;
    let phone = lets_in(&org, &computer, "alice iphone").await;
    assert_eq!(devices::opens_from(&org, &phone), Value::Null);
    org.approve(&alice, &phone).await.is(200);
    assert_eq!(devices::opens_from(&org, &phone), 0);
    // She wants no device of hers to wait, and this is one.
    let open = json!({"new_devices":"open"});
    settings::decide(&org, &alice, open).await.is(200);
    let tablet = lets_in(&org, &computer, "alice tablet").await;
    assert_eq!(devices::opens_from(&org, &tablet), 0);
}

/// Whoever had it in their hands may have let in another with it.
#[tokio::test]
async fn a_stolen_device_takes_along_what_it_let_in() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let tablet = lets_in(&org, &alice, "alice tablet").await;
    let watch = lets_in(&org, &tablet, "alice watch").await;
    let desktop = lets_in(&org, &alice, "alice desktop").await;
    let laptop = lets_in(&org, &desktop, "alice laptop").await;
    let (host, kept) = (org.host(&watch).await, org.host(&desktop).await);
    // Given away it takes nothing along.
    let out = sign_out(&org, &desktop, &tablet, "").await;
    assert_eq!(out["revoked_device_ids"], json!([]));
    assert!(is_in(&org, &watch).await);

    // The one on which she says it is in her hand, and so is what she let in there.
    let out = sign_out(&org, &desktop, &alice, "?stolen=true").await;
    assert_eq!(out["revoked_device_ids"], json!([watch.device]));
    assert_eq!(out["revoked_host_ids"], json!([host.device]));
    for (who, stays) in [
        (&alice, false),
        (&watch, false),
        (&host, false),
        (&desktop, true),
        (&laptop, true),
        (&kept, true),
    ] {
        assert_eq!(is_in(&org, who).await, stays, "{who:?}");
    }

    // An administrator has none of hers in their hand, and the server that sees a copy has none.
    let code = shown(&org, &desktop).await;
    let asked = asks(&org, &code, "alice tablet").await.is(202);
    answer(&org, &desktop, &code, true).await.is(200);
    let out = sign_out(&org, &carol, &desktop, "?stolen=true").await;
    let gone = out["revoked_device_ids"].as_array().unwrap();
    assert_eq!(gone.len(), 2, "{out}");
    poll(&org, &asked).await.refused(410, "code_expired");
    assert!(!is_in(&org, &laptop).await);

    let bob = org.join(&carol, "bob", json!({})).await;
    let tablet = lets_in(&org, &bob, "bob tablet").await;
    let fresh = org.renew(&bob, "app").await.is(200);
    let fresh = Person {
        token: text(&fresh["access_token"]),
        ..bob.clone()
    };
    assert!(is_in(&org, &fresh).await);
    let copied = org.renew(&bob, "app").await;
    copied.refused(401, "refresh_token_reused");
    assert!(!is_in(&org, &tablet).await);
}

/// Others were only allowed to read on it. The member is asked about those, and says which go.
#[tokio::test]
async fn a_stolen_device_takes_along_those_that_the_member_names() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let desktop = org.second(&carol, &alice, "alice").await;
    let tablet = org.again(&carol, "alice", "alice tablet", "app").await;
    let waits = devices::device(&org, &alice, &tablet.device).await;
    assert_eq!(waits["approved_by"], Value::Null);
    org.approve(&alice, &tablet).await.is(200);
    let watch = lets_in(&org, &tablet, "alice watch").await;
    let host = org.host(&tablet).await;
    // Whoever holds it cannot hide on which one it was allowed to read.
    org.approve(&tablet, &tablet).await.is(200);
    let phone = json!({"device_id":alice.device,"name":"alice phone"});
    for (device, by) in [
        (&desktop, &phone),
        (&tablet, &phone),
        (&watch, &Value::Null),
    ] {
        let listed = devices::device(&org, &desktop, &device.device).await;
        assert_eq!(listed["approved_by"], *by, "{listed}");
    }

    let stolen = |also: &[&Person]| {
        let also: Vec<_> = also.iter().map(|one| one.device.as_str()).collect();
        format!("?stolen=true&also={}", also.join(","))
    };
    // Nothing happens where one of them is not hers.
    let path = format!("/v1/devices/{}{}", alice.device, stolen(&[&tablet, &bob]));
    let refused = org.ask("DELETE", &path, &desktop).send("").await;
    refused.refused(404, "device_not_found");
    for who in [&alice, &tablet, &bob] {
        assert!(is_in(&org, who).await);
    }

    // The one in her hand stays, whether she names it or not.
    let out = stolen(&[&tablet, &desktop]);
    let out = sign_out(&org, &desktop, &alice, &out).await;
    let gone = json!([tablet.device, watch.device]);
    assert_eq!(out["revoked_device_ids"], gone);
    assert_eq!(out["revoked_host_ids"], json!([host.device]));
    for (who, stays) in [
        (&alice, false),
        (&tablet, false),
        (&watch, false),
        (&host, false),
        (&desktop, true),
    ] {
        assert_eq!(is_in(&org, who).await, stays, "{who:?}");
    }
}
