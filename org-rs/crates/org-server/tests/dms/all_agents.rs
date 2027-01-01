//! A member who opens their direct messages to all of their agents, and which Hosts count as
//! theirs for that.
use super::*;

const HOSTS: &str = "/v1/me/hosts";

async fn decide(org: &Org, who: &Person, word: &str) {
    let settings = json!({ "agents_read_chats": word });
    let decided = org.ask("PATCH", "/v1/me/settings", who).json(settings);
    let decided = decided.await.is(200);
    assert_eq!(decided["settings"]["agents_read_chats"], word);
}

/// Says whether this Host works for its owner in person.
async fn employ(org: &Org, who: &Person, host: &Person, yes: bool) -> Reply {
    let path = format!("{HOSTS}/{}", host.device);
    let said = json!({ "for_owner": yes });
    org.ask("PATCH", &path, who).json(said).await
}

#[tokio::test]
async fn all_agents_of_a_member_read_their_chats_if_the_member_wants_that() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "before").await;
    let (host, his) = (org.host(alice).await, org.host(bob).await);
    assert_eq!(two.listed(&host).await, Value::Null);
    assert_eq!(two.listed(bob).await["agents_of"], json!([]));

    let mut hers = org.listen(EVENTS, &host, "").await;
    let mut bobs = org.listen(EVENTS, bob, "").await;
    decide(org, alice, "all").await;
    for events in [&mut hers, &mut bobs] {
        assert_eq!(events.next("dm_updated").await.data["change"], "agents");
    }
    // Both see it in the conversation, for as long as it is so.
    for who in [alice, bob] {
        let listed = two.listed(who).await;
        assert_eq!(listed["agents_of"], json!([alice.id]));
        let notice = &listed["notices"][0];
        assert_eq!(
            (&notice["type"], &notice["user_id"]),
            (&json!("agents_read"), &json!(alice.id))
        );
        assert!(notice["ts_ms"].is_i64());
    }
    // Her Host reads all of it and hears of more, without a seat. His does not.
    assert_eq!(two.history(&host, "").await, ["before"]);
    let said = two.say(bob, "after").await;
    assert_eq!(hers.next("room_notice").await.data["seq"], said["seq"]);
    assert_eq!(two.listed(&host).await["last_message"]["preview"], "after");
    let refused = org.read(&two.path("/history"), &his).await;
    refused.refused(403, "room_forbidden");

    decide(org, alice, "invited").await;
    assert_eq!(bobs.next("room_notice").await.data["seq"], said["seq"]);
    assert_eq!(bobs.next("dm_updated").await.data["change"], "agents");
    for who in [alice, bob] {
        let listed = two.listed(who).await;
        assert_eq!(listed["agents_of"], json!([]));
        assert_eq!(listed["notices"], json!([]));
    }
    assert_eq!(two.listed(&host).await, Value::Null);
    let refused = org.read(&two.path("/history"), &host).await;
    refused.refused(403, "room_forbidden");
}

/// To say something, or to change something that is there, an agent is let in.
#[tokio::test]
async fn whoever_only_reads_a_chat_adds_nothing_to_it() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let host = org.host(alice).await;
    let scope = format!("room:{}", two.room);
    let plan = json!({"title":"Plan","content":"1","scope":scope});
    let made = org.post("/v1/artifacts", alice, plan.clone()).await.is(201);
    let made = format!("/v1/artifacts/{}", text(&made["id"]));
    decide(org, alice, "all").await;

    // It is alice's own, and her Host still only reads it.
    let read = org.get(&made, &host).await;
    assert_eq!(read["sharing"]["my_role"], "view");
    let change = json!({"content":"2","expected_revision":1});
    let refused = org.ask("PUT", &made, &host).json(change.clone()).await;
    refused.refused(403, "forbidden");
    let file = format!("/v1/media?room_id={}", two.room);
    let said = json!({"body":"hello","from_agent":"agent-alice"});
    let seat = "agent_seat_required";
    two.post(&host, said.clone()).await.refused(403, seat);
    org.post("/v1/artifacts", &host, plan.clone())
        .await
        .refused(403, seat);
    org.ask("POST", &file, &host)
        .send("x")
        .await
        .refused(403, seat);
    org.post(&two.path("/stop"), &host, json!({}))
        .await
        .refused(403, seat);

    two.seat(alice, &host, "agent-alice", "new").await;
    two.post(&host, said).await.is(201);
    org.post("/v1/artifacts", &host, plan).await.is(201);
    org.ask("PUT", &made, &host).json(change).await.is(200);
    org.ask("POST", &file, &host).send("x").await.is(201);
    org.post(&two.path("/stop"), &host, json!({})).await.is(200);
}

/// What is closed to the device on which something is decided is not opened with it.
#[tokio::test]
async fn agents_read_no_more_than_the_app_that_opened_the_chats_to_them() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "before").await;
    let new = org.again(carol, "alice", "alice desktop", "app").await;
    let revoke = format!("/v1/devices/{}", alice.device);
    org.ask("DELETE", &revoke, &new).send("").await.is(200);
    org.post(FRESH, &new, json!({})).await.is(200);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    two.say(bob, "after").await;
    let host = org.host(&new).await;
    decide(org, &new, "all").await;
    assert_eq!(two.history(&host, "").await, ["after"]);
}

#[tokio::test]
async fn only_a_host_that_works_for_its_owner_reads_them_all() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    two.say(alice, "hello").await;
    // Somebody signed in as alice with a code from an administrator, and approved a Host.
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    let strange = org.host(&waiting).await;
    let own = org.host(alice).await;
    // One that the organization runs for her is in the hands of its administrators too.
    let managed = two.managed(alice).await;
    decide(org, alice, "all").await;
    let history = two.path("/history");
    for (host, name, is_managed, works) in [
        (&strange, "host-example", false, false),
        (&own, "host-example", false, true),
        (&managed, "host-managed", true, false),
    ] {
        let hosts = org.get(HOSTS, alice).await;
        let mut hosts = hosts["hosts"].as_array().unwrap().iter();
        let listed = hosts.find(|one| one["host_id"] == host.device.as_str());
        let listed = listed.unwrap();
        assert_eq!(
            (&listed["name"], &listed["managed"], &listed["for_owner"]),
            (&json!(name), &json!(is_managed), &json!(works))
        );
        assert_eq!(org.get(ME, host).await["for_owner"], works);
        let status = |works: bool| if works { 200 } else { 403 };
        assert_eq!(org.read(&history, host).await.status, status(works));

        // Whatever it was, it is hers to say.
        let mut events = org.listen(EVENTS, host, "").await;
        let changed = employ(org, alice, host, !works).await.is(200);
        assert_eq!(changed["host"]["for_owner"], !works);
        assert_eq!(org.read(&history, host).await.status, status(!works));
        if is_managed {
            assert_eq!(events.next("dm_updated").await.data["change"], "agents");
        }
        assert_eq!(events.next("me_updated").await.data["change"], "hosts");
    }
    assert_eq!(org.get(ME, alice).await["for_owner"], Value::Null);

    let gone = Person {
        device: "hst_unknown".into(),
        ..own.clone()
    };
    let refused = |who| employ(org, who, &own, true);
    refused(&own).await.refused(403, "person_required");
    refused(&waiting).await.refused(403, "device_not_approved");
    refused(carol).await.refused(404, "host_not_found");
    employ(org, alice, &gone, true)
        .await
        .refused(404, "host_not_found");
}

/// An old phone is given away. What was approved on it works on as before, and alice still sees
/// which device that was.
#[tokio::test]
async fn a_host_reads_on_after_the_phone_on_which_it_was_approved_is_signed_out() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    two.say(alice, "hello").await;
    let desktop = org.second(carol, alice, "alice").await;
    decide(org, &desktop, "all").await;
    let (host, managed) = (org.host(alice).await, two.managed(alice).await);
    let phone = format!("/v1/devices/{}", alice.device);
    let out = org.ask("DELETE", &phone, &desktop).send("").await.is(200);
    assert_eq!(out["revoked_host_ids"], json!([]));
    assert_eq!(org.get(ME, &host).await["for_owner"], true);
    assert_eq!(two.history(&host, "").await, ["hello"]);
    assert_eq!(org.get(ME, &managed).await["for_owner"], false);
    let hosts = org.get(HOSTS, &desktop).await;
    let hosts = hosts["hosts"].as_array().unwrap();
    assert_eq!(hosts.len(), 2);
    for listed in hosts {
        let by = json!({"device_id":alice.device,"name":"alice phone"});
        assert_eq!(listed["let_in_by"], by, "{listed}");
    }
}

/// A computer that joins is a device of its own, and approves its Host with that. It is out when
/// this device is, whoever signs it out. One from before has not said that it is a Host.
#[tokio::test]
async fn a_computer_that_leaves_takes_its_host_along() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    for (n, kind) in ["host", "host", "host", "", "", ""].into_iter().enumerate() {
        let name = format!("dave-{n}");
        let code = org.code(&carol, &name, json!({})).await;
        let computer = org.redeem(&code, "computer", kind).await;
        let computer = signed_in(&computer.is(200));
        let phone = org.again(&carol, &name, "phone", "app").await;
        let host = org.host(&computer).await;
        org.get(ME, &host).await;

        let by = [&computer, &phone, &carol][n % 3];
        let path = format!("/v1/devices/{}", computer.device);
        let out = org.ask("DELETE", &path, by).send("").await.is(200);
        assert_eq!(out["revoked_host_ids"], json!([host.device]), "{n}");
        let gone = org.read(ME, &host).await;
        gone.refused(401, "token_revoked_or_expired");
    }
}

/// Somebody got in with a code for alice, and approved a Host. They do not keep that when they are
/// sent away, or go by themselves.
#[tokio::test]
async fn a_host_that_a_waiting_device_approved_goes_with_it() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    for sent_away in [true, false] {
        let tablet = org.again(carol, "alice", "alice tablet", "app").await;
        let strange = org.host(&tablet).await;
        let by = if sent_away { alice } else { &tablet };
        let path = format!("/v1/devices/{}", tablet.device);
        let out = org.ask("DELETE", &path, by).send("").await.is(200);
        assert_eq!(out["revoked_host_ids"], json!([strange.device]));
        let gone = org.read(ME, &strange).await;
        gone.refused(401, "token_revoked_or_expired");
    }
}

/// Somebody has a copy of what alice's phone keeps, and approved a Host with it. When that comes
/// out the phone is signed out, and the Host too, whatever was said of it.
#[tokio::test]
async fn a_host_that_a_copied_session_approved_goes_when_that_comes_out() {
    for said_so in [false, true] {
        let two = Two::new().await;
        let Two {
            org, carol, alice, ..
        } = &two;
        let desktop = org.second(carol, alice, "alice").await;
        decide(org, &desktop, "all").await;
        let own = org.host(&desktop).await;
        let given = org.renew(alice, "app").await.is(200);
        let copy = Person {
            token: text(&given["access_token"]),
            ..alice.clone()
        };
        let host = org.host(&copy).await;
        if said_so {
            employ(org, &desktop, &host, true).await.is(200);
        }
        let history = two.path("/history");
        assert_eq!(org.read(&history, &host).await.status, 200);

        let shown = org.renew(alice, "app").await;
        shown.refused(401, "refresh_token_reused");
        let gone = org.read(&history, &host).await;
        gone.refused(401, "token_revoked_or_expired");
        let hosts = org.get(HOSTS, &desktop).await;
        let hosts = hosts["hosts"].as_array().unwrap().iter();
        let hosts: Vec<_> = hosts.map(|one| one["host_id"].clone()).collect();
        assert_eq!(hosts, [own.device.as_str()]);
        assert_eq!(org.read(&history, &own).await.status, 200);
    }
}

/// The organization may run a Host without a key of its own. Then each app is given a token for it,
/// which reads what that Host reads, and ends with the device that asked.
#[tokio::test]
async fn what_an_app_was_given_for_a_managed_host_goes_with_its_device() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let made = json!({"id":"hst_managed","user_id":alice.id,"host_name":"host-managed",
        "host_url":"https://host.example.test"});
    org.post("/v1/managed-hosts", carol, made).await.is(201);
    let phone = org.second(carol, alice, "alice").await;
    let given = async |who: &Person| {
        let given = org.post("/v1/me/host", who, json!({})).await.is(200);
        Person {
            device: text(&given["host_id"]),
            token: text(&given["session_token"]),
            ..alice.clone()
        }
    };
    let (of_phone, other) = (given(&phone).await, given(alice).await);
    decide(org, alice, "all").await;
    employ(org, alice, &other, true).await.is(200);
    let history = two.path("/history");
    org.get(&history, &of_phone).await;

    let path = format!("/v1/devices/{}", phone.device);
    let out = org.ask("DELETE", &path, alice).send("").await.is(200);
    let gone = org.read(&history, &of_phone).await;
    gone.refused(401, "token_revoked_or_expired");
    // The Host is still signed in on the other device, with what she said of it.
    assert_eq!(out["revoked_host_ids"], json!([]));
    let hosts = org.get(HOSTS, alice).await;
    assert_eq!(hosts["hosts"][0]["let_in_by"], Value::Null);
    org.get(&history, &other).await;
}

/// Whoever uses a Host that the organization runs for a member gets at what its agents read, and
/// hears what becomes of what they ask for. A device that waits is given none until it is let in.
#[tokio::test]
async fn a_device_that_waits_gets_no_host_of_its_member() {
    for key in [json!(null), json!("test-owner-key")] {
        let two = Two::new().await;
        let Two {
            org, carol, alice, ..
        } = &two;
        let asks = async |who: &Person| org.post("/v1/me/host", who, json!({})).await;
        let made = json!({"id":"hst_managed","user_id":alice.id,"host_name":"host-managed",
            "host_url":"https://host.example.test","host_token":key});
        org.post("/v1/managed-hosts", carol, made).await.is(201);
        let tablet = org.again(carol, "alice", "alice tablet", "app").await;
        let waits = asks(&tablet).await;
        waits.refused(403, "device_not_approved");
        // An app that does not know the code shows what is said, if that is a sentence.
        let said = text(&waits.json()["message"]);
        assert!(said.starts_with(char::is_uppercase), "{said}");
        asks(alice).await.is(200);

        org.approve(alice, &tablet).await.is(200);
        asks(&tablet).await.is(200);
    }
}

/// An app from before there was a difference does not say what it is, and a computer that is a Host
/// reads nothing by its device. Both may have been let in.
#[tokio::test]
async fn whoever_was_let_in_gets_the_host_of_the_member() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let asks = async |who: &Person| org.post("/v1/me/host", who, json!({})).await;
    let managed = two.managed(alice).await;
    let open = json!({"new_devices":"open"});
    let said = org.ask("PATCH", "/v1/me/settings", alice).json(open);
    said.await.is(200);
    let computer = org.again(carol, "alice", "alice computer", "host").await;
    let phone = org.again(carol, "alice", "alice old phone", "").await;
    for device in [&computer, &phone] {
        asks(device).await.is(200);
    }
    // What the agents of one Host read is not for another.
    two.seat(alice, &managed, "agent-alice", "all").await;
    asks(&computer).await.refused(403, "device_not_approved");
    asks(&phone).await.is(200);
}

/// No agent of a Host that several people use is in a direct message. This one was alice's alone,
/// and what its agent asked for then is not answered yet.
#[tokio::test]
async fn a_device_that_waits_gets_a_host_that_is_shared() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let asks = async |who: &Person| org.post("/v1/me/host", who, json!({})).await;
    let tablet = org.again(carol, "alice", "alice tablet", "app").await;
    let managed = two.managed(alice).await;
    let wish = json!({"agent_name":"agent-alice"});
    let request = two.path("/agents/request");
    let request = org.post(&request, &managed, wish).await.is(201);
    let shared = json!({"id":"hst_managed","host_name":"host-managed",
        "host_url":"https://host.example.test","host_token":"test-shared-key"});
    org.post("/v1/managed-hosts", carol, shared).await.is(201);
    asks(&tablet).await.refused(403, "device_not_approved");

    let answer = two.path(&format!("/agents/{}/answer", text(&request["seat_id"])));
    org.post(&answer, alice, json!({"answer":"no"}))
        .await
        .is(200);
    asks(&tablet).await.is(200);
}

/// Before, a device that waits got a token of such a Host, and for some time nobody noted whose it
/// was. What it may have ends at the upgrade, and everybody else goes on.
#[tokio::test]
async fn what_a_waiting_device_was_given_ends_at_the_upgrade() {
    let disk = Disk::new();
    let two = Two::of(disk.open()).await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let made = async |id: &str, user: Value| {
        let made = json!({"id":id,"user_id":user,"host_name":id,
            "host_url":"https://host.example.test"});
        org.post("/v1/managed-hosts", carol, made).await.is(201);
    };
    let given = async |who: &Person| {
        let given = org.post("/v1/me/host", who, json!({})).await.is(200);
        Person {
            device: text(&given["host_id"]),
            token: text(&given["session_token"]),
            ..alice.clone()
        }
    };
    let change = |host: &Person, to: &str| {
        let hash = org_core::sha256_hex(host.token.as_bytes());
        let change = format!("UPDATE tokens SET {to} WHERE token_hash = '{hash}'");
        org.sql(&change);
    };
    let tablet = org.second(carol, alice, "alice").await;
    made("hst_shared", json!(null)).await;
    let shared = given(&tablet).await;
    made("hst_alice", json!(alice.id)).await;
    let (hers, waiting) = (given(alice).await, given(&tablet).await);
    let (unknown, older) = (given(alice).await, given(alice).await);
    change(&unknown, "approved_by_device_id = NULL");
    change(&older, "approved_by_device_id = NULL, created_at = 1");
    // One that runs has its own, which no device asked for.
    let running = two.managed(alice).await;
    change(&running, "approved_by_device_id = NULL");
    // One of the tablet's own reads as little as the tablet.
    let own = org.host(&tablet).await;
    let waits = format!(
        "UPDATE devices SET private_from_ms = NULL WHERE id = '{}'",
        tablet.device
    );
    org.sql(&waits);

    let org = disk.open();
    for host in [&waiting, &unknown] {
        let gone = org.read(ME, host).await;
        gone.refused(401, "token_revoked_or_expired");
    }
    for host in [&hers, &older, &running, &own, &shared] {
        org.get(ME, host).await;
    }
}
/// One that they do not know, or do not want any more, goes by itself.
#[tokio::test]
async fn a_member_signs_out_one_of_their_hosts() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let (host, other) = (org.host(alice).await, org.host(alice).await);
    let path = format!("{HOSTS}/{}", host.device);
    let out = |who| org.ask("DELETE", &path, who).send("");
    out(&other).await.refused(403, "person_required");
    out(carol).await.refused(404, "host_not_found");
    org.get(ME, &host).await;
    out(alice).await.is(204);
    let gone = org.read(ME, &host).await;
    gone.refused(401, "token_revoked_or_expired");
    org.get(ME, &other).await;
    out(alice).await.refused(404, "host_not_found");

    // A computer that joined by itself is a device too, and could approve itself again with that.
    let computer = org.again(carol, "alice", "alice computer", "host").await;
    let host = org.host(&computer).await;
    let path = format!("{HOSTS}/{}", host.device);
    org.ask("DELETE", &path, alice).send("").await.is(204);
    for who in [&host, &computer] {
        let gone = org.read(ME, who).await;
        gone.refused(401, "token_revoked_or_expired");
    }
}

/// Its administrators can read what it reads. That is for its member to allow, and for both people
/// to know.
#[tokio::test]
async fn both_are_told_where_a_host_of_the_organization_reads_along() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "hello").await;
    let managed = two.managed(alice).await;
    decide(org, alice, "all").await;
    let notices = async || {
        let (own, other) = (two.listed(alice).await, two.listed(bob).await);
        assert_eq!(own["notices"], other["notices"]);
        own["notices"].clone()
    };
    let without = notices().await;
    assert_eq!(without[0]["host_managed"], false);

    let mut bobs = org.listen(EVENTS, bob, "").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    employ(org, alice, &managed, true).await.is(200);
    assert_eq!(bobs.next("dm_updated").await.data["change"], "agents");
    // They see it where it began, which is later than that alice's agents read along.
    let with = notices().await;
    assert_eq!(with[0]["host_managed"], true);
    assert!(with[0]["ts_ms"].as_i64() > without[0]["ts_ms"].as_i64());
    // To say it once more changes nothing.
    employ(org, alice, &managed, true).await.is(200);
    assert_eq!(notices().await, with);

    decide(org, alice, "invited").await;
    assert_eq!(notices().await, json!([]));
    decide(org, alice, "all").await;
    assert_eq!(notices().await[0]["host_managed"], true);
    for _ in 0..2 {
        assert_eq!(bobs.next("dm_updated").await.data["change"], "agents");
    }
    employ(org, alice, &managed, false).await.is(200);
    assert_eq!(bobs.next("dm_updated").await.data["change"], "agents");
    assert_eq!(notices().await[0]["host_managed"], false);

    // It is signed out with the phone on which alice signed it in, if that is stolen.
    employ(org, alice, &managed, true).await.is(200);
    assert_eq!(bobs.next("dm_updated").await.data["change"], "agents");
    let phone = format!("/v1/devices/{}?stolen=true", alice.device);
    org.ask("DELETE", &phone, alice).send("").await.is(200);
    assert_eq!(bobs.next("dm_updated").await.data["change"], "agents");
    assert_eq!(two.listed(bob).await["notices"][0]["host_managed"], false);
}

/// That somebody else opened a room and wrote nothing is not for its other member to know, and so
/// it is not for their agents.
#[tokio::test]
async fn a_host_hears_nothing_of_a_room_that_its_owner_does_not_see() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let host = org.host(&alice).await;
    decide(&org, &alice, "all").await;
    let opened = open(&org, &carol, &alice).await.is(201);
    for who in [&alice, &host] {
        assert_eq!(org.get(DMS, who).await, json!({"dms":[]}));
    }
    let path = format!("/v1/rooms/{}/messages", text(&opened["room_id"]));
    org.post(&path, &carol, json!({"body":"hello"}))
        .await
        .is(201);
    for who in [&alice, &host] {
        assert_eq!(org.get(DMS, who).await["dms"].as_array().unwrap().len(), 1);
    }
}
