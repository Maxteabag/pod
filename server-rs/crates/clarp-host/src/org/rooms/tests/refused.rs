//! A request to come into a chat that did not end with a yes: the agent hears that once, finds it
//! where it looks for its request, and is told so where it asks for the same again.

use super::two::{CHAT, LATE, between_two, between_two_where, to};
use super::*;
use crate::org::testing::Received;

impl Scene {
    /// What the Host told this agent of an organization in its own conversation, and what its owner
    /// reads beside that.
    async fn notes(&self, agent: &str) -> (usize, Vec<String>) {
        let log = self.host.log(agent).await;
        let notes = log
            .iter()
            .filter(|row| row["automation_kind"] == "organization");
        let lines = self.host.lines(agent).await.into_iter();
        (notes.count(), lines.map(|(line, _)| line).collect())
    }

    /// Until nothing of this agent's waits for an answer. What did not become a yes.
    async fn refused(&self, agent: &str) -> Value {
        until("its request to end", async || {
            self.chats(agent).await["waiting"] == json!([])
        })
        .await;
        self.chats(agent).await["refused"].take()
    }
}

#[tokio::test]
async fn a_no_is_heard_once_and_stands_in_the_list_from_then_on() {
    let scene = between_two("refused-heard").await;
    let org = &scene.org;
    let room = scene.asks_for_carol(json!({ "history": "new" })).await;
    assert_eq!(scene.chats(HERS).await["refused"], json!([]));
    org.answers(&room, HERS, false);
    let refused = scene.refused(HERS).await;
    for of in ["asked_at_ms", "ended_at_ms"] {
        assert!(refused[0][of].is_i64(), "{refused}");
    }
    let expected = json!([{
        "room_id": room, "with": "usr-carol", "session": HERS, "history": "new",
        "how": "refused", "asked_at_ms": refused[0]["asked_at_ms"],
        "ended_at_ms": refused[0]["ended_at_ms"],
        "note": "Its owner said no. They are asked again only once they say so.",
    }]);
    assert_eq!(refused, expected);
    assert_eq!(scene.chats("").await["refused"], expected);
    assert_eq!(scene.chats(LATE).await["refused"], json!([]));

    let note = scene.told(HERS).await;
    for part in [
        "not from your owner",
        "said no",
        "the chat with usr-carol",
        "do not ask them to accept it",
        "pod-admin org dm open --org org-alpha --with usr-carol",
    ] {
        assert!(note.contains(part), "{part}: {note}");
    }
    assert!(!scene.told(LATE).await.contains("said no"));
    // Its owner reads a line of their own, with names.
    let line = "You did not let agent-alice into the chat with “Carol”.";
    let said = json!({
        "key": "org.not_let_in",
        "params": { "agent": HERS, "person": "Carol" },
        "text": { "en": line, "nb": "Du slapp ikke agent-alice inn i chatten med «Carol»." },
    });
    assert_eq!(scene.host.lines(HERS).await, [(line.to_owned(), said)]);

    // However often this computer looks again, that was it. Nobody was asked again either.
    org.away(true);
    settled().await;
    org.away(false);
    org.lets_in_from(&room, "usr-carol", "agent-carol", "hst-carol", "new");
    settled().await;
    assert_eq!(scene.notes(HERS).await, (1, vec![line.to_owned()]));
    assert!(org.waiting(&room).is_empty());
    assert!(scene.seated_in(&room).await.is_empty());
}

#[tokio::test]
async fn whoever_was_refused_is_told_so_where_it_tries_again_and_is_not_held_up() {
    let scene = between_two("refused-again").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    let room = scene.asks_for_carol(json!({})).await;
    let path = format!("/orgs/org-alpha/rooms/{room}/history");
    let hello = json!({ "user_id": "usr-carol", "text": "Hello." });
    let tries = async |why: &str| {
        for answer in [
            scene.by(HERS, Method::GET, &path, Value::Null).await,
            scene.writes(HERS, hello.clone()).await,
        ] {
            assert_eq!(refused(&answer), (403, "agent_seat_required"));
            let said = answer.1["message"].as_str().unwrap();
            assert!(said.contains(why), "{said}");
            assert!(!said.contains("dm open"), "{said}");
        }
    };
    tries("has not said yes").await;
    org.answers(&room, HERS, false);
    scene.refused(HERS).await;
    tries("said no").await;

    // Its owner may have told it to. What it asks for gets through, with a word of the no before.
    let (status, again) = scene.opens(HERS, json!({ "user_id": "usr-carol" })).await;
    assert_eq!((status, &again["asked"]), (202, &json!(true)), "{again}");
    let note = again["note"].as_str().unwrap();
    assert!(note.contains("had said no to this before"), "{note}");
    let back = format!("pod-admin org dm remove --org org-alpha --room {room}.");
    assert!(note.ends_with(&back), "{note}");
    assert_eq!(org.waiting(&room), [HERS]);
    let chats = scene.chats(HERS).await;
    assert_eq!(chats["refused"], json!([]));
    assert_eq!(chats["waiting"].as_array().unwrap().len(), 1, "{chats}");

    // A yes is one, whatever they said before.
    org.answers(&room, HERS, true);
    until("its seat", async || scene.seated_in(&room).await == [HERS]).await;
    until("it to be told", async || {
        scene.told(HERS).await.contains("let you into the chat")
    })
    .await;
    let chats = scene.chats(HERS).await;
    assert_eq!(
        (
            &chats["waiting"],
            &chats["refused"],
            &chats["dms"][0]["room_id"]
        ),
        (&json!([]), &json!([]), &json!(room))
    );
    let written = scene.writes(HERS, hello.clone()).await;
    assert_eq!(written.0, 201, "{}", written.1);
    assert_eq!(org.said_by(&room, HERS).len(), 1);
}

/// It sits in the chat, is sent away by its owner there, and asks at once to come back. It calls
/// the chat by its id first, and by the other person after the no.
#[tokio::test]
async fn one_that_sat_there_before_hears_of_a_no_and_of_a_yes_like_any_other() {
    let scene = between_two("refused-sat").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    scene.is_let_in(HERS).await;
    org.sends_away(CHAT, "usr-alice", HERS);
    for (yes, asks) in [
        (false, json!({ "room_id": CHAT, "history": "new" })),
        (true, json!({ "user_id": "usr-bob", "history": "new" })),
    ] {
        let (status, said) = scene.opens(HERS, asks).await;
        assert_eq!((status, &said["asked"]), (202, &json!(true)), "{said}");
        assert_eq!(said["room_id"], CHAT, "{said}");
        let note = said["note"].as_str().unwrap();
        assert_eq!(note.contains("had said no to this before"), yes, "{note}");
        org.answers(CHAT, HERS, yes);
        let refused = scene.refused(HERS).await;
        assert_eq!(refused.as_array().unwrap().len(), usize::from(!yes));
    }
    let told = scene.told(HERS).await;
    let invites = "pod-admin org dm invite --org org-alpha --room room-two";
    for part in ["said no", invites, "let you into the chat"] {
        assert!(told.contains(part), "{part}: {told}");
    }
    let lines = [
        "You did not let agent-alice into the chat it asked for.",
        "You let agent-alice into the chat with “Bob”.",
    ];
    assert_eq!(
        scene.notes(HERS).await,
        (2, lines.map(str::to_owned).to_vec())
    );
    org.say(CHAT, to(&[HERS], "@agent-alice when is it?"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
}

/// Which of the two it was its server does not say.
#[tokio::test]
async fn a_request_that_was_taken_away_or_that_nobody_can_answer_ends_as_well() {
    type Ends = fn(&OrgServer, &str);
    let ends: [(&str, Ends); 2] = [
        ("refused-taken", |org, room| org.takes_away(room, HERS)),
        ("refused-left", |org, room| org.takes_nobody_in(room)),
    ];
    for (name, ends) in ends {
        let scene = between_two(name).await;
        let room = scene.asks_for_carol(json!({})).await;
        ends(&scene.org, &room);
        let refused = scene.refused(HERS).await;
        assert_eq!(refused[0]["how"], "gone", "{refused}");
        let told = scene.told(HERS).await;
        assert!(told.contains("was taken away without an answer"), "{told}");
        assert!(!told.contains("said no"), "{told}");
        let line = "agent-alice no longer asks to come into the chat with “Carol”.";
        assert_eq!(scene.notes(HERS).await, (1, vec![line.to_owned()]));
        let (_, again) = scene.opens(HERS, json!({ "user_id": "usr-carol" })).await;
        let note = again["note"].as_str().unwrap();
        assert!(
            note.contains("taken away without an answer, and they are asked anew"),
            "{note}"
        );
    }
}

/// One that is put away goes on with no answer, so nobody is asked for it any more.
#[tokio::test]
async fn one_that_is_put_away_waits_to_come_into_no_chat() {
    let scene = between_two("refused-put-away").await;
    let (org, host) = (&scene.org, &scene.host);
    crate::library::put_away::start(&host.app);
    scene.is_let_in(HERS).await;
    let room = scene.asks_for_carol(json!({})).await;
    let archives = async |archived: bool| {
        let asked = json!({ "session": HERS, "archived": archived });
        done(host.asks(Method::POST, "/agent-archive", asked).await);
    };
    archives(true).await;
    until("its request to be taken back", async || {
        org.waiting(&room).is_empty()
    })
    .await;
    let line = "agent-alice no longer asks to come into the chat with “Carol”.";
    until("its owner to read that", async || {
        scene.notes(HERS).await.1 == [line]
    })
    .await;
    // Taken back it sits where it sat, and was told nothing that would have had it work.
    archives(false).await;
    settled().await;
    let chats = scene.chats("").await;
    assert_eq!(
        (&chats["waiting"], &chats["refused"]),
        (&json!([]), &json!([]))
    );
    assert_eq!(scene.seated_in(CHAT).await, [HERS]);
    assert_eq!(scene.notes(HERS).await, (0, vec![line.to_owned()]));
}

#[tokio::test]
async fn a_no_is_found_however_this_computer_missed_it() {
    let scene = between_two("refused-unheard").await;
    let room = scene.asks_for_carol(json!({})).await;
    scene.org.away(true);
    scene.org.answers(&room, HERS, false);
    settled().await;
    assert!(!scene.told(HERS).await.contains("said no"));
    scene.org.away(false);
    scene.refused(HERS).await;
    assert!(scene.told(HERS).await.contains("said no"));

    // Who works there no more has nothing to hear of it any more.
    let moved = ["org", "unbind", "--session", HERS];
    let moved = scene.host.admin("", &moved).await;
    assert_eq!(moved.exit, 0, "{moved:?}");
    assert_eq!(scene.chats("").await["refused"], json!([]));
}

/// A server from before that tells a computer nothing of a no. The request waits then, and it is
/// said of it that this may be why.
#[tokio::test]
async fn where_a_no_is_not_told_the_request_says_that_it_may_have_been_refused() {
    let scene = between_two_where("refused-untold", OrgServer::before_answers).await;
    let org = &scene.org;
    let asked = json!({ "room_id": CHAT });
    let (_, said) = scene.opens(HERS, asked).await;
    let note = said["note"].as_str().unwrap();
    assert!(note.contains("Of a no it is told nothing"), "{note}");
    org.answers(CHAT, HERS, false);
    settled().await;
    let chats = scene.chats(HERS).await;
    let note = chats["waiting"][0]["note"].as_str().unwrap();
    assert!(note.contains("may have said no to this by now"), "{note}");
    assert_eq!(chats["refused"], json!([]));
    assert_eq!(scene.notes(HERS).await, (0, Vec::new()));
    // It is not asked for what it does not know.
    let seat = |row: &&Received| row.method == "GET" && row.path.contains("/agents/");
    assert_eq!(org.received().iter().filter(seat).count(), 0);
}

/// An agent whose record cannot be opened takes no message, so it cannot be told of a no. That holds
/// up nobody who is looked at after it, and is not tried for ever.
#[tokio::test]
async fn one_that_cannot_be_told_holds_up_nobody() {
    let scene = between_two("refused-moved").await;
    let org = &scene.org;
    // Requests are looked at in the order of their agents' ids.
    let mut both = [HERS, LATE].map(|name| scene.host.record(name));
    both.sort_by(|one, other| one.agent_id.cmp(&other.agent_id));
    let [shut, other] = both.each_ref().map(|agent| agent.session.as_str());
    for agent in [shut, other] {
        let (status, said) = scene.opens(agent, json!({ "room_id": CHAT })).await;
        assert_eq!((status, &said["asked"]), (202, &json!(true)), "{said}");
    }
    let member = scene.host.app.member(shut).unwrap();
    let closes = move || member.agent.close(PATIENCE);
    assert!(tokio::task::spawn_blocking(closes).await.unwrap());

    org.answers(CHAT, shut, false);
    org.answers(CHAT, other, true);
    until("the other one's seat", async || {
        scene.seated_in(CHAT).await == [other]
    })
    .await;

    // And its server is not asked about the first one for ever: a look that starts over does so
    // after half a second, and then ever later.
    let asked = || {
        let rows = org.received();
        let about = |row: &&Received| row.method == "GET" && row.path.contains("/agents/");
        rows.iter().filter(about).count()
    };
    let is_quiet = async |seconds| {
        let so_far = asked();
        tokio::time::sleep(std::time::Duration::from_secs(seconds)).await;
        asked() == so_far
    };
    until("the looks to come to their end", async || is_quiet(1).await).await;
    assert!(is_quiet(3).await, "a look starts over");
}
