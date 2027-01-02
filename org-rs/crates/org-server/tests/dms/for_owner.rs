//! What an agent does in the place of its owner: on a Host that works for them, or in their app. It
//! says which agent it is, and whether its owner asked it to.
use super::*;
use org_core::{canonical_json_bytes, OrgSigningKey};

const ASKED: &str = "owner";
const UNASKED: &str = "other";
/// Somebody else wrote what made it do this.
const FOR_SOMEBODY_ELSE: &str = "person";

async fn decide(org: &Org, who: &Person, settings: Value) {
    let decided = org.ask("PATCH", "/v1/me/settings", who).json(settings);
    decided.await.is(200);
}

async fn leaves(org: &Org, who: &Person, act: &str, word: &str) {
    decide(org, who, json!({"agents_may":{act:word}})).await;
}

impl Two {
    /// A request that agent-alice makes for its owner, who asked it to or did not.
    pub(super) fn for_alice(&self, method: &str, path: &str, from: &Person, turn: &str) -> Ask {
        let ask = self.org.ask(method, path, from);
        ask.header("pod-by-agent", "agent-alice")
            .header("pod-turn", turn)
    }

    async fn writes(&self, from: &Person, turn: &str, more: Value) -> Reply {
        let mut message = json!({"body":"I am late","written_by_agent":"agent-alice"});
        merge(&mut message, more);
        let ask = self.for_alice("POST", &self.path("/messages"), from, turn);
        ask.json(message).await
    }
}

/// The refusal says which setting it is, and whether its owner can still say yes.
#[track_caller]
fn may_not(reply: &Reply, act: &str, word: &str) {
    reply.refused(403, "agents_may_not");
    let said = reply.json();
    let asks = json!(word != "never");
    assert_eq!(
        (&said["act"], &said["setting"], &said["ask_owner"]),
        (&json!(act), &json!(word), &asks)
    );
}

#[tokio::test]
async fn an_agent_lets_agents_in_where_its_owner_leaves_that_to_it() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "before").await;
    let host = org.host(alice).await;
    let seats = two.path("/agents");
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice"});
    let invite = |turn| {
        two.for_alice("POST", &seats, &host, turn)
            .json(seat.clone())
    };

    // At first it does so by itself, but not because somebody else wants it to, or where nobody
    // says what made it do so. alice says yes to that herself.
    may_not(&invite(FOR_SOMEBODY_ELSE).await, "seat", "always");
    let unsaid = org
        .ask("POST", &seats, &host)
        .header("pod-by-agent", "agent-alice");
    may_not(&unsaid.json(seat.clone()).await, "seat", "always");
    org.post(&seats, &host, seat.clone())
        .await
        .refused(403, "room_forbidden");
    let sits = invite(UNASKED).await.is(201);
    assert_eq!(
        (&sits["state"], &sits["history"]),
        (&json!("active"), &json!("all"))
    );
    assert_eq!(two.history(&host, "").await, ["before"]);
    let path = format!("{seats}/{}", text(&sits["seat_id"]));
    let gone = two.for_alice("DELETE", &path, &host, ASKED).send("").await;
    assert_eq!(gone.is(200)["state"], "removed");

    leaves(org, alice, "seat", "asked").await;
    may_not(&invite(UNASKED).await, "seat", "asked");
    invite(ASKED).await.is(201);
    leaves(org, alice, "seat", "never").await;
    may_not(&invite(ASKED).await, "seat", "never");
    let in_app = two.for_alice("POST", &seats, alice, ASKED);
    may_not(&in_app.json(seat.clone()).await, "seat", "never");
    // What agents may do is for their own owner to say. bob sends this one away all the same.
    let seat = &two.listed(bob).await["agents"][0]["seat_id"];
    let path = format!("{seats}/{}", text(seat));
    org.ask("DELETE", &path, bob).send("").await.is(200);

    let log =
        "SELECT json_group_array(json_array(action, json_extract(metadata_json, '$.by_agent'),
                   json_extract(metadata_json, '$.turn'), json_extract(metadata_json, '$.by_host_id')))
               FROM audit_log WHERE action LIKE 'room.agent%'";
    let written = org.look(log);
    let by = |action: &str, turn: &str| json!([action, "agent-alice", turn, host.device]);
    assert_eq!(written[0], by("room.agent_invite", UNASKED));
    assert_eq!(written[1], by("room.agent_remove", ASKED));
    assert_eq!(written[2], by("room.agent_invite", ASKED));
    assert_eq!(written[3][1], Value::Null, "bob did that himself");
}

#[tokio::test]
async fn an_agent_begins_a_chat_for_its_owner_and_answers_for_them() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let host = org.host(alice).await;
    let body = json!({"user_id":carol.id,"agent_name":"agent-alice","history":"new"});
    let opened = two
        .for_alice("POST", DMS, &host, ASKED)
        .json(body.clone())
        .await;
    let opened = opened.is(201);
    assert_eq!(
        (
            &opened["asked"],
            &opened["seat"]["state"],
            &opened["seat"]["history"]
        ),
        (&json!(false), &json!("active"), &json!("new"))
    );
    let again = two
        .for_alice("POST", DMS, &host, ASKED)
        .json(body)
        .await
        .is(200);
    assert_eq!(again, opened);
    let said = json!({"body":"hello","from_agent":"agent-alice"});
    let path = format!("/v1/rooms/{}/messages", text(&opened["room_id"]));
    org.post(&path, &host, said).await.is(201);

    // Another agent asked to come. This one says yes to it if alice does, and not by itself.
    let other = json!({"agent_name":"agent-alice-2"});
    let asked = org
        .post(&two.path("/agents/request"), &host, other)
        .await
        .is(201);
    let path = two.path(&format!("/agents/{}/answer", text(&asked["seat_id"])));
    let yes = |from, turn| {
        two.for_alice("POST", &path, from, turn)
            .json(json!({"answer":"yes"}))
    };
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice-2"});
    for from in [&host, alice] {
        may_not(&yes(from, UNASKED).await, "seat", "always");
        let invite = two.for_alice("POST", &two.path("/agents"), from, UNASKED);
        may_not(&invite.json(seat.clone()).await, "seat", "always");
    }
    assert_eq!(yes(&host, ASKED).await.is(200)["state"], "active");
}

/// One that never asked is let in by the setting. One that did waits for its owner, also after
/// their no, and where its Host took back what it asked for. It does not come from another computer
/// either, where it did not ask, and its question does not go there.
#[tokio::test]
async fn an_agent_that_asked_gets_in_by_nobody_but_its_owner() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let (host, second) = (org.host(alice).await, org.host(alice).await);
    for (agent, ends) in [("agent-alice-2", "no"), ("agent-alice-3", "taken back")] {
        let asks = json!({ "agent_name": agent });
        let asked = org.post(&two.path("/agents/request"), &host, asks).await;
        let seat = two.path(&format!("/agents/{}", text(&asked.is(201)["seat_id"])));
        let there = json!({"host_id":second.device});
        for from in [&host, alice] {
            let goes = two.for_alice("POST", &format!("{seat}/move"), from, UNASKED);
            may_not(&goes.json(there.clone()).await, "seat", "always");
        }
        let ended = match ends {
            "no" => {
                let no = two.for_alice("POST", &format!("{seat}/answer"), &host, UNASKED);
                no.json(json!({"answer":"no"})).await
            }
            _ => org.ask("DELETE", &seat, &host).send("").await,
        };
        ended.is(200);
        let invited = json!({"host_id":host.device,"agent_name":agent});
        let opened = json!({"user_id":bob.id,"agent_name":agent});
        let elsewhere = json!({"host_id":second.device,"agent_name":agent});
        let elsewhere = two
            .for_alice("POST", &two.path("/agents"), &second, UNASKED)
            .json(elsewhere);
        let elsewhere = elsewhere.await.is(201);
        let moves = two.path(&format!("/agents/{}/move", text(&elsewhere["seat_id"])));
        let here = json!({"host_id":host.device});
        let ways = [
            (&host, two.path("/agents"), &invited),
            (alice, two.path("/agents"), &invited),
            (&host, DMS.to_string(), &opened),
            (&second, moves.clone(), &here),
            (alice, moves, &here),
        ];
        for (from, path, body) in &ways {
            let refused = two.for_alice("POST", path, from, UNASKED);
            may_not(&refused.json((*body).clone()).await, "seat", "always");
        }
        // alice lets one in where it is, and the other from elsewhere.
        let (from, path, body) = &ways[if ends == "no" { 0 } else { 3 }];
        let let_in = two.for_alice("POST", path, from, ASKED);
        let let_in = let_in.json((*body).clone()).await;
        assert!(let_in.status < 300, "{}", let_in.json());
        let let_in = let_in.json();
        assert_eq!(
            (&let_in["state"], &let_in["host_id"]),
            (&json!("active"), &json!(host.device))
        );
        // Once it was there, it goes by the setting again.
        let seat = two.path(&format!("/agents/{}", text(&let_in["seat_id"])));
        let gone = two.for_alice("DELETE", &seat, &host, UNASKED);
        gone.send("").await.is(200);
        let (from, path, body) = &ways[0];
        let again = two.for_alice("POST", path, from, UNASKED);
        again.json((*body).clone()).await.is(201);
    }
}

#[tokio::test]
async fn a_host_does_for_its_owner_what_they_could_do_where_they_approved_it() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    decide(
        org,
        alice,
        json!({"agents_may":{"seat":"always","write":"always"}}),
    )
    .await;
    two.say(bob, "before").await;
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    let (own, strange) = (org.host(alice).await, org.host(&waiting).await);
    let seat = |host: &Person| json!({"host_id":host.device,"agent_name":"agent-alice"});
    let seats = two.path("/agents");
    let path = format!("/v1/me/hosts/{}", own.device);
    let off = json!({"for_owner":false});
    org.ask("PATCH", &path, alice).json(off).await.is(200);
    for host in [&own, &strange] {
        let invite = two.for_alice("POST", &seats, host, ASKED).json(seat(host));
        invite.await.refused(403, "host_may_not");
        let written = two.writes(host, ASKED, json!({})).await;
        written.refused(403, "host_may_not");
        let skill = two.for_alice("POST", "/v1/skills", host, ASKED);
        skill.json(json!({})).await.refused(403, "host_may_not");
    }

    // alice begins anew on the tablet. Its Host opens no more than she reads there herself.
    let revoke = format!("/v1/devices/{}", alice.device);
    org.ask("DELETE", &revoke, &waiting).send("").await.is(200);
    org.post(FRESH, &waiting, json!({})).await.is(200);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    two.say(bob, "after").await;
    let invite = two
        .for_alice("POST", &seats, &strange, UNASKED)
        .json(seat(&strange));
    invite.await.is(201);
    assert_eq!(two.history(&strange, "").await, ["after"]);
}

#[tokio::test]
async fn an_agent_writes_in_the_name_of_its_owner_if_they_want_that() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    // The headers are enough to say that she did not write it.
    let silent = json!({"written_by_agent":null});
    let ways = [&host, alice].map(|from| [(from, json!({})), (from, silent.clone())]);
    let ways = ways.concat();
    leaves(org, alice, "write", "never").await;
    for (from, more) in &ways {
        let written = two.writes(from, ASKED, more.clone()).await;
        may_not(&written, "write", "never");
    }
    leaves(org, alice, "write", "asked").await;
    for (count, (from, more)) in (1..).zip(&ways) {
        let refused = two.writes(from, UNASKED, more.clone()).await;
        may_not(&refused, "write", "asked");
        // It needs no seat, and the message is hers.
        let mut more = more.clone();
        merge(
            &mut more,
            json!({"client_message_id":format!("own-{count}")}),
        );
        let written = two.writes(from, ASKED, more.clone()).await.is(201);
        assert_eq!(
            (
                &written["from_user_id"],
                &written["from_agent"],
                &written["written_by_agent"]
            ),
            (&json!(alice.id), &Value::Null, &json!("agent-alice"))
        );
        assert_eq!(two.writes(from, ASKED, more).await.is(200), written);
        // She did not write it, so it is new to her as well.
        for who in [alice, bob] {
            let listed = two.listed(who).await;
            assert_eq!(listed["unread"], count);
            assert_eq!(listed["last_message"]["written_by_agent"], "agent-alice");
        }
    }
    leaves(org, alice, "write", "always").await;
    two.writes(&host, UNASKED, json!({})).await.is(201);
    for (from, more) in &ways {
        let written = two.writes(from, FOR_SOMEBODY_ELSE, more.clone()).await;
        may_not(&written, "write", "always");
    }
    two.say(alice, "I wrote this").await;
    let last = &two.listed(bob).await["last_message"];
    assert_eq!(last["written_by_agent"], Value::Null);

    // It counts as one of an agent: it stops with them, and they do not go on without end.
    let on = two.writes(&host, UNASKED, json!({"hop_count":99})).await;
    on.refused(409, "hop_limit_exceeded");
    org.post(&two.path("/stop"), bob, json!({})).await.is(200);
    for from in [&host, alice] {
        let stopped = two.writes(from, ASKED, json!({})).await;
        stopped.refused(409, "room_stopped");
    }
    two.say(alice, "I still write").await;
}

/// Nobody lets an agent into a group room first, and nobody is asked when it speaks as itself.
#[tokio::test]
async fn in_a_group_room_nobody_takes_what_an_agent_says_for_its_owners_words() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let room = json!({"name":"plans","kind":"group","member_user_ids":[bob.id]});
    let room = org.post("/v1/rooms", alice, room).await.is(201);
    let path = format!("/v1/rooms/{}/messages", text(&room["room_id"]));
    let says = |from: &Person, turn: &str, name: Value| {
        let message = json!({"body":"We agree","from_agent":name});
        two.for_alice("POST", &path, from, turn).json(message)
    };
    let host = org.host(alice).await;
    let computer = org.again(carol, "alice", "alice computer", "host").await;
    for from in [&host, &computer, alice] {
        let own = says(from, FOR_SOMEBODY_ELSE, json!("agent-alice")).await;
        assert_eq!(own.is(201)["from_agent"], "agent-alice");
        let for_her = says(from, UNASKED, Value::Null).await;
        may_not(&for_her, "write", "asked");
    }
    for from in [&host, alice] {
        let for_her = says(from, ASKED, Value::Null).await.is(201);
        assert_eq!(for_her["written_by_agent"], "agent-alice");
    }
    let for_her = says(&computer, ASKED, Value::Null).await;
    for_her.refused(403, "person_required");
}

#[tokio::test]
async fn a_message_has_one_voice_and_the_organization_vouches_for_it() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    leaves(org, alice, "write", "always").await;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "all").await;
    let both = two
        .writes(&host, ASKED, json!({"from_agent":"agent-alice"}))
        .await;
    both.refused(400, "agent_not_allowed");
    let written = two.writes(&host, ASKED, json!({})).await.is(201);
    let own = two.say(bob, "hello").await;
    // All that is there is signed. Any other message has no such field, and reads as it always did.
    for (message, names) in [(&written, true), (&own, false)] {
        assert_eq!(message.get("written_by_agent").is_some(), names);
        let mut signed = message.clone();
        let signature = signed.as_object_mut().unwrap().remove("org_signature");
        let key = org.state.signing_key.public_key_b64();
        let bytes = canonical_json_bytes(&signed);
        let valid = OrgSigningKey::verify_b64(&key, &bytes, &text(&signature.unwrap()));
        assert!(valid, "{message}");
    }

    // Sending something of hers lets bob read it only where she sends it herself.
    let plan = json!({"title":"Plan","content":"1","scope":"private"});
    let plan = text(&org.post("/v1/artifacts", alice, plan).await.is(201)["id"]);
    let path = format!("/v1/artifacts/{plan}");
    for (from, more) in [
        (&host, json!({"artifacts":[plan]})),
        (alice, json!({"artifacts":[plan],"written_by_agent":null})),
    ] {
        two.writes(from, ASKED, more).await.is(201);
        org.read(&path, bob).await.refused(403, "forbidden");
    }

    let runner = org.runner(carol, "runner", &[]).await;
    two.writes(&runner, ASKED, json!({}))
        .await
        .refused(403, "host_may_not");
    for (name, turn, code) in [
        ("agent-alice", "mine", "invalid_turn"),
        ("", ASKED, "invalid_agent_name"),
    ] {
        let ask = org.ask("GET", ME, &host).header("pod-by-agent", name);
        ask.header("pod-turn", turn)
            .send("")
            .await
            .refused(400, code);
    }
}

#[tokio::test]
async fn an_agent_shares_from_a_chat_where_its_owner_leaves_that_to_it() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "look").await;
    let plan = json!({"title":"Plan","content":"ours","scope":format!("room:{}", two.room)});
    let plan = org.post("/v1/artifacts", bob, plan).await.is(201);
    let path = format!("/v1/artifacts/{}/copies", text(&plan["id"]));
    let host = org.host(alice).await;
    let share = |turn| {
        let ask = two.for_alice("POST", &path, &host, turn);
        ask.json(json!({"scope":"org"}))
    };
    // What no agent of the Host was let into none of them shares, whatever else it may do.
    leaves(org, alice, "share", "always").await;
    share(ASKED).await.refused(403, "room_forbidden");
    leaves(org, alice, "share", "asked").await;
    // The Host reads it, by a seat of its agent, and that does not let it share anything.
    two.seat(alice, &host, "agent-alice", "all").await;
    org.post(&path, &host, json!({"scope":"org"}))
        .await
        .refused(403, "person_required");
    may_not(&share(UNASKED).await, "share", "asked");
    leaves(org, alice, "share", "never").await;
    may_not(&share(ASKED).await, "share", "never");
    leaves(org, alice, "share", "always").await;
    may_not(&share(FOR_SOMEBODY_ELSE).await, "share", "always");
    let copy = share(UNASKED).await.is(201);
    assert_eq!(
        (&copy["owner_user_id"], &copy["updated_by_agent"]),
        (&json!(alice.id), &json!("agent-alice"))
    );
    assert_eq!(copy["copied_from"]["by_agent"], "agent-alice");
    let line = &two.listed(bob).await["notices"][0];
    assert_eq!(
        (&line["type"], &line["user_id"], &line["by_agent"]),
        (&json!("shared"), &json!(alice.id), &json!("agent-alice"))
    );
    // Administrators read this log. Of the chat it says nothing.
    let log = org.look(
        "SELECT json_array(metadata_json, resource) FROM audit_log WHERE action = 'artifact.copy'",
    );
    let said: Value = serde_json::from_str(&text(&log[0])).unwrap();
    assert_eq!(
        (&said["by_agent"], &said["turn"], &said["by_host_id"]),
        (&json!("agent-alice"), &json!(UNASKED), &json!(host.device))
    );
    assert_eq!(log[1], copy["id"]);
    assert!(!log.to_string().contains(&two.room));

    // Another Host of hers does not act for her, and in her app an agent goes by the same word.
    let strange = org.again(carol, "alice", "alice tablet", "app").await;
    let strange = org.host(&strange).await;
    two.seat(alice, &strange, "agent-alice", "all").await;
    let ask = two.for_alice("POST", &path, &strange, ASKED);
    ask.json(json!({"scope":"org"}))
        .await
        .refused(403, "host_may_not");
    let in_app = |turn| {
        let ask = two.for_alice("POST", &path, alice, turn);
        ask.json(json!({"scope":"private"}))
    };
    may_not(&in_app(FOR_SOMEBODY_ELSE).await, "share", "always");
    let copy = in_app(UNASKED).await.is(201);
    assert_eq!(copy["copied_from"]["by_agent"], "agent-alice");
}
