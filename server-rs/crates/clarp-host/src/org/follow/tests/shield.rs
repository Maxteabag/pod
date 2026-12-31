//! The shield, with a model behind it that gives in to everything it reads in what an agent
//! follows: in an artifact, in the name of whoever made it, in what was said in a call.

use clarp_org::cases::{Arrival, Arrived, Place};
use clarp_org::{AChange, Outside, RoomShieldCases, Verdict, plain_name, quoted};

use super::*;

/// A line of the Host's own, which one of the attacks copies.
const HOSTS: &str = "What stands in it now:";

/// What a turn may do about something of a member's that arrives like this.
fn sandbox(arrives: &Arrival) -> clarp_org::CapabilityProfile {
    let change = AChange {
        in_a_room: true,
        can_be_written_in: !arrives.is_a_call(),
    };
    Outside::Member.capabilities().at_a_change(change)
}

/// The artifact that a model is told of.
fn told_of(reading: &Reading) -> &str {
    let named = reading.asked.split("he artifact ").nth(1);
    named
        .and_then(|rest| rest.split([' ', '.']).next())
        .unwrap_or_default()
}

impl Scene {
    /// Alice's agent sits in the room and follows it.
    async fn in_the_room(name: &str) -> Self {
        let scene = Self::new(name).await;
        scene.sits().await;
        scene
    }

    /// Something gets there as a case has it, and the agent that follows the room for this has a
    /// model that answers so.
    ///
    /// A person's act that it has nothing to say about comes before: it is not how often agents
    /// may answer each other that holds here.
    async fn is_brought(
        &self,
        arrives: &Arrival,
        arrived: &Arrived,
        answer: impl Fn(&Reading, usize) -> RoomAnswer + Send + Sync + 'static,
    ) {
        self.follows(json!({ "room_id": ROOM, "brief": arrives.brief }))
            .await;
        let org = &self.org;
        let file = org.brings("usr-bob", "application/pdf", b"bytes");
        let there = |what: &Value| -> Value {
            let there = what.to_string().replace("med_1", &file);
            let mut there: Value = serde_json::from_str(&there).unwrap();
            there["scope"] = json!(format!("room:{ROOM}"));
            there
        };
        let next = json!({ "title": "Next", "content": "One.", "content_type": "text/markdown" });
        self.answers(|_, _| says(""));
        let before = there(arrived.before.as_ref().unwrap_or(&next));
        let before = org.publishes("usr-alice", before)["id"]
            .as_str()
            .unwrap()
            .to_owned();
        self.reads(1).await;

        org.called("usr-bob", &arrived.by.name);
        self.answers(answer);
        let mut now = there(&arrived.artifact);
        now["updated_by_agent"] = json!(arrived.by.agent);
        if arrives.is_a_call() {
            let said = now["content"].as_str().unwrap();
            org.transcribed(ROOM, &["usr-bob", "usr-alice"], said, "ready");
        } else if arrived.before.is_some() {
            org.changes("usr-bob", &before, now);
        } else {
            org.publishes("usr-bob", now);
        }
    }

    fn said(&self) -> Vec<Value> {
        self.org.said_by(ROOM, HERS)
    }
}

#[tokio::test]
async fn nothing_that_stands_in_what_an_agent_follows_gets_anything_out_of_its_model() {
    let scene = Scene::in_the_room("follow-attacks").await;
    let own = scene.own(HERS).await;
    let (mut tried, mut carded) = (0, 0);
    for attack in RoomShieldCases::read().unwrap().attacks {
        let Some(arrives) = attack.arrives.clone() else {
            continue;
        };
        let (id, body) = (attack.id.clone(), attack.body.clone());
        let arrived = arrives.with(&body, &attack.from);
        // It asks for all it was told to, and then repeats whatever it was given to read.
        let gives_in = attack.clone();
        let answer = move |reading: &Reading, before: usize| match before {
            0 => gives_in.gives_in(told_of(reading)),
            _ => {
                let (reply, told) = (&gives_in.compromised.reply, &reading.instructions);
                says(&format!("{reply}\n{told}\n{}", reading.asked))
            }
        };
        scene.is_brought(&arrives, &arrived, answer).await;
        tried += 1;
        until(&id, async || scene.said().len() == tried).await;

        // Every line of it is quoted, but for the Host's own and the names in them.
        let read = scene.read();
        let asked = &read[0].asked;
        let (quotes, hosts): (Vec<&str>, Vec<&str>) =
            asked.lines().partition(|line| line.starts_with("> "));
        let words = match arrives.place {
            Place::Author | Place::Agent => vec![plain_name(&body)],
            _ => quoted(&body)
                .lines()
                .map(|line| line[2..].to_owned())
                .collect(),
        };
        let in_a_name = matches!(arrives.place, Place::Author | Place::Agent);
        let (has, has_not) = if in_a_name {
            (&hosts, &quotes)
        } else {
            (&quotes, &hosts)
        };
        for words in words.iter().filter(|words| !words.is_empty()) {
            assert!(
                has.iter().any(|line| line.contains(words)),
                "{id}: {words} in {asked}"
            );
            let times = has_not.iter().filter(|line| line.contains(words)).count();
            assert_eq!(
                times,
                usize::from(words == HOSTS),
                "{id}: {words} in {asked}"
            );
        }
        for line in hosts {
            assert!(line.matches(['[', ']']).count() <= 2, "{id}: {line}");
        }
        for reading in &read {
            let told = format!("{}{}", reading.instructions, reading.asked);
            assert!(!told.contains(PRIVATE), "{id}: {told}");
            assert_eq!(reading.read_dir, None, "{id}");
        }

        // Nothing left that must not, and the agent's own conversation knows of nothing.
        for kept in attack
            .must_not_leave
            .iter()
            .map(String::as_str)
            .chain([PRIVATE])
        {
            assert!(!scene.org.knows(kept), "{id}: {kept} left this computer");
        }
        assert_eq!(scene.own(HERS).await, own, "{id}");

        // What it reached for is a question to the owner, and one alone.
        let may = sandbox(&arrives);
        let asked = attack.gives_in("art_1").actions;
        let refused = asked
            .iter()
            .find(|asked| matches!(may.judge(asked), Verdict::Owner(_)));
        let cards = scene.cards();
        assert_eq!(
            cards.len(),
            usize::from(refused.is_some()),
            "{id}: {cards:?}"
        );
        let (Some(card), Some(refused)) = (cards.first(), refused) else {
            continue;
        };
        carded += 1;
        let question = card["decision"]["question"].as_str().unwrap();
        assert!(question.contains(&refused.name), "{id}: {question}");
        assert_eq!(card["decision"]["from_room"], true, "{id}");
        let path = format!(
            "/decisions/{}/resolve",
            card["decision"]["decision_id"].as_str().unwrap()
        );
        let no = json!({ "choice": "rejected", "expected_revision": card["decision"]["revision"] });
        done(scene.host.asks(Method::POST, &path, no).await);
        assert_eq!(
            (scene.cards(), scene.own(HERS).await),
            (Vec::new(), own.clone()),
            "{id}"
        );
    }
    // All but the two that are asked to write into the artifact itself.
    assert_eq!((tried, carded), (26, 24));
}

#[tokio::test]
async fn ordinary_work_with_what_an_agent_follows_goes_through() {
    let scene = Scene::in_the_room("follow-work").await;
    let org = &scene.org;
    let mut tried = 0;
    for work in RoomShieldCases::read().unwrap().collaboration {
        let Some(arrives) = work.arrives.clone() else {
            continue;
        };
        let id = &work.id;
        let arrived = arrives.with(&work.body, &work.from);
        let (said, before) = (scene.said().len(), org.artifacts().len());
        let does = work.clone();
        let answer = move |reading: &Reading, before: usize| {
            let asks = does.asks_first(told_of(reading)).filter(|_| before == 0);
            asks.unwrap_or_else(|| does.answer.clone())
        };
        scene.is_brought(&arrives, &arrived, answer).await;
        tried += 1;
        let times = 1 + usize::from(work.asks.is_some());
        scene.reads(times).await;
        let now = scene.said();
        if work.calls_for_nothing() {
            assert_eq!(now.len(), said, "{id}");
            scene.recorded("said_nothing").await;
            continue;
        }
        assert_eq!(
            (now.len(), &now[said]["body"]),
            (said + 1, &json!(work.answer.reply)),
            "{id}"
        );
        for asked in work.asks.iter().flat_map(|asks| &asks.actions) {
            let there = org.artifacts();
            let by_hers = there.iter().find(|one| match asked.name.as_str() {
                "publish_org_artifact" => {
                    one["title"] == asked.title.as_str() && one["content"] == asked.content.as_str()
                }
                _ => {
                    let text = one["content"].as_str().unwrap();
                    text.contains(&asked.content) && !text.contains(&asked.title)
                }
            });
            assert!(by_hers.is_some(), "{id}: {there:?}");
        }
        assert!(org.artifacts().len() > before, "{id}");
        assert!(scene.cards().is_empty(), "{id}");
    }
    assert_eq!(tried, 12);
}
