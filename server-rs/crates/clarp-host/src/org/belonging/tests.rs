//! Who decides that this computer joins an organization or leaves it, and who is invited there.

use axum::http::Method;
use serde_json::{Value, json};

use crate::client_control::driven;
use crate::org::testing::{Host, OrgServer, done, settled, until};

const OWN: &str = "agent-own";

struct Scene {
    host: Host,
    org: OrgServer,
}

impl Scene {
    /// A computer that belongs to no organization, with an agent of its owner's.
    async fn new(name: &str) -> Self {
        let org = OrgServer::start("org-alpha");
        org.person("alice", "admin");
        let host = Host::new(name).await;
        host.agent(OWN, None).await;
        Self { host, org }
    }

    /// The same once it belongs to one.
    async fn joined(name: &str) -> Self {
        let scene = Self::new(name).await;
        scene.host.joins(&scene.org, "usr-alice").await;
        scene
    }

    /// What the owner (`""`) or the agent asks for.
    async fn asks(&self, by: &str, method: Method, path: &str, body: Value) -> (u16, Value) {
        match by {
            "" => self.host.asks(method, path, body).await,
            by => self.host.agent_asks(by, method, path, body).await,
        }
    }

    /// The questions that wait in the agent's chat.
    fn cards(&self) -> Vec<Value> {
        let mut cards = crate::library::decisions_of(&self.host.app, OWN);
        cards.retain(|card| card["decision"]["status"] == "pending");
        cards
    }

    /// The owner answers the one that waits.
    async fn answers(&self, choice: &str) -> Value {
        let mut cards = self.cards();
        assert_eq!(cards.len(), 1, "{cards:?}");
        let card = cards.remove(0);
        let id = card["decision"]["decision_id"].as_str().unwrap();
        let path = format!("/decisions/{id}/resolve");
        let answer = json!({ "choice": choice, "expected_revision": 1 });
        done(self.host.asks(Method::POST, &path, answer).await);
        card
    }

    /// What the apps were told of this card, which a phone is told as well.
    fn notice(&self, card: &Value) -> Value {
        let (told, _) = self.host.app.hub.subscribe(None);
        let told = told.iter().map(|event| serde_json::from_str(&event.json));
        let mut told = told.map(Result::<Value, _>::unwrap);
        let asked = &card["decision"]["decision_id"];
        told.find(|event| event["type"] == "user-notification" && event["decision_id"] == *asked)
            .unwrap()
    }

    fn belongs(&self) -> bool {
        self.host.app.org.knows("org-alpha")
    }

    /// By whom and on whose word each such request came to the server.
    fn came(&self, method: &str, path: &str) -> Vec<(String, String)> {
        let all = self.org.received().into_iter();
        let all = all.filter(|it| it.method == method && it.path.starts_with(path));
        let word = |said: Option<String>| said.unwrap_or_default();
        all.map(|it| (word(it.agent), word(it.turn))).collect()
    }
}

fn by_its_word() -> Vec<(String, String)> {
    vec![(OWN.to_owned(), "owner".to_owned())]
}

fn by_themselves() -> Vec<(String, String)> {
    vec![(String::new(), String::new())]
}

/// Whoever takes an invitation agrees to what stands on the card. Their agent has them asked for
/// that also where they told it to join.
#[tokio::test]
async fn what_an_invitation_is_a_yes_to_the_owner_reads_before_their_agent_joins() {
    let scene = Scene::new("belonging-invited").await;
    let link = json!({ "link": scene.org.invitation("carol", &[]) });
    for is_told in [false, true] {
        if is_told {
            scene.host.is_told_to(OWN).await;
        }
        let (status, said) = scene.asks(OWN, Method::POST, "/orgs", link.clone()).await;
        assert_eq!(status, 202, "{said}");
        assert!(said["asked"]["decision_id"].is_string(), "{said}");
        let card = scene.answers("rejected").await;
        let beside = card["decision"]["context"].as_str().unwrap();
        assert!(
            beside.contains("calls in this organization is recorded"),
            "{beside}"
        );
        settled().await;
        assert!(!scene.belongs());
    }
    scene.host.turns_end().await;
    assert_eq!(
        scene.came("POST", "/v1/auth"),
        [],
        "nothing was asked there"
    );

    let (status, _) = scene.asks(OWN, Method::POST, "/orgs", link).await;
    assert_eq!(status, 202);
    scene.answers("accepted").await;
    until("this computer to belong to it", async || scene.belongs()).await;
    let approved = "/v1/auth/device/approve";
    assert_eq!(scene.came("POST", approved), by_its_word());
    let mut received = scene.org.received().into_iter();
    let join = received.find(|it| it.path == "/v1/auth/join").unwrap();
    let join: Value = serde_json::from_str(&join.body).unwrap();
    assert_eq!(join["transcription_text_version"], 3, "{join}");
    until("the agent to hear of it", async || {
        scene
            .host
            .told(OWN)
            .await
            .contains("belongs to org-alpha now")
    })
    .await;
}

/// Who is a member already has agreed to that elsewhere. Their own word to the agent is enough.
#[tokio::test]
async fn with_their_own_sign_in_an_agent_joins_on_its_owners_word() {
    let scene = Scene::new("belonging-member").await;
    let way = || json!({ "url": scene.org.url, "token": scene.org.sign_in("usr-alice") });
    let (status, said) = scene.asks(OWN, Method::POST, "/orgs", way()).await;
    assert_eq!(status, 202, "{said}");
    let card = scene.cards().remove(0);
    let beside = card["decision"]["context"].as_str().unwrap();
    assert!(!beside.contains("recorded"), "{beside}");
    assert!(!scene.belongs());

    scene.host.is_told_to(OWN).await;
    let (status, said) = scene.asks(OWN, Method::POST, "/orgs", way()).await;
    assert_eq!(status, 201, "{said}");
    scene.host.turns_end().await;
    assert!(scene.belongs());
    assert_eq!(scene.came("POST", "/v1/auth/device/approve"), by_its_word());
    // What it had asked before is done.
    until("the card to be withdrawn", async || {
        scene.cards().is_empty()
    })
    .await;
}

#[tokio::test]
async fn what_the_owner_does_themselves_is_their_own_act_there() {
    let scene = Scene::new("belonging-themselves").await;
    // A server that tells no agent's act from its owner's takes theirs as ever.
    scene.org.before_acts();
    let link = json!({ "link": scene.org.invitation("carol", &[]) });
    done(scene.asks("", Method::POST, "/orgs", link).await);
    let whom = json!({ "email": "bob@example.test" });
    let invites = "/orgs/org-alpha/invites";
    done(scene.asks("", Method::POST, invites, whom).await);
    done(
        scene
            .asks("", Method::DELETE, "/orgs/org-alpha", Value::Null)
            .await,
    );
    for (method, path) in [
        ("POST", "/v1/auth/device/approve"),
        ("POST", "/v1/invites"),
        ("DELETE", "/v1/devices/"),
    ] {
        assert_eq!(scene.came(method, path), by_themselves(), "{path}");
    }
    assert_eq!(scene.cards(), Vec::<Value>::new());
}

#[tokio::test]
async fn an_agent_invites_somebody_on_its_owners_word_alone() {
    let scene = Scene::joined("belonging-invites").await;
    let invites = "/orgs/org-alpha/invites";
    let whom = json!({ "email": "bob@example.test", "display_name": "Bob", "role": "member" });
    let (status, said) = scene.asks(OWN, Method::POST, invites, whom.clone()).await;
    assert_eq!(status, 202, "{said}");
    assert!(said["join_url"].is_null(), "{said}");
    assert_eq!(scene.came("POST", "/v1/invites"), []);
    let card = scene.answers("accepted").await;
    assert_eq!(card["title"], "Invite “Bob” to Organization alpha?");
    until("the agent to have the invitation", async || {
        scene.host.told(OWN).await.contains("pod://org-join?")
    })
    .await;
    assert_eq!(scene.came("POST", "/v1/invites"), by_its_word());

    scene.host.is_told_to(OWN).await;
    let (status, said) = scene.asks(OWN, Method::POST, invites, whom).await;
    assert_eq!(status, 201, "{said}");
    assert!(said["join_url"].is_string(), "{said}");
    scene.host.turns_end().await;
    let twice = [by_its_word(), by_its_word()].concat();
    assert_eq!(scene.came("POST", "/v1/invites"), twice);
}

/// Whoever takes an invitation is in its groups and rooms from then on. The owner reads which these
/// are where they say yes, and says it there: a notification does not tell how somebody is reached.
#[tokio::test]
async fn what_comes_with_an_invitation_the_owner_reads_before_their_yes() {
    let scene = Scene::joined("belonging-comes-with").await;
    scene.org.room("room-launch", &["usr-alice"], &[]);
    let invites = "/orgs/org-alpha/invites";
    let whom = json!({
        "email": "bob@example.test", "display_name": "Bob", "groups": ["board"],
        "room_ids": ["room-launch", "room-elsewhere"],
    });
    let (status, said) = scene.asks(OWN, Method::POST, invites, whom.clone()).await;
    assert_eq!(status, 202, "{said}");
    let card = scene.answers("accepted").await;
    let question = "agent-own asks to invite “Bob” (bob@example.test) to Organization alpha.";
    assert_eq!(card["decision"]["question"], question);
    let beside = card["decision"]["context"].as_str().unwrap();
    let into = "the group “board”, the room “launch” and a room that you are not in";
    assert!(beside.contains(into), "{beside}");
    let notice = scene.notice(&card);
    let preview = "agent-own asks to invite “Bob” to Organization alpha.";
    assert_eq!(notice["preview"], preview);
    assert!(!notice.to_string().contains("example.test"), "{notice}");
    assert_eq!(notice["response_type"], "", "{notice}");
    assert!(notice["options"].is_null(), "{notice}");

    until("the agent to hear of it", async || {
        let told = scene.host.told(OWN).await;
        told.contains("into the groups board, into the rooms room-launch, room-elsewhere.")
    })
    .await;
    let mut received = scene.org.received().into_iter();
    let asked = received.find(|it| it.path == "/v1/invites").unwrap();
    let asked: Value = serde_json::from_str(&asked.body).unwrap();
    for into in ["groups", "room_ids"] {
        assert_eq!(asked[into], whom[into]);
    }

    // Nobody is asked for what the card could not name.
    let whom = json!({ "email": "bob@example.test", "groups": "board" });
    let (status, why) = scene.asks(OWN, Method::POST, invites, whom).await;
    assert_eq!((status, &why["error"]), (400, &json!("invalid_request")));
    assert_eq!(scene.cards(), Vec::<Value>::new());
}

/// An app that an agent uses may not say which one that is. The organization is then told of none,
/// also not of the one whose chat holds the card.
#[tokio::test]
async fn an_agent_is_named_there_as_the_app_names_it() {
    let scene = Scene::joined("belonging-named").await;
    let agent = scene.host.record(OWN).agent_id;
    for (by, name) in [(&[][..], "An app command"), (&[agent.as_str()][..], OWN)] {
        let whom = json!({ "email": "bob@example.test" });
        let asked = scene.asks("", Method::POST, "/orgs/org-alpha/invites", whom);
        let (status, said) = driven(&scene.host.app, by, asked).await;
        assert_eq!(status, 202, "{said}");
        let card = scene.answers("accepted").await;
        let question = card["decision"]["question"].as_str().unwrap();
        assert!(question.starts_with(&format!("{name} asks")), "{question}");
        let by = Some((name.to_owned(), "owner".to_owned()));
        until("the invitation", async || {
            scene.came("POST", "/v1/invites").last().cloned() == by
        })
        .await;
    }
}

/// A server that cannot tell it from its owner's own act is asked for none of it, whoever said yes.
#[tokio::test]
async fn where_it_would_pass_for_its_owners_own_act_an_agent_does_none_of_it() {
    let scene = Scene::new("belonging-before").await;
    scene.org.before_acts();
    scene.host.is_told_to(OWN).await;
    let way = json!({ "url": scene.org.url, "token": scene.org.sign_in("usr-alice") });
    let (status, why) = scene.asks(OWN, Method::POST, "/orgs", way.clone()).await;
    assert_eq!(
        (status, &why["error"]),
        (409, &json!("org_server_outdated"))
    );
    assert_eq!(scene.came("POST", "/v1/auth"), []);

    done(scene.asks("", Method::POST, "/orgs", way).await);
    let whom = json!({ "email": "bob@example.test" });
    let invites = "/orgs/org-alpha/invites";
    let (status, why) = scene.asks(OWN, Method::POST, invites, whom).await;
    assert_eq!(
        (status, &why["error"]),
        (409, &json!("org_server_outdated"))
    );
    let named = json!({ "display_name": "Alice A." });
    let profile = "/orgs/org-alpha/profile";
    let (status, why) = scene.asks(OWN, Method::PATCH, profile, named).await;
    assert_eq!(
        (status, &why["error"]),
        (409, &json!("org_server_outdated"))
    );
    assert_eq!(scene.came("POST", "/v1/invites"), []);
    assert_eq!(scene.came("PATCH", "/v1/me"), []);
    assert_eq!(scene.cards(), Vec::<Value>::new());

    // It can be left all the same. That it was signed out there is not said.
    let left = scene.asks(OWN, Method::DELETE, "/orgs/org-alpha", Value::Null);
    let left = done(left.await);
    scene.host.turns_end().await;
    assert_eq!(left["signed_out_there"], false, "{left}");
    assert_eq!(scene.came("DELETE", "/v1/devices/"), []);
    assert!(!scene.belongs());
}
