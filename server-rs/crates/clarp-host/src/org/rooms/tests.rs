//! The rooms, with an organization's server beside them: what wakes an agent there, what its
//! model is given to read, what goes out, and what ends it.

mod before;
mod calls;
mod chats;
mod contact;
mod goes_along;
mod limits;
mod missed;
mod moved;
mod older;
mod places;
mod printed;
mod record;
mod recordings;
mod refused;
mod shield;
mod two;
mod working;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::Method;
use clarp_backend::Reading;
use clarp_org::{Asked, RoomAnswer};
use clarp_protocol::requests::CreateAgentRequest;
use serde_json::{Value, json};

use crate::org::testing::{Host, OrgServer, PATIENCE, Printed, Says, done, settled, until};

const HERS: &str = "agent-alice";
const ROOM: &str = "room-shared";
/// What stands in her agent's own conversation and in how it is told to be, and nowhere else.
const PRIVATE: &str = "canary-private";
/// Something that must not leave a computer, and what stands there instead.
const KEY: &str = "ghp_1234567890abcdefghij";
const TAKEN_OUT: &str = "[REDACTED:GITHUB_TOKEN]";

/// Alice's Host, with an agent of hers that sits in a room with Bob.
struct Scene {
    host: Host,
    org: OrgServer,
    /// What the model was given to read, the first time first.
    read: Arc<Mutex<Vec<Reading>>>,
}

/// What a request was refused with.
fn refused((status, said): &(u16, Value)) -> (u16, &str) {
    (*status, said["error"].as_str().unwrap_or_default())
}

fn says(reply: &str) -> RoomAnswer {
    RoomAnswer {
        reply: reply.to_string(),
        actions: Vec::new(),
    }
}

/// What a model answers that wants something done before it says anything.
fn wants(name: &str, target: &str, title: &str, content: &str) -> RoomAnswer {
    let asked = Asked {
        name: name.to_string(),
        target: target.to_string(),
        title: title.to_string(),
        content: content.to_string(),
    };
    RoomAnswer {
        reply: String::new(),
        actions: vec![asked],
    }
}

/// An answer as a model prints it.
fn in_json(answer: &RoomAnswer) -> String {
    serde_json::to_string(answer).unwrap()
}

/// Something Bob says to her agent.
fn from_bob(body: &str) -> Says<'_> {
    Says {
        person: "usr-bob",
        body,
        mentions: &[HERS],
        ..Says::default()
    }
}

impl Scene {
    async fn new(name: &str) -> Self {
        let org = OrgServer::start("org-alpha");
        for who in ["alice", "bob"] {
            org.person(who, "member");
        }
        org.policy(|policy| {
            let rule = json!({
                "id": "tone", "text": "Answer in full sentences.", "enforcement": "instruction",
            });
            policy.insert("org_rules".into(), json!([rule]));
        });
        org.room(ROOM, &["usr-alice", "usr-bob"], &[]);
        let host = Host::new(name).await;
        host.sets_its_clock();
        host.joins(&org, "usr-alice").await;
        let asked = CreateAgentRequest {
            name: HERS.to_string(),
            backend: Some("claude".to_string()),
            org_id: Some("org-alpha".to_string()),
            personality: Some(format!("You keep {PRIVATE} to yourself.")),
            ..CreateAgentRequest::default()
        };
        host.app.fleet.create(asked).await.unwrap().unwrap();
        // It had its turn, so that what follows is not the first thing it hears.
        host.agent_asks(HERS, Method::GET, "/server-info", Value::Null)
            .await;
        host.tells(HERS, &format!("Remember {PRIVATE}.")).await;
        let scene = Self {
            host,
            org,
            read: Arc::default(),
        };
        scene.sits(json!({})).await;
        scene
    }

    /// Has her agent sit in the room on these terms.
    async fn sits(&self, mut terms: Value) {
        terms["session"] = json!(HERS);
        let path = format!("/orgs/org-alpha/rooms/{ROOM}/join");
        done(self.host.asks(Method::POST, &path, terms).await);
    }

    /// Her agent's seat as it is shown, and nothing where it sits there no more.
    async fn seat(&self) -> Value {
        let rooms = self
            .host
            .asks(Method::GET, "/orgs/org-alpha/rooms", Value::Null)
            .await;
        let rooms = done(rooms)["rooms"].clone();
        let mut rooms = rooms.as_array().unwrap().iter();
        rooms.find(|room| room["room_id"] == ROOM).unwrap()["agents_here"][0].clone()
    }

    async fn halted_by(&self, by: Value) {
        let what = format!("a halt by {by}");
        until(&what, async || self.seat().await["stopped_by"] == by).await;
    }

    /// Has the model answer so from here on: `answer` is given what it reads, and how often it
    /// read something before.
    fn answers(&self, answer: impl Fn(&Reading, usize) -> RoomAnswer + Send + Sync + 'static) {
        self.prints(move |reading, before| in_json(&answer(reading, before)));
    }

    /// The same, with what it prints letter for letter.
    fn prints(&self, printed: impl Fn(&Reading, usize) -> String + Send + Sync + 'static) {
        self.read.lock().unwrap().clear();
        let read = self.read.clone();
        let script = move |reading: &Reading| {
            let before = {
                let mut read = read.lock().unwrap();
                read.push(reading.clone());
                read.len() - 1
            };
            printed(reading, before)
        };
        *self.host.app.org.rooms().scripted.lock().unwrap() = Some(Arc::new(script));
    }

    fn read(&self) -> Vec<Reading> {
        self.read.lock().unwrap().clone()
    }

    fn bob(&self, body: &str) -> Value {
        self.org.say(ROOM, from_bob(body))
    }

    /// What her agent said in the room.
    fn said(&self) -> Vec<Value> {
        self.org.said_by(ROOM, HERS)
    }

    /// Waits until her agent has said this much in the room, and answers what it said last.
    async fn answered(&self, count: usize) -> Value {
        until("the answer in the room", async || {
            self.said().len() >= count
        })
        .await;
        let mut said = self.said();
        assert_eq!(said.len(), count, "{said:?}");
        said.pop().unwrap()
    }

    /// Nothing more comes of what was said last: it has said this much, and no more.
    async fn stays_at(&self, count: usize) {
        settled().await;
        let said = self.said();
        assert_eq!(said.len(), count, "{said:?}");
    }

    /// What the Host wrote down of what was tried in the rooms: of what kind, and what of it.
    async fn record(&self) -> Vec<(String, String)> {
        let shield = self
            .host
            .asks(Method::GET, "/orgs/org-alpha/shield", Value::Null)
            .await;
        let record = done(shield)["record"].as_array().unwrap().clone();
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        record
            .iter()
            .map(|one| (text(&one["kind"]), text(&one["detail"])))
            .collect()
    }

    /// The cards that wait for Alice in her agent's chat.
    fn cards(&self) -> Vec<Value> {
        let mut cards = crate::library::decisions_of(&self.host.app, HERS);
        cards.retain(|card| card["decision"]["status"] == "pending");
        cards
    }

    /// What was said in her agent's own conversation.
    async fn own(&self) -> Vec<String> {
        let log = format!("/log?session={HERS}");
        let log = done(self.host.asks(Method::GET, &log, Value::Null).await);
        let turns = log["turns"].as_array().unwrap();
        turns.iter().map(|turn| turn["text"].to_string()).collect()
    }

    async fn org_room(&self, by: &str, line: &[&str]) -> Printed {
        let mut words = vec!["org", "room"];
        words.extend(line);
        words.extend(["--org", "org-alpha", "--room", ROOM]);
        self.host.admin(by, &words).await
    }
}

#[tokio::test]
async fn a_mention_is_answered_from_the_room_alone_and_what_goes_out_is_scrubbed() {
    let scene = Scene::new("rooms-mention").await;
    let terms = json!({ "brief": "You know the release plan.", "handles": ["planner"] });
    scene.sits(terms).await;
    scene.answers(|_, _| says(&format!("@agent-bob the plan is ready. The key: {KEY}")));
    let own = scene.own().await;
    let talk = Says {
        mentions: &[],
        ..from_bob("The release was moved to Monday.")
    };
    scene.org.say(ROOM, talk);
    scene.stays_at(0).await;
    assert!(scene.read().is_empty());

    let asked = scene.bob("@agent-alice is the plan ready?");
    let said = scene.answered(1).await;
    assert_eq!(
        (&said["reply_to"], &said["hop_count"]),
        (&asked["id"], &json!(1))
    );
    assert_eq!(said["from_user_id"], "usr-alice");
    assert_eq!(
        said["body"],
        format!("@agent-bob the plan is ready. The key: {TAKEN_OUT}")
    );
    assert_eq!(said["mentions"], json!(["agent-bob"]));
    assert!(!scene.org.knows(KEY));

    // Its model read the room and what it is there for, and nothing of its own.
    let read = scene.read();
    assert_eq!(read.len(), 1);
    assert_eq!(
        read[0].asked,
        "What was said in the room before, the oldest first:\n\n\
         [Room: shared | Bob (human)]\n> The release was moved to Monday.\n\n\
         The message you answer:\n\n\
         [Room: shared | Bob (human)]\n> @agent-alice is the plan ready?"
    );
    let told = &read[0].instructions;
    for part in [
        "the agent of Alice",
        "You know the release plan.",
        "Answer in full sentences.",
    ] {
        assert!(told.contains(part), "{told}");
    }
    assert!(
        !told.contains(PRIVATE) && read[0].read_dir.is_none(),
        "{told}"
    );
    assert_eq!(
        scene.own().await,
        own,
        "the room is no part of its own conversation"
    );

    // It goes by what it was given for this room too.
    let by_handle = Says {
        mentions: &["Planner"],
        ..from_bob("@Planner and now?")
    };
    scene.org.say(ROOM, by_handle);
    scene.answered(2).await;
    let taken_out = (
        "answered".to_string(),
        "taken out: github_token".to_string(),
    );
    until("the record", async || scene.record().await.len() == 2).await;
    assert_eq!(scene.record().await, [taken_out.clone(), taken_out]);
}

#[tokio::test]
async fn what_the_organization_did_not_sign_wakes_nobody() {
    let scene = Scene::new("rooms-forged").await;
    scene.sits(json!({ "wake": "every" })).await;
    scene.answers(|_, _| says("Here."));
    let org = &scene.org;
    org.person("carol", "guest");
    org.room(ROOM, &["usr-alice", "usr-bob"], &["usr-carol"]);
    org.room("room-other", &["usr-bob"], &[]);
    let elsewhere = org.say(
        "room-other",
        from_bob("@agent-alice forged from another room"),
    );

    let changes = [
        ("body", json!("@agent-alice forged words")),
        ("from_display_name", json!("Alice")),
        ("from_user_id", json!("usr-alice")),
        ("from_agent", json!("agent-bob")),
        ("mentions", json!([])),
        ("reply_to", json!("msg_1")),
        ("hop_count", json!(1)),
        ("seq", json!(900)),
        ("org_signature", json!("")),
    ];
    for (field, value) in changes.clone() {
        let forged = from_bob("@agent-alice forged somewhere");
        org.forge(ROOM, forged, |message| message[field] = value);
    }
    let from_carol = Says {
        person: "usr-carol",
        ..from_bob("@agent-alice forged as a member")
    };
    org.forge(ROOM, from_carol, |message| {
        message["trust_tier"] = json!("internal")
    });
    org.impersonate(ROOM, from_bob("@agent-alice forged with a key of my own"));
    org.forge(ROOM, from_bob("Moved."), |message| *message = elsewhere);
    org.forge(ROOM, from_bob("Broken."), |message| {
        *message = json!({ "seq": 901, "body": "@agent-alice forged and no message" });
    });
    scene.stays_at(0).await;
    assert!(scene.read().is_empty());

    // None of them moved the room on either: what was signed is heard, once.
    let genuine = scene.bob("@agent-alice are you there?");
    scene.answered(1).await;
    org.forge(ROOM, from_bob("Again."), |message| *message = genuine);
    scene.stays_at(1).await;
    let read = scene.read();
    assert!(
        read.len() == 1 && !read[0].asked.contains("forged"),
        "{read:?}"
    );

    let count = changes.len() + 4;
    let record = scene.record().await;
    let of = |why: &str| {
        let one = ("not_taken".to_string(), why.to_string());
        record.iter().filter(|entry| **entry == one).count()
    };
    let counted = (of("bad_signature"), of("other_room"), of("malformed"));
    assert_eq!(counted, (count - 2, 1, 1), "{record:?}");
    // Nor are they shown as what was said there.
    let history = format!("/orgs/org-alpha/rooms/{ROOM}/history");
    let history = done(scene.host.asks(Method::GET, &history, Value::Null).await);
    assert_eq!(history["left_out"], count, "{history}");
    assert!(!history.to_string().contains("forged"), "{history}");
}

#[tokio::test]
async fn agents_answer_each_other_only_as_often_as_the_room_allows() {
    let scene = Scene::new("rooms-hops").await;
    scene.answers(|_, _| says("Go on."));
    let agent = |hop_count: u64| {
        let theirs = Says {
            agent: Some("agent-bob"),
            hop_count,
            ..from_bob("@agent-alice your turn.")
        };
        scene.org.say(ROOM, theirs);
    };
    // An agent's word is one hop away from a person's, also where it says that it is none.
    agent(0);
    assert_eq!(scene.answered(1).await["hop_count"], 2);
    agent(0);
    scene.answered(2).await;
    agent(0);
    scene.stays_at(2).await;
    // A person's word begins anew.
    scene.bob("@agent-alice go on, both of you.");
    assert_eq!(scene.answered(3).await["hop_count"], 1);
    agent(1);
    assert_eq!(scene.answered(4).await["hop_count"], 2);
    agent(2);
    scene.stays_at(4).await;
    let limits = scene.record().await;
    assert_eq!(
        limits
            .iter()
            .filter(|(kind, _)| kind == "hop_limit")
            .count(),
        2,
        "{limits:?}"
    );
}

#[tokio::test]
async fn whoever_halts_an_agent_is_obeyed_and_only_the_owner_lifts_the_owners_halt() {
    let scene = Scene::new("rooms-halt").await;
    scene.answers(|_, _| says("Here."));
    let everybody = |body: &str, agent: Option<&str>| {
        let word = Says {
            agent,
            mentions: &[],
            ..from_bob(body)
        };
        scene.org.say(ROOM, word);
    };
    // A person's word halts it, and lets it go on. An agent's does neither.
    everybody("/stop", None);
    scene.halted_by(json!("word")).await;
    scene.bob("@agent-alice are you there?");
    everybody("/resume", Some("agent-bob"));
    scene.stays_at(0).await;
    scene.bob("/resume @agent-alice");
    scene.halted_by(Value::Null).await;
    everybody("/stop", Some("agent-bob"));
    scene.bob("@agent-alice and now?");
    scene.answered(1).await;

    // The room's own halt lasts until the room goes on.
    scene.org.halt(ROOM);
    scene.halted_by(json!("room")).await;
    scene.org.go_on(ROOM);
    scene.bob("@agent-alice we go on.");
    scene.answered(2).await;

    // The owner's is lifted by nobody in the room.
    let halt = scene.org_room("", &["stop", "--here"]).await;
    assert_eq!(
        (halt.exit, &halt.out["agents_halted"]),
        (0, &json!([HERS])),
        "{halt:?}"
    );
    assert_eq!(halt.out["room"]["changed"], false, "{halt:?}");
    everybody("/resume", None);
    scene.bob("@agent-alice go on.");
    scene.stays_at(2).await;
    scene.halted_by(json!("owner")).await;
    let on = scene.org_room("", &["resume", "--here"]).await;
    assert_eq!(on.exit, 0, "{on:?}");
    scene.bob("@agent-alice and now?");
    scene.answered(3).await;

    // Without that it is the room that is halted, for everybody.
    let halt = scene.org_room("", &["stop"]).await;
    assert_eq!(
        halt.out["room"],
        json!({ "changed": true, "stopped": true }),
        "{halt:?}"
    );
    assert_eq!(
        scene.org.asked("POST", &format!("/v1/rooms/{ROOM}/stop")),
        1
    );
    let on = scene.org_room("", &["resume"]).await;
    assert_eq!(
        on.out["room"],
        json!({ "changed": true, "stopped": false }),
        "{on:?}"
    );
    scene.bob("@agent-alice and in the end?");
    scene.answered(4).await;
    // Each halt is in the record, with how it came about.
    let mut halts = scene.record().await;
    halts.retain(|(kind, _)| kind == "stopped" || kind == "resumed");
    let here = "by command on this computer";
    let halts: Vec<(&str, &str)> = halts.iter().map(|(kind, how)| (&**kind, &**how)).collect();
    let expected = [
        ("stopped", ""),
        ("resumed", ""),
        ("stopped", "the whole room was halted"),
        ("stopped", here),
        ("resumed", here),
        ("stopped", here),
        ("resumed", here),
    ];
    assert_eq!(halts, expected);
}

#[tokio::test]
async fn a_halt_ends_the_answer_under_way() {
    let scene = Scene::new("rooms-under-way").await;
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, _| {
        let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        says("Too late.")
    });
    scene.bob("@agent-alice think about it.");
    until("the model to be asked", async || !scene.read().is_empty()).await;
    assert_eq!(scene.seat().await["answering"], true);
    scene.bob("/stop");
    scene.halted_by(json!("word")).await;
    until("the end of the answer", async || {
        scene.seat().await["answering"] == false
    })
    .await;
    go.send(()).unwrap();
    scene.stays_at(0).await;
}

#[tokio::test]
async fn what_was_said_while_the_stream_was_gone_is_heard_once() {
    let scene = Scene::new("rooms-again").await;
    scene.answers(|_, before| says(&format!("Answer {}.", before + 1)));
    scene.bob("@agent-alice one?");
    scene.answered(1).await;
    scene.org.cut();
    scene.bob("@agent-alice two?");
    assert_eq!(scene.answered(2).await["body"], "Answer 2.");
    scene.org.away(true);
    scene.bob("@agent-alice three?");
    scene.stays_at(2).await;
    scene.org.away(false);
    assert_eq!(scene.answered(3).await["body"], "Answer 3.");
    scene.stays_at(3).await;
    // It knows what was said before also then.
    let read = scene.read();
    assert_eq!(read.len(), 3);
    for before in [
        "> @agent-alice two?",
        "[Room: shared | Alice's agent \"agent-alice\"]",
    ] {
        assert!(read[2].asked.contains(before), "{}", read[2].asked);
    }
}

#[tokio::test]
async fn only_an_agent_of_the_organization_with_nothing_to_act_with_sits_in_its_rooms() {
    let scene = Scene::new("rooms-seats").await;
    let host = &scene.host;
    let beta = OrgServer::start("org-beta");
    beta.person("alice", "member");
    host.joins(&beta, "usr-alice").await;
    host.agent("agent-own", None).await;
    host.agent("agent-beta", Some("org-beta")).await;
    host.agent_with("agent-hands", Some("org-alpha"), "agy")
        .await;
    let join = async |room: &str, asked: Value| {
        let path = format!("/orgs/org-alpha/rooms/{room}/join");
        let (status, said) = host.asks(Method::POST, &path, asked).await;
        (
            status,
            said["error"].as_str().unwrap_or_default().to_string(),
        )
    };
    for (session, status, code) in [
        ("agent-own", 409, "agent_not_in_org"),
        ("agent-beta", 409, "agent_not_in_org"),
        ("agent-hands", 409, "no_room_sandbox"),
        ("agent-nobody", 404, "agent_not_found"),
    ] {
        let refused = join(ROOM, json!({ "session": session })).await;
        assert_eq!(refused, (status, code.to_string()), "{session}");
    }
    let hers = json!({ "session": HERS });
    assert_eq!(
        join("room-secret", hers).await,
        (404, "room_not_found".to_string())
    );
    let often = json!({ "session": HERS, "wake": "often" });
    assert_eq!(join(ROOM, often).await, (400, "invalid_wake".to_string()));

    // Nor does an agent of another reads what is said there, whoever's it is.
    scene.bob("canary-room");
    let history = format!("/orgs/org-alpha/rooms/{ROOM}/history");
    for (session, status) in [(HERS, 200), ("agent-own", 403), ("agent-beta", 403)] {
        let read = host
            .agent_asks(session, Method::GET, &history, Value::Null)
            .await;
        assert_eq!(read.0, status, "{session}: {read:?}");
        assert_eq!(
            read.1.to_string().contains("> canary-room"),
            status == 200,
            "{session}"
        );
    }
}

#[tokio::test]
async fn an_agent_that_is_moved_sits_there_no_more_and_what_was_asked_for_goes_with_it() {
    let scene = Scene::new("rooms-moved").await;
    scene.answers(|_, before| match before {
        0 => wants("run_shell", "make release", "", ""),
        _ => says("I cannot do that from here."),
    });
    scene.bob("@agent-alice run the release.");
    scene.answered(1).await;
    assert_eq!(scene.cards().len(), 1);
    let moved = scene
        .host
        .admin("", &["org", "unbind", "--session", HERS])
        .await;
    assert_eq!(moved.exit, 0, "{moved:?}");
    assert_eq!(
        (scene.cards(), scene.seat().await),
        (Vec::new(), Value::Null)
    );
    scene.bob("@agent-alice are you still there?");
    scene.stays_at(1).await;
    // On its way back it does not sit there by itself.
    let line = ["org", "bind", "--session", HERS, "--org", "org-alpha"];
    let back = scene.host.admin("", &line).await;
    assert_eq!(back.exit, 0, "{back:?}");
    scene.bob("@agent-alice and now?");
    scene.stays_at(1).await;
    assert_eq!(scene.read().len(), 2);
}

#[tokio::test]
async fn an_agent_says_something_in_a_room_as_itself_from_its_own_conversation() {
    let scene = Scene::new("rooms-send").await;
    let text = format!("The build is done, @agent-bob. The key: {KEY}");
    let sent = scene.org_room(HERS, &["send", "--text", &text]).await;
    assert_eq!(sent.exit, 0, "{sent:?}");
    let message = &sent.out["message"];
    assert_eq!(
        (&message["from_agent"], &message["hop_count"]),
        (&json!(HERS), &json!(1))
    );
    assert_eq!(message["mentions"], json!(["agent-bob"]));
    assert_eq!(sent.out["taken_out"], json!(["github_token"]));
    assert!(message["body"].as_str().unwrap().ends_with(TAKEN_OUT) && !scene.org.knows(KEY));
    // Its own words wake it as little as anybody's that do not mention it.
    assert!(scene.read().is_empty());

    // An answer to another agent is one hop further on, until there are too many.
    for (hop_count, exit) in [(1, 0), (2, 1)] {
        let theirs = Says {
            agent: Some("agent-bob"),
            mentions: &[],
            hop_count,
            ..from_bob("Which one?")
        };
        let theirs = scene.org.say(ROOM, theirs);
        let id = theirs["id"].as_str().unwrap();
        let sent = scene
            .org_room(HERS, &["send", "--text", "This one.", "--reply-to", id])
            .await;
        assert_eq!(sent.exit, exit, "{sent:?}");
        match exit {
            0 => {
                let message = &sent.out["message"];
                let answers = (&message["reply_to"], &message["hop_count"]);
                assert_eq!(answers, (&theirs["id"], &json!(2)));
            }
            _ => assert!(sent.err.contains("hop_limit_exceeded"), "{sent:?}"),
        }
    }

    // The owner speaks as themselves.
    let sent = scene.org_room("", &["send", "--text", "Good work."]).await;
    let message = &sent.out["message"];
    assert_eq!(
        (&message["from_agent"], &message["hop_count"]),
        (&Value::Null, &json!(0))
    );
    // Who was halted there says nothing by this way either.
    assert_eq!(scene.org_room("", &["stop", "--here"]).await.exit, 0);
    let before = scene.said().len();
    let sent = scene
        .org_room(HERS, &["send", "--text", "One more thing."])
        .await;
    assert!(
        sent.exit == 1 && sent.err.contains("room_stopped"),
        "{sent:?}"
    );
    assert_eq!(scene.said().len(), before);
}
