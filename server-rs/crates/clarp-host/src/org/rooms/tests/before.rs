//! What was there in a chat before an agent came: it reads that too, unless its owner chooses
//! otherwise.

use std::slice;

use super::chats::CHATS;
use super::two::{CHAT, between_two, to};
use super::*;

impl Scene {
    /// Alice's agent asks to come into her chat with Bob, and for what of it.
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
        let is_one = |path: &str| path.ends_with("/agents/request") || path == "/v1/dms";
        let asked = self.org.received().into_iter().rev();
        let mut asked = asked.filter(|one| one.method == "POST" && is_one(&one.path));
        serde_json::from_str(&asked.next().unwrap().body).unwrap()
    }

    async fn leaves(&self) {
        let path = format!("/orgs/org-alpha/rooms/{CHAT}/leave");
        done(self.by(HERS, Method::POST, &path, json!({})).await);
    }

    /// Once her agent sits there, and was told so in these words.
    async fn sits_and_is_told(&self, words: &str) {
        until("its seat", async || self.kept_here().await == [HERS]).await;
        until("it to be told", async || {
            self.told(HERS).await.contains(words)
        })
        .await;
    }

    /// What of the chat her agent reads, as it is told itself.
    async fn reads_as_told(&self) -> Value {
        self.chats(HERS).await["dms"][0]["agents_here"][0]["history"].clone()
    }
}

#[tokio::test]
async fn an_agent_reads_all_of_a_chat_unless_its_owner_chooses_what_comes() {
    let scene = between_two("before-all").await;
    let org = &scene.org;
    let before = org.say(CHAT, to(&[], "Said before."))["seq"].clone();

    // It says nothing of it, and so does its owner, who leaves what is chosen in the app.
    let said = scene.asks_to_read(Value::Null).await;
    let note = said["note"].as_str().unwrap();
    assert!(note.contains("before it came too"), "{note}");
    // To ask opens nothing.
    assert!(scene.read_by_hers().await.is_empty());
    org.answers(CHAT, HERS, true);
    scene.sits_and_is_told("from before you came too").await;
    // What is asked of it there from here on is answered by its turns there, and not by both.
    let next = before.as_u64().unwrap() + 1;
    let apart =
        format!("From message {next} on, whoever mentions you there is answered in a turn apart");
    assert!(scene.told(HERS).await.contains(&apart), "{apart}");
    let after = org.say(CHAT, to(&[], "Said after."))["seq"].clone();
    assert_eq!(after, next);
    let both = [before, after];
    assert_eq!(scene.read_by_hers().await, both);
    assert_eq!(scene.reads_as_told().await, "all");

    // Where it sits already it reads no less by asking, and nobody is asked again. Who asks for
    // nothing of the kind hears nothing of it.
    for (history, is_told) in [(json!("new"), true), (Value::Null, false)] {
        let again = json!({ "room_id": CHAT, "history": history });
        let (status, again) = scene.opens(HERS, again).await;
        let told = (status, &again["asked"], &again["seat"]["history"]);
        assert_eq!(told, (200, &json!(false), &json!("all")), "{again}");
        let note = again["note"].as_str().unwrap_or_default();
        assert_eq!(note.contains("dm remove"), is_told, "{again}");
    }
    assert!(org.waiting(CHAT).is_empty());
    assert_eq!(scene.read_by_hers().await, both);
}

#[tokio::test]
async fn an_agent_reads_what_comes_where_its_owner_chooses_that() {
    let scene = between_two("before-new").await;
    let org = &scene.org;
    org.say(CHAT, to(&[], "Said before."));

    // It asks for all of the chat, and gets what comes from then on.
    scene.asks_to_read(json!("all")).await;
    org.answers_with(CHAT, HERS, "new");
    scene.sits_and_is_told("nothing from before").await;
    let after = org.say(CHAT, to(&[], "Said after."))["seq"].clone();
    assert_eq!(scene.read_by_hers().await, slice::from_ref(&after));
    assert_eq!(scene.reads_as_told().await, "new");
    // It does not get more by asking once more.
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
    scene.asks_to_read(Value::Null).await;
    org.answers(CHAT, HERS, true);
    scene.sits_and_is_told("from before you came too").await;
    assert_eq!(scene.read_by_hers().await.len(), 2);
}

/// A server takes a request that does not say it for one for the whole chat. So it is always said,
/// whichever way the chat is named.
#[tokio::test]
async fn what_an_agent_asks_to_read_arrives_as_it_was_asked() {
    let scene = between_two("before-arrives").await;
    let org = &scene.org;
    for whom in [json!({ "room_id": CHAT }), json!({ "user_id": "usr-bob" })] {
        for (history, arrives) in [
            (Value::Null, "all"),
            (json!("all"), "all"),
            (json!("new"), "new"),
        ] {
            let mut asked = whom.clone();
            asked["history"] = history;
            let (status, said) = scene.opens(HERS, asked.clone()).await;
            assert_eq!(status, 202, "{said}");
            assert_eq!(scene.request()["history"], arrives, "{asked}");
            assert_eq!(org.asks_to_read(CHAT, HERS), arrives, "{asked}");
            assert_eq!(scene.chats("").await["waiting"][0]["history"], arrives);
            // An app from before that offers the whole chat first, whatever was asked for.
            let note = said["note"].as_str().unwrap();
            let has_to_say_it = note.contains("tell the owner to choose new messages only");
            assert_eq!(has_to_say_it, arrives == "new", "{asked}: {note}");
            org.answers(CHAT, HERS, false);
        }
        for wrong in [json!("everything"), json!(""), json!(7), json!(["all"])] {
            let mut asked = whom.clone();
            asked["history"] = wrong.clone();
            let answer = scene.opens(HERS, asked).await;
            assert_eq!(refused(&answer), (400, "invalid_history"), "{whom} {wrong}");
        }
    }
}

/// An app names a computer by its id where it lets an agent of it in. A sign-in that was made
/// elsewhere does not say that id, and a Host from before did not keep it: then its server says it,
/// once it is asked about a chat or is heard of again.
#[tokio::test]
async fn a_computer_knows_what_it_is_known_by() {
    let Scene { host, org, .. } = between_two("before-host").await;
    let known = json!(org.host_of("usr-alice"));
    let listed = async |host: &Host| {
        let listed = done(host.asks(Method::GET, "/orgs", Value::Null).await);
        listed["orgs"][0]["host_id"].clone()
    };
    let forgets = |host: &Host| host.app.org.reach("org-alpha").unwrap().forgets_its_id();
    assert_eq!(listed(&host).await, known);
    // Let the initial stream open finish its startup lookup before forgetting, so only the
    // reconnect below restores `host_id`.
    until("the first lookup", async || org.asked("GET", "/v1/me") > 0).await;
    org.away(true);
    until("forgets its id", async || {
        forgets(&host);
        listed(&host).await == Value::Null
    })
    .await;
    let lookups = org.asked("GET", "/v1/me");
    org.away(false);
    until("its id", async || listed(&host).await == known).await;
    assert!(org.asked("GET", "/v1/me") > lookups);

    let token = host.app.org.reach("org-alpha").unwrap().joined().host_token;
    let alone = Host::new("before-host-alone").await;
    let joins = json!({ "url": org.url, "token": token });
    done(alone.asks(Method::POST, "/orgs", joins).await);
    alone.agent(HERS, Some("org-alpha")).await;
    assert_eq!(listed(&alone).await, known);
    forgets(&alone);
    let asked = json!({ "room_id": CHAT });
    let asked = alone.agent_asks(HERS, Method::POST, CHATS, asked).await;
    assert_eq!(asked.0, 202, "{}", asked.1);
    until("its id", async || listed(&alone).await == known).await;
    // It knows it after a restart too.
    let kept = alone.data.path().join("orgs/memberships.json");
    let kept: Value = serde_json::from_slice(&std::fs::read(kept).unwrap()).unwrap();
    assert_eq!(kept["orgs"]["org-alpha"]["host_id"], known);
}
