//! What an agent asked to be told of.
use super::*;

const ALL: &str = "/v1/events?subscription=all";

fn only(id: &str) -> String {
    format!("{EVENTS}?subscription={id}")
}

/// An event of the stream, and the subscriptions that it is told for.
type Told = (String, Vec<String>);

fn told(event: &str, asked: &[&str]) -> Told {
    let asked = asked.iter().map(|id| id.to_string());
    (event.to_string(), asked.collect())
}

impl Scene {
    async fn subscribe(&self, agent: &str, topics: &[&str], to: Value) -> Value {
        let mut body = json!({"agent_name":agent,"topics":topics});
        merge(&mut body, to);
        self.org.post(SUBSCRIPTIONS, &self.host, body).await.is(201)
    }

    async fn subscribed(&self, agent: &str, topics: &[&str], to: Value) -> String {
        text(&self.subscribe(agent, topics, to).await["subscription"]["id"])
    }

    /// The IDs of what the agents of this Host asked for.
    async fn asked(&self, host: &Person) -> Vec<String> {
        let list = self.org.get(SUBSCRIPTIONS, host).await;
        fields(&list["subscriptions"], "id")
    }
}

/// What the stream says until it comes to something that this subscription is told of a new
/// artifact, which is only made to see that nothing else came.
async fn heard(scene: &Scene, events: &mut Events, mark: &str) -> Vec<Told> {
    let last = scene.publish(&scene.bob, "Mark", json!({})).await;
    let mut heard = Vec::new();
    loop {
        let frame = events.event().await.expect("the mark");
        let asked = frame.data["subscriptions"].as_array().expect("for whom");
        let asked: Vec<_> = asked.iter().map(text).collect();
        if frame.data["artifact_id"] == *last {
            assert_eq!(told(&frame.event, &[mark]), (frame.event, asked));
            return heard;
        }
        heard.push((frame.event, asked));
    }
}

#[tokio::test]
async fn an_agent_is_told_of_what_it_asked_for() {
    let scene = Scene::new().await;
    let Scene {
        bob,
        erin,
        with_bob,
        with_erin,
        ..
    } = &scene;
    let plan = scene.publish(bob, "Plan", json!({})).await;
    let new = scene
        .subscribe("agent-one", &["artifact.created"], json!({"scope":"org"}))
        .await;
    let place = text(&new["cursor"]);
    let new = text(&new["subscription"]["id"]);
    let changed = json!({ "artifact_id": plan });
    let changed = scene
        .subscribed("agent-one", &["artifact.updated"], changed)
        .await;
    let messages = scene
        .subscribed("agent-one", &["dm.message"], json!({}))
        .await;
    let room = json!({ "room_id": with_erin });
    let topics = [
        "dm.message",
        "artifact.updated",
        "artifact.created",
        "call.transcript_ready",
    ];
    let room = scene.subscribed("agent-two", &topics, room).await;

    let mut events = scene.org.listen(ALL, &scene.host, &place).await;
    scene.change(bob, &plan, json!({"content":"Second"})).await;
    let report = scene.publish(bob, "Report", json!({})).await;
    scene
        .change(bob, &report, json!({"content":"Second"}))
        .await;
    scene.say(bob, with_bob, "Hello").await;
    scene.say(erin, with_erin, "Hello").await;
    let shown = json!({"scope": format!("room:{with_erin}")});
    let shown = scene.publish(erin, "Shown", shown).await;
    scene
        .change(erin, &shown, json!({"content":"Second"}))
        .await;
    let expected = [
        told("artifact_updated", &[&changed]),
        told("artifact_created", &[&new]),
        told("room_notice", &[&messages]),
        told("room_notice", &[&room]),
        told("artifact_created", &[&room]),
        told("artifact_updated", &[&room]),
    ];
    assert_eq!(heard(&scene, &mut events, &new).await, expected);

    // What happens while nobody listens is told to whoever goes on from there.
    let place = events.place.clone();
    drop(events);
    scene.say(erin, with_erin, "Are you there?").await;
    let mut events = scene.org.listen(ALL, &scene.host, &place).await;
    let missed = heard(&scene, &mut events, &new).await;
    assert_eq!(missed, [told("room_notice", &[&room])]);

    let mut events = scene.org.listen(&only(&changed), &scene.host, "0").await;
    let frame = events.next("artifact_updated").await;
    let expected = json!([plan, 2, [changed]]);
    let data = &frame.data;
    assert_eq!(
        json!([data["artifact_id"], data["revision"], data["subscriptions"]]),
        expected
    );
}

/// Something that is shared later is as new to an agent as what was made for it.
#[tokio::test]
async fn an_artifact_that_is_opened_to_it_is_new_to_an_agent() {
    let scene = Scene::new().await;
    let private = json!({"scope":"private"});
    let draft = scene.publish(&scene.bob, "Draft", private).await;
    let begin = scene
        .subscribe("agent-one", &["artifact.created"], json!({}))
        .await;
    let mark = text(&begin["subscription"]["id"]);
    let mut events = scene
        .org
        .listen(ALL, &scene.host, &text(&begin["cursor"]))
        .await;
    scene.share(&scene.bob, &draft, &[&scene.alice]).await;
    let new = told("artifact_access_changed", &[&mark]);
    assert_eq!(heard(&scene, &mut events, &mark).await, [new]);
    // What was closed again before anybody could tell of it is not new.
    scene.share(&scene.bob, &draft, &[]).await;
    scene.share(&scene.bob, &draft, &[&scene.alice]).await;
    scene.share(&scene.bob, &draft, &[]).await;
    assert_eq!(heard(&scene, &mut events, &mark).await, []);
}

#[tokio::test]
async fn an_agent_is_not_told_of_what_it_did_itself() {
    let scene = Scene::new().await;
    let Scene {
        alice,
        bob,
        host,
        with_bob,
        ..
    } = &scene;
    let plan = scene.publish(bob, "Plan", json!({})).await;
    let topics = ["artifact.created", "artifact.updated", "dm.message"];
    let begin = scene.subscribe("agent-one", &topics, json!({})).await;
    let one = text(&begin["subscription"]["id"]);
    let two = scene
        .subscribed("agent-two", &["artifact.updated"], json!({}))
        .await;
    let mut events = scene.org.listen(ALL, host, &text(&begin["cursor"])).await;

    let by_one = json!({"content":"Second","updated_by_agent":"agent-one"});
    scene.change(host, &plan, by_one).await;
    scene
        .post(
            host,
            with_bob,
            json!({"body":"Done","from_agent":"agent-one"}),
        )
        .await;
    // What alice does is not what her agent did.
    scene.change(alice, &plan, json!({"content":"Third"})).await;
    scene.say(alice, with_bob, "Thank you").await;
    let expected = [
        told("artifact_updated", &[&two]),
        told("artifact_updated", &[&one, &two]),
        told("room_notice", &[&one]),
    ];
    assert_eq!(heard(&scene, &mut events, &one).await, expected);
}

#[tokio::test]
async fn nobody_asks_for_what_is_closed_to_them() {
    let scene = Scene::new().await;
    let Scene {
        org,
        alice,
        bob,
        erin,
        host,
        with_bob,
        team,
        ..
    } = &scene;
    let private = json!({"scope":"private"});
    let draft = scene.publish(bob, "Draft", private).await;
    let shown = json!({"scope": format!("room:{with_bob}")});
    let shown = scene.publish(bob, "Shown", shown).await;
    let session = org.again(erin, "bob", "bob host", "host").await;
    let (bobs, erins) = (org.host(bob).await, org.host(erin).await);

    let artifact = |id: &str| json!({"topics":["artifact.updated"],"artifact_id":id});
    let room = |id: &str| json!({"topics":["artifact.created"],"room_id":id});
    let scope = |scope: &str| json!({"topics":["artifact.created"],"scope":scope});
    let topics = |topics: &[&str], more: Value| {
        let mut body = json!({ "topics": topics });
        merge(&mut body, more);
        body
    };
    for (who, body, status, code) in [
        (alice, scope("org"), 403, "host_required"),
        (&session, scope("org"), 403, "host_required"),
        (host, artifact(&draft), 403, "forbidden"),
        (host, artifact("art_unknown"), 404, "artifact_not_found"),
        // Another agent of this Host sits there.
        (host, room(with_bob), 403, "room_forbidden"),
        (host, artifact(&shown), 403, "room_forbidden"),
        // It is bob's conversation, and nobody let his agent in.
        (&bobs, room(with_bob), 403, "room_forbidden"),
        (&bobs, artifact(&shown), 403, "room_forbidden"),
        (&erins, room(with_bob), 403, "room_forbidden"),
        (&erins, room(team), 403, "room_forbidden"),
        (&erins, scope("group:engineering"), 403, "forbidden"),
        (host, room("room_unknown"), 404, "room_not_found"),
        (host, scope("private"), 400, "invalid_scope"),
        (host, scope(&format!("room:{team}")), 400, "invalid_scope"),
        (host, topics(&[], json!({})), 400, "invalid_topic"),
        (
            host,
            topics(&["everything"], json!({})),
            400,
            "invalid_topic",
        ),
        // These would never be told anything.
        (
            host,
            topics(&["dm.message"], json!({"scope":"org"})),
            400,
            "invalid_topic",
        ),
        (
            host,
            topics(&["dm.message"], json!({"room_id":team})),
            400,
            "dm_required",
        ),
        (
            host,
            topics(&["artifact.updated"], json!({"scope":"org","room_id":team})),
            400,
            "invalid_subscription",
        ),
    ] {
        let mut asked = json!({"agent_name":"agent-two"});
        merge(&mut asked, body);
        let what = asked.to_string();
        let reply = org.post(SUBSCRIPTIONS, who, asked).await;
        let got = json!([reply.status, reply.json()["error"]]);
        assert_eq!(got, json!([status, code]), "{what}");
    }
    let unnamed = topics(&["artifact.updated"], json!({"agent_name":" "}));
    let unnamed = org.post(SUBSCRIPTIONS, host, unnamed).await;
    unnamed.refused(400, "invalid_agent_name");
    org.read(SUBSCRIPTIONS, alice)
        .await
        .refused(403, "host_required");
    org.read(ALL, alice).await.refused(403, "host_required");
    for who in [host, &bobs, &erins] {
        assert_eq!(scene.asked(who).await, Vec::<String>::new());
    }
}

#[tokio::test]
async fn an_agent_hears_nothing_of_what_was_taken_back() {
    let scene = Scene::new().await;
    let Scene {
        alice,
        bob,
        erin,
        with_erin,
        ..
    } = &scene;
    let private = json!({"scope":"private"});
    let draft = scene.publish(bob, "Draft", private).await;
    scene.share(bob, &draft, &[alice]).await;
    let plan = json!({"scope":"group:engineering"});
    let plan = scene.publish(bob, "Plan", plan).await;
    let begin = scene
        .subscribe("agent-one", &["artifact.created"], json!({"scope":"org"}))
        .await;
    let mark = text(&begin["subscription"]["id"]);
    let named = json!({ "artifact_id": draft });
    let named = scene
        .subscribed("agent-one", &["artifact.updated"], named)
        .await;
    let group = json!({"scope":"group:engineering"});
    let group = scene
        .subscribed("agent-one", &["artifact.updated"], group)
        .await;
    let seat = scene.seat(with_erin, "agent-one", "new").await;
    let room = json!({ "room_id": with_erin });
    let room = scene.subscribed("agent-one", &["dm.message"], room).await;
    let mut events = scene
        .org
        .listen(ALL, &scene.host, &text(&begin["cursor"]))
        .await;

    scene.change(bob, &draft, json!({"content":"Second"})).await;
    scene.change(bob, &plan, json!({"content":"Second"})).await;
    scene.say(erin, with_erin, "Hello").await;
    let expected = [
        told("artifact_updated", &[&named]),
        told("artifact_updated", &[&group]),
        told("room_notice", &[&room]),
    ];
    assert_eq!(heard(&scene, &mut events, &mark).await, expected);

    scene.share(bob, &draft, &[]).await;
    scene.org.sql(&format!(
        "DELETE FROM group_members WHERE user_id = '{}'",
        alice.id
    ));
    scene.delete(erin, &seat).await;
    scene.change(bob, &draft, json!({"content":"Third"})).await;
    scene.change(bob, &plan, json!({"content":"Third"})).await;
    scene.say(erin, with_erin, "Is it gone?").await;
    assert_eq!(heard(&scene, &mut events, &mark).await, []);
    // What an agent asked for in a room ends with its seat, and does not begin again with another.
    assert_eq!(scene.asked(&scene.host).await, [&*mark, &named, &group]);
    scene.seat(with_erin, "agent-one", "all").await;
    scene.say(erin, with_erin, "Welcome back").await;
    assert_eq!(heard(&scene, &mut events, &mark).await, []);

    scene.org.offboard(erin, alice).await;
    let left = scene.org.look("SELECT count(*) FROM event_subscriptions");
    assert_eq!(left, 0);
}

#[tokio::test]
async fn an_agent_asks_for_a_thing_once_and_no_other_host_sees_it() {
    let scene = Scene::new().await;
    let Scene { org, host, .. } = &scene;
    let begin = scene
        .subscribe("agent-one", &["artifact.created"], json!({"scope":"org"}))
        .await;
    let id = text(&begin["subscription"]["id"]);
    let again = json!({"agent_name":"agent-one","scope":"org",
        "topics":["artifact.updated","artifact.created","artifact.updated"]});
    let again = org.post(SUBSCRIPTIONS, host, again).await.is(200);
    let mut expected = begin["subscription"].clone();
    expected["topics"] = json!(["artifact.created", "artifact.updated"]);
    assert_eq!(again["subscription"], expected);
    let list = org.get(SUBSCRIPTIONS, host).await;
    assert_eq!(list, json!({ "subscriptions": [expected] }));
    // Another agent asks for itself.
    let other = scene
        .subscribed("agent-two", &["artifact.created"], json!({"scope":"org"}))
        .await;
    assert_ne!(other, id);

    let path = format!("{SUBSCRIPTIONS}/{id}");
    let another = org.host(&scene.alice).await;
    assert_eq!(scene.asked(&another).await, Vec::<String>::new());
    let code = "subscription_not_found";
    org.ask("DELETE", &path, &another)
        .send("")
        .await
        .refused(404, code);
    org.read(&only(&id), &another).await.refused(404, code);

    let mut events = org.listen(&only(&id), host, "").await.opened().await;
    scene.delete(host, &path).await;
    events.ended().await;
    org.ask("DELETE", &path, host)
        .send("")
        .await
        .refused(404, code);
    org.read(&only(&id), host).await.refused(404, code);
    assert_eq!(scene.asked(host).await, [other]);
}
