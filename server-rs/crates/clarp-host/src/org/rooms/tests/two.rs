//! A chat between two people. An agent reads it, and answers in it, once one of the two let it in:
//! from where on they said, and for as long as they keep it there.

use std::sync::mpsc;

use super::*;

pub(super) const CHAT: &str = "room-two";
/// Two more of Alice's agents that work for the organization.
pub(super) const LATE: &str = "agent-late";
pub(super) const OUTSIDE: &str = "agent-outside";

/// Alice's Host, which hears what happens in the organization, and her chat with Bob.
pub(super) async fn between_two(name: &str) -> Scene {
    between_two_where(name, |_| {}).await
}

/// The same where the organization's server is one that this was done to, before the Host asks it
/// what it can do.
pub(super) async fn between_two_where(name: &str, server: impl Fn(&OrgServer)) -> Scene {
    let scene = Scene::new(name).await;
    server(&scene.org);
    crate::org::artifacts::start(&scene.host.app);
    crate::org::listener::start(&scene.host.app);
    for name in [LATE, OUTSIDE] {
        scene.host.agent(name, Some("org-alpha")).await;
    }
    scene.org.chat(CHAT, ["usr-alice", "usr-bob"]);
    until("the stream", async || {
        scene.org.asked("GET", "/v1/events") > 0
    })
    .await;
    scene
}

/// What Bob writes to these agents.
pub(super) fn to<'a>(mentions: &'a [&'a str], body: &'a str) -> Says<'a> {
    Says {
        mentions,
        ..from_bob(body)
    }
}

/// Whose turn it is that was given this to read.
fn is_of(reading: &Reading, name: &str) -> bool {
    reading
        .instructions
        .starts_with(&format!("You are {name},"))
}

impl Scene {
    pub(super) async fn sits_between(&self, session: &str) -> (u16, Value) {
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/join");
        self.host
            .asks(Method::POST, &path, json!({ "session": session }))
            .await
    }

    /// Alice lets this agent into the chat, for what comes from now on, and it sits down there.
    pub(super) async fn is_let_in(&self, session: &str) {
        self.is_let_in_as(session, session).await;
    }

    /// The same for one that is called otherwise than its session.
    pub(super) async fn is_let_in_as(&self, session: &str, name: &str) {
        self.org.lets_in(CHAT, "usr-alice", name);
        done(self.sits_between(session).await);
    }

    /// The agents that sit in the chat here, as `by` is told of it. `None`: they are told of none.
    async fn here(&self, by: &str) -> Option<Vec<String>> {
        let path = "/orgs/org-alpha/rooms";
        let told = match by {
            "" => self.host.asks(Method::GET, path, Value::Null).await,
            by => {
                self.host
                    .agent_asks(by, Method::GET, path, Value::Null)
                    .await
            }
        };
        let rooms = done(told)["rooms"].as_array().unwrap().clone();
        let chat = rooms.into_iter().find(|room| room["room_id"] == CHAT)?;
        let mut here = named(&chat["agents_here"]);
        here.sort();
        Some(here)
    }

    /// The agents that sit in the chat by what this computer keeps, whatever its server says.
    pub(super) async fn kept_here(&self) -> Vec<String> {
        let shield = self
            .host
            .asks(Method::GET, "/orgs/org-alpha/shield", Value::Null)
            .await;
        let mut agents = done(shield)["agents"].as_array().unwrap().clone();
        agents.retain(|agent| agent["room_id"] == CHAT);
        let mut here = named(&json!(agents));
        here.sort();
        here
    }

    pub(super) fn between(&self, agent: &str) -> Vec<Value> {
        self.org.said_by(CHAT, agent)
    }

    pub(super) async fn reads_the_chat(&self, agent: &str, query: &str) -> (u16, Value) {
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/history{query}");
        self.host
            .agent_asks(agent, Method::GET, &path, Value::Null)
            .await
    }

    async fn asks_for(&self, agent: &str, id: &str) -> u16 {
        let path = format!("/orgs/org-alpha/artifacts/{id}");
        self.host
            .agent_asks(agent, Method::GET, &path, Value::Null)
            .await
            .0
    }
}

/// The sessions of these. One that is not known here now has none.
pub(super) fn named(agents: &Value) -> Vec<String> {
    let agents = agents.as_array().unwrap().iter();
    agents
        .map(|agent| agent["session"].as_str().unwrap_or_default().to_owned())
        .collect()
}

#[tokio::test]
async fn an_agent_sits_in_a_chat_between_two_once_one_of_them_let_it_in() {
    let scene = between_two("two-let-in").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    let refused = scene.sits_between(HERS).await;
    assert_eq!(
        (refused.0, &refused.1["error"]),
        (403, &json!("agent_seat_required"))
    );
    // That it may not was found out without a word of the chat.
    let words = |what: &str| org.asked("GET", &format!("/v1/rooms/{CHAT}/{what}"));
    assert_eq!((words("history"), words("events")), (0, 0));
    assert_eq!(
        (scene.here("").await, scene.kept_here().await),
        (None, Vec::new())
    );
    // Where there is no such room, that is what is said.
    let path = "/orgs/org-alpha/rooms/room-nowhere/join";
    let nowhere = scene
        .host
        .asks(Method::POST, path, json!({ "session": HERS }))
        .await;
    assert_eq!(
        (nowhere.0, &nowhere.1["error"]),
        (404, &json!("room_not_found"))
    );

    scene.is_let_in(HERS).await;
    let asked = org.say(CHAT, to(&[HERS], "@agent-alice when is it?"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    let said = scene.between(HERS).remove(0);
    assert_eq!(
        (&said["body"], &said["reply_to"]),
        (&json!("On Monday."), &asked["id"])
    );
    // Its server calls the chat what the other one of the two is called.
    let read = scene.read().remove(0);
    assert!(
        read.instructions
            .contains("you sit in the room \"Alice and Bob\""),
        "{}",
        read.instructions
    );
    let message = "[Room: Alice and Bob | Bob (human)]\n> @agent-alice when is it?";
    assert!(read.asked.ends_with(message), "{}", read.asked);
    assert_eq!(scene.here("").await, Some(vec![HERS.to_owned()]));
}

#[tokio::test]
async fn each_agent_sees_a_chat_from_where_it_was_let_in() {
    let scene = between_two("two-since").await;
    let org = &scene.org;
    org.say(CHAT, to(&[], "canary-before"));
    let kept = format!("room:{CHAT}");
    let before = org.publish("usr-bob", &kept, "Before", "One.");
    org.lets_in_from(CHAT, "usr-alice", HERS, &org.host_of("usr-alice"), "all");
    done(scene.sits_between(HERS).await);
    scene.is_let_in(LATE).await;
    let after = org.publish("usr-bob", &kept, "After", "Two.");
    org.say(CHAT, to(&[], "canary-after"));

    scene.answers(|_, _| says("Here."));
    org.say(CHAT, to(&[HERS, LATE], "@agent-alice @agent-late hello"));
    until("their answers", async || {
        scene.between(HERS).len() + scene.between(LATE).len() == 2
    })
    .await;
    let read = scene.read();
    for (name, all) in [(HERS, true), (LATE, false)] {
        let given = read.iter().find(|reading| is_of(reading, name)).unwrap();
        assert!(
            given.asked.contains("> canary-after"),
            "{name}: {}",
            given.asked
        );
        assert_eq!(
            given.asked.contains("canary-before"),
            all,
            "{name}: {}",
            given.asked
        );
        for query in ["", "?after_seq=0", "?after_seq=0&limit=1"] {
            let (status, history) = scene.reads_the_chat(name, query).await;
            assert_eq!(
                (status, &history["left_out"]),
                (200, &json!(0)),
                "{name} {history}"
            );
            assert_eq!(history["name"], "Alice and Bob");
            assert_eq!(
                history.to_string().contains("canary-before"),
                all,
                "{name} {query}: {history}"
            );
        }
        let reads = (
            scene.asks_for(name, &before).await,
            scene.asks_for(name, &after).await,
        );
        assert_eq!(reads, (if all { 200 } else { 404 }, 200), "{name}");
        assert_eq!(
            scene.here(name).await,
            Some(vec![HERS.to_owned(), LATE.to_owned()])
        );
    }

    // Whoever was not let in is told nothing of it, though this computer reads it.
    let (status, refused) = scene.reads_the_chat(OUTSIDE, "").await;
    assert_eq!(
        (status, &refused["error"]),
        (403, &json!("agent_seat_required"))
    );
    assert_eq!(scene.asks_for(OUTSIDE, &after).await, 404);
    assert_eq!(scene.here(OUTSIDE).await, None);
    let shield = scene
        .host
        .agent_asks(OUTSIDE, Method::GET, "/orgs/org-alpha/shield", Value::Null);
    assert!(!done(shield.await).to_string().contains(CHAT));
    assert_eq!(scene.here("").await.unwrap().len(), 2, "her owner is");
}

/// What an agent has looked up in a turn is what it reads there otherwise: something that one of the
/// two sent, what that was before, and what they said in a call. Who was let in for the whole chat
/// finds it from before it came, too. Who was let in for what comes does not, though another one of
/// this computer's has it open.
#[tokio::test]
async fn in_its_turns_too_an_agent_finds_what_it_was_let_in_for() {
    let scene = between_two("two-looks-up").await;
    let org = &scene.org;
    let kept = format!("room:{CHAT}");
    let before = org.publish("usr-bob", &kept, "The plan", "canary-before, first");
    org.revise("usr-bob", &before, "canary-before, second");
    let two = ["usr-alice", "usr-bob"];
    let (_, call) = org.transcribed(CHAT, &two, "canary-said of the plan", "ready");
    let long = org.brings_to("usr-bob", "text/markdown", b"canary-in-a-file", CHAT);
    org.lets_in_from(CHAT, "usr-alice", HERS, &org.host_of("usr-alice"), "all");
    done(scene.sits_between(HERS).await);
    scene.is_let_in(LATE).await;
    let after = org.publish("usr-bob", &kept, "The plan", "canary-after, first");
    org.revise("usr-bob", &after, "canary-after, second");
    // What these say lies in a file that is older than they are.
    let in_a_file = || {
        let whole = json!({
            "title": "The whole plan", "content": "", "media_id": long,
            "content_type": "text/markdown", "scope": kept,
        });
        let whole = org.publishes("usr-bob", whole)["id"].clone();
        whole.as_str().unwrap().to_owned()
    };
    let whole = in_a_file();

    let looks_it_up = || {
        let reads = [
            (&before, ""),
            (&before, "1"),
            (&call, ""),
            (&after, "The plan"),
            (&after, "1"),
            (&whole, ""),
        ];
        let reads = reads.map(|(id, title)| wants("read_org_artifact", id, title, "").actions);
        let reads = reads.concat();
        scene.answers(move |_, nth| match nth {
            0 => wants("search_org_artifacts", "plan", "", ""),
            1 => RoomAnswer {
                reply: String::new(),
                actions: reads.clone(),
            },
            _ => says("I read it."),
        });
    };
    let found = |name: &str, all: bool| {
        let read = scene.read();
        let (listed, told) = (&read[1].asked, &read[2].asked);
        for (id, words, is_for_it) in [
            (&before, "canary-before, second", all),
            (&before, "canary-before, first", all),
            (&call, "canary-said", all),
            (&after, "canary-after, second", true),
            (&after, "canary-after, first", true),
        ] {
            let listed_it = listed.contains(id.as_str());
            assert_eq!(listed_it, is_for_it, "{name}, {words}: {listed}");
            assert_eq!(told.contains(words), is_for_it, "{name}: {told}");
        }
        assert!(listed.contains(&whole), "{name}: {listed}");
        assert_eq!(told.contains("canary-in-a-file"), all, "{name}: {told}");
        // It is told which one it reads, and that there are others.
        for which in [
            "]\nRevision 2, as it is now. What it was before is read with the number",
            "]\nRevision 1, as it was. It is at revision 2 now.\n> ",
        ] {
            let times = if all { 2 } else { 1 };
            assert_eq!(told.matches(which).count(), times, "{name}: {told}");
        }
    };
    for (name, all) in [(HERS, true), (LATE, false)] {
        looks_it_up();
        org.say(CHAT, to(&[name], &format!("@{name} what is the plan?")));
        until("its answer", async || scene.between(name).len() == 1).await;
        found(name, all);
    }

    // The same holds in a turn about something of the chat that it follows by itself, and for
    // what that turn begins with.
    for (name, all) in [(HERS, true), (LATE, false)] {
        let followed = in_a_file();
        let follows = json!({ "artifact_id": followed, "session": name, "brief": "Watch it." });
        let path = "/orgs/org-alpha/subscriptions";
        done(scene.host.asks(Method::POST, path, follows).await);
        looks_it_up();
        let moved = json!({ "title": "The whole plan, moved" });
        org.changes("usr-bob", &followed, moved);
        until("it to look", async || scene.read().len() == 3).await;
        let asked = scene.read()[0].asked.clone();
        assert!(asked.contains(&followed), "{name}: {asked}");
        assert_eq!(asked.contains("canary-in-a-file"), all, "{name}: {asked}");
        found(name, all);
    }
}

#[tokio::test]
async fn an_agent_that_is_sent_away_ends_what_it_was_at_and_the_other_goes_on() {
    let scene = between_two("two-sent-away").await;
    let org = &scene.org;
    for name in [HERS, LATE] {
        scene.is_let_in(name).await;
    }
    let follows = json!({ "room_id": CHAT, "session": HERS, "brief": "Watch the days." });
    done(
        scene
            .host
            .asks(Method::POST, "/orgs/org-alpha/subscriptions", follows)
            .await,
    );
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |reading, before| {
        match (is_of(reading, HERS), before) {
            (true, 0) => return wants("run_shell", "make release", "", ""),
            (true, _) => {
                let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
            }
            _ => {}
        }
        says("Done.")
    });
    org.say(CHAT, to(&[HERS], "@agent-alice run the release."));
    until("it to think it over", async || scene.read().len() == 2).await;
    assert_eq!(scene.cards().len(), 1);

    // Either of the two may do this.
    org.sends_away(CHAT, "usr-bob", HERS);
    until("its seat to be gone", async || {
        scene.kept_here().await == [LATE]
    })
    .await;
    until("its card to be gone", async || scene.cards().is_empty()).await;
    go.send(()).unwrap();
    settled().await;
    assert!(scene.between(HERS).is_empty(), "{:?}", scene.between(HERS));
    let followed = scene
        .host
        .asks(Method::GET, "/orgs/org-alpha/subscriptions", Value::Null);
    assert_eq!(done(followed.await)["subscriptions"], json!([]));
    let gone = (
        "stopped".to_owned(),
        "it was sent away from the chat".to_owned(),
    );
    assert_eq!(
        scene
            .record()
            .await
            .iter()
            .filter(|entry| **entry == gone)
            .count(),
        1
    );
    assert_eq!(scene.reads_the_chat(HERS, "").await.0, 403);
    assert_eq!(scene.sits_between(HERS).await.0, 403);

    org.say(CHAT, to(&[HERS, LATE], "@agent-late and you?"));
    until("the other's answer", async || {
        scene.between(LATE).len() == 1
    })
    .await;
    assert!(scene.between(HERS).is_empty());
}

#[tokio::test]
async fn that_an_agent_was_sent_away_is_seen_later_where_nobody_heard_of_it() {
    for (case, stays) in [("two-unheard", true), ("two-unheard-last", false)] {
        let scene = between_two(case).await;
        let org = &scene.org;
        scene.answers(|_, _| says("Here."));
        scene.is_let_in(HERS).await;
        if stays {
            scene.is_let_in(LATE).await;
        }
        org.away(true);
        org.sends_away(CHAT, "usr-alice", HERS);
        settled().await;
        // While its server says nothing, nobody is taken to be gone.
        assert!(scene.kept_here().await.contains(&HERS.to_owned()), "{case}");
        org.away(false);
        let left: &[&str] = if stays { &[LATE] } else { &[] };
        until("its seat to be gone", async || {
            scene.kept_here().await == left
        })
        .await;
        let words = || {
            let of = |what: &str| org.asked("GET", &format!("/v1/rooms/{CHAT}/{what}"));
            (of("history"), of("events"))
        };
        let before = words();
        org.say(CHAT, to(&[HERS, LATE], "@agent-alice @agent-late hello"));
        if stays {
            until("the other's answer", async || {
                scene.between(LATE).len() == 1
            })
            .await;
        } else {
            settled().await;
            assert_eq!(words(), before, "nothing more is asked of it");
        }
        assert!(scene.between(HERS).is_empty(), "{case}");
    }
}

#[tokio::test]
async fn an_agent_that_was_let_in_under_its_name_elsewhere_is_not_in() {
    let scene = between_two("two-elsewhere").await;
    let org = &scene.org;
    // An agent called the same, on another computer of hers.
    org.lets_in_from(CHAT, "usr-alice", HERS, "hst_elsewhere", "all");
    assert_eq!(scene.sits_between(HERS).await.0, 403);
    scene.is_let_in(LATE).await;
    let (status, refused) = scene.sits_between(HERS).await;
    assert_eq!(
        (status, &refused["error"]),
        (403, &json!("agent_seat_required"))
    );
    // Nor is it because the other one of the two has one of that name.
    org.sends_away(CHAT, "usr-alice", HERS);
    org.lets_in_from(CHAT, "usr-bob", HERS, "hst_bob", "all");
    assert_eq!(scene.sits_between(HERS).await.0, 403);
    assert_eq!(scene.kept_here().await, [LATE]);
}

#[tokio::test]
async fn an_agent_that_leaves_a_chat_gives_back_what_let_it_in() {
    let scene = between_two("two-leave").await;
    let org = &scene.org;
    for name in [HERS, LATE] {
        scene.is_let_in(name).await;
    }
    let path = format!("/orgs/org-alpha/rooms/{CHAT}/leave");
    let left = scene
        .host
        .asks(Method::POST, &path, json!({ "session": HERS }))
        .await;
    let left = done(left);
    assert_eq!(
        (&left["left"], &left["seat_given_back"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(org.sitting(CHAT), [LATE]);
    // So does one that works for the organization no more.
    let moved = scene
        .host
        .admin("", &["org", "unbind", "--session", LATE])
        .await;
    assert_eq!(moved.exit, 0, "{moved:?}");
    until("its seat to be given back", async || {
        org.sitting(CHAT).is_empty()
    })
    .await;
    // Of a room of many nothing is given back: nobody let it in there.
    let path = format!("/orgs/org-alpha/rooms/{ROOM}/leave");
    let left = scene
        .host
        .asks(Method::POST, &path, json!({ "session": HERS }))
        .await;
    assert_eq!(done(left)["seat_given_back"], Value::Null);
}

#[tokio::test]
async fn nobody_puts_anything_into_a_chat_that_they_were_not_let_into() {
    let scene = between_two("two-into").await;
    let (org, host) = (&scene.org, &scene.host);
    host.agent("agent-own", None).await;
    scene.is_let_in(HERS).await;
    let made = |more: Value| {
        let mut made = json!({ "title": "A note", "content": "One." });
        made.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        made
    };
    let (kept, shared) = (format!("room:{CHAT}"), format!("room:{ROOM}"));
    let publishes = |by: &'static str, more: Value| {
        let asked = made(more);
        async move {
            let path = "/orgs/org-alpha/artifacts";
            match by {
                "" => host.asks(Method::POST, path, asked).await,
                by => host.agent_asks(by, Method::POST, path, asked).await,
            }
        }
    };
    let into = json!({ "scope": kept });
    let from = json!({ "scope": kept, "source_room_id": CHAT });
    for by in [OUTSIDE, "agent-own"] {
        for asked in [&into, &from] {
            let (status, refused) = publishes(by, asked.clone()).await;
            assert_eq!(
                (status, &refused["error"]),
                (403, &json!("agent_seat_required")),
                "{by}"
            );
        }
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/send");
        let said = host
            .agent_asks(by, Method::POST, &path, json!({ "text": "Hello." }))
            .await;
        assert_eq!(
            (said.0, &said.1["error"]),
            (403, &json!("agent_seat_required")),
            "{by}"
        );
    }
    assert_eq!(org.asked("POST", "/v1/artifacts"), 0);
    assert_eq!(org.asked("POST", &format!("/v1/rooms/{CHAT}/messages")), 0);

    // One of its own is not shared with the two either.
    let note = json!({
        "session": OUTSIDE, "type": "document", "title": "Mine", "payload": { "content": "One." },
    });
    let note = done(
        host.agent_asks(OUTSIDE, Method::POST, "/artifacts", note)
            .await,
    );
    let id = note["artifact"]["artifact_id"].as_str().unwrap();
    let words = [
        "org",
        "artifact",
        "share",
        id,
        "--org",
        "org-alpha",
        "--scope",
        &kept,
    ];
    let refused = host.admin(OUTSIDE, &words).await;
    assert!(
        refused.exit == 1 && refused.err.contains("agent_seat_required"),
        "{refused:?}"
    );
    assert_eq!(org.asked("POST", "/v1/artifacts"), 0);

    // Who sits there does, and so do the owner and, in a room of many, any agent of theirs.
    for (by, scope) in [
        (HERS, &kept),
        ("", &kept),
        (OUTSIDE, &shared),
        ("agent-own", &shared),
    ] {
        let (status, said) = publishes(by, json!({ "scope": scope })).await;
        assert_eq!(status, 201, "{by}: {said}");
    }
}

#[tokio::test]
async fn a_server_that_knows_nobody_to_let_in_is_gone_by_as_before() {
    let scene = between_two("two-before").await;
    let org = &scene.org;
    org.before_chats();
    scene.answers(|_, _| says("Here."));
    done(scene.sits_between(HERS).await);
    org.say(CHAT, to(&[HERS], "@agent-alice hello"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    assert!(
        scene.read()[0]
            .instructions
            .contains("you sit in the room \"two\"")
    );
    // An agent that sits in none of its seats reads nothing there, whatever its server would say.
    let (status, refused) = scene.reads_the_chat(OUTSIDE, "").await;
    assert_eq!(
        (status, &refused["error"]),
        (403, &json!("agent_seat_required"))
    );
    assert_eq!(scene.here(OUTSIDE).await, None);
    let path = format!("/orgs/org-alpha/rooms/{CHAT}/leave");
    let left = scene
        .host
        .asks(Method::POST, &path, json!({ "session": HERS }))
        .await;
    assert_eq!(done(left)["seat_given_back"], Value::Null);
    assert_eq!(org.asked("GET", &format!("/v1/rooms/{CHAT}/agents")), 0);
}
