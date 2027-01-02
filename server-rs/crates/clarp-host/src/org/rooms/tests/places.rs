//! Whose place in a chat it is: the agent's that was let in, whatever it is called by now, and not
//! that of another one with its name. And what becomes of a place that its agent has left.

use super::two::{CHAT, LATE, OUTSIDE, between_two, to};
use super::*;

const RENAMED: &str = "agent-renamed";

impl Scene {
    /// The owner calls an agent this.
    async fn is_called(&self, session: &str, name: &str) {
        let asked = json!({ "session": session, "name": name });
        done(self.host.asks(Method::POST, "/agent-rename", asked).await);
    }

    async fn is_deleted(&self, session: &str) {
        let path = format!("/agents/{session}");
        done(self.host.asks(Method::DELETE, &path, Value::Null).await);
    }

    /// The owner takes an agent of theirs out of the chat.
    async fn is_taken_out(&self, session: &str) -> Value {
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/leave");
        let asked = json!({ "session": session });
        done(self.host.asks(Method::POST, &path, asked).await)
    }

    /// Alice lets an agent of hers into the chat, and it may read all of it.
    fn lets_in_for_all(&self, agent: &str) {
        let host = self.org.host_of("usr-alice");
        self.org
            .lets_in_from(CHAT, "usr-alice", agent, &host, "all");
    }

    /// What an agent reads of the chat, after it tried to sit down there by itself.
    async fn reads_once_it_sits(&self, agent: &str) -> String {
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/join");
        let sat = self
            .host
            .agent_asks(agent, Method::POST, &path, json!({}))
            .await;
        let read = self.reads_the_chat(agent, "").await;
        format!("sits down: {sat:?}, reads: {read:?}")
    }

    /// The chat's stream ends and is opened again, so who is in the chat is looked at anew.
    async fn is_looked_at_anew(&self, meanwhile: impl FnOnce(&OrgServer)) {
        let stream = format!("/v1/rooms/{CHAT}/events");
        until("the chat's stream", async || {
            self.org.asked("GET", &stream) > 0
        })
        .await;
        settled().await;
        let so_far = self.org.asked("GET", &stream);
        self.org.away(true);
        meanwhile(&self.org);
        self.org.away(false);
        until("the chat to be looked at anew", async || {
            self.org.asked("GET", &stream) > so_far || self.kept_here().await.is_empty()
        })
        .await;
        settled().await;
    }

    /// Nobody let this agent in, so it asks in vain by a name that is another one's there, and
    /// nobody is asked for it.
    async fn gets_in_by_no_name_of_anothers(&self, agent: &str) {
        let waiting = self.org.waiting(CHAT);
        for whom in [json!({ "room_id": CHAT }), json!({ "user_id": "usr-bob" })] {
            let asked = self.opens(agent, whom).await;
            assert_eq!(refused(&asked), (409, "agent_name_taken"));
        }
        assert_eq!(self.org.waiting(CHAT), waiting);
        let read = self.reads_once_it_sits(agent).await;
        assert!(!read.contains("canary"), "nobody let it in: {read}");
    }
}

/// An agent may read another one of its owner's, and so it may give it a name, and take the one
/// that is free then.
#[tokio::test]
async fn an_agent_that_takes_anothers_name_does_not_come_into_its_chat() {
    let scene = between_two("places-takes-the-name").await;
    scene.org.say(CHAT, to(&[], "canary-before"));
    scene.lets_in_for_all(LATE);
    done(scene.sits_between(LATE).await);
    for (session, name) in [(LATE, RENAMED), (OUTSIDE, LATE)] {
        let asked = json!({ "session": session, "name": name });
        let renamed = scene
            .host
            .agent_asks(OUTSIDE, Method::POST, "/agent-rename", asked);
        done(renamed.await);
    }
    scene.gets_in_by_no_name_of_anothers(OUTSIDE).await;
    scene.is_looked_at_anew(|_| {}).await;
    assert_eq!(scene.kept_here().await, [LATE], "the one that was let in");
}

/// The place of an agent that is deleted is given back, and a new one of its name asks for one of
/// its own: also where the server was away just then.
#[tokio::test]
async fn a_new_agent_by_the_name_of_one_that_is_gone_does_not_come_into_its_chat() {
    for is_away in [false, true] {
        let scene = between_two(&format!("places-by-its-name-{is_away}")).await;
        let org = &scene.org;
        org.say(CHAT, to(&[], "canary-before"));
        scene.lets_in_for_all(LATE);
        done(scene.sits_between(LATE).await);
        org.away(is_away);
        scene.is_deleted(LATE).await;
        let made = scene.host.agent(LATE, Some("org-alpha")).await;
        if is_away {
            settled().await;
            assert_eq!(org.sitting(CHAT), [LATE]);
            org.away(false);
        } else {
            until("its place to be given back", async || {
                org.sitting(CHAT).is_empty()
            })
            .await;
        }
        let read = scene.reads_once_it_sits(&made.session).await;
        assert!(!read.contains("canary"), "nobody let it in: {read}");
        let (status, asked) = scene.opens(LATE, json!({ "room_id": CHAT })).await;
        assert_eq!((status, &asked["asked"]), (202, &json!(true)), "{asked}");
        assert!(org.sitting(CHAT).is_empty());
        org.answers_with(CHAT, LATE, "new");
        until("its seat", async || scene.kept_here().await == [LATE]).await;
        let read = scene.reads_once_it_sits(LATE).await;
        assert!(!read.contains("canary"), "{read}");
    }
}

/// An agent that its owner gives another name sits where it sat. The chat shows it by the name it
/// was let in under, and it speaks and is heard by that.
#[tokio::test]
async fn an_agent_with_a_new_name_stays_in_its_chats() {
    let scene = between_two("places-new-name").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    // Its session is called otherwise, as most are.
    scene.is_called(LATE, "Agent First").await;
    scene.is_let_in_as(LATE, "Agent First").await;
    scene.is_called(LATE, RENAMED).await;
    let said = || scene.between("Agent First").len();
    for (nth, name) in ["Agent First", "agent-first", RENAMED, LATE]
        .into_iter()
        .enumerate()
    {
        org.say(CHAT, to(&[name], "When is it?"));
        until("its answer", async || said() == nth + 1).await;
    }
    let asked = &scene.read()[0].instructions;
    assert!(asked.starts_with("You are Agent First,"), "{asked}");
    let writes = json!({ "room_id": CHAT, "text": "At nine." });
    let path = "/orgs/org-alpha/dms/send";
    let wrote = scene.host.agent_asks(LATE, Method::POST, path, writes);
    assert_eq!(done(wrote.await)["message"]["from_agent"], "Agent First");
    scene.is_looked_at_anew(|_| {}).await;
    assert_eq!(scene.kept_here().await, [LATE], "it lost its seat");
    // One that asks to come in is in, and nobody is asked for it.
    for whom in [json!({ "room_id": CHAT }), json!({ "user_id": "usr-bob" })] {
        let (status, asked) = scene.opens(LATE, whom).await;
        assert_eq!((status, &asked["asked"]), (200, &json!(false)), "{asked}");
    }
    assert!(org.waiting(CHAT).is_empty());
    assert_eq!(org.sitting(CHAT), ["Agent First"]);
}

/// An agent that hears every message knows its own again, whatever it is called by now. One that
/// does not answers itself.
#[tokio::test]
async fn an_agent_with_a_new_name_does_not_answer_itself() {
    let scene = between_two("places-itself").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    org.lets_in(CHAT, "usr-alice", LATE);
    let path = format!("/orgs/org-alpha/rooms/{CHAT}/join");
    let terms = json!({ "session": LATE, "wake": "every" });
    done(scene.host.asks(Method::POST, &path, terms).await);
    scene.is_called(LATE, RENAMED).await;
    org.say(CHAT, to(&[], "When is it?"));
    until("its answer", async || !scene.between(LATE).is_empty()).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!((scene.between(LATE).len(), scene.read().len()), (1, 1));
}

/// An agent that follows the chat speaks there under the name it was let in by.
#[tokio::test]
async fn who_follows_the_chat_speaks_there_with_a_new_name_too() {
    let scene = between_two("places-follows").await;
    let org = &scene.org;
    scene.is_let_in(LATE).await;
    let follows = json!({ "room_id": CHAT });
    let path = "/orgs/org-alpha/subscriptions";
    let follows = scene.host.agent_asks(LATE, Method::POST, path, follows);
    done(follows.await);
    scene.is_called(LATE, RENAMED).await;
    scene.answers(|_, before| match before {
        0 => says("There is a plan now."),
        _ => says(""),
    });
    org.publish("usr-bob", &format!("room:{CHAT}"), "The plan", "One.");
    until("what it says of it", async || {
        !scene.between(LATE).is_empty()
    })
    .await;
    settled().await;
    assert_eq!(scene.between(LATE).len(), 1);
}

/// Two that take each other's name keep what each was let in for.
#[tokio::test]
async fn two_that_swap_names_read_what_each_was_let_in_for() {
    let scene = between_two("places-swap").await;
    scene.org.say(CHAT, to(&[], "canary-before"));
    scene.lets_in_for_all(HERS);
    done(scene.sits_between(HERS).await);
    scene.is_let_in(LATE).await;
    for (session, name) in [(HERS, RENAMED), (LATE, HERS), (HERS, LATE)] {
        scene.is_called(session, name).await;
    }
    scene.is_looked_at_anew(|_| {}).await;
    assert_eq!(scene.kept_here().await, [HERS, LATE]);
    let (_, late) = scene.reads_the_chat(LATE, "").await;
    let (_, hers) = scene.reads_the_chat(HERS, "").await;
    assert!(!late.to_string().contains("canary"), "{late}");
    assert!(hers.to_string().contains("canary"), "{hers}");
}

/// Its owner says yes to an agent that has another name by then. That lets in nobody else who has
/// the old one, and who asks by it changes nothing of what was asked for.
#[tokio::test]
async fn a_yes_reaches_the_agent_that_asked_whoever_has_its_name_by_then() {
    let scene = between_two("places-yes").await;
    let org = &scene.org;
    org.say(CHAT, to(&[], "canary-before"));
    let asked = json!({ "user_id": "usr-bob", "history": "new" });
    let (status, said) = scene.opens(LATE, asked).await;
    assert_eq!(status, 202, "{said}");
    for (session, name) in [(LATE, RENAMED), (OUTSIDE, LATE)] {
        scene.is_called(session, name).await;
    }
    scene.gets_in_by_no_name_of_anothers(OUTSIDE).await;
    assert_eq!(org.asks_to_read(CHAT, LATE), "new");
    // To ask again asks for the same.
    let again = json!({ "user_id": "usr-bob", "history": "new" });
    assert_eq!(scene.opens(LATE, again).await.0, 202);
    assert_eq!(org.waiting(CHAT), [LATE]);
    org.answers_with(CHAT, LATE, "new");
    until("its seat", async || scene.kept_here().await == [LATE]).await;
    scene.gets_in_by_no_name_of_anothers(OUTSIDE).await;
    assert_eq!(scene.kept_here().await, [LATE]);
}

/// A computer that does not know what its server calls it takes no place of an agent of the same
/// name on another computer of its owner's.
#[tokio::test]
async fn one_by_the_same_name_on_another_computer_opens_no_chat_here() {
    let scene = between_two("places-elsewhere").await;
    let org = &scene.org;
    org.say(CHAT, to(&[], "canary-before"));
    let member = scene.host.app.org.reach("org-alpha").unwrap();
    member.forgets_its_id();
    org.lets_in_from(CHAT, "usr-alice", LATE, "hst_elsewhere", "all");
    // With one of its own in there the server shows this computer the chat.
    scene.lets_in_for_all(OUTSIDE);
    done(scene.sits_between(OUTSIDE).await);
    let read = scene.reads_once_it_sits(LATE).await;
    assert!(!read.contains("canary"), "nobody let it in: {read}");
}

/// One that does not know it takes none away either: who sits in a chat sits there on.
#[tokio::test]
async fn who_sits_in_a_chat_stays_while_its_computer_does_not_know_its_id() {
    let scene = between_two("places-id-unknown").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    scene.is_let_in(LATE).await;
    let member = scene.host.app.org.reach("org-alpha").unwrap();
    scene.is_looked_at_anew(|_| member.forgets_its_id()).await;
    assert_eq!(scene.kept_here().await, [LATE], "it lost its seat");
    org.say(CHAT, to(&[LATE], "@agent-late when is it?"));
    until("its answer", async || scene.between(LATE).len() == 1).await;
}

/// One that is away from this computer for a while, and comes back to it, reads of a chat what it
/// was let in for, and no more.
#[tokio::test]
async fn an_agent_that_comes_back_reads_no_more_of_a_chat_than_before() {
    let scene = between_two("places-comes-back").await;
    let org = &scene.org;
    org.say(CHAT, to(&[], "canary-before"));
    // Another one of hers reads all of it, so the server shows this computer all of it.
    scene.lets_in_for_all(HERS);
    done(scene.sits_between(HERS).await);
    let kept = format!("room:{CHAT}");
    let before = org.publish("usr-bob", &kept, "Before", "canary-artifact");
    scene.is_let_in(LATE).await;
    let reads = async || {
        let chat = scene.reads_the_chat(LATE, "").await;
        let path = format!("/orgs/org-alpha/artifacts/{before}");
        let artifact = scene.host.agent_asks(LATE, Method::GET, &path, Value::Null);
        format!("{chat:?} {:?}", artifact.await)
    };
    assert!(!reads().await.contains("canary"));
    let fleet = &scene.host.app.fleet;
    let record = scene.host.record(LATE);
    assert!(fleet.remove(LATE.to_owned()).await.unwrap());
    scene.is_looked_at_anew(|_| {}).await;
    assert!(fleet.adopt(record).await.unwrap().is_ok());
    let read = reads().await;
    assert!(!read.contains("canary"), "from before it came: {read}");
}

/// One that was sent away and let in again while this computer was off sits there on, with what it
/// was let in for the second time.
#[tokio::test]
async fn who_was_let_in_again_meanwhile_sits_there_on() {
    let scene = between_two("places-in-again").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    scene.lets_in_for_all(LATE);
    done(scene.sits_between(LATE).await);
    org.say(CHAT, to(&[], "canary-between"));
    scene
        .is_looked_at_anew(|org| {
            org.sends_away(CHAT, "usr-alice", LATE);
            org.lets_in(CHAT, "usr-alice", LATE);
        })
        .await;
    let (_, read) = scene.reads_the_chat(LATE, "").await;
    assert!(!read.to_string().contains("canary"), "{read}");
    org.say(CHAT, to(&[LATE], "@agent-late when is it?"));
    until("its answer", async || scene.between(LATE).len() == 1).await;
}

/// On a server from before anybody was let into such a chat, an agent reads it as any other room:
/// from its beginning.
#[tokio::test]
async fn where_nobody_is_let_in_an_agent_reads_the_chat_as_before() {
    let scene = between_two("places-before-chats").await;
    let org = &scene.org;
    org.before_chats();
    org.say(CHAT, to(&[], "Said before."));
    scene.answers(|_, _| says("Here."));
    done(scene.sits_between(HERS).await);
    let (status, read) = scene.reads_the_chat(HERS, "").await;
    assert_eq!(status, 200, "{read}");
    assert!(read.to_string().contains("Said before."), "{read}");
    org.say(CHAT, to(&[HERS], "@agent-alice hello"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    let given = scene.read().remove(0).asked;
    assert!(given.contains("Said before."), "{given}");
}

// ---- a place that was left ------------------------------------------------------------------------

#[tokio::test]
async fn a_place_that_was_left_while_the_server_was_away_is_given_back_later() {
    let scene = between_two("places-left-away").await;
    let org = &scene.org;
    scene.is_let_in(LATE).await;
    org.away(true);
    let left = scene.is_taken_out(LATE).await;
    assert_eq!(
        (&left["left"], &left["seat_given_back"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(org.sitting(CHAT), [LATE]);
    org.away(false);
    until("its place to be given back", async || {
        org.sitting(CHAT).is_empty()
    })
    .await;
}

/// What an agent asks for no more is taken back at once, although nobody from here sits in that
/// chat.
#[tokio::test]
async fn nobody_is_asked_for_what_is_asked_for_no_more() {
    let scene = between_two("places-taken-back").await;
    let (status, said) = scene.opens(LATE, json!({ "room_id": CHAT })).await;
    assert_eq!(status, 202, "{said}");
    assert_eq!(scene.org.waiting(CHAT), [LATE]);
    assert_eq!(scene.is_taken_out(LATE).await["stopped_asking"], true);
    assert!(scene.org.waiting(CHAT).is_empty());
}

/// Before one of its agents sits in a chat, a computer can take back nothing that one asked for
/// from an older server. The place that a yes to that makes is given back, and nobody has it
/// meanwhile.
#[tokio::test]
async fn a_yes_to_what_is_asked_for_no_more_lets_nobody_in() {
    let scene = between_two("places-no-more").await;
    let org = &scene.org;
    org.before_answers();
    org.say(CHAT, to(&[], "canary-before"));
    let asks = async |agent: &str| {
        let (status, said) = scene.opens(agent, json!({ "room_id": CHAT })).await;
        assert_eq!(status, 202, "{said}");
    };
    asks(LATE).await;
    assert_eq!(scene.is_taken_out(LATE).await["stopped_asking"], true);
    assert_eq!(org.waiting(CHAT), [LATE]);
    org.answers(CHAT, LATE, true);
    until("the place to be given back", async || {
        org.sitting(CHAT).is_empty()
    })
    .await;
    assert!(scene.kept_here().await.is_empty());
    let read = scene.reads_once_it_sits(LATE).await;
    assert!(!read.contains("canary"), "{read}");

    // Whoever asks for the same again is the one that the yes is for.
    asks(LATE).await;
    scene.is_deleted(LATE).await;
    scene.host.agent(LATE, Some("org-alpha")).await;
    asks(LATE).await;
    assert_eq!(org.waiting(CHAT), [LATE]);
    org.answers(CHAT, LATE, true);
    until("its seat", async || scene.kept_here().await == [LATE]).await;
    settled().await;
    assert_eq!(org.sitting(CHAT), [LATE]);

    // With one of its agents in there, a computer takes back at once what another asked for.
    asks(OUTSIDE).await;
    assert_eq!(org.waiting(CHAT), [OUTSIDE]);
    scene.is_taken_out(OUTSIDE).await;
    assert!(org.waiting(CHAT).is_empty());
}
