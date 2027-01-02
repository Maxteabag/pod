//! An agent goes to another computer of its owner's, and back. Its places in the rooms of an
//! organization go along with what it remembers of them, and what it was asked is answered once: by
//! the one of the two that it lives on.

use std::collections::BTreeMap;
use std::sync::mpsc;

use clarp_kernel::agent_moves::Target;

use super::two::{CHAT, between_two, between_two_where, to};
use super::*;
use crate::org::rooms::moves;

const OLD: &str = "From the old one.";
const NEW: &str = "From the new one.";
const WHEN: &str = "@agent-alice when is it?";
const WHERE: &str = "@agent-alice and where?";
const THERE: &str = "@agent-alice are you there?";

/// Alice's two computers. Her agent lives on the one of the scene, and the model of each says which
/// of the two it is.
struct Two {
    scene: Scene,
    other: Host,
    /// What the model on the other one was given to read.
    read: Arc<Mutex<Vec<Reading>>>,
    /// What each of the two is known by at the organization, the scene's first.
    known_as: [String; 2],
}

impl Two {
    async fn new(name: &str) -> Self {
        Self::of(between_two(name).await, name, "usr-alice").await
    }

    /// The scene, and another computer that this person signed in on.
    async fn of(scene: Scene, name: &str, person: &str) -> Self {
        let first = scene.org.host_of("usr-alice");
        let other = Host::new(&format!("{name}-other")).await;
        other.sets_its_clock();
        other.joins(&scene.org, person).await;
        let before = scene.org.asked("GET", "/v1/events");
        crate::org::artifacts::start(&other.app);
        crate::org::listener::start(&other.app);
        until("the other one's stream", async || {
            scene.org.asked("GET", "/v1/events") > before
        })
        .await;
        let read = Arc::<Mutex<Vec<Reading>>>::default();
        let kept = read.clone();
        let script = move |reading: &Reading| {
            kept.lock().unwrap().push(reading.clone());
            in_json(&says(NEW))
        };
        *other.app.org.rooms().scripted.lock().unwrap() = Some(Arc::new(script));
        scene.answers(|_, _| says(OLD));
        let known_as = [first, scene.org.host_of(person)];
        Self {
            scene,
            other,
            read,
            known_as,
        }
    }

    fn old(&self) -> &Host {
        &self.scene.host
    }

    /// Her agent is let into the chat with Bob from the old one, for what comes from now on.
    async fn is_let_in(&self) -> String {
        let org = &self.scene.org;
        let seat = org.lets_in_from(CHAT, "usr-alice", HERS, &self.known_as[0], "new");
        done(self.scene.sits_between(HERS).await);
        seat
    }

    fn asks(&self, question: &str) -> Value {
        self.scene.org.say(CHAT, to(&[HERS], question))
    }

    /// Makes a copy of the agent on the other one, as it stands now. It is held there.
    async fn is_copied(&self) {
        let along = places(self.old()).await["along"].take();
        let snapshot = self
            .old()
            .asks(Method::GET, "/agents/snapshot", Value::Null);
        let snapshot = done(snapshot.await);
        let mut agents = snapshot["agents"].as_array().unwrap().iter();
        let agent = agents.find(|agent| agent["session"] == HERS).unwrap();
        let asked = json!({
            "agent": agent, "from": "http://the-old-one", "turns": [], "along": along,
        });
        let made = self.other.asks(Method::POST, "/agents/import", asked);
        assert_eq!(done(made.await)["held"], true);
    }

    /// The steps of a move, once a copy is there. Answers what the first of the two let go of.
    async fn moves(&self, from: &Host, to: &Host) -> Value {
        let gave = leaves(from, to).await;
        arrives(to, &gave["along"]).await;
        gave
    }

    /// The agent is moved for the first time.
    async fn moves_over(&self) -> Value {
        self.is_copied().await;
        self.moves(self.old(), &self.other).await
    }

    fn read_there(&self) -> Vec<Reading> {
        self.read.lock().unwrap().clone()
    }

    /// What the agent said in the chat, each with how often.
    fn said(&self) -> BTreeMap<String, usize> {
        let mut said = BTreeMap::new();
        for message in self.scene.between(HERS) {
            let body = message["body"].as_str().unwrap().to_owned();
            *said.entry(body).or_default() += 1;
        }
        said
    }

    /// Who has the agent's place in the chat by what its server says, and whether that one has
    /// taken it.
    fn has_the_place(&self) -> (String, bool) {
        let places = self.scene.org.places(CHAT);
        let mut its = places.iter().filter(|place| place["agent_name"] == HERS);
        let place = its.next().unwrap();
        assert!(its.next().is_none(), "{places:?}");
        let host = place["host_id"].as_str().unwrap().to_owned();
        (host, place["moving_since"].is_null())
    }
}

/// What one of them tells of the agent.
async fn places(host: &Host) -> Value {
    let path = format!("/agents/places?session={HERS}");
    done(host.asks(Method::GET, &path, Value::Null).await)
}

/// The agent leaves one of them for the other.
async fn leaves(from: &Host, to: &Host) -> Value {
    let there = places(to).await;
    let known_as = &there["at"]["org-alpha"]["host_id"];
    assert!(known_as.is_string(), "{there}");
    let asked = json!({
        "session": HERS, "moved_to": { "host": "the other one", "id": known_as },
        "hosts": { "org-alpha": known_as }, "along": there["along"],
    });
    done(from.asks(Method::POST, "/agent-moved", asked).await)["places"].take()
}

/// It lives on this one now, and this came along. Then it is held there no longer.
async fn arrives(at: &Host, along: &Value) {
    let asked = json!({ "session": HERS, "moved_to": null, "along": along });
    done(at.asks(Method::POST, "/agent-moved", asked).await);
    goes_on(at).await;
}

/// The turns of the agent, which a copy of it is made without, begin on this one.
async fn goes_on(at: &Host) {
    let asked = json!({ "session": HERS });
    done(at.asks(Method::POST, "/turn-queue/resume", asked).await);
}

/// What the agent waits for on this computer, by the rooms.
async fn waits_on(host: &Host) -> Vec<String> {
    let chats = host.agent_asks(HERS, Method::GET, super::chats::CHATS, Value::Null);
    let waiting = done(chats.await)["waiting"].take();
    let waiting = waiting.as_array().unwrap().iter();
    waiting
        .map(|one| one["room_id"].as_str().unwrap().to_owned())
        .collect()
}

/// The seats of the agent on this computer, by their rooms.
async fn seats_on(host: &Host) -> Vec<String> {
    let seats = crate::org::rooms::seats(&host.app).await.unwrap();
    seats.into_iter().map(|seat| seat.room_id).collect()
}

/// Waits until the agent's seat in the chat on this computer has heard this, and owes no answer.
async fn is_through(host: &Host, last: &Value) {
    until("its seat to be through", async || {
        let seats = crate::org::rooms::seats(&host.app).await.unwrap();
        let mut seats = seats.iter();
        seats.any(|seat| {
            seat.room_id == CHAT
                && seat.memory.after_seq >= last["seq"].as_u64().unwrap()
                && seat.memory.asked.is_empty()
        })
    })
    .await;
}

/// The questions that these had to answer, each as often as it stood there as one.
fn questions(read: &[Reading]) -> Vec<String> {
    let mut asked = Vec::new();
    for reading in read {
        let single = reading.asked.rsplit_once("The message you answer:\n\n");
        let single = single.map(|(_, one)| one);
        let marked = reading.asked.split("\n\n");
        let marked = marked.filter(|one| {
            let heading = one.lines().next().unwrap_or_default();
            heading.ends_with("| to you]")
        });
        let all: Vec<&str> = match single {
            Some(one) => vec![one],
            None => marked.collect(),
        };
        let text = |one: &str| one.lines().skip(1).collect::<Vec<_>>().join("\n");
        asked.extend(
            all.into_iter()
                .map(|one| text(one).trim_start_matches("> ").to_owned()),
        );
    }
    asked.sort();
    asked
}

fn sorted<const N: usize>(all: [&str; N]) -> Vec<String> {
    let mut all = all.map(str::to_owned).to_vec();
    all.sort();
    all
}

#[tokio::test]
async fn what_it_was_asked_before_during_and_after_its_move_is_answered_once_where_it_lives() {
    let two = Two::new("along-once").await;
    let scene = &two.scene;
    scene.org.say(CHAT, to(&[], "canary-before"));
    two.is_let_in().await;
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, _| {
        let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        says(OLD)
    });
    two.asks(WHEN);
    until("it to think it over", async || scene.read().len() == 1).await;

    two.is_copied().await;
    let gave = leaves(two.old(), &two.other).await;
    assert_eq!((&gave["waits"], &gave["stays"]), (&json!([]), &json!([])));
    assert!(seats_on(two.old()).await.is_empty());
    two.asks(WHERE);
    settled().await;
    // The other one may have the place already, and answer in it.
    assert!(!two.said().contains_key(OLD));

    arrives(&two.other, &gave["along"]).await;
    let last = two.asks(THERE);
    is_through(&two.other, &last).await;
    go.send(()).unwrap();
    settled().await;
    let read = two.read_there();
    assert_eq!(questions(&read), sorted([WHEN, WHERE, THERE]));
    assert_eq!(two.said(), BTreeMap::from([(NEW.to_owned(), read.len())]));
    // It sees of the chat what it saw before, and its server has its place as the other one's.
    assert!(
        read.iter()
            .all(|read| !read.asked.contains("canary-before"))
    );
    assert_eq!(two.has_the_place(), (two.known_as[1].clone(), true));
    assert!(seats_on(two.old()).await.is_empty());
}

/// Whoever moves it was gone before the other one could be told more than what came with the copy.
/// The old one had answered since.
#[tokio::test]
async fn what_was_answered_since_the_copy_was_made_is_not_answered_again() {
    let two = Two::new("along-answered").await;
    let scene = &two.scene;
    two.is_let_in().await;
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, before| {
        if before == 0 {
            let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        }
        says(OLD)
    });
    two.asks(WHEN);
    until("it to think it over", async || scene.read().len() == 1).await;
    two.is_copied().await;
    go.send(()).unwrap();
    until("its answer", async || two.said().len() == 1).await;
    leaves(two.old(), &two.other).await;

    // Its owner has it go on by hand.
    goes_on(&two.other).await;
    let last = two.asks(WHERE);
    is_through(&two.other, &last).await;
    settled().await;
    assert_eq!(questions(&two.read_there()), sorted([WHERE]));
    let once = [(OLD.to_owned(), 1), (NEW.to_owned(), 1)];
    assert_eq!(two.said(), BTreeMap::from(once));
}

/// The old one could not reach the server when the agent left it, and is never seen again.
#[tokio::test]
async fn its_owner_hands_a_place_over_where_the_old_one_cannot() {
    let two = Two::new("along-gone").await;
    let org = &two.scene.org;
    let seat = two.is_let_in().await;
    two.is_copied().await;
    org.is_shut_to(&two.known_as[0], true);
    let gave = leaves(two.old(), &two.other).await;
    let waits = json!([{
        "org_id": "org-alpha", "room_id": CHAT, "room": "Alice and Bob", "asked": false,
    }]);
    assert_eq!((&gave["waits"], &gave["stays"]), (&waits, &json!([])));
    arrives(&two.other, &gave["along"]).await;
    two.asks(WHEN);
    settled().await;
    // The place is the old one's until somebody says otherwise, and nobody answers in it.
    assert_eq!(
        (two.said(), two.has_the_place().0),
        (BTreeMap::new(), two.known_as[0].clone())
    );
    assert_eq!(seats_on(&two.other).await, [ROOM]);

    org.hands_over(CHAT, "usr-alice", &seat, &two.known_as[1]);
    let last = two.asks(WHERE);
    is_through(&two.other, &last).await;
    settled().await;
    let read = two.read_there();
    assert_eq!(questions(&read), sorted([WHEN, WHERE]));
    assert_eq!(two.said(), BTreeMap::from([(NEW.to_owned(), read.len())]));
    assert_eq!(two.has_the_place(), (two.known_as[1].clone(), true));
}

#[tokio::test]
async fn a_move_that_is_taken_back_takes_an_open_question_back_too() {
    let two = Two::new("along-back").await;
    let scene = &two.scene;
    two.is_let_in().await;
    two.moves_over().await;
    // The new one is asked, and has not answered when the agent goes back.
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let read = two.read.clone();
    let script = move |reading: &Reading| {
        read.lock().unwrap().push(reading.clone());
        let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        in_json(&says(NEW))
    };
    *two.other.app.org.rooms().scripted.lock().unwrap() = Some(Arc::new(script));
    two.asks(WHEN);
    until("it to think it over", async || two.read_there().len() == 1).await;
    let gave = two.moves(&two.other, two.old()).await;
    assert_eq!((&gave["waits"], &gave["stays"]), (&json!([]), &json!([])));
    let last = two.asks(WHERE);
    is_through(two.old(), &last).await;
    go.send(()).unwrap();
    settled().await;
    let read = scene.read();
    assert_eq!(questions(&read), sorted([WHEN, WHERE]));
    assert_eq!(two.said(), BTreeMap::from([(OLD.to_owned(), read.len())]));
    assert_eq!(two.has_the_place(), (two.known_as[0].clone(), true));
    assert!(seats_on(&two.other).await.is_empty());
}

#[tokio::test]
async fn what_it_asked_for_goes_along_and_the_yes_finds_it_where_it_lives() {
    let two = Two::new("along-asked").await;
    let scene = &two.scene;
    let room = scene.asks_for_carol(json!({ "history": "new" })).await;
    let gave = two.moves_over().await;
    assert_eq!(gave["along"]["asked"][0]["room_id"], json!(room), "{gave}");
    assert_eq!(scene.chats(HERS).await["waiting"], json!([]));
    assert_eq!(scene.org.waiting(&room), [HERS]);
    scene.org.answers(&room, HERS, true);
    until("its seat", async || {
        seats_on(&two.other).await.contains(&room)
    })
    .await;
    until("it to be told", async || {
        two.other.told(HERS).await.contains("let you into the chat")
    })
    .await;
    settled().await;
    assert!(!seats_on(two.old()).await.contains(&room));
}

/// Nobody had to let it into a room that is no chat between two: its server hands nothing over.
#[tokio::test]
async fn its_seat_in_a_group_goes_along_with_what_its_owner_set_there() {
    let two = Two::new("along-group").await;
    let scene = &two.scene;
    let limit = format!("/orgs/org-alpha/rooms/{ROOM}/limit");
    done(
        scene
            .host
            .asks(Method::POST, &limit, json!({ "an_hour": 7 }))
            .await,
    );
    scene
        .sits(json!({ "brief": "You know the release plan." }))
        .await;
    two.is_copied().await;
    let gave = leaves(two.old(), &two.other).await;
    // The copy answers nothing for as long as it does not live there.
    scene.bob(WHEN);
    settled().await;
    assert!(scene.said().is_empty() && seats_on(&two.other).await.is_empty());
    arrives(&two.other, &gave["along"]).await;
    let said = scene.answered(1).await;
    assert_eq!(said["body"], NEW);
    scene.stays_at(1).await;
    let read = two.read_there();
    assert!(read[0].instructions.contains("You know the release plan."));
    let rooms = two
        .other
        .asks(Method::GET, "/orgs/org-alpha/rooms", Value::Null);
    let rooms = done(rooms.await)["rooms"].clone();
    let mut rooms = rooms.as_array().unwrap().iter();
    let group = rooms.find(|room| room["room_id"] == ROOM).unwrap();
    assert_eq!(group["answers_an_hour"], 7, "{group}");
}

#[tokio::test]
async fn what_it_follows_goes_along_and_a_change_on_the_way_is_looked_at_once() {
    const FOLLOWED: &str = "/orgs/org-alpha/subscriptions";
    let two = Two::new("along-follows").await;
    let org = &two.scene.org;
    let id = org.publish("usr-bob", "org", "Days", "We meet on Friday.");
    let follows = json!({ "artifact_id": id, "session": HERS, "brief": "Say when it changes." });
    done(two.old().asks(Method::POST, FOLLOWED, follows).await);
    let limit = json!({ "session": HERS, "an_hour": 9, "max_hops": 3 });
    let path = format!("{FOLLOWED}/limit");
    let limited = two.old().asks(Method::POST, &path, limit);
    done(limited.await);
    two.is_copied().await;
    let gave = leaves(two.old(), &two.other).await;
    org.revise("usr-bob", &id, "We meet on Monday.");
    settled().await;
    assert!(two.scene.read().is_empty() && two.read_there().is_empty());

    arrives(&two.other, &gave["along"]).await;
    until("it to be looked at", async || two.read_there().len() == 1).await;
    settled().await;
    let read = two.read_there();
    assert_eq!((read.len(), two.scene.read().len()), (1, 0));
    assert!(
        read[0].asked.contains("We meet on Monday."),
        "{}",
        read[0].asked
    );
    for (host, count) in [(two.old(), 0), (&two.other, 1)] {
        let followed = done(host.asks(Method::GET, FOLLOWED, Value::Null).await);
        let followed = followed["subscriptions"].as_array().unwrap();
        assert_eq!(followed.len(), count);
        for of in followed {
            assert_eq!(
                (&of["turns_an_hour"], &of["max_hops"]),
                (&json!(9), &json!(3)),
                "{of}"
            );
        }
    }
}

/// The old one was marked, and stopped before it did anything of what goes with that.
#[tokio::test]
async fn what_the_old_one_had_not_done_when_it_stopped_is_done_once_it_is_back() {
    let two = Two::new("along-stopped").await;
    two.is_let_in().await;
    two.is_copied().await;
    let (app, agent) = (&two.old().app, two.old().record(HERS).agent_id);
    let to = BTreeMap::from([("org-alpha".to_owned(), two.known_as[1].clone())]);
    moves::goes_to(app, &agent, to, None).await.unwrap();
    let to = Target {
        host: "the other one".to_owned(),
        id: two.known_as[1].clone(),
    };
    let member = app.member(HERS).unwrap();
    member.agent.set_move(Some(to)).await.unwrap();
    // The other one was told to go on, and has nothing but what came with the copy.
    goes_on(&two.other).await;
    two.asks(WHEN);
    settled().await;
    assert_eq!(two.said(), BTreeMap::new());

    // It starts again, and hears the organization anew.
    two.scene.org.cut();
    let last = two.asks(WHERE);
    is_through(&two.other, &last).await;
    settled().await;
    let read = two.read_there();
    assert_eq!(questions(&read), sorted([WHEN, WHERE]));
    assert_eq!(two.said(), BTreeMap::from([(NEW.to_owned(), read.len())]));
    assert!(seats_on(two.old()).await.is_empty());
}

/// Its server hands no place over between computers: it stays where it was.
#[tokio::test]
async fn with_a_server_from_before_that_it_is_quiet_there_and_sits_there_again_once_it_is_back() {
    let scene = between_two_where("along-older", OrgServer::before_moves).await;
    let two = Two::of(scene, "along-older", "usr-alice").await;
    two.is_let_in().await;
    let gave = two.moves_over().await;
    let stays = json!([{
        "org_id": "org-alpha", "room_id": CHAT, "room": "Alice and Bob", "asked": false,
        "why": "seat_moves_unknown",
    }]);
    assert_eq!((&gave["waits"], &gave["stays"]), (&json!([]), &stays));
    two.asks(WHEN);
    settled().await;
    assert_eq!(two.said(), BTreeMap::new());
    two.moves(&two.other, two.old()).await;
    let last = two.asks(WHERE);
    is_through(two.old(), &last).await;
    settled().await;
    // What it was asked while it was away stays unanswered.
    assert_eq!(questions(&two.scene.read()), sorted([WHERE]));
    assert_eq!(two.said(), BTreeMap::from([(OLD.to_owned(), 1)]));
}

#[tokio::test]
async fn what_it_follows_of_a_chat_stays_with_its_place_there() {
    let scene = between_two_where("along-stays", OrgServer::before_moves).await;
    let two = Two::of(scene, "along-stays", "usr-alice").await;
    two.is_let_in().await;
    let follows = json!({ "room_id": CHAT, "session": HERS });
    let followed = "/orgs/org-alpha/subscriptions";
    done(two.old().asks(Method::POST, followed, follows).await);
    two.moves_over().await;
    settled().await;
    for (host, count) in [(two.old(), 1), (&two.other, 0)] {
        let followed = done(host.asks(Method::GET, followed, Value::Null).await);
        let followed = followed["subscriptions"].as_array().unwrap();
        assert_eq!(followed.len(), count, "{followed:?}");
    }
}

/// It goes along to the same person only, by what the server says and by what the other computer
/// knows of itself.
#[tokio::test]
async fn nothing_goes_along_to_somebody_elses_computer() {
    let scene = between_two("along-others").await;
    let two = Two::of(scene, "along-others", "usr-bob").await;
    two.is_let_in().await;
    two.is_copied().await;
    let gave = leaves(two.old(), &two.other).await;
    assert_eq!(gave["stays"][0]["why"], "host_not_found", "{gave}");
    arrives(&two.other, &gave["along"]).await;
    two.asks(WHEN);
    settled().await;
    assert_eq!(two.said(), BTreeMap::new());
    assert_eq!(two.has_the_place().0, two.known_as[0]);
    assert!(seats_on(&two.other).await.is_empty());
    let has = &places(&two.other).await["along"];
    assert!(has["seats"].is_null() && has["asked"].is_null(), "{has}");
}

/// What it remembers of its rooms is nothing that agents tell each other.
#[tokio::test]
async fn no_agent_asks_for_what_goes_along_or_has_it_go() {
    let two = Two::new("along-agents").await;
    two.is_let_in().await;
    let host = two.old();
    let path = format!("/agents/places?session={HERS}");
    let hosts = json!({ "org-alpha": two.known_as[1] });
    let to = json!({ "host": "the other one", "id": "other-id" });
    let goes = json!({ "session": HERS, "moved_to": to, "hosts": hosts });
    let comes = json!({ "session": HERS, "moved_to": null, "along": {} });
    for by in [HERS, super::two::LATE] {
        let asked = host.agent_asks(by, Method::GET, &path, Value::Null).await;
        assert_eq!(asked.0, 403, "{}", asked.1);
        for body in [&goes, &comes] {
            let asked = host.agent_asks(by, Method::POST, "/agent-moved", body.clone());
            assert_eq!(asked.await.0, 403);
        }
    }
    assert_eq!(
        host.nobody_asks(Method::GET, &path, Value::Null).await.0,
        403
    );
    assert!(seats_on(host).await.contains(&CHAT.to_owned()));
}

/// Nor does a phone that an agent paired, before its user has said that it is theirs: they are asked
/// that. On one that is theirs no agent has an app do it.
#[tokio::test]
async fn what_goes_along_is_no_matter_of_a_phone_that_nobody_knows_or_an_agent_uses() {
    let two = Two::new("along-phones").await;
    two.is_let_in().await;
    let host = two.old();
    host.agent("agent-own", None).await;
    let phone = host.pairs_a_phone("agent-own").await;
    let path = format!("/agents/places?session={HERS}");
    let hosts = json!({ "org-alpha": two.known_as[1] });
    let to = json!({ "host": "the other one", "id": "other-id" });
    // A Janitor is not taken in, which is looked at after who asks.
    let copy = |along: Value| {
        let agent = json!({ "session": "agent-copied", "is_janitor": true });
        json!({ "agent": agent, "from": "elsewhere", "turns": [], "along": along })
    };
    let all = [
        (Method::GET, path.as_str(), Value::Null),
        (
            Method::POST,
            "/agent-moved",
            json!({ "session": HERS, "moved_to": to, "hosts": hosts }),
        ),
        (
            Method::POST,
            "/agent-moved",
            json!({ "session": HERS, "moved_to": null, "along": {} }),
        ),
        (Method::POST, "/agents/import", copy(json!({}))),
    ];
    let asks = async |is_used: bool, asked: &(Method, &str, Value)| {
        let (method, path, body) = asked;
        let asked = (method.clone(), *path, body);
        let (status, said) = host.phone_asks(&phone, is_used, asked).await;
        (
            status,
            said["error"].as_str().unwrap_or_default().to_owned(),
        )
    };
    let unconfirmed = (403, "device_unconfirmed".to_owned());
    for asked in &all {
        assert_eq!(asks(false, asked).await, unconfirmed, "{}", asked.1);
        assert_eq!(asks(true, asked).await.0, 403, "{}", asked.1);
    }
    // An agent that comes with nothing of the kind is not refused because of that.
    let (status, why) = asks(false, &(Method::POST, "/agents/import", copy(Value::Null))).await;
    assert_eq!(status, 409, "{why}");
    assert!(seats_on(host).await.contains(&CHAT.to_owned()));
    let mut cards = crate::library::decisions_of(&host.app, "agent-own");
    cards.retain(|card| card["decision"]["status"] == "pending");
    assert_eq!(cards.len(), 1, "{cards:?}");

    let theirs = json!({ "device_id": phone.device_id });
    let yes = host.asks(Method::POST, "/paired-devices/confirm", theirs);
    done(yes.await);
    for asked in &all {
        let (status, why) = asks(true, asked).await;
        assert_eq!(status, 403, "{}: {why}", asked.1);
        assert!(why.contains("are told to no agent"), "{why}");
    }
    assert_eq!(asks(false, &all[0]).await, (200, String::new()));
}

/// The organization runs the computer that it goes to. Alice's agent sits in the chat there once she
/// says yes to that, and goes on as if it had not been away.
async fn goes_where_the_organization_reads(two: &Two) {
    two.scene.org.runs(&two.known_as[1]);
    let seat = two.is_let_in().await;
    let limit = format!("/orgs/org-alpha/rooms/{CHAT}/limit");
    let limited = two
        .old()
        .asks(Method::POST, &limit, json!({ "an_hour": 7 }));
    done(limited.await);
    let gave = two.moves_over().await;
    let asks = json!([{
        "org_id": "org-alpha", "room_id": CHAT, "room": "Alice and Bob", "asked": false,
    }]);
    assert_eq!(
        (&gave["asks"], &gave["waits"], &gave["stays"]),
        (&asks, &json!([]), &json!([]))
    );
    until("it to wait there", async || {
        waits_on(&two.other).await == [CHAT]
    })
    .await;
    // She is asked once, for a place of its own.
    let places = two.scene.org.places(CHAT);
    assert_eq!(places.len(), 1, "{places:?}");
    assert_eq!(places[0]["state"], "requested");
    assert_eq!(places[0]["host_managed"], true);
    assert_ne!(places[0]["seat_id"], seat.as_str());
    assert!(!seats_on(two.old()).await.contains(&CHAT.to_owned()));
}

#[tokio::test]
async fn where_the_organization_runs_its_new_computer_it_is_quiet_until_its_owner_says_yes() {
    let two = Two::new("along-managed").await;
    goes_where_the_organization_reads(&two).await;
    two.asks(WHEN);
    settled().await;
    assert_eq!(two.said(), BTreeMap::new());

    two.scene.org.answers(CHAT, HERS, true);
    until("its seat", async || {
        seats_on(&two.other).await.contains(&CHAT.to_owned())
    })
    .await;
    let last = two.asks(WHERE);
    is_through(&two.other, &last).await;
    settled().await;
    let read = two.read_there();
    assert_eq!(questions(&read), sorted([WHEN, WHERE]));
    assert_eq!(two.said(), BTreeMap::from([(NEW.to_owned(), read.len())]));
    assert!(waits_on(&two.other).await.is_empty());
    // It asked for nothing itself, and nothing is said to it of that.
    let told = two.other.told(HERS).await;
    assert!(!told.contains("let you into the chat"), "{told}");
    // What its owner had set for the chat came along with that.
    let chats = two
        .other
        .asks(Method::GET, super::chats::CHATS, Value::Null);
    let chats = done(chats.await)["dms"].take();
    let mut chats = chats.as_array().unwrap().iter();
    let chat = chats.find(|chat| chat["room_id"] == CHAT).unwrap();
    assert_eq!(chat["answers_an_hour"], 7, "{chat}");
}

#[tokio::test]
async fn a_yes_that_lets_it_read_less_has_it_answer_nothing_from_before() {
    let two = Two::new("along-managed-less").await;
    goes_where_the_organization_reads(&two).await;
    two.asks(WHEN);
    two.scene.org.answers_with(CHAT, HERS, "new");
    until("its seat", async || {
        seats_on(&two.other).await.contains(&CHAT.to_owned())
    })
    .await;
    let last = two.asks(WHERE);
    is_through(&two.other, &last).await;
    settled().await;
    let read = two.read_there();
    assert_eq!(questions(&read), sorted([WHERE]));
    assert!(read.iter().all(|read| !read.asked.contains(WHEN)));
}

#[tokio::test]
async fn where_its_owner_says_no_to_its_new_computer_it_hears_that_once_and_sits_there_no_more() {
    let two = Two::new("along-managed-no").await;
    goes_where_the_organization_reads(&two).await;
    two.scene.org.answers(CHAT, HERS, false);
    until("it to be told", async || {
        two.other
            .told(HERS)
            .await
            .contains("whether you may go on from here")
    })
    .await;
    until("it to wait no more", async || {
        waits_on(&two.other).await.is_empty()
    })
    .await;
    two.asks(WHEN);
    two.scene.org.cut();
    settled().await;
    let told = two.other.told(HERS).await;
    assert_eq!(told.matches("They said no").count(), 1, "{told}");
    assert_eq!(two.said(), BTreeMap::new());
    assert!(!seats_on(&two.other).await.contains(&CHAT.to_owned()));
    assert!(two.scene.org.places(CHAT).is_empty());
}

/// The server had done it, and the old computer never heard what it said.
#[tokio::test]
async fn where_the_answer_to_its_move_is_lost_its_owner_is_asked_once_all_the_same() {
    let two = Two::new("along-managed-lost").await;
    let org = &two.scene.org;
    org.runs(&two.known_as[1]);
    let seat = two.is_let_in().await;
    two.is_copied().await;
    org.loses(&format!("POST /v1/rooms/{CHAT}/agents/{seat}/move"));
    let gave = leaves(two.old(), &two.other).await;
    arrives(&two.other, &gave["along"]).await;
    until("it to wait there", async || {
        waits_on(&two.other).await == [CHAT]
    })
    .await;
    assert_eq!(org.waiting(CHAT), [HERS]);
    org.answers(CHAT, HERS, true);
    let last = two.asks(WHEN);
    is_through(&two.other, &last).await;
    settled().await;
    assert_eq!(questions(&two.read_there()), sorted([WHEN]));
    assert_eq!(two.said(), BTreeMap::from([(NEW.to_owned(), 1)]));
}

/// The move is taken back before she has answered.
#[tokio::test]
async fn what_its_owner_is_asked_for_goes_back_with_it_and_a_yes_finds_it_as_it_was() {
    let two = Two::new("along-managed-back").await;
    goes_where_the_organization_reads(&two).await;
    two.asks(WHEN);
    let gave = two.moves(&two.other, two.old()).await;
    assert_eq!((&gave["asks"], &gave["stays"]), (&json!([]), &json!([])));
    until("it to wait here", async || {
        waits_on(two.old()).await == [CHAT]
    })
    .await;
    assert!(waits_on(&two.other).await.is_empty());
    assert_eq!(two.scene.org.waiting(CHAT), [HERS]);
    two.scene.org.answers(CHAT, HERS, true);
    let last = two.asks(WHERE);
    is_through(two.old(), &last).await;
    settled().await;
    let read = two.scene.read();
    assert_eq!(questions(&read), sorted([WHEN, WHERE]));
    assert_eq!(two.said(), BTreeMap::from([(OLD.to_owned(), read.len())]));
}
