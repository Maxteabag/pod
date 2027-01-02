//! An agent that its owner puts away asks them nothing any more: what it had asked by then is
//! withdrawn, and a line in its chat says what that was. Where another agent, a script or the Host
//! put it away (a helper that is done for long enough), its questions wait on for their answer, and
//! that reaches it where it is. Its requests to come into chats are withdrawn whoever did it: it
//! would sit there for nobody. Taken back, it asks again where it has to, and looks at what is new
//! in what it follows.
//!
//! Whoever is put away lies closed once this Host has started again. What it still asks is read
//! from its log then and shown, and it is opened only for the answer, or to withdraw what a Host
//! that stopped had not withdrawn yet: until that is done, its owner can see it.

use std::collections::HashMap;

use axum::http::StatusCode;
use clarp_kernel::artifacts::Artifact;
use clarp_kernel::artifacts::decisions::UNTITLED;
use clarp_kernel::artifacts::shared::Side;
use clarp_kernel::turn_error::Said;
use serde_json::{Map, json};

use super::decide;
use crate::edge::App;
use crate::fleet::decision_index::OpenQuestion;
use crate::fleet::{AgentRecord, Directory, Member};
use crate::kept::{Key, Kind, fits};
use crate::org::{rooms, says};

/// The moment from which on questions are withdrawn here.
const FROM: &str = "put-away-from";

pub(crate) const KEPT: &[Kind] = &[Kind::book(FROM, Key::Plain, fits::<i64>).when_read()];

/// The first start of this Host that withdraws any. Who was put away before it asks on. `None`:
/// that cannot be told now.
async fn first_start(app: &App) -> Option<i64> {
    let key = || "first".to_owned();
    match app.fleet.kept_book(FROM, key()).await {
        Ok(Some(kept)) => return serde_json::from_slice(&kept).ok(),
        Ok(None) => {}
        Err(why) => {
            app.fleet.unread(FROM, &why.0);
            return None;
        }
    }
    let now = app.clock.now_ms();
    let kept = app
        .fleet
        .keep(FROM, key(), Some(now.to_string().into_bytes()));
    match kept.await {
        Ok(()) => Some(now),
        Err(why) => {
            app.fleet.unkept(FROM, &why.0);
            None
        }
    }
}

/// Who is put away, by their id, and since when.
type Away = HashMap<String, i64>;

fn away(directory: &Directory, is_meant: impl Fn(&AgentRecord) -> bool) -> Away {
    let members = directory.members.iter().map(|member| &member.record);
    members
        .filter(|record| is_meant(record))
        .filter_map(|record| Some((record.agent_id.clone(), record.archived_at_ms?)))
        .collect()
}

fn by_its_owner(record: &AgentRecord) -> bool {
    let by = record.archived_by.as_ref();
    by.is_some_and(|by| by.kind == "owner")
}

/// What is still to be withdrawn of those that are put away.
#[derive(Default)]
struct Left {
    known: Away,
    of: Away,
}

impl Left {
    fn sees(&mut self, now: Away) {
        self.of.retain(|id, since| now.get(id) == Some(since));
        let new = now.iter();
        let new = new.filter(|(id, since)| self.known.get(*id) != Some(*since));
        self.of.extend(new.map(|(id, since)| (id.clone(), *since)));
        self.known = now;
    }
}

/// Follows who is put away, from those that already are.
pub fn start(app: &App) {
    let (app, mut agents) = (app.clone(), app.fleet.followed());
    tokio::spawn(async move {
        show_closed(&app).await;
        // Requests to come into chats, and questions.
        let (mut chats, mut cards) = (Left::default(), Left::default());
        let mut from = None;
        loop {
            let (now, by_owner) = {
                let directory = agents.borrow_and_update();
                (away(&directory, |_| true), away(&directory, by_its_owner))
            };
            let back = chats.known.keys().filter(|id| !now.contains_key(*id));
            for id in back {
                rooms::is_back(&app, id).await;
            }
            chats.sees(now);
            cards.sees(by_owner);
            if !chats.of.is_empty() {
                match rooms::put_away(&app, &chats.of).await {
                    Ok(()) => chats.of.clear(),
                    Err(why) => eprintln!(
                        "clarp-host: what agents asked to come into before they were put away \
                         could not be withdrawn: {}",
                        why.0
                    ),
                }
            }
            if from.is_none() {
                from = first_start(&app).await;
            }
            if let Some(from) = from {
                let directory = app.fleet.directory();
                for (id, since) in std::mem::take(&mut cards.of) {
                    if since >= from
                        && let Some(member) = directory.by_id(&id)
                        && !withdraw(&app, member, since).await
                    {
                        cards.of.insert(id, since);
                    }
                }
            }
            if agents.changed().await.is_err() {
                return;
            }
        }
    });
}

/// Shows what those who lie closed still ask, where it was asked since a Host writes down when. What
/// was left open before is shown once its agent is opened, and what its owner put one away with is
/// withdrawn.
async fn show_closed(app: &App) {
    let open = match app.fleet.open_questions().await {
        Ok(open) => open,
        Err(why) => {
            eprintln!(
                "clarp-host: what agents that lie closed still ask cannot be shown: {}",
                why.0
            );
            return;
        }
    };
    let mut asked: HashMap<String, Vec<String>> = HashMap::new();
    for one in open.into_iter().filter(|one| one.asked_at.is_some()) {
        asked.entry(one.agent_id).or_default().push(one.artifact_id);
    }
    let directory = app.fleet.directory();
    for (agent_id, cards) in asked {
        let member = directory.member_by_id(&agent_id);
        let Some(member) = member.filter(|member| member.record.archived_at_ms.is_some()) else {
            continue;
        };
        let closed = member.clone();
        let read = move || {
            let agent = &closed.agent;
            agent.read_if_dormant(|log| clarp_actor::artifacts_named(log, &cards))
        };
        let read = match tokio::task::spawn_blocking(read).await {
            // Somebody has opened it meanwhile, and it shows all that it has.
            Ok(None) => continue,
            Ok(Some(read)) => read,
            Err(why) => Err(why.to_string()),
        };
        let record = &member.record;
        match read {
            Ok(mut cards) => {
                let withdrawn = record.archived_at_ms.filter(|_| by_its_owner(record));
                cards.retain(|card| withdrawn.is_none_or(|since| card.created_at > since));
                if !cards.is_empty() {
                    member.agent.shows_unopened(cards, app.clock.now_ms());
                }
            }
            Err(why) => eprintln!(
                "clarp-host: what agent {} still asks cannot be read: {why}",
                record.session
            ),
        }
    }
}

/// Withdraws what this agent had asked when it was put away. Answers whether that is done.
async fn withdraw(app: &App, member: &Member, since: i64) -> bool {
    if member.agent.books_if_loaded().is_none() {
        // One that lies closed is opened only where that leaves something to be withdrawn.
        let Ok(open) = app.fleet.open_questions().await else {
            return false;
        };
        let of_it = |one: &OpenQuestion| {
            one.agent_id == member.record.agent_id && one.asked_at.is_none_or(|at| at <= since)
        };
        if !open.iter().any(of_it) {
            return true;
        }
        if let Err(why) = member.agent.queue().await {
            eprintln!(
                "clarp-host: what agent {} asked before it was put away could not be withdrawn: {}",
                member.record.session, why.0
            );
            return true;
        }
    }
    let Some(books) = member.agent.books_if_loaded() else {
        return false;
    };
    let now = app.clock.now_ms();
    let asked = books.artifacts.artifacts().filter(|card| {
        let asked = card.decision.as_ref();
        card.created_at <= since && asked.is_some_and(|asked| asked.open(now))
    });
    let asked: Vec<&Artifact> = asked.collect();
    let (mut is_done, mut withdrawn) = (true, Vec::new());
    for card in asked {
        let Some(asked) = &card.decision else {
            continue;
        };
        let by = Map::from_iter([("session".to_string(), json!(card.session))]);
        let path = format!("{}/withdraw", asked.decision_id);
        match decide(app, &path, (None, Side::Agent), None, &by).await {
            Ok(_) => withdrawn.push((&asked.decision_id, called(card))),
            Err(why) => {
                is_done &= why.status() != StatusCode::SERVICE_UNAVAILABLE;
                eprintln!(
                    "clarp-host: what agent {} asked before it was put away could not be \
                     withdrawn: {}",
                    member.record.session,
                    why.message()
                );
            }
        }
    }
    if let Some((first, _)) = withdrawn.first() {
        let id = format!("put-away:{first}");
        let called: Vec<Said> = withdrawn.iter().map(|(_, called)| called.clone()).collect();
        let line = says::asked_no_more(&called);
        if let Err(why) = member.agent.note_line(id, line).await {
            eprintln!("clarp-host: {}: {}", member.record.session, why.0);
        }
    }
    is_done
}

/// What its owner knows this card by: what stands at its top, or the question where the agent gave
/// it no title.
fn called(card: &Artifact) -> Said {
    let asked = card.decision.as_ref();
    if let Some(said) = asked.and_then(|asked| asked.said.as_ref()) {
        return said.title.clone();
    }
    let called = match asked {
        Some(asked) if card.title == UNTITLED => &asked.question,
        _ => &card.title,
    };
    Said::new(called.as_str(), called.as_str())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use axum::http::Method;
    use serde_json::Value;

    use super::*;
    use crate::fleet::ArchivedBy;
    use crate::org::testing::{Host, done, settled, until};

    const ONE: &str = "agent-one";
    const OTHER: &str = "agent-two";

    async fn host(name: &str) -> Host {
        let host = Host::new(name).await;
        for agent in [ONE, OTHER] {
            host.agent(agent, None).await;
        }
        host
    }

    async fn asks(host: &Host, agent: &str, mut asked: Value) -> Value {
        asked["session"] = json!(agent);
        done(host.asks(Method::POST, "/decisions", asked).await)["artifact"].clone()
    }

    async fn archives(host: &Host, agent: &str, archived: bool) {
        archives_as(host, agent, archived, ArchivedBy::owner()).await;
    }

    async fn archives_as(host: &Host, agent: &str, archived: bool, by: ArchivedBy) {
        let done = crate::roster::put_away(&host.app, agent, archived, by).await;
        assert!(done.is_ok());
    }

    /// What its owner is asked now, what they put off for later included.
    async fn open(host: &Host) -> Vec<String> {
        let inbox = "/attention?decision_format=2&include_archived=1";
        let inbox = done(host.asks(Method::GET, inbox, Value::Null).await);
        let all = ["items", "snoozed_items"].into_iter().flat_map(|which| {
            let items = inbox[which].as_array().unwrap().clone();
            items
                .into_iter()
                .map(|item| item["question"].as_str().unwrap().to_owned())
        });
        all.collect()
    }

    #[tokio::test]
    async fn an_agent_that_its_owner_puts_away_asks_nothing_any_more() {
        let host = host("put-away").await;
        start(&host.app);
        asks(&host, ONE, json!({ "question": "Ship “it”?" })).await;
        let titled = json!({ "title": "The next step", "question": "And then?" });
        let later = asks(&host, ONE, titled).await;
        asks(&host, OTHER, json!({ "question": "Shall it go on?" })).await;
        let later = later["decision"]["decision_id"].as_str().unwrap();
        let snooze = format!("/decisions/{later}/snooze");
        let an_hour = json!({ "duration_secs": 3_600 });
        done(host.asks(Method::POST, &snooze, an_hour).await);
        assert_eq!(open(&host).await.len(), 3);

        archives(&host, ONE, true).await;
        until("its questions to go", async || {
            open(&host).await == ["Shall it go on?"]
        })
        .await;
        until("the line", async || host.lines(ONE).await.len() == 1).await;
        let (text, said) = host.lines(ONE).await.pop().unwrap();
        assert_eq!(said["key"], "agent.asked_no_more");
        let asked = said["params"]["questions"].as_array().unwrap().clone();
        assert_eq!(asked.len(), 2, "{said}");
        for called in ["Ship it?", "The next step"] {
            assert!(asked.contains(&json!(called)), "{said}");
            assert!(text.contains(&format!("“{called}”")), "{text}");
            let nb = said["text"]["nb"].as_str().unwrap();
            assert!(nb.contains(&format!("«{called}»")), "{nb}");
        }

        // Taken back it has nothing open. Put away again, only what it asked since is withdrawn.
        archives(&host, ONE, false).await;
        assert_eq!(open(&host).await, ["Shall it go on?"]);
        host.passes(1_000);
        asks(&host, ONE, json!({ "question": "Once more?" })).await;
        archives(&host, ONE, true).await;
        until("the second line", async || host.lines(ONE).await.len() == 2).await;
        let (text, _) = host.lines(ONE).await.pop().unwrap();
        assert_eq!(text, "Withdrawn when this agent was archived: “Once more?”");
        assert_eq!(open(&host).await, ["Shall it go on?"]);
        assert!(host.lines(OTHER).await.is_empty());
    }

    /// Its owner can write to it where it is, and it may have to ask them something for that. A
    /// Host that stopped before it withdrew the rest finds that when it starts.
    #[tokio::test]
    async fn only_what_was_asked_before_it_was_put_away_is_withdrawn() {
        let host = host("put-away-before").await;
        first_start(&host.app).await.unwrap();
        asks(&host, ONE, json!({ "question": "Ship it?" })).await;
        archives(&host, ONE, true).await;
        host.passes(1_000);
        asks(&host, ONE, json!({ "question": "Which one?" })).await;
        assert_eq!(open(&host).await.len(), 2);
        start(&host.app);
        until("the earlier one to go", async || {
            open(&host).await == ["Which one?"]
        })
        .await;
        archives(&host, OTHER, true).await;
        settled().await;
        assert_eq!(open(&host).await, ["Which one?"]);
    }

    /// It goes on with the answer where it is, so its owner is asked until they give one.
    #[tokio::test]
    async fn one_that_anybody_else_put_away_is_still_answered() {
        for (name, by) in [
            ("an-agent", ArchivedBy::agent(OTHER, "its-id")),
            ("a-script", ArchivedBy::host_token()),
            ("the-host", ArchivedBy::host()),
        ] {
            let host = host(&format!("put-away-by-{name}")).await;
            start(&host.app);
            let first = asks(&host, ONE, json!({ "question": "Ship it?" })).await;
            asks(&host, ONE, json!({ "question": "And then?" })).await;
            archives_as(&host, ONE, true, by).await;
            settled().await;
            // Nor does the next start of this Host change that.
            start(&host.app);
            settled().await;
            assert_eq!(open(&host).await.len(), 2, "{name}");
            assert!(host.lines(ONE).await.is_empty(), "{name}");

            let id = first["decision"]["decision_id"].as_str().unwrap();
            let yes = json!({ "choice": "accepted", "expected_revision": 1 });
            let path = format!("/decisions/{id}/resolve");
            done(host.asks(Method::POST, &path, yes).await);
            until("it to read that", async || {
                host.told(ONE).await.contains("Ship it?")
            })
            .await;
            assert_eq!(open(&host).await, ["And then?"], "{name}");

            // Its owner puts it away as well, and wants to hear nothing more of it.
            archives(&host, ONE, true).await;
            until("the other one to go", async || open(&host).await.is_empty()).await;
        }
    }

    /// Nobody is opened for that. What its owner put one away with is still to be withdrawn, and a
    /// start does not show it first.
    #[tokio::test]
    async fn a_start_shows_what_those_ask_that_lie_closed() {
        let mut host = host("put-away-closed").await;
        for (agent, by) in [(ONE, ArchivedBy::owner()), (OTHER, ArchivedBy::host())] {
            asks(&host, agent, json!({ "question": format!("{agent}?") })).await;
            archives_as(&host, agent, true, by).await;
        }
        let (app, _unopened) = host.starts_again(false);
        host.app = app;
        assert!(open(&host).await.is_empty());
        show_closed(&host.app).await;
        assert_eq!(open(&host).await, ["agent-two?"]);
        for agent in [ONE, OTHER] {
            let member = host.app.member(agent).unwrap();
            assert!(member.agent.is_dormant(), "{agent}");
        }
    }

    /// Somebody else may be at the log of such an agent just then.
    #[tokio::test]
    async fn a_start_waits_for_whoever_is_at_a_closed_agents_log() {
        let mut host = host("put-away-busy").await;
        asks(&host, ONE, json!({ "question": "Ship it?" })).await;
        archives_as(&host, ONE, true, ArchivedBy::host()).await;
        let (app, _unopened) = host.starts_again(false);
        host.app = app;
        let (comes, came) = std::sync::mpsc::channel();
        let (lets_go, goes) = std::sync::mpsc::channel::<()>();
        let closed = host.app.member(ONE).unwrap();
        let reader = std::thread::spawn(move || {
            closed.agent.read_if_dormant(|_| {
                comes.send(()).unwrap();
                goes.recv().unwrap();
                Ok(())
            })
        });
        came.recv().unwrap();
        let app = host.app.clone();
        let start = tokio::spawn(async move { show_closed(&app).await });
        settled().await;
        assert!(!start.is_finished());
        lets_go.send(()).unwrap();
        start.await.unwrap();
        reader.join().unwrap().unwrap().unwrap();
        assert_eq!(open(&host).await, ["Ship it?"]);
    }

    #[tokio::test]
    async fn what_was_asked_by_who_was_away_before_stays_as_it_is() {
        let host = host("put-away-earlier").await;
        asks(&host, ONE, json!({ "question": "Ship it?" })).await;
        archives(&host, ONE, true).await;
        host.passes(1_000);
        for _ in 0..2 {
            start(&host.app);
            settled().await;
            host.passes(1_000);
        }
        asks(&host, OTHER, json!({ "question": "And then?" })).await;
        archives(&host, OTHER, true).await;
        until("only the later one to go", async || {
            open(&host).await == ["Ship it?"]
        })
        .await;
        assert!(host.lines(ONE).await.is_empty());
    }
}
