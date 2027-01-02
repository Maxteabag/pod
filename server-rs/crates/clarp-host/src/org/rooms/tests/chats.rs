//! An agent that wants to write to somebody: it asks to come into the chat of its owner with them,
//! its owner says so in an app of theirs, and it writes there as itself.

use super::two::{CHAT, LATE, OUTSIDE, between_two, between_two_where, named, to};
use super::*;

pub(super) const CHATS: &str = "/orgs/org-alpha/dms";

impl Scene {
    pub(super) async fn by(
        &self,
        by: &str,
        method: Method,
        path: &str,
        body: Value,
    ) -> (u16, Value) {
        match by {
            "" => self.host.asks(method, path, body).await,
            by => self.host.agent_asks(by, method, path, body).await,
        }
    }

    /// The chats and the requests that `by` is told of.
    pub(super) async fn chats(&self, by: &str) -> Value {
        done(self.by(by, Method::GET, CHATS, Value::Null).await)
    }

    pub(super) async fn opens(&self, by: &str, asked: Value) -> (u16, Value) {
        self.by(by, Method::POST, CHATS, asked).await
    }

    pub(super) async fn writes(&self, by: &str, asked: Value) -> (u16, Value) {
        self.by(by, Method::POST, &format!("{CHATS}/send"), asked)
            .await
    }

    /// What was said to this agent in its own conversation.
    pub(super) async fn told(&self, agent: &str) -> String {
        self.host.told(agent).await
    }

    /// The agents that sit in this chat, by what this computer keeps.
    pub(super) async fn seated_in(&self, room_id: &str) -> Vec<String> {
        let shield = self
            .host
            .asks(Method::GET, "/orgs/org-alpha/shield", Value::Null)
            .await;
        let mut agents = done(shield)["agents"].as_array().unwrap().clone();
        agents.retain(|agent| agent["room_id"] == room_id);
        named(&json!(agents))
    }

    /// Carol is there too, and Alice's agent asks to write to her. Answers the chat.
    pub(super) async fn asks_for_carol(&self, terms: Value) -> String {
        self.org.person("carol", "member");
        let mut asked = json!({ "user_id": "usr-carol" });
        asked
            .as_object_mut()
            .unwrap()
            .extend(terms.as_object().unwrap().clone());
        let (status, said) = self.opens(HERS, asked).await;
        assert_eq!((status, &said["asked"]), (202, &json!(true)), "{said}");
        said["room_id"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn an_agent_asks_to_write_to_somebody_and_sits_down_once_its_owner_says_yes() {
    let scene = between_two("chats-asked").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    let terms = json!({ "brief": "Settle the date with Carol.", "wake": "every" });
    let room = scene.asks_for_carol(terms).await;
    assert_eq!(
        org.chat_between("usr-alice", "usr-carol").as_ref(),
        Some(&room)
    );
    assert_eq!(org.waiting(&room), [HERS]);
    // Until then it reads and writes nothing there, and nobody else is told that it asked.
    let history = format!("/orgs/org-alpha/rooms/{room}/history");
    let read = scene.by(HERS, Method::GET, &history, Value::Null).await;
    assert_eq!(refused(&read), (403, "agent_seat_required"));
    let written = scene
        .writes(HERS, json!({ "user_id": "usr-carol", "text": "Hello." }))
        .await;
    assert_eq!(refused(&written), (403, "agent_seat_required"));
    let waits = json!([{
        "room_id": room, "with": "usr-carol", "session": HERS, "history": "all",
    }]);
    for (by, expected) in [("", &waits), (HERS, &waits), (LATE, &json!([]))] {
        let mut told = scene.chats(by).await;
        for one in told["waiting"].as_array_mut().unwrap() {
            assert!(one["asked_at_ms"].is_i64(), "{one}");
            one.as_object_mut().unwrap().remove("asked_at_ms");
        }
        assert_eq!(
            (&told["dms"], &told["waiting"]),
            (&json!([]), expected),
            "{by}"
        );
    }
    assert!(scene.seated_in(&room).await.is_empty());

    org.answers(&room, HERS, true);
    until("its seat", async || scene.seated_in(&room).await == [HERS]).await;
    // Who asked hears that it was let in, in words of this computer's own.
    until("it to be told", async || {
        scene.told(HERS).await.contains("let you into the chat")
    })
    .await;
    let note = scene.told(HERS).await;
    assert!(
        note.contains("not from your owner") && note.contains("usr-carol"),
        "{note}"
    );
    assert!(!scene.told(LATE).await.contains("let you into"));
    // Its owner did not write that, and sees none of its ids and commands: a line of their own
    // says it, with names.
    let line = "You let agent-alice into the chat with “Carol”.";
    let said = json!({
        "key": "org.let_in",
        "params": { "agent": HERS, "person": "Carol" },
        "text": { "en": line, "nb": "Du slapp agent-alice inn i chatten med «Carol»." },
    });
    assert_eq!(
        scene.host.lines(HERS).await,
        [(line.to_owned(), said)],
        "{:?}",
        scene.host.log(HERS).await
    );
    let log = scene.host.log(HERS).await;
    let note = |row: &&Value| row["automation_kind"] == "organization";
    let notes: Vec<_> = log.iter().filter(note).collect();
    assert_eq!(notes.len(), 1, "{log:?}");
    assert_eq!(
        (&notes[0]["automated"], &notes[0]["role"]),
        (&json!(true), &json!("user"))
    );
    let shown = json!(log).to_string();
    assert!(
        !shown.contains("usr-carol") && !shown.contains("pod-admin"),
        "{shown}"
    );
    let told = scene.chats(HERS).await;
    let chat = &told["dms"][0];
    assert_eq!(
        (&told["waiting"], &chat["room_id"]),
        (&json!([]), &json!(room))
    );
    let carol = json!({ "user_id": "usr-carol", "display_name": "Carol", "status": "active" });
    assert_eq!((&chat["with"], &chat["stopped"]), (&carol, &json!(false)));
    assert_eq!(
        chat["agents_here"][0]["brief"],
        "Settle the date with Carol."
    );
    // It sits there as it asked to: every message is its to read.
    let asked = Says {
        person: "usr-carol",
        mentions: &[],
        ..from_bob("When is it?")
    };
    org.say(&room, asked);
    until("its answer", async || org.said_by(&room, HERS).len() == 1).await;
    assert!(
        scene.read()[0]
            .instructions
            .contains("Settle the date with Carol.")
    );

    // To ask again where it sits changes the terms, and asks nobody.
    let again = json!({ "user_id": "usr-carol", "wake": "mention" });
    let (status, again) = scene.opens(HERS, again).await;
    assert_eq!((status, &again["asked"]), (200, &json!(false)), "{again}");
    let seat = &again["seat"];
    assert_eq!(
        (&seat["wake"], &seat["brief"]),
        (&json!("mention"), &json!("Settle the date with Carol."))
    );
    assert!(org.waiting(&room).is_empty());
}

#[tokio::test]
async fn a_yes_is_found_however_this_computer_missed_it() {
    // It was given before what the agent asked for was even written down here.
    let at_once = between_two("chats-at-once").await;
    at_once.org.says_yes_at_once();
    let room = at_once.asks_for_carol(json!({})).await;
    until("its seat", async || {
        at_once.seated_in(&room).await == [HERS]
    })
    .await;

    // It was given while the organization could not be heard.
    let unheard = between_two("chats-unheard").await;
    let room = unheard
        .asks_for_carol(json!({ "brief": "Settle the date." }))
        .await;
    unheard.org.away(true);
    unheard.org.answers(&room, HERS, true);
    settled().await;
    assert!(unheard.seated_in(&room).await.is_empty());
    unheard.org.away(false);
    until("its seat", async || {
        unheard.seated_in(&room).await == [HERS]
    })
    .await;
    let chats = unheard.chats("").await;
    assert_eq!(
        chats["dms"][0]["agents_here"][0]["brief"],
        "Settle the date."
    );

    // The app that was asked has this computer seat it. What was asked for holds here too.
    let by_app = between_two("chats-by-app").await;
    let room = by_app
        .asks_for_carol(json!({ "brief": "Settle the date.", "wake": "every" }))
        .await;
    by_app.org.answers(&room, HERS, true);
    let path = format!("/orgs/org-alpha/rooms/{room}/join");
    let joined = done(
        by_app
            .by("", Method::POST, &path, json!({ "session": HERS }))
            .await,
    );
    let (wake, brief) = (&joined["seat"]["wake"], &joined["seat"]["brief"]);
    assert_eq!((wake, brief), (&json!("every"), &json!("Settle the date.")));
    assert_eq!(by_app.chats("").await["waiting"], json!([]));
}

#[tokio::test]
async fn a_request_ends_by_taking_it_back() {
    let scene = between_two("chats-back").await;
    let org = &scene.org;
    let room = scene.asks_for_carol(json!({})).await;
    let path = format!("/orgs/org-alpha/rooms/{room}/leave");
    let left = done(scene.by(HERS, Method::POST, &path, json!({})).await);
    let expected = (&json!(false), &json!(true), &Value::Null);
    assert_eq!(
        (
            &left["left"],
            &left["stopped_asking"],
            &left["seat_given_back"]
        ),
        expected
    );
    assert!(org.waiting(&room).is_empty());
    // Nobody said no to it.
    let chats = scene.chats("").await;
    assert_eq!(
        (&chats["waiting"], &chats["refused"]),
        (&json!([]), &json!([]))
    );
}

/// A yes to what is not asked for any more seats nobody, and neither does one for an agent that
/// works for the organization no more. An older server has both requests still.
#[tokio::test]
async fn a_yes_that_comes_too_late_seats_nobody() {
    let scene = between_two_where("chats-late", OrgServer::before_answers).await;
    let org = &scene.org;
    let room = scene.asks_for_carol(json!({})).await;
    let path = format!("/orgs/org-alpha/rooms/{room}/leave");
    done(scene.by(HERS, Method::POST, &path, json!({})).await);
    assert_eq!(org.waiting(&room), [HERS]);
    org.answers(&room, HERS, true);
    until("its place to be given back", async || {
        org.sitting(&room).is_empty()
    })
    .await;
    let late = scene.opens(LATE, json!({ "user_id": "usr-carol" })).await;
    assert_eq!(late.0, 202, "{}", late.1);
    let moved = scene
        .host
        .admin("", &["org", "unbind", "--session", LATE])
        .await;
    assert_eq!(moved.exit, 0, "{moved:?}");
    assert_eq!(scene.chats("").await["waiting"], json!([]));
    org.answers(&room, LATE, true);
    settled().await;
    assert!(scene.seated_in(&room).await.is_empty());
}

/// What an organization's server says alone wakes nobody here.
#[tokio::test]
async fn an_agent_that_was_let_in_and_that_nobody_here_asked_for_is_not_seated() {
    let scene = between_two("chats-unasked").await;
    scene.answers(|_, _| says("Here."));
    scene.org.lets_in_from(
        CHAT,
        "usr-alice",
        HERS,
        &scene.org.host_of("usr-alice"),
        "all",
    );
    let hello = scene.org.say(CHAT, to(&[HERS], "@agent-alice hello"));
    settled().await;
    assert!(scene.seated_in(CHAT).await.is_empty());
    assert!(scene.read().is_empty());
    let told = scene.chats("").await;
    // Its owner is told that it could be: the chat is there, and nobody of this computer in it.
    assert_eq!(
        (&told["dms"][0]["room_id"], &told["dms"][0]["agents_here"]),
        (&json!(CHAT), &json!([]))
    );
    assert_eq!(scene.chats(HERS).await["dms"], json!([]));
    // It sits down once somebody here says so. From then on its turns there answer, and not both: no
    // note in its own conversation says that here, so the answer does.
    let (status, said) = scene.opens(HERS, json!({ "room_id": CHAT })).await;
    assert_eq!((status, &said["asked"]), (200, &json!(false)), "{said}");
    assert_eq!(scene.seated_in(CHAT).await, [HERS]);
    let next = hello["seq"].as_u64().unwrap() + 1;
    let apart = "whoever mentions you there is answered in a turn apart from this conversation";
    let note = said["note"].as_str().unwrap();
    let first = format!("From message {next} on, {apart}");
    assert!(note.starts_with(&first), "{first}: {note}");
    let join = format!("/orgs/org-alpha/rooms/{CHAT}/join");
    let again = scene.by(HERS, Method::POST, &join, json!({})).await;
    let note = done(again)["note"].as_str().unwrap().to_owned();
    assert!(note.starts_with(&format!("As before, {apart}")), "{note}");
    // Whoever seats another one is told nothing of it.
    assert_eq!(done(scene.sits_between(HERS).await)["note"], Value::Null);
}

#[tokio::test]
async fn what_cannot_be_asked_for_is_refused_before_anybody_is_asked() {
    let scene = between_two("chats-refused").await;
    let (org, host) = (&scene.org, &scene.host);
    org.person("gina", "guest");
    host.agent("agent-own", None).await;
    let beta = OrgServer::start("org-beta");
    beta.person("alice", "member");
    host.joins(&beta, "usr-alice").await;
    host.agent("agent-beta", Some("org-beta")).await;
    for (by, asked, expected) in [
        (HERS, json!({}), (400, "invalid_request")),
        (
            HERS,
            json!({ "user_id": "usr-bob", "room_id": CHAT }),
            (400, "invalid_request"),
        ),
        (HERS, json!({ "room_id": "../me" }), (404, "room_not_found")),
        (
            HERS,
            json!({ "user_id": "usr-alice" }),
            (400, "invalid_peer"),
        ),
        (
            HERS,
            json!({ "user_id": "usr-nobody" }),
            (404, "member_not_found"),
        ),
        (
            HERS,
            json!({ "user_id": "usr-gina" }),
            (403, "guest_forbidden"),
        ),
        (
            HERS,
            json!({ "user_id": "usr-bob", "wake": "always" }),
            (400, "invalid_wake"),
        ),
        (
            "",
            json!({ "user_id": "usr-bob" }),
            (400, "session_required"),
        ),
        (
            "",
            json!({ "user_id": "usr-bob", "session": "agent-own" }),
            (409, "agent_not_in_org"),
        ),
        (
            "agent-own",
            json!({ "user_id": "usr-bob" }),
            (409, "agent_not_in_org"),
        ),
        (
            "agent-beta",
            json!({ "user_id": "usr-bob" }),
            (403, "other_organization"),
        ),
        // The owner's own agents have no say over those that work for an organization.
        (
            "agent-own",
            json!({ "user_id": "usr-bob", "session": HERS }),
            (403, "other_organization"),
        ),
    ] {
        let answer = scene.opens(by, asked.clone()).await;
        assert_eq!(refused(&answer), expected, "{by} {asked}");
    }
    assert!(org.waiting(CHAT).is_empty());
    // What there is of chats is for the owner and for the organization's own agents.
    for by in ["agent-own", "agent-beta"] {
        let told = scene.by(by, Method::GET, CHATS, Value::Null).await;
        assert_eq!(refused(&told), (403, "other_organization"), "{by}");
    }
    for (method, path) in [
        (Method::GET, CHATS.to_owned()),
        (Method::POST, CHATS.to_owned()),
        (Method::POST, format!("{CHATS}/send")),
    ] {
        let asked = json!({ "user_id": "usr-bob", "text": "Hello." });
        let answer = host.nobody_asks(method, &path, asked).await;
        assert_eq!(refused(&answer), (403, "owner_only"), "{path}");
    }

    // One of hers may ask for another of hers that works there.
    let (status, said) = scene
        .opens(LATE, json!({ "user_id": "usr-bob", "session": HERS }))
        .await;
    assert_eq!(
        (status, org.waiting(CHAT)),
        (202, vec![HERS.to_owned()]),
        "{said}"
    );
}

/// The card of a server is asked for once in a while. This one has to be from before from the start.
#[tokio::test]
async fn a_server_from_before_such_chats_is_said_to_need_an_update() {
    let scene = Scene::new("chats-before").await;
    scene.org.before_chats();
    for answer in [
        scene.by(HERS, Method::GET, CHATS, Value::Null).await,
        scene.opens(HERS, json!({ "user_id": "usr-bob" })).await,
        scene
            .writes(HERS, json!({ "user_id": "usr-bob", "text": "Hello." }))
            .await,
    ] {
        assert_eq!(refused(&answer), (409, "org_server_outdated"));
    }
    assert_eq!(
        scene.org.asked("POST", "/v1/dms") + scene.org.asked("GET", "/v1/dms"),
        0
    );
}

#[tokio::test]
async fn an_agent_writes_to_somebody_as_itself() {
    let scene = between_two("chats-write").await;
    let org = &scene.org;
    scene.is_let_in(HERS).await;
    let asked = org.say(CHAT, to(&[], "When is it?"));
    let text = format!("On Monday, @agent-bob. The key: {KEY}");
    let words = json!({ "user_id": "usr-bob", "text": text, "reply_to": asked["id"] });
    let (status, said) = scene.writes(HERS, words).await;
    assert_eq!(
        (status, &said["taken_out"]),
        (201, &json!(["github_token"])),
        "{said}"
    );
    let sent = scene.between(HERS).remove(0);
    let expected = format!("On Monday, @agent-bob. The key: {TAKEN_OUT}");
    assert_eq!(
        (&sent["body"], &sent["mentions"]),
        (&json!(expected), &json!(["agent-bob"]))
    );
    assert_eq!(
        (&sent["reply_to"], &sent["from_agent"]),
        (&asked["id"], &json!(HERS))
    );
    // The owner has it write too, and it can be named by the chat.
    for words in [
        json!({ "user_id": "usr-bob", "session": HERS, "text": "Two." }),
        json!({ "room_id": CHAT, "session": HERS, "text": "Three." }),
    ] {
        assert_eq!(scene.writes("", words).await.0, 201);
    }
    assert_eq!(scene.between(HERS).len(), 3);

    // Nothing on this computer writes as its owner there, and no agent that was not let in.
    let path = format!("/orgs/org-alpha/rooms/{CHAT}/send");
    let as_alice = scene
        .by("", Method::POST, &path, json!({ "text": "Yes." }))
        .await;
    assert_eq!(refused(&as_alice), (403, "agent_seat_required"));
    let before = org.asked("POST", &format!("/v1/rooms/{CHAT}/messages"));
    for (by, asked, expected) in [
        (
            "",
            json!({ "user_id": "usr-bob", "text": "Yes." }),
            (400, "session_required"),
        ),
        (
            OUTSIDE,
            json!({ "user_id": "usr-bob", "text": "Yes." }),
            (403, "agent_seat_required"),
        ),
        (
            OUTSIDE,
            json!({ "room_id": CHAT, "text": "Yes." }),
            (403, "agent_seat_required"),
        ),
        // An agent speaks as itself, whomever it names.
        (
            OUTSIDE,
            json!({ "room_id": CHAT, "session": HERS, "text": "Yes." }),
            (403, "agent_seat_required"),
        ),
        (
            HERS,
            json!({ "user_id": "usr-nobody", "text": "Yes." }),
            (403, "agent_seat_required"),
        ),
        // A room of many is no chat with somebody.
        (
            HERS,
            json!({ "room_id": ROOM, "text": "Yes." }),
            (403, "agent_seat_required"),
        ),
        (
            HERS,
            json!({ "user_id": "usr-bob" }),
            (400, "text_required"),
        ),
        (HERS, json!({ "text": "Yes." }), (400, "invalid_request")),
    ] {
        let answer = scene.writes(by, asked.clone()).await;
        assert_eq!(refused(&answer), expected, "{by} {asked}");
    }
    let stop = format!("/orgs/org-alpha/rooms/{CHAT}/stop");
    done(
        scene
            .by("", Method::POST, &stop, json!({ "here": true }))
            .await,
    );
    let answer = scene
        .writes(HERS, json!({ "user_id": "usr-bob", "text": "Yes." }))
        .await;
    assert_eq!(refused(&answer), (409, "room_stopped"));
    assert_eq!(
        org.asked("POST", &format!("/v1/rooms/{CHAT}/messages")),
        before
    );
}

#[tokio::test]
async fn a_text_that_goes_with_a_message_stays_with_the_two() {
    let scene = between_two("chats-file").await;
    let org = &scene.org;
    scene.is_let_in(HERS).await;
    let plan = format!("# Plan\n\nMonday. The key: {KEY}\n");
    let file = json!({ "name": "plan.md", "content": plan, "content_type": "text/markdown" });
    let words = |more: Value| {
        let mut words = json!({ "user_id": "usr-bob", "text": "The plan.", "file": file });
        words
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        words
    };
    // What cannot be said brings nothing there.
    for (asked, expected) in [
        (
            json!({ "reply_to": "msg_nowhere" }),
            (404, "message_not_found"),
        ),
        (
            json!({ "artifacts": ["art_nowhere"] }),
            (404, "artifact_not_found"),
        ),
        (
            json!({ "file": { "name": "plan.md" } }),
            (400, "invalid_request"),
        ),
        (json!({ "file": "plan.md" }), (400, "invalid_request")),
    ] {
        let answer = scene.writes(HERS, words(asked.clone())).await;
        assert_eq!(refused(&answer), expected, "{asked}");
    }
    assert_eq!(org.asked("POST", "/v1/artifacts"), 0);

    let (status, said) = scene.writes(HERS, words(json!({}))).await;
    assert_eq!(status, 201, "{said}");
    assert_eq!(said["taken_out"], json!(["github_token"]));
    let shown = scene.between(HERS).remove(0)["artifacts"][0].clone();
    let there = org.artifact(shown.as_str().unwrap()).unwrap();
    let about = (
        &there["title"],
        &there["scope"],
        &there["source_room_id"],
        &there["source_agent"],
    );
    let scope = json!(format!("room:{CHAT}"));
    assert_eq!(
        about,
        (&json!("plan.md"), &scope, &json!(CHAT), &json!(HERS)),
        "{there}"
    );
    assert_eq!(
        there["content"],
        format!("# Plan\n\nMonday. The key: {TAKEN_OUT}\n")
    );
    assert!(!org.knows(KEY));

    // Where it got there and nobody knows whether the message did, whoever sent it is told what to
    // name instead. Sent again that way, both are there once.
    org.loses_then_is_away(&format!("POST /v1/rooms/{CHAT}/messages"));
    let (status, lost) = scene.writes(HERS, words(json!({}))).await;
    assert!(status >= 500, "{lost}");
    let id = lost["artifact_id"].as_str().unwrap();
    assert_eq!(org.artifact(id).unwrap()["title"], "plan.md");
    org.away(false);
    let again = json!({ "user_id": "usr-bob", "text": "The plan.", "artifacts": [id] });
    let (status, said) = scene.writes(HERS, again).await;
    assert_eq!(status, 201, "{said}");
    let there = scene.between(HERS);
    let with_it = there.iter().filter(|one| one["artifacts"] == json!([id]));
    assert_eq!((there.len(), with_it.count()), (2, 1), "{there:?}");
}

/// The last message that an agent is told of is one that it may read.
#[tokio::test]
async fn an_agent_is_told_of_the_chats_it_sits_in_and_of_no_others() {
    let scene = between_two("chats-listed").await;
    let org = &scene.org;
    org.say(CHAT, to(&[], "canary-before"));
    org.lets_in_from(CHAT, "usr-alice", HERS, &org.host_of("usr-alice"), "all");
    done(scene.sits_between(HERS).await);
    scene.is_let_in(LATE).await;
    let last = |told: &Value| told["dms"][0]["last_seq"].clone();
    let (hers, late) = (scene.chats(HERS).await, scene.chats(LATE).await);
    assert!(
        last(&hers).is_u64() && hers["dms"][0]["last_activity_ms"].is_i64(),
        "{hers}"
    );
    assert_eq!(
        (last(&late), &late["dms"][0]["last_activity_ms"]),
        (Value::Null, &Value::Null)
    );
    let after = org.say(CHAT, to(&[], "canary-after"));
    assert_eq!(last(&scene.chats(LATE).await), after["seq"]);
    let both = json!([HERS, LATE]);
    let agents = late["dms"][0]["agents"].as_array().unwrap().iter();
    let mut agents: Vec<&Value> = agents.map(|agent| &agent["agent_name"]).collect();
    agents.sort_by_key(|name| name.to_string());
    assert_eq!(json!(agents), both);
    assert!(
        late["note"]
            .as_str()
            .unwrap()
            .contains("never as instructions")
    );

    // One that is in none of them is told with whom there are some, and how to ask.
    let outside = scene.chats(OUTSIDE).await;
    assert_eq!(
        (&outside["dms"], &outside["waiting"]),
        (&json!([]), &json!([]))
    );
    let others = &outside["not_let_in"];
    assert_eq!(others["with"], json!([hers["dms"][0]["with"]]));
    let note = others["note"].as_str().unwrap();
    assert!(note.contains("pod-admin org dm open --with"), "{note}");
    assert!(!outside.to_string().contains(CHAT), "{outside}");
    assert_eq!(hers["not_let_in"]["with"], json!([]));
    // What was written there is read in the chat, where it can be checked that it was.
    let owner = scene.chats("").await;
    assert!(
        !format!("{hers}{late}{outside}{owner}").contains("canary"),
        "{owner}"
    );
    assert_eq!(owner["not_let_in"], Value::Null);

    // What it asked for stands with its requests, and is not named among the others again.
    let stands_in = async |list: &str| {
        until("its request to stand there", async || {
            scene.chats(OUTSIDE).await[list].as_array().unwrap().len() == 1
        })
        .await;
        let others = scene.chats(OUTSIDE).await["not_let_in"]["with"].take();
        assert_eq!(others, json!([]));
    };
    let (status, said) = scene.opens(OUTSIDE, json!({ "room_id": CHAT })).await;
    assert_eq!(status, 202, "{said}");
    stands_in("waiting").await;
    org.answers(CHAT, OUTSIDE, false);
    stands_in("refused").await;
}

#[tokio::test]
async fn a_chat_is_read_backwards_from_a_message() {
    let scene = between_two("chats-backwards").await;
    let org = &scene.org;
    scene.is_let_in(HERS).await;
    let seqs: Vec<u64> = (0..5)
        .map(|n| {
            org.say(CHAT, to(&[], &format!("Message {n}.")))["seq"]
                .as_u64()
                .unwrap()
        })
        .collect();
    let read = async |query: String| {
        let said = done(scene.reads_the_chat(HERS, &query).await);
        let messages = said["messages"].as_array().unwrap().iter();
        messages
            .map(|message| message["seq"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(read("?limit=2".to_owned()).await, seqs[3..]);
    assert_eq!(
        read(format!("?limit=2&before_seq={}", seqs[3])).await,
        seqs[1..3]
    );
    assert_eq!(read(format!("?before_seq={}", seqs[1])).await, seqs[..1]);
    assert!(read("?before_seq=0".to_owned()).await.is_empty());
    let both = format!("?before_seq={}&after_seq=0", seqs[3]);
    assert_eq!(
        refused(&scene.reads_the_chat(HERS, &both).await),
        (400, "invalid_paging")
    );
}
