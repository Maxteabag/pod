//! Who is told of a call, and that nothing of it stands where it does not belong.
use super::transcripts::segment;
use super::*;

/// What a device hears of a call until the last of these.
async fn heard(events: &mut Events, last: &str) -> Vec<(String, String)> {
    let mut heard = Vec::new();
    loop {
        let frame = events.event().await.expect("the stream ended");
        if frame.event != "call_updated" {
            continue;
        }
        let mut fields: Vec<_> = frame.data.as_object().unwrap().keys().collect();
        fields.sort();
        let known = [
            "call_id",
            "caller_user_id",
            "expires_at",
            "media",
            "org_id",
            "revision",
            "room_id",
            "state",
            "transcript_state",
        ];
        assert_eq!(fields, known);
        let now = (
            text(&frame.data["state"]),
            text(&frame.data["transcript_state"]),
        );
        let done = now.0 == last || now.1 == last;
        heard.push(now);
        if done {
            return heard;
        }
    }
}

/// Says something in the room, and finds that this is the next thing that a stream tells.
async fn nothing_before(s: &Scene, who: &Person, events: &mut Events) {
    let path = format!("/v1/rooms/{}/messages", s.room);
    s.org
        .post(&path, who, json!({"body":"hello"}))
        .await
        .is(201);
    assert_eq!(events.next("room_notice").await.data["notice"], "message");
}

#[tokio::test]
async fn the_two_hear_of_each_step_on_all_their_devices() {
    let s = Scene::new().await;
    let host = s.org.host(&s.alice).await;
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice","history":"new"});
    let path = format!("/v1/rooms/{}/agents", s.room);
    s.org.post(&path, &s.alice, seat).await.is(201);
    let mut own = Vec::new();
    for who in [&s.alice, &s.bob, &s.desktop] {
        own.push(s.org.listen(EVENTS, who, "").await.opened().await);
    }
    let mut hosts = s.org.listen(EVENTS, &host, "").await.opened().await;
    let mut hers = s.org.listen(EVENTS, &s.carol, "").await.opened().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    let job = s.ends(&id, &run).await;
    s.saves(&job, json!({})).await;
    s.adds(&s.alice, &id, json!({"segments":[]})).await.is(201);
    let steps = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    };
    for events in &mut own {
        let mut all = heard(events, "ready").await;
        // One of the two comes in before the other, and the sign is shown by one before the other.
        all.dedup();
        let expected = steps(&[
            ("ringing", "off"),
            ("connecting", "waiting"),
            ("active", "waiting"),
            ("active", "recording"),
            ("ended", "none"),
            ("ended", "ready"),
        ]);
        assert_eq!(all, expected);
    }
    // A Host hears that there is something to play, and something to read, and of the call itself
    // nothing.
    assert_eq!(
        heard(&mut hosts, "ready").await,
        steps(&[("ended", "none"), ("ended", "ready")])
    );
    // carol owns the organization, and hears nothing at all of it.
    let all = s.org.join(&s.carol, "dave", json!({})).await;
    let with = open(&s.org, &s.carol, &all).await;
    s.org
        .post(
            &format!("/v1/rooms/{with}/messages"),
            &all,
            json!({"body":"hello"}),
        )
        .await
        .is(201);
    let frame = loop {
        let frame = hers.event().await.unwrap();
        if frame.event != "member_updated" {
            break frame;
        }
    };
    assert_eq!(frame.data["room_id"], with.as_str());
}

#[tokio::test]
async fn whoever_wants_no_ring_hears_nothing_until_it_is_over() {
    let s = Scene::new().await;
    let path = format!("/v1/rooms/{}/settings", s.room);
    let silent = json!({"calls":"silent"});
    s.org.ask("PATCH", &path, &s.bob).json(silent).await.is(200);
    let mut his = s.org.listen(EVENTS, &s.bob, "").await.opened().await;
    let mut hers = s.org.listen(EVENTS, &s.alice, "").await.opened().await;
    s.rings().await;
    assert_eq!(heard(&mut hers, "ringing").await.len(), 1);
    let dms = s.org.get("/v1/dms", &s.bob).await;
    assert_eq!(dms["dms"], json!([]));
    nothing_before(&s, &s.alice, &mut his).await;
    s.later(RING).await;
    assert_eq!(heard(&mut his, "missed").await.len(), 1);
}

#[tokio::test]
async fn a_conversation_with_a_call_in_it_is_listed() {
    let s = Scene::new().await;
    let listed = async |who: &Person| {
        let all = s.org.get("/v1/dms", who).await;
        all["dms"].get(0).cloned().unwrap_or_default()
    };
    // Only alice has opened it, and that is not for bob to know.
    assert_eq!(listed(&s.bob).await, Value::Null);
    let id = s.rings().await;
    let his = listed(&s.bob).await;
    let call = &his["active_call"];
    assert_eq!(
        (&call["call_id"], &call["state"]),
        (&json!(id), &json!("ringing"))
    );
    assert_eq!(his["last_activity_ms"], s.now(&id).await["created_at"]);
    assert_eq!(his["last_call"], Value::Null);
    s.act(&s.bob, &id, "decline", json!({})).await.is(200);
    let his = listed(&s.bob).await;
    assert_eq!(his["active_call"], Value::Null);
    assert_eq!(his["unread"], 0);
    // Nobody has written here, and still it is more than somebody opened.
    let declined = s.org.get(&format!("/v1/calls/{id}"), &s.bob).await;
    assert_eq!(declined["call"]["state"], "declined");
    assert_eq!(his["last_call"], declined["call"]);
    // So what is decided about it is told to him as well.
    let mut told = s.org.listen(EVENTS, &s.bob, "").await.opened().await;
    let all = json!({"agents_read_chats":"all"});
    let all = s.org.ask("PATCH", "/v1/me/settings", &s.alice).json(all);
    all.await.is(200);
    let event = told.next("dm_updated").await;
    assert_eq!(event.data["room_id"], s.room);
    // A device that began anew since does not know of it.
    let new = s.org.again(&s.carol, "bob", "new", "app").await;
    for lost in [&s.bob, &s.desktop] {
        let path = format!("/v1/devices/{}", lost.device);
        let gone = s.org.ask("DELETE", &path, &s.carol).send("").await;
        assert!(gone.status < 300, "{}", gone.json());
    }
    s.org.post(FRESH, &new, json!({})).await.is(200);
    assert_eq!(listed(&new).await, Value::Null);
    assert_eq!(s.org.get(&s.calls(), &new).await["calls"], json!([]));
    let reply = s.org.read(&format!("/v1/calls/{id}"), &new).await;
    reply.refused(404, "call_not_found");
}

#[tokio::test]
async fn an_older_app_hears_of_calls_only_in_the_words_it_has_a_right_to() {
    let s = Scene::new().await;
    let card = s.org.get("/v1/peers/self/card", &Person::nobody()).await;
    let can = card["capabilities"].as_array().unwrap().clone();
    assert!(can.contains(&json!("calls")) && can.contains(&json!("call_transcripts")));
    let without = Scene::with(false).await;
    let card = without
        .org
        .get("/v1/peers/self/card", &Person::nobody())
        .await;
    let can = card["capabilities"].as_array().unwrap().clone();
    assert!(can.contains(&json!("calls")) && !can.contains(&json!("call_transcripts")));
    // One that does not say what it is reads no direct messages, and has no calls either.
    let old = s.org.again(&s.carol, "alice", "old", "").await;
    s.call(&old, "audio", "n")
        .await
        .refused(403, "app_update_required");
    let id = s.rings().await;
    let reply = s.org.read(&format!("/v1/calls/{id}"), &old).await;
    reply.refused(403, "app_update_required");
}

#[tokio::test]
async fn no_way_in_and_no_word_of_a_call_is_written_where_others_read() {
    let s = Scene::new().await;
    let mut secrets = Vec::new();
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    let made = s.call(&s.alice, "video", "nonce-of-alice").await.is(201);
    let id = text(&made["call"]["call_id"]);
    secrets.push(text(&made["join"]["token"]));
    let answered = s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    secrets.push(text(&answered["join"]["token"]));
    s.there(&id, &[&s.alice, &s.bob]).await;
    s.shows(&s.alice, &id, true).await;
    s.shows(&s.bob, &id, true).await;
    let run = s.records(&id).await;
    secrets.push(text(&run["join"]["token"]));
    secrets.push(sfu::SCRIBE.to_string());
    secrets.push(sfu::SECRET.to_string());
    let job = s.ends(&id, &run).await;
    s.saves(&job, json!({})).await;
    let said = json!({"segments":[segment(&s.bob, 0, 0, "the marigold plan")]});
    s.adds(&s.bob, &id, said).await.is(201);
    for row in s.org.rows() {
        for secret in &secrets {
            assert!(!row.contains(secret), "{row}");
        }
        let (table, _) = row.split_once(':').unwrap();
        // What was said is in the transcript, and in nothing beside it.
        let its_place = ["artifacts", "artifact_revisions", "call_transcripts"].contains(&table);
        assert!(its_place || !row.contains("marigold"), "{row}");
    }
    let log = s.audited().await;
    let actions: Vec<_> = log.iter().map(|entry| text(&entry["action"])).collect();
    for action in [
        "call.start",
        "call.end",
        "call.recording",
        "call.transcript",
    ] {
        assert!(actions.contains(&action.to_string()), "{actions:?}");
    }
    // Nor does the log of actions say what they agreed to.
    let log = json!(log).to_string();
    for word in ["marigold", "consent", "always", "alice and bob"] {
        assert!(!log.contains(word), "{word}: {log}");
    }
}
