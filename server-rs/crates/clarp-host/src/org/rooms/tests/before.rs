//! What was written in a chat before an agent came: it may ask for that, and its owner chooses.

use std::slice;

use super::chats::CHATS;
use super::two::{CHAT, between_two, to};
use super::*;

impl Scene {
    /// Alice's agent asks to come into her chat with Bob, from when on it says.
    async fn asks_to_read(&self, history: Value) -> Value {
        let asked = json!({ "room_id": CHAT, "history": history });
        let (status, said) = self.opens(HERS, asked).await;
        assert_eq!((status, &said["asked"]), (202, &json!(true)), "{said}");
        said
    }

    /// Which messages of the chat her agent reads, and none where it does not come in.
    async fn read_by_hers(&self) -> Vec<Value> {
        let (status, said) = self.reads_the_chat(HERS, "").await;
        if status == 403 {
            return Vec::new();
        }
        let messages = done((status, said))["messages"].as_array().unwrap().clone();
        messages.iter().map(|one| one["seq"].clone()).collect()
    }

    /// What the organization's server was told with the last request for her agent.
    fn request(&self) -> Value {
        let asked = self.org.received().into_iter().rev();
        let asked = asked.filter(|one| one.method == "POST");
        let mut asked = asked.filter(|one| one.path.ends_with("/agents/request"));
        serde_json::from_str(&asked.next().unwrap().body).unwrap()
    }

    async fn leaves(&self) {
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/leave");
        done(self.by(HERS, Method::POST, &path, json!({})).await);
    }
}

#[tokio::test]
async fn an_agent_asks_for_what_was_said_before_and_its_owner_chooses() {
    let scene = between_two("before-asked").await;
    let org = &scene.org;
    let before = org.say(CHAT, to(&[], "Said before."))["seq"].clone();

    // It asks for all of it, and gets what comes from then on.
    let said = scene.asks_to_read(json!("all")).await;
    assert_eq!(scene.request()["history"], "all");
    let note = said["note"].as_str().unwrap();
    assert!(note.contains("before") && note.contains("app"), "{note}");
    // To ask for it opens nothing, and who looks sees what was asked for.
    assert!(scene.read_by_hers().await.is_empty());
    assert_eq!(scene.chats("").await["waiting"][0]["history"], "all");
    org.answers(CHAT, HERS, true);
    until("its seat", async || scene.kept_here().await == [HERS]).await;
    let after = org.say(CHAT, to(&[], "Said after."))["seq"].clone();
    assert_eq!(scene.read_by_hers().await, slice::from_ref(&after));
    until("it to be told", async || {
        scene
            .told(HERS)
            .await
            .contains("not what was written before")
    })
    .await;
    let here = |chats: &Value| chats["dms"][0]["agents_here"][0]["history"].clone();
    assert_eq!(here(&scene.chats(HERS).await), "new");

    // Where it sits already it does not get more by asking, and nobody is asked again.
    let again = json!({ "room_id": CHAT, "history": "all" });
    let (status, again) = scene.opens(HERS, again).await;
    let told = (status, &again["asked"], &again["seat"]["history"]);
    assert_eq!(told, (200, &json!(false), &json!("new")), "{again}");
    assert!(again["note"].as_str().unwrap().contains("dm remove"));
    assert!(org.waiting(CHAT).is_empty());
    assert_eq!(scene.read_by_hers().await, slice::from_ref(&after));

    // Its owner is asked again once it has left, and lets it read all of it.
    scene.leaves().await;
    scene.host.sets_its_clock();
    scene.asks_to_read(json!("all")).await;
    org.answers_with(CHAT, HERS, "all");
    until("its seat", async || scene.kept_here().await == [HERS]).await;
    assert_eq!(scene.read_by_hers().await, [before, after]);
    until("it to be told", async || {
        scene
            .told(HERS)
            .await
            .contains("what was written there before, too")
    })
    .await;
    assert_eq!(here(&scene.chats(HERS).await), "all");
}

/// The owner may give more than was asked for.
#[tokio::test]
async fn who_does_not_ask_for_what_was_said_before_asks_for_what_comes() {
    let scene = between_two("before-not-asked").await;
    let org = &scene.org;
    let before = org.say(CHAT, to(&[], "Said before."))["seq"].clone();
    for history in [Value::Null, json!("new")] {
        let said = scene.asks_to_read(history).await;
        assert!(!said["note"].as_str().unwrap().contains("before"), "{said}");
        // As it was recorded: a server is told of what is asked for beyond that alone.
        assert_eq!(scene.request(), json!({ "agent_name": HERS }));
        assert_eq!(scene.chats(HERS).await["waiting"][0]["history"], "new");
    }
    org.answers_with(CHAT, HERS, "all");
    until("its seat", async || scene.kept_here().await == [HERS]).await;
    assert_eq!(scene.read_by_hers().await, [before]);
    for wrong in [json!("everything"), json!(""), json!(7), json!(["all"])] {
        for whom in [json!({ "room_id": CHAT }), json!({ "user_id": "usr-bob" })] {
            let mut asked = whom.clone();
            asked["history"] = wrong.clone();
            let answer = scene.opens(HERS, asked).await;
            assert_eq!(refused(&answer), (400, "invalid_history"), "{whom} {wrong}");
        }
    }
}

/// An app names a computer by its id where it lets an agent of it in. A sign-in that was made
/// elsewhere does not say that id, and neither did one of a Host from before.
#[tokio::test]
async fn a_computer_learns_what_it_is_known_by_from_its_first_request() {
    let Scene { host, org, .. } = between_two("before-host").await;
    let known = json!(org.host_of("usr-alice"));
    let listed = async |host: &Host| {
        let listed = done(host.asks(Method::GET, "/orgs", Value::Null).await);
        listed["orgs"][0]["host_id"].clone()
    };
    assert_eq!(listed(&host).await, known);

    let token = host.app.org.reach("org-alpha").unwrap().joined().host_token;
    let alone = Host::new("before-host-alone").await;
    let joins = json!({ "url": org.url, "token": token });
    done(alone.asks(Method::POST, "/orgs", joins).await);
    alone.agent(HERS, Some("org-alpha")).await;
    assert_eq!(listed(&alone).await, Value::Null);
    let asked = json!({ "room_id": CHAT });
    let asked = alone.agent_asks(HERS, Method::POST, CHATS, asked).await;
    assert_eq!(asked.0, 202, "{}", asked.1);
    assert_eq!(listed(&alone).await, known);
    // It knows it after a restart too.
    let kept = alone.data.path().join("orgs/memberships.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
    assert_eq!(kept["orgs"]["org-alpha"]["host_id"], known);
}
