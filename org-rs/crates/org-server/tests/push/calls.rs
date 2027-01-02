//! What a phone whose app is closed is told of a call.
use super::*;
use std::time::Duration;

/// What bob's phone rings by.
const VOIP: &str = "pg1.bob-voip";
const RING: i64 = 45_000;

impl Scene {
    /// alice and bob in an organization that has calls. bob's phone can be made to ring.
    pub async fn with_calls() -> Self {
        let phones = Arc::default();
        let mut state = AppState::new_in_memory("org-alpha").unwrap();
        state.calls = Some(Arc::new(sfu::calls(&Arc::default(), false)));
        let scene = Self::of(with_phones(state, &phones), phones).await;
        scene.can_ring(json!({})).await;
        scene
    }

    /// Registers bob's phone as one that can ring, but for these fields.
    async fn can_ring(&self, but: Value) {
        let mut body = registration("bob");
        body["voip_grant"] = json!(VOIP);
        body["features"] = json!(["org_call/1"]);
        merge(&mut body, but);
        register(&self.org, &self.bob, body).await.is(200);
    }

    /// alice calls bob.
    pub async fn call(&self) -> Value {
        let nonce = uuid::Uuid::new_v4().to_string();
        let body = json!({"media":"video","client_nonce":nonce});
        let made = self.org.post(&self.path("/calls"), &self.alice, body).await;
        made.is(201)["call"].take()
    }

    pub async fn act(&self, who: &Person, call: &Value, what: &str) {
        let path = format!("/v1/calls/{}/{what}", text(&call["call_id"]));
        self.org.post(&path, who, json!({})).await.is(200);
        // So that she may call again at once.
        self.org
            .sql("UPDATE calls SET created_at = created_at - 60000 WHERE ended_at IS NOT NULL");
    }

    async fn sets(&self, settings: Value) {
        let set = self.org.ask("PATCH", &self.path("/settings"), &self.bob);
        set.json(settings).await.is(200);
    }

    /// It rang for as long as it does, and nobody came.
    async fn nobody_comes(&self) {
        self.org.sql(&format!(
            "UPDATE calls SET expires_at = expires_at - {RING}"
        ));
        org_calls::watch(&self.org.state).await;
    }
}

fn words(told: &[(String, Notification)]) -> Vec<(&str, &str)> {
    let mut words = Vec::new();
    for (to, push) in told {
        let said = push.payload["aps"]["alert"]["body"].as_str();
        words.push((to.as_str(), said.unwrap_or("rings")));
    }
    words
}

/// So that nobody waits for a ring that nobody hears. The call is made in any case, for the other
/// one may come back while it goes on.
#[tokio::test]
async fn a_caller_is_told_when_nothing_of_the_other_one_can_ring() {
    let scene = Scene::with_calls().await;
    let Scene {
        org,
        carol,
        alice,
        bob,
        ..
    } = &scene;
    let can_ring = async || {
        let nonce = uuid::Uuid::new_v4().to_string();
        let body = json!({"media":"audio","client_nonce":nonce});
        let made = org.post(&scene.path("/calls"), alice, body).await.is(201);
        scene.act(alice, &made["call"], "cancel").await;
        made["can_ring"].clone()
    };
    let a_minute_later = || tokio::time::advance(Duration::from_secs(61));
    let none = Value::Null;
    assert_eq!(can_ring().await, true);
    // One that only shows a note of it may still bring him.
    scene.can_ring(json!({"voip_grant":null})).await;
    assert_eq!(can_ring().await, none);
    tokio::time::pause();
    a_minute_later().await;
    assert_eq!(can_ring().await, none);
    org.ask("DELETE", PUSH, bob).send("").await;
    assert_eq!(can_ring().await, false);
    // An Android phone is not even told of it.
    register(org, bob, android("bob")).await.is(200);
    assert_eq!(can_ring().await, false);

    // Nobody hears that he wants no calls from her.
    scene.sets(json!({"calls":"silent"})).await;
    assert_eq!(can_ring().await, false);
    for (listens, expected) in [
        ("?rings=no", json!(false)),
        ("", none.clone()),
        ("?rings=perhaps", none.clone()),
        ("?rings=yes", json!(true)),
    ] {
        let app = org.listen(&format!("{EVENTS}{listens}"), bob, "").await;
        assert_eq!(can_ring().await, expected, "{listens}");
        drop(app);
        // It may be back any moment, if it ever said that it rings or said nothing.
        let gone = if expected == false {
            false.into()
        } else {
            none.clone()
        };
        assert_eq!(can_ring().await, gone, "{listens}");
        a_minute_later().await;
        assert_eq!(can_ring().await, false, "{listens}");
    }
    // It is about the devices on which he gets calls, and about nobody else's.
    let waits = org.again(carol, "bob", "bob desktop", "app").await;
    let host = org.host(bob).await;
    let mut listen = Vec::new();
    for who in [carol, &waits, &host] {
        let path = format!("{EVENTS}?rings=yes");
        listen.push(org.listen(&path, who, "").await);
    }
    assert_eq!(can_ring().await, false);
    org.approve(bob, &waits).await.is(200);
    assert_eq!(can_ring().await, true);
}

/// Every app is cut off when the server stops, and takes a moment to come back.
#[tokio::test]
async fn a_server_that_has_just_started_does_not_say_that_nothing_rings() {
    let scene = Scene::with_calls().await;
    let Scene {
        org, alice, bob, ..
    } = &scene;
    org.ask("DELETE", PUSH, bob).send("").await;
    let call = async |nonce: &str| {
        let body = json!({"media":"audio","client_nonce":nonce});
        let made = org.post(&scene.path("/calls"), alice, body).await;
        (made.status, made.json()["can_ring"].clone())
    };
    assert_eq!(call("one").await, (201, Value::Null));
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    // The same request again is the same call, which still rings.
    assert_eq!(call("one").await, (200, json!(false)));
    let now = org.get(&scene.path("/calls"), bob).await["calls"][0].clone();
    assert_eq!(now.get("can_ring"), None);
    scene.act(bob, &now, "answer").await;
    assert_eq!(call("one").await, (200, Value::Null));
}

#[tokio::test]
async fn a_phone_that_can_ring_rings() {
    let scene = Scene::with_calls().await;
    let call = scene.call().await;
    // At once, for nobody waits with a call for whether it was read.
    let told = scene.told_by(0).await;
    let until = told[0].1.payload["expires_at"].as_i64().unwrap();
    let payload = json!({
        "kind": "org-call",
        "org_id": scene.org.state.org_id,
        "origin": "https://org-alpha.example.test",
        "call_id": call["call_id"],
        "room_id": scene.room,
        "caller_name": "alice",
        "media": "video",
        "expires_at": until,
    });
    let name = format!("org-call:{}", text(&call["call_id"]));
    let ring = Notification::call(name, until / 1000, payload);
    assert_eq!(told, [(VOIP.to_string(), ring)]);
    assert_eq!(scene.told_by(0).await, []);
    // bob answers, and there is nothing more to tell anybody.
    scene.act(&scene.bob, &call, "answer").await;
    scene.act(&scene.alice, &call, "end").await;
    assert_eq!(scene.told().await, []);
    assert_eq!(scene.org.look("SELECT count(*) FROM push_queue"), 0);
}

#[tokio::test]
async fn a_phone_that_cannot_ring_is_told_in_words() {
    let scene = Scene::with_calls().await;
    for but in [
        json!({"voip_grant":null}),
        // An app that shows no call for a push that rings must never get one.
        json!({"features":[]}),
        json!({"features":["org_call/2"]}),
        // The relay takes no call from an address like this.
        json!({"origin":"http://127.0.0.1:8080"}),
        json!({"origin":null}),
    ] {
        scene.can_ring(but.clone()).await;
        let call = scene.call().await;
        let told = scene.told_by(0).await;
        assert_eq!(words(&told), [("pg1.bob", "alice is calling")], "{but}");
        let push = &told[0].1;
        assert_eq!(push.push_type, org_core::push::Kind::Alert);
        assert_eq!(push.payload["kind"], "org-call-alert");
        assert_eq!(push.payload["body_loc_key"], "notify.body.call_ringing");
        assert_eq!(push.payload["device_id"], scene.bob.device);
        assert_eq!(push.payload["aps"]["interruption-level"], "time-sensitive");
        scene.act(&scene.bob, &call, "decline").await;
        assert_eq!(scene.told().await, [], "{but}");
    }
}

#[tokio::test]
async fn a_phone_rings_for_less_than_the_relay_allows() {
    let scene = Scene::with_calls().await;
    // The relay refuses a call that rings for longer than 45 seconds, and may have another time.
    for grant in [json!(VOIP), Value::Null] {
        scene.can_ring(json!({"voip_grant":grant})).await;
        for (after, left) in [(0, 44_000), (900, 44_000), (10_300, 34_700)] {
            let call = scene.call().await;
            let now = call["expires_at"].as_i64().unwrap() - RING + after;
            for push in org_server::push::due(&scene.org.state, now).unwrap() {
                push.send(&scene.org.state).await.unwrap();
            }
            let (_, push) = scene.phones.given.lock().unwrap().pop().unwrap();
            assert_eq!(push.payload["expires_at"], now + left);
            assert_eq!(push.expiration, Some((now + left) / 1000));
            scene.act(&scene.bob, &call, "decline").await;
            assert_eq!(scene.told().await, []);
        }
    }
}

#[tokio::test]
async fn a_phone_that_was_not_made_to_ring_is_told_in_words_at_once() {
    let scene = Scene::with_calls().await;
    let reached = "SELECT voip FROM push_devices WHERE alert = 'pg1.bob'";
    for (answer, stays) in [
        (Outcome::Later(Duration::from_secs(900)), true),
        (Outcome::Refused("voip_unavailable".to_string()), true),
        (Outcome::Gone, false),
    ] {
        scene.phones.answers.lock().unwrap().push_back(answer);
        let call = scene.call().await;
        assert_eq!(words(&scene.told_by(0).await), [(VOIP, "rings")]);
        assert_eq!(
            words(&scene.told_by(0).await),
            [("pg1.bob", "alice is calling")]
        );
        assert_eq!(scene.told_by(0).await, []);
        assert_eq!(scene.org.look(reached) == VOIP, stays);
        scene.act(&scene.bob, &call, "decline").await;
    }
    // It has nothing that shows words, and is left alone.
    scene.can_ring(json!({"alert_grant":null})).await;
    let refused = Outcome::Refused("voip_unavailable".to_string());
    scene.phones.answers.lock().unwrap().push_back(refused);
    scene.call().await;
    assert_eq!(words(&scene.told_by(0).await), [(VOIP, "rings")]);
    assert_eq!(scene.told_by(0).await, []);
}

#[tokio::test]
async fn whoever_missed_a_call_is_told_of_it() {
    let scene = Scene::with_calls().await;
    let missed = [("pg1.bob", "Missed call from alice")];
    for how in ["nobody comes", "she gives up"] {
        let call = scene.call().await;
        scene.told_by(0).await;
        if how == "nobody comes" {
            scene.nobody_comes().await;
        } else {
            scene.act(&scene.alice, &call, "cancel").await;
        }
        let told = scene.told_by(0).await;
        assert_eq!(words(&told), missed, "{how}");
        let push = &told[0].1;
        // It takes the place of the one that said that she calls, and does not grow old.
        assert_eq!(
            push.collapse_id,
            format!("org-call:{}", text(&call["call_id"]))
        );
        assert_eq!(push.expiration, None);
        assert_eq!(push.payload["kind"], "org-call-missed");
        assert_eq!(push.payload["body_loc_key"], "notify.body.call_missed");
        assert_eq!(push.payload["device_id"], scene.bob.device);
        assert_eq!(push.payload.get("expires_at"), None);
        scene
            .org
            .sql("UPDATE calls SET created_at = created_at - 60000");
    }
    // It rings also where he wants to hear of no messages, but he is not told of it afterwards.
    scene.sets(json!({"notify":"none"})).await;
    scene.call().await;
    assert_eq!(words(&scene.told_by(0).await), [(VOIP, "rings")]);
    scene.nobody_comes().await;
    assert_eq!(scene.told().await, []);
    // And the other way round.
    scene.sets(json!({"notify":"all","calls":"silent"})).await;
    scene.call().await;
    assert_eq!(scene.told_by(0).await, []);
    scene.nobody_comes().await;
    assert_eq!(words(&scene.told_by(0).await), missed);
}

#[tokio::test]
async fn a_call_that_is_over_rings_nowhere() {
    let scene = Scene::with_calls().await;
    // She gives up before the push is sent.
    let call = scene.call().await;
    scene.act(&scene.alice, &call, "cancel").await;
    assert_eq!(
        words(&scene.told_by(0).await),
        [("pg1.bob", "Missed call from alice")]
    );
    // The server was slow, and half a second is left, whatever the clock says below the second.
    for below in [0, 250, 750] {
        let call = scene.call().await;
        let until = call["expires_at"].as_i64().unwrap() / 1000 * 1000 + below;
        let sql = format!("UPDATE calls SET expires_at = {until} WHERE ended_at IS NULL");
        scene.org.sql(&sql);
        let late = scene.told_by(until - 500 - now_ms()).await;
        assert_eq!(late, [], "{below}");
        scene.act(&scene.bob, &call, "decline").await;
    }
    // Nobody comes, and it does not ring any more when he is told of it.
    scene.call().await;
    scene.told_by(0).await;
    scene.nobody_comes().await;
    assert_eq!(
        words(&scene.told_by(0).await),
        [("pg1.bob", "Missed call from alice")]
    );
}

#[tokio::test]
async fn all_phones_of_the_one_who_is_called_ring_and_no_others() {
    let scene = Scene::with_calls().await;
    let (org, bob) = (&scene.org, &scene.bob);
    let tablet = org.second(&scene.carol, bob, "bob").await;
    let mut body = registration("tablet");
    body["voip_grant"] = json!("pg1.tablet-voip");
    body["features"] = json!(["org_call/1"]);
    register(org, &tablet, body).await.is(200);
    let call = scene.call().await;
    let told = scene.told_by(0).await;
    assert_eq!(
        words(&told),
        [(VOIP, "rings"), ("pg1.tablet-voip", "rings")]
    );
    scene.act(bob, &call, "decline").await;
    // One that sees only what is new rings for a new call, and does not hear of an old one.
    scene.call().await;
    org.sql(&format!(
        "UPDATE devices SET private_from_ms = {} WHERE id = '{}'",
        now_ms() + 1_000,
        tablet.device
    ));
    assert_eq!(words(&scene.told_by(0).await), [(VOIP, "rings")]);
}
