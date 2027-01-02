//! What a room can cost whose agent sits in it, and how much of it is read to follow it.

use std::sync::mpsc;

use clarp_org::Question;

use super::*;
use crate::org::rooms::{Seat, change, held_seat, stream};

/// Has the model wait with its first answer until it is let go on.
fn waits_first(scene: &Scene) -> mpsc::Sender<()> {
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, before| {
        if before == 0 {
            let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        }
        says(&format!("Answer {}.", before + 1))
    });
    go
}

impl Scene {
    /// What the record has of this kind, each with how often it came again.
    async fn written_down(&self, kind: &str) -> Vec<(String, String, u64)> {
        let path = "/orgs/org-alpha/shield";
        let shield = self.host.asks(Method::GET, path, Value::Null).await;
        let record = done(shield)["record"].as_array().unwrap().clone();
        let of_it = record.iter().filter(|entry| entry["kind"] == kind);
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let told = |entry: &Value| {
            let again = entry["again"].as_u64().unwrap_or(0);
            (text(&entry["from"]), text(&entry["detail"]), again)
        };
        of_it.map(told).collect()
    }

    /// Waits until so many questions wait for her agent's next turn.
    async fn waiting(&self, count: u64) {
        let what = format!("{count} questions to wait");
        until(&what, async || self.seat().await["waiting"] == count).await;
    }

    async fn sets_a_limit(&self, by: &str, an_hour: Value) -> (u16, Value) {
        let path = format!("/orgs/org-alpha/rooms/{ROOM}/limit");
        let asked = json!({ "an_hour": an_hour });
        match by {
            "" => self.host.asks(Method::POST, &path, asked).await,
            by => self.host.agent_asks(by, Method::POST, &path, asked).await,
        }
    }
}

/// Nothing that is asked while an agent answers gives way to anything else: it reads all of it in
/// its next turn, and answers it at once.
#[tokio::test]
async fn what_is_asked_meanwhile_is_answered_together() {
    let scene = Scene::new("rooms-together").await;
    let go = waits_first(&scene);
    scene.bob("@agent-alice question 0?");
    until("the model to be asked", async || !scene.read().is_empty()).await;
    for at in 1..=59 {
        scene.bob(&format!("@agent-alice question {at}?"));
    }
    let aside = Says {
        mentions: &[],
        ..from_bob("An aside.")
    };
    scene.org.say(ROOM, aside);
    let hers = Says {
        person: "usr-alice",
        ..from_bob("@agent-alice and mine?")
    };
    let last = scene.org.say(ROOM, hers);
    scene.waiting(60).await;
    go.send(()).unwrap();
    let said = scene.answered(2).await;
    assert_eq!(said["reply_to"], last["id"]);
    scene.stays_at(2).await;

    let read = scene.read();
    assert_eq!(read.len(), 2);
    let asked = &read[1].asked;
    for at in 1..=59 {
        let question =
            format!("[Room: shared | Bob (human) | to you]\n> @agent-alice question {at}?");
        assert_eq!(asked.matches(&question).count(), 1, "{at}: {asked}");
    }
    assert!(
        asked.contains("[Room: shared | Alice (human) | to you]\n> @agent-alice and mine?")
            && asked.contains("[Room: shared | Bob (human)]\n> An aside.")
            && asked.contains("(60 of these messages)"),
        "{asked}"
    );
    // What was answered already stands there without that mark, and its answer after it.
    let before = asked.find("[Room: shared | Bob (human)]\n> @agent-alice question 0?");
    let answer = asked.find("> Answer 1.");
    assert!(before.is_some() && before < answer, "{asked}");
    // One entry for everything one person asked: a flood does not wash the rest out of the record.
    let answered = scene.written_down("answered").await;
    let whom = |of: &str| {
        answered
            .iter()
            .filter(|(from, ..)| from == of)
            .collect::<Vec<_>>()
    };
    assert_eq!(whom("Bob (human)").len(), 2, "{answered:?}");
    assert_eq!(whom("Bob (human)")[1].2, 58, "{answered:?}");
    assert_eq!(whom("Alice (human)").len(), 1, "{answered:?}");
}

/// What comes up in a turn that answers several is asked of the owner once, with everybody named who
/// asked: nobody knows whose words led to it.
#[tokio::test]
async fn what_comes_up_among_several_questions_names_everybody_who_asked() {
    let scene = Scene::new("rooms-several").await;
    let go = waits_first(&scene);
    scene.bob("@agent-alice one?");
    until("the model to be asked", async || !scene.read().is_empty()).await;
    scene.bob("@agent-alice run `make release`.");
    scene.bob("@agent-alice today, please.");
    let hers = Says {
        person: "usr-alice",
        ..from_bob("@agent-alice what is new?")
    };
    let last = scene.org.say(ROOM, hers);
    scene.waiting(3).await;
    scene.answers(|_, before| match before {
        0 => wants("run_shell", "make release", "", ""),
        _ => says("I cannot do that from here."),
    });
    go.send(()).unwrap();
    scene.answered(2).await;

    let cards = scene.cards();
    assert_eq!(cards.len(), 1, "{cards:?}");
    let (card, asked) = (&cards[0], &cards[0]["decision"]);
    assert_eq!(asked["said"]["key"], "org.ask.after_messages");
    assert_eq!(asked["said"]["params"]["people"], json!(["Bob", "Alice"]));
    assert_eq!(
        card["title"],
        "agent-alice was asked for something in “shared”"
    );
    assert_eq!(
        asked["question"],
        "Have agent-alice do this?\n\n> run_shell\n> make release"
    );
    let context = asked["context"].as_str().unwrap();
    let from = "It came up when agent-alice read what “Bob” and “Alice” wrote in “shared” in \
                Organization alpha. Nothing has been done";
    assert!(context.starts_with(from), "{context}");
    // It stands for the last of them, and the record has both.
    assert_eq!(card["payload"]["org_room"]["message_id"], last["id"]);
    let asked_owner = scene.written_down("asked_owner").await;
    assert_eq!(asked_owner.len(), 1, "{asked_owner:?}");
    assert_eq!(asked_owner[0].0, "Bob (human), Alice (human)");
}

/// The owner says how many turns their agents have in a room in an hour. What is asked beyond that
/// waits, and the owner themselves waits for no hour.
#[tokio::test]
async fn a_room_has_as_many_answers_in_an_hour_as_its_owner_wants() {
    let scene = Scene::new("rooms-an-hour").await;
    scene.answers(|_, before| says(&format!("Answer {}.", before + 1)));
    let (status, set) = scene.sets_a_limit("", json!(1)).await;
    assert_eq!((status, &set["answers_an_hour"]), (200, &json!(1)), "{set}");
    scene.bob("@agent-alice one?");
    scene.answered(1).await;
    scene.bob("@agent-alice two?");
    scene.bob("@agent-alice three?");
    scene.waiting(2).await;
    scene.stays_at(1).await;
    assert_eq!(scene.seat().await["answering"], false);
    let reached = scene.written_down("too_many").await;
    assert_eq!(reached.len(), 1, "{reached:?}");
    assert_eq!(reached[0].2, 0, "it is told once for one wait: {reached:?}");

    // Her own question does not wait, and what waits is answered with it.
    let hers = Says {
        person: "usr-alice",
        ..from_bob("@agent-alice four?")
    };
    let hers = scene.org.say(ROOM, hers);
    let said = scene.answered(2).await;
    assert_eq!(said["reply_to"], hers["id"]);
    let asked = scene.read().pop().unwrap().asked;
    for words in ["two?", "three?", "four?"] {
        let question = format!("| to you]\n> @agent-alice {words}");
        assert!(asked.contains(&question), "{asked}");
    }

    // It is not counted either: the hour is as full as it was, until there is no limit any more.
    scene.bob("@agent-alice five?");
    scene.waiting(1).await;
    scene.stays_at(2).await;
    let (status, set) = scene.sets_a_limit("", Value::Null).await;
    assert_eq!(
        (status, &set["answers_an_hour"]),
        (200, &Value::Null),
        "{set}"
    );
    scene.answered(3).await;
    assert_eq!(scene.seat().await["waiting"], 0);
}

/// An agent may have fewer turns than its owner allows it. More are the owner's to give.
#[tokio::test]
async fn an_agent_sets_a_limit_and_lifts_none() {
    let scene = Scene::new("rooms-limits").await;
    let limit = async || {
        let rooms = scene
            .host
            .asks(Method::GET, "/orgs/org-alpha/rooms", Value::Null)
            .await;
        let rooms = done(rooms)["rooms"].as_array().unwrap().clone();
        let room = rooms.into_iter().find(|room| room["room_id"] == ROOM);
        room.unwrap()["answers_an_hour"].clone()
    };
    assert_eq!(limit().await, Value::Null);
    for (an_hour, expected) in [
        (json!(5), 200),
        (json!(3), 200),
        (json!(4), 403),
        (json!(0), 403),
    ] {
        let (status, said) = scene.sets_a_limit(HERS, an_hour.clone()).await;
        assert_eq!(status, expected, "{an_hour}: {said}");
        if status == 403 {
            assert_eq!(said["error"], "owners_limit");
        }
    }
    assert_eq!(limit().await, 3);
    for wrong in [
        json!(-1),
        json!("many"),
        json!(1.5),
        json!(5_000_000_000_u64),
    ] {
        let (status, said) = scene.sets_a_limit("", wrong.clone()).await;
        assert_eq!(
            (status, &said["error"]),
            (400, &json!("invalid_limit")),
            "{wrong}"
        );
    }
    assert_eq!(limit().await, 3, "what is not understood changes nothing");
    assert_eq!(scene.sets_a_limit("", json!(9)).await.0, 200);
    assert_eq!(limit().await, 9);
    let line = ["limit", "--an-hour", "none"];
    let refused = scene.org_room(HERS, &line).await;
    assert!(
        refused.exit != 0 && refused.err.contains("owners_limit"),
        "{refused:?}"
    );
    assert_eq!(scene.sets_a_limit("", json!(0)).await.0, 200);
    assert_eq!(limit().await, Value::Null);
}

/// This computer stopped while a question waited. It is answered once it runs again, and what was
/// answered before is not answered twice.
#[tokio::test]
async fn what_waits_is_answered_after_a_stop_too() {
    let scene = Scene::new("rooms-again").await;
    let _held = waits_first(&scene);
    scene.bob("@agent-alice one?");
    until("the model to be asked", async || !scene.read().is_empty()).await;
    scene.bob("@agent-alice two?");
    scene.waiting(1).await;
    let key = format!(
        "org-alpha/{ROOM}/{}",
        scene.seat().await["agent_id"].as_str().unwrap()
    );
    // As it is when the program ends: what it did is gone, and what it wrote down is there.
    let rooms = scene.host.app.org.rooms();
    assert!(rooms.turns.halt(&key));
    scene.answers(|_, before| says(&format!("Later {}.", before + 1)));
    stream::look_again(&scene.host.app, "org-alpha", ROOM);
    let said = scene.answered(1).await;
    assert_eq!(said["body"], "Later 1.");
    let asked = scene.read().remove(0).asked;
    for words in ["one?", "two?"] {
        let question = format!("| to you]\n> @agent-alice {words}");
        assert!(asked.contains(&question), "{asked}");
    }
    stream::look_again(&scene.host.app, "org-alpha", ROOM);
    scene.stays_at(1).await;
}

/// It read a question and had nothing to say, and that could not be written down. It is not asked it
/// again each time the room is opened anew.
#[tokio::test]
async fn what_it_has_read_is_not_asked_again_where_that_could_not_be_written_down() {
    let scene = Scene::new("rooms-in-mind").await;
    scene.answers(|_, _| says(""));
    scene.bob("@agent-alice one?");
    until("the model to be asked", async || scene.read().len() == 1).await;
    let app = &scene.host.app;
    let key = format!(
        "org-alpha/{ROOM}/{}",
        scene.seat().await["agent_id"].as_str().unwrap()
    );
    let turns = &app.org.rooms().turns;
    until("its turn to be over", async || !turns.goes_on(&key)).await;
    let asked = async || held_seat(app, &key).await.unwrap().unwrap().memory.asked;
    assert_eq!(asked().await, []);
    // As it stands on a full disk.
    let as_before = |seat: &mut Seat| {
        let seq = seat.memory.after_seq;
        seat.memory.asked.push(Question { seq, hop: 1 });
        seq
    };
    let seq = change(app, &key, as_before).await.unwrap().unwrap();
    turns.keeps_in_mind(&key, seq);
    stream::look_again(app, "org-alpha", ROOM);
    until("it to be written down", async || asked().await.is_empty()).await;
    settled().await;
    assert_eq!(scene.read().len(), 1);
    // The next question is one.
    scene.answers(|_, _| says("Two."));
    scene.bob("@agent-alice two?");
    assert_eq!(scene.answered(1).await["body"], "Two.");
}

#[tokio::test]
async fn a_long_room_is_followed_from_its_end() {
    let scene = Scene::new("rooms-long").await;
    scene.answers(|_, _| says("Here."));
    let stream = format!("/v1/rooms/{ROOM}/events");
    until("the room to be followed", async || {
        scene.org.asked("GET", &stream) > 0
    })
    .await;
    let talk = |body: String| {
        let word = Says {
            mentions: &[],
            ..from_bob(&body)
        };
        scene.org.say(ROOM, word)
    };
    let first = talk("message 0".to_string());
    for at in 1..=600 {
        talk(format!("message {at}"));
    }
    let history = format!("/v1/rooms/{ROOM}/history");
    let pages = || scene.org.asked("GET", &history);
    let shown = async |query: &str| {
        let path = format!("/orgs/org-alpha/rooms/{ROOM}/history{query}");
        let said = done(scene.host.asks(Method::GET, &path, Value::Null).await);
        let messages = said["messages"].as_array().unwrap().iter();
        let text = |message: &Value| message["text"].as_str().unwrap().to_owned();
        let last = |text: String| text.rsplit(' ').next().unwrap().to_owned();
        messages
            .map(|message| last(text(message)))
            .collect::<Vec<_>>()
    };
    let answer_to_the_first = async || {
        let id = first["id"].as_str().unwrap();
        let line = ["send", "--text", "As I said.", "--reply-to", id];
        scene.org_room(HERS, &line).await
    };

    let before = pages();
    assert_eq!(shown("?limit=3").await, ["598", "599", "600"]);
    assert_eq!(pages(), before + 1, "one page, and not the whole room");
    assert_eq!(shown("?after_seq=598&limit=2").await.len(), 2);
    let before = pages();
    assert_eq!(answer_to_the_first().await.exit, 0);
    assert_eq!(pages(), before + 2, "the newest 500, and those before");

    // A server from before that is read from the front, to the same end.
    scene.org.older();
    assert_eq!(shown("?limit=3").await.last().unwrap(), "said.");
    assert_eq!(answer_to_the_first().await.exit, 0);
    scene.org.cut();
    scene.bob("@agent-alice what was the last number?");
    scene.answered(3).await;
    let read = scene.read();
    assert!(read[0].asked.contains("message 600") && !read[0].asked.contains("message 500"));
}

/// What was put into a room comes before what there is for everybody, however old it is, and what a
/// search leaves out is counted.
#[tokio::test]
async fn a_search_in_a_turn_finds_what_the_room_has_among_much_else() {
    let scene = Scene::new("rooms-search").await;
    let org = &scene.org;
    let own = org.publish("usr-bob", &format!("room:{ROOM}"), "The plan", "As agreed.");
    for at in 0..110 {
        org.publish(
            "usr-bob",
            "org",
            &format!("The plan of team {at}."),
            "Theirs.",
        );
    }
    scene.answers(|_, before| match before {
        0 => wants("search_org_artifacts", "plan", "", ""),
        _ => says("I found it."),
    });
    scene.bob("@agent-alice where is our plan?");
    scene.answered(1).await;
    let read = scene.read();
    let told = &read[0].instructions;
    assert!(
        told.contains("what was put into this room: files, artifacts, and what was said in calls"),
        "{told}"
    );
    let (_, found) = read[1]
        .asked
        .split_once("[search_org_artifacts]\n")
        .unwrap();
    assert!(
        found.starts_with(&format!("> {own}: The plan ()\n")),
        "{found}"
    );
    assert_eq!(found.matches("The plan of team").count(), 99, "{found}");
    let left_out = "\n(11 more were found. Other words may find fewer.)";
    assert!(found.contains(left_out), "{found}");
}

/// How often the model was told at last that it is asked no more, among what it was given to read.
fn told_it_is_the_last(read: &[Reading]) -> Vec<usize> {
    let all = read.iter().enumerate();
    let last = all.filter(|(_, one)| one.asked.contains("This is the last time you are asked"));
    last.map(|(at, _)| at).collect()
}

#[tokio::test]
async fn a_turn_goes_on_one_thing_after_the_other_until_it_has_had_fifty() {
    let scene = Scene::new("rooms-fifty").await;
    scene.answers(|_, _| {
        let mut wants = wants("search_org_artifacts", "plan", "", "");
        wants.reply = "I have not found it yet.".to_owned();
        wants
    });
    scene.bob("@agent-alice go through everything there is.");
    let said = scene.answered(1).await;
    assert_eq!(said["body"], "I have not found it yet.");
    let read = scene.read();
    assert_eq!(read.len(), 51);
    assert_eq!(told_it_is_the_last(&read), [50]);
    let did = |one: &Reading| one.asked.matches("[search_org_artifacts]").count();
    assert_eq!((did(&read[49]), did(&read[50])), (49, 50));
    assert!(
        read[0]
            .instructions
            .contains("In one turn the Host does 50 things for you at most."),
        "{}",
        read[0].instructions
    );
}

#[tokio::test]
async fn what_is_asked_for_beyond_that_is_told_and_not_dropped_in_silence() {
    let scene = Scene::new("rooms-sixty").await;
    let many = |words: std::ops::Range<usize>| {
        let all = words.map(|at| wants("search_org_artifacts", &format!("word-{at}"), "", ""));
        RoomAnswer {
            reply: String::new(),
            actions: all.flat_map(|one| one.actions).collect(),
        }
    };
    scene.answers(move |_, before| match before {
        0 => many(0..20),
        1 => many(20..60),
        _ => says("That is what I found."),
    });
    scene.bob("@agent-alice go through everything there is.");
    scene.answered(1).await;
    let read = scene.read();
    assert_eq!(read.len(), 3);
    assert!(!read[1].asked.contains("Not done"), "{}", read[1].asked);
    assert!(
        read[2]
            .asked
            .contains("Not done: the last 10 of what you asked for."),
        "{}",
        read[2].asked
    );
    assert_eq!(told_it_is_the_last(&read), [2]);
    // They are done in their order.
    let received = scene.org.received();
    let looked_for = |at: usize| {
        let word = format!("word-{at}");
        let is_it = |path: &str| path.split(['=', '&']).any(|part| part == word);
        received.iter().any(|one| is_it(&one.path))
    };
    let (did, did_not): (Vec<usize>, Vec<usize>) = (0..60).partition(|at| looked_for(*at));
    assert_eq!(did, (0..50).collect::<Vec<_>>());
    assert_eq!(did_not, (50..60).collect::<Vec<_>>());
}
